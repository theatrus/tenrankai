//! Changes to many files at once, such as moving a folder, that go on after a
//! restart. What has to happen is written down before anything does, and each
//! step can be repeated without harm.

use super::{Gallery, GalleryError, SharedGallery};
use crate::storage::StorageError;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tokio::sync::MutexGuard;
use tracing::{info, warn};

/// The records of unfinished jobs, next to the images: a cleared cache must
/// not lose them, and folders with this start are never shown.
const RECORDS: &str = "__unfinished";

/// How many files to copy or delete at once
const PARALLEL_FILES: usize = 16;

/// How many images to delete the cached files of at once
const PARALLEL_IMAGES: usize = 4;

/// How often a server writes that it's still busy with a job
#[cfg(not(test))]
const SIGN_OF_LIFE: Duration = Duration::from_secs(5);
#[cfg(test)]
const SIGN_OF_LIFE: Duration = Duration::from_millis(500);

/// After this long without a sign, another server can take over. Both can run
/// for a while when a new version replaces an old one.
const SILENCE: Duration = SIGN_OF_LIFE.saturating_mul(6);

/// Pauses before another try after a restart, when the storage has a problem
const RETRY_PAUSES: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60)];

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct FileJob {
    /// For the log
    pub title: String,
    pub groups: Vec<FileGroup>,
    /// To delete in the end if they are empty, the innermost ones first
    #[serde(default)]
    pub old_folders: Vec<String>,
    /// To delete if the job fails
    #[serde(default)]
    pub new_folders: Vec<String>,
    /// Folders whose previews change
    #[serde(default)]
    pub previews: BTreeSet<String>,
}

/// Files that belong together: an image with its sidecars and versions, or
/// everything in a folder. Nothing in it is deleted until all of it is copied.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct FileGroup {
    pub name: String,
    #[serde(default)]
    pub copies: Vec<FileCopy>,
    /// Delete the originals after copying
    #[serde(default)]
    pub is_move: bool,
    #[serde(default)]
    pub deletes: Vec<FileDelete>,
    /// Entries for `hidden_images`, before anything is copied
    #[serde(default)]
    pub hide: Vec<FolderEntry>,
    /// Entries to take out of `hidden_images` when the group is done
    #[serde(default)]
    pub unhide: Vec<FolderEntry>,
    /// Entries of `custom_order` with a new name
    #[serde(default)]
    pub reorder: Vec<Reorder>,
    /// Images that are gone, with cached files to delete
    #[serde(default)]
    pub gone: Vec<String>,
    /// Images whose tags and comments the server should forget
    #[serde(default)]
    pub forget: Vec<String>,
    /// Images whose sidecars go too, unless another image shares them
    #[serde(default)]
    pub delete_sidecars: Vec<String>,
    /// The same, but they also stay for other versions and RAW files
    #[serde(default)]
    pub delete_unused_sidecars: Vec<String>,
    /// New names for the choices about duplicates
    #[serde(default)]
    pub renamed: Vec<(String, String)>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct FileCopy {
    pub from: String,
    pub to: String,
    /// Write this instead of what is in `from`
    #[serde(default)]
    pub content: Option<String>,
    /// Whether a file at `to` can be replaced
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FileDelete {
    pub path: String,
    /// Another size means another file, which stays
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FolderEntry {
    pub folder: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Reorder {
    pub folder: String,
    pub old: String,
    pub new: String,
}

/// How a group went
#[derive(Debug)]
pub(crate) enum Outcome {
    Done,
    /// Everything is copied, but these files could not be deleted
    NotDeleted(Vec<String>),
    /// Nothing changed
    Failed(String),
}

#[derive(Debug)]
enum StepError {
    Interrupted,
    /// Something else is in the way, and will be next time
    Conflict(String),
    Storage(StorageError),
}

impl From<StorageError> for StepError {
    fn from(e: StorageError) -> Self {
        Self::Storage(e)
    }
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Interrupted => GalleryError::Interrupted.fmt(f),
            Self::Conflict(message) => f.write_str(message),
            Self::Storage(e) => e.fmt(f),
        }
    }
}

struct Finished {
    outcomes: Vec<Outcome>,
    /// Whether another try can help
    retry: bool,
}

fn sign_of_life(record: &str) -> String {
    record.replace(".json", ".busy")
}

fn is_folder_file(path: &str) -> bool {
    path == "_folder.md" || path.ends_with("/_folder.md")
}

/// Do something with all of these, some at a time, and in this order
async fn in_parallel<'a, T: 'a, F: Future>(
    items: impl IntoIterator<Item = &'a T>,
    at_once: usize,
    work: impl Fn(&'a T) -> F,
) -> Vec<F::Output> {
    let mut jobs = Vec::new();
    for item in items {
        jobs.push(work(item));
    }
    futures::stream::iter(jobs)
        .buffered(at_once)
        .collect()
        .await
}

impl Gallery {
    /// Wait until no other job changes files. Look at the files only after
    /// this, and hold on to it until the job is done.
    pub(crate) async fn change_files(&self) -> Result<MutexGuard<'_, ()>, GalleryError> {
        let turn = self.file_changes.lock().await;
        if self.shutdown_token.is_cancelled() {
            return Err(GalleryError::Restarting);
        }
        Ok(turn)
    }

    /// Carry out a job. If the server stops before the end, it goes on with it
    /// after the next start.
    pub(crate) async fn run_file_job(
        &self,
        _turn: &MutexGuard<'_, ()>,
        job: &FileJob,
    ) -> Result<Vec<Outcome>, GalleryError> {
        if job.groups.is_empty() {
            return Ok(Vec::new());
        }
        let record = format!("{RECORDS}/{}.json", uuid::Uuid::new_v4());
        let content = serde_json::to_vec(job)?;
        let work = async {
            self.source_storage.write(&record, content.into()).await?;
            self.source_storage.sync(&record).await?;
            let finished = self.carry_out(job, &record, false).await;
            if !matches!(finished, Err(GalleryError::Interrupted)) {
                self.delete_record(&record).await;
            }
            finished
        };
        Ok(self.while_busy(&record, work).await?.outcomes)
    }

    /// Do this while other servers can see that this one is busy with it
    async fn while_busy<T>(
        &self,
        record: &str,
        work: impl Future<Output = Result<T, GalleryError>>,
    ) -> Result<T, GalleryError> {
        let sign = sign_of_life(record);
        let show = async || {
            let now = uuid::Uuid::new_v4().to_string();
            self.source_storage.write(&sign, now.into()).await
        };
        show().await?;
        let keep_showing = async {
            loop {
                tokio::time::sleep(SIGN_OF_LIFE).await;
                if let Err(e) = show().await {
                    warn!("Failed to write {sign}: {e}");
                }
            }
        };
        let result = tokio::select! {
            result = work => result,
            () = keep_showing => unreachable!(),
        };
        self.delete_record(&sign).await;
        result
    }

    /// Wait until no other server works on this. Returns false if this one
    /// has to stop first.
    async fn wait_for_others(&self, record: &str) -> Result<bool, GalleryError> {
        let sign = sign_of_life(record);
        let mut last = None;
        loop {
            let now = match self.source_storage.read(&sign).await {
                Ok(now) => now,
                Err(StorageError::NotFound(_)) => return Ok(true),
                Err(e) => return Err(e.into()),
            };
            if last.as_ref() == Some(&now) {
                return Ok(true);
            }
            last = Some(now);
            tokio::select! {
                _ = self.shutdown_token.cancelled() => return Ok(false),
                _ = tokio::time::sleep(SILENCE) => {}
            }
        }
    }

    /// Delete what a stopped server left of files that it was writing
    async fn delete_parts(&self, job: &FileJob) {
        let copies = job.groups.iter().flat_map(|group| &group.copies);
        let mut folders: BTreeSet<&str> = copies
            .map(|copy| copy.to.rsplit_once('/').map_or("", |(folder, _)| folder))
            .collect();
        for group in &job.groups {
            folders.extend(group.hide.iter().map(|entry| entry.folder.as_str()));
            folders.extend(group.unhide.iter().map(|entry| entry.folder.as_str()));
        }
        for folder in folders {
            for entry in self.source_storage.list(folder).await.unwrap_or_default() {
                if !entry.is_dir && entry.path.starts_with(tenrankai_storage::STAGING_PREFIX) {
                    let path = super::rename::in_folder(folder, &entry.path);
                    if let Err(e) = self.source_storage.delete(&path).await {
                        warn!("Failed to delete {path}: {e}");
                    }
                }
            }
        }
    }

    async fn delete_record(&self, record: &str) {
        match self.source_storage.delete(record).await {
            Ok(()) | Err(StorageError::NotFound(_)) => {}
            Err(e) => warn!("Failed to delete {record}: {e}"),
        }
        // Only works when it's empty
        let _ = self.source_storage.delete_directory(RECORDS).await;
    }

    /// Finish what a restart interrupted, in the background. New jobs wait.
    pub async fn finish_file_jobs(gallery: SharedGallery) {
        let Ok(turn) = gallery.file_changes.clone().try_lock_owned() else {
            return;
        };
        tokio::spawn(async move {
            let _turn = turn;
            if let Err(e) = gallery.finish_all().await {
                warn!(
                    "Failed to look for unfinished moves in gallery '{}': {}",
                    gallery.config.name, e
                );
            }
        });
    }

    pub(crate) async fn finish_all(&self) -> Result<(), GalleryError> {
        let entries = match self.source_storage.list(RECORDS).await {
            Ok(entries) => entries,
            Err(StorageError::NotFound(_)) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries.iter().filter(|e| e.path.ends_with(".json")) {
            let record = format!("{RECORDS}/{}", entry.path);
            if !self.wait_for_others(&record).await? {
                return Ok(());
            }
            let content = match self.source_storage.read(&record).await {
                Ok(content) => content,
                Err(StorageError::NotFound(_)) => continue,
                Err(e) => return Err(e.into()),
            };
            let job: FileJob = match serde_json::from_slice(&content) {
                Ok(job) => job,
                Err(e) if e.is_eof() => {
                    // The server stopped while writing it, before the first step
                    self.delete_record(&record).await;
                    continue;
                }
                Err(e) => {
                    warn!("Can't read {record}, so it stays unfinished: {e}");
                    continue;
                }
            };
            info!("Finishing after a restart: {}", job.title);
            self.delete_parts(&job).await;
            self.while_busy(&record, self.finish(&job, &record)).await?;
        }
        for entry in entries.iter().filter(|e| e.path.ends_with(".busy")) {
            let sign = format!("{RECORDS}/{}", entry.path);
            // The server stopped just before or after the job
            if self
                .wait_for_others(&sign.replace(".busy", ".json"))
                .await?
            {
                self.delete_record(&sign).await;
            }
        }
        Ok(())
    }

    async fn finish(&self, job: &FileJob, record: &str) -> Result<(), GalleryError> {
        let mut pauses = RETRY_PAUSES.into_iter();
        loop {
            let finished = match self.carry_out(job, record, true).await {
                Err(GalleryError::Interrupted) => return Ok(()),
                result => result?,
            };
            if finished.retry
                && let Some(pause) = pauses.next()
            {
                tokio::select! {
                    _ = self.shutdown_token.cancelled() => return Ok(()),
                    _ = tokio::time::sleep(pause) => continue,
                }
            }
            for (group, outcome) in job.groups.iter().zip(&finished.outcomes) {
                match outcome {
                    Outcome::Done => {}
                    Outcome::NotDeleted(files) => {
                        warn!("{}: still in the old place too: {files:?}", job.title)
                    }
                    Outcome::Failed(e) => {
                        warn!("{}: {} is not finished: {e}", job.title, group.name)
                    }
                }
            }
            if finished.retry {
                warn!("{}: trying again after the next start", job.title);
            } else {
                self.delete_record(record).await;
                info!("Finished: {}", job.title);
            }
            self.rescan.notify_one();
            return Ok(());
        }
    }

    /// `again` says that this job was interrupted before: then files that are
    /// already there are its own work, and nothing is undone.
    async fn carry_out(
        &self,
        job: &FileJob,
        record: &str,
        again: bool,
    ) -> Result<Finished, GalleryError> {
        // Before the images are there, so that nobody sees them in between
        let hide = |group: &FileGroup| group.hide.clone();
        if let Err(e) = self.change_entries(job.groups.iter(), hide, true).await {
            if !again {
                self.change_entries(job.groups.iter(), hide, false).await?;
            }
            return Err(e);
        }

        let mut outcomes = Vec::with_capacity(job.groups.len());
        let mut retry = false;
        for group in &job.groups {
            if self.shutdown_token.is_cancelled() {
                return Err(GalleryError::Interrupted);
            }
            // Another server with the same files may have finished it
            if again && !self.source_storage.exists(record).await? {
                return Err(GalleryError::Interrupted);
            }
            let outcome = match self.change_group(job, group, again).await {
                Ok(not_deleted) if not_deleted.is_empty() => Outcome::Done,
                Ok(not_deleted) => {
                    retry |= again;
                    Outcome::NotDeleted(not_deleted)
                }
                Err(StepError::Interrupted) => return Err(GalleryError::Interrupted),
                Err(e) => {
                    retry |= again && matches!(e, StepError::Storage(_));
                    Outcome::Failed(e.to_string())
                }
            };
            outcomes.push(outcome);
        }

        let with = |wanted: fn(&Outcome) -> bool| {
            job.groups
                .iter()
                .zip(&outcomes)
                .filter(move |(_, outcome)| wanted(outcome))
                .map(|(group, _)| group)
        };
        // An image that is still in the old place stays hidden there
        let done = |outcome: &Outcome| matches!(outcome, Outcome::Done);
        self.change_entries(with(done), |group| group.unhide.clone(), false)
            .await?;
        if !again {
            let mut unused = Vec::new();
            for entry in with(|outcome| matches!(outcome, Outcome::Failed(_))).flat_map(hide) {
                let path = super::rename::in_folder(&entry.folder, &entry.name);
                if !self.source_storage.exists(&path).await.unwrap_or(true) {
                    unused.push(entry);
                }
            }
            let failed = FileGroup {
                unhide: unused,
                ..Default::default()
            };
            self.change_entries([&failed].into_iter(), |group| group.unhide.clone(), false)
                .await?;
        }
        self.reorder(with(done)).await?;
        for group in with(done) {
            if !group.renamed.is_empty()
                && let Err(e) = self.rename_in_kept(&group.renamed).await
            {
                warn!(
                    "Failed to rename {} among the duplicates to keep: {e}",
                    group.name
                );
            }
        }

        for folder in &job.old_folders {
            let _ = self.source_storage.delete_directory(folder).await;
        }
        self.refresh_folder_cache().await?;
        for folder in &job.previews {
            self.remove_folder_preview(folder).await;
        }
        Ok(Finished { outcomes, retry })
    }

    /// Add or remove entries of `hidden_images`
    async fn change_entries<'a>(
        &self,
        groups: impl Iterator<Item = &'a FileGroup>,
        entries: impl Fn(&FileGroup) -> Vec<FolderEntry>,
        add: bool,
    ) -> Result<(), GalleryError> {
        let mut folders: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for entry in groups.flat_map(entries) {
            folders.entry(entry.folder).or_default().push(entry.name);
        }
        for (folder, names) in folders {
            self.change_folder_lists(&folder, |hidden, _| {
                if add {
                    for name in &names {
                        if !hidden.contains(name) {
                            hidden.push(name.clone());
                        }
                    }
                } else {
                    hidden.retain(|entry| !names.contains(entry));
                }
            })
            .await?;
        }
        Ok(())
    }

    async fn reorder<'a>(
        &self,
        groups: impl Iterator<Item = &'a FileGroup>,
    ) -> Result<(), GalleryError> {
        for change in groups.flat_map(|group| &group.reorder) {
            self.change_folder_lists(&change.folder, |_, order| {
                for entry in order.iter_mut().filter(|entry| **entry == change.old) {
                    entry.clone_from(&change.new);
                }
            })
            .await?;
        }
        Ok(())
    }

    /// Change `hidden_images` and `custom_order` in the `_folder.md` of a folder
    async fn change_folder_lists(
        &self,
        folder: &str,
        change: impl FnOnce(&mut Vec<String>, &mut Vec<String>),
    ) -> Result<(), GalleryError> {
        let mut file = self.read_folder_file(folder).await?;
        let config = file
            .config()
            .map_err(|error| GalleryError::BrokenFolderFile {
                path: folder.to_string(),
                error,
            })?;
        let mut hidden = config.hidden_images.clone();
        let mut order = config.custom_order.clone();
        change(&mut hidden, &mut order);
        if hidden != config.hidden_images {
            file.set_list("hidden_images", &hidden);
        }
        if order != config.custom_order {
            file.set_list("custom_order", &order);
        }
        if hidden != config.hidden_images || order != config.custom_order {
            self.write_folder_file(folder, &file).await?;
            self.source_storage
                .sync(&super::folder_file::FolderFile::path(folder))
                .await?;
        }
        Ok(())
    }

    /// Returns the files that could not be deleted.
    async fn change_group(
        &self,
        job: &FileJob,
        group: &FileGroup,
        again: bool,
    ) -> Result<Vec<String>, StepError> {
        // These say who may see a folder. Copy them first and delete them last,
        // so that a private folder doesn't open in between.
        let (folder_files, files): (Vec<_>, Vec<_>) =
            (group.copies.iter()).partition(|copy| is_folder_file(&copy.to));
        let mut error = None;
        let mut created = Vec::new();
        for (copies, at_once) in [(folder_files, 1), (files, PARALLEL_FILES)] {
            let results =
                in_parallel(copies.iter(), at_once, |copy| self.copy_file(copy, again)).await;
            for (copy, result) in copies.iter().zip(results) {
                match result {
                    Ok(true) => created.push(copy.to.as_str()),
                    Ok(false) => {}
                    Err(StepError::Interrupted) => return Err(StepError::Interrupted),
                    Err(e) => error = Some(e),
                }
            }
            if error.is_some() {
                break;
            }
        }
        if let Some(e) = error {
            if !again {
                self.delete_files(created.into_iter()).await?;
                for folder in &job.new_folders {
                    let _ = self.source_storage.delete_directory(folder).await;
                }
            }
            return Err(e);
        }

        // Without waiting for a rescan to read the new files
        for copy in &group.copies {
            if self.is_live_photo_clip(&copy.from) {
                self.set_live_photo_clip(&copy.to, true);
            }
        }

        let mut doomed: Vec<&str> = Vec::new();
        if group.is_move {
            doomed.extend(group.copies.iter().map(|copy| copy.from.as_str()));
        }
        for file in &group.deletes {
            match self.source_storage.metadata(&file.path).await {
                Ok(metadata) if metadata.size == file.size => doomed.push(&file.path),
                Ok(_) => {
                    return Err(StepError::Conflict(format!("{} has changed", file.path)));
                }
                Err(StorageError::NotFound(_)) if again => {}
                Err(e) => return Err(e.into()),
            }
        }
        let not_deleted = self.delete_files(doomed.into_iter()).await?;

        // Before the metadata goes, which says how many tiles there are
        in_parallel(&group.gone, PARALLEL_IMAGES, |path| {
            self.remove_image_cache(path)
        })
        .await;
        if not_deleted.is_empty() {
            for path in &group.forget {
                if let Err(e) = self.user_metadata_storage.delete(path).await {
                    warn!("Failed to forget the details of {path}: {e}");
                }
            }
            for path in &group.delete_sidecars {
                self.delete_sidecars(path).await;
            }
            for path in &group.delete_unused_sidecars {
                self.delete_unused_sidecars(path).await;
            }
            // Else a video that is gone is prepared until the next rescan
            for path in &group.gone {
                self.image_cache.remove(path).await;
            }
        }
        Ok(not_deleted)
    }

    /// Returns whether the file is new, and not from before a restart.
    async fn copy_file(&self, copy: &FileCopy, again: bool) -> Result<bool, StepError> {
        if self.shutdown_token.is_cancelled() {
            return Err(StepError::Interrupted);
        }
        let storage = &self.source_storage;
        let size = async |path: &str| match storage.metadata(path).await {
            Ok(metadata) => Ok(Some(metadata.size)),
            Err(StorageError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        };
        let there = size(&copy.to).await?;
        if let Some(there) = there {
            let conflict = || StepError::Conflict(format!("{} already exists", copy.to));
            if again {
                let Some(original) = size(&copy.from).await? else {
                    return Ok(false);
                };
                let wanted = copy.content.as_ref().map_or(original, |c| c.len() as u64);
                if there == wanted {
                    // The power may have gone before this
                    storage.sync(&copy.to).await?;
                    return Ok(false);
                }
                // Only a text can be there in part, because copies aren't
                // there until they are complete
                let is_part = match &copy.content {
                    Some(content) => content
                        .as_bytes()
                        .starts_with(&storage.read(&copy.to).await?),
                    None => there == 0,
                };
                if !copy.replace && !is_part {
                    return Err(conflict());
                }
            } else if !copy.replace {
                return Err(conflict());
            }
        }
        let result = match &copy.content {
            Some(content) => {
                let content = content.clone().into_bytes();
                storage.write(&copy.to, content.into()).await
            }
            None => storage.copy(&copy.from, &copy.to).await,
        };
        if let Err(e) = result {
            // Not every storage says that this was the reason
            if copy.content.is_none() && size(&copy.from).await?.is_none() {
                // Another server with the same files may have been faster
                if again && size(&copy.to).await?.is_some() {
                    return Ok(false);
                }
                return Err(StepError::Conflict(format!("{} is gone", copy.from)));
            }
            return Err(e.into());
        }
        storage.sync(&copy.to).await?;
        Ok(true)
    }

    /// Delete files, with the `_folder.md` files at the end. Those stay if
    /// anything else does. Returns the files that could not be deleted.
    async fn delete_files<'a>(
        &self,
        paths: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<String>, StepError> {
        let (mut folder_files, files): (Vec<_>, Vec<_>) = paths.partition(|p| is_folder_file(p));
        // The one of the outermost folder last
        folder_files.sort_by_key(|path| std::cmp::Reverse(path.matches('/').count()));
        let mut not_deleted = Vec::new();
        for (paths, at_once) in [(files, PARALLEL_FILES), (folder_files, 1)] {
            if !not_deleted.is_empty() {
                break;
            }
            let results = in_parallel(&paths, at_once, |path| self.delete_file(path)).await;
            for (path, result) in paths.iter().zip(results) {
                match result {
                    Ok(()) => {}
                    Err(StepError::Interrupted) => return Err(StepError::Interrupted),
                    Err(e) => {
                        warn!("Failed to delete {path}: {e}");
                        not_deleted.push(path.to_string());
                    }
                }
            }
        }
        Ok(not_deleted)
    }

    async fn delete_file(&self, path: &str) -> Result<(), StepError> {
        if self.shutdown_token.is_cancelled() {
            return Err(StepError::Interrupted);
        }
        match self.source_storage.delete(path).await {
            Ok(()) | Err(StorageError::NotFound(_)) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::duplicates::tests::{photo, write};
    use super::*;
    use crate::storage::{ByteStream, DynStorage, FilesystemStorage, ObjectMetadata, StorageEntry};
    use async_trait::async_trait;
    use bytes::Bytes;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stop {
        /// The process is gone before a step
        Killed,
        /// A text is only there in part
        KilledWhileWriting,
        /// The server is asked to stop
        ShutDown,
    }

    /// A storage in a server that stops at a certain change
    struct Stopping {
        files: Arc<FilesystemStorage>,
        how: Stop,
        changes_left: AtomicUsize,
        stopped: CancellationToken,
        /// Held by each change until it has ended
        changing: Arc<tokio::sync::RwLock<()>>,
    }

    impl Stopping {
        fn is_last(&self) -> bool {
            self.changes_left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_err()
        }

        async fn change(&self) {
            if self.is_last() {
                self.stopped.cancel();
                if self.how != Stop::ShutDown {
                    std::future::pending().await
                }
            }
        }

        fn stops_while_writing(&self) -> bool {
            self.how == Stop::KilledWhileWriting && self.changes_left.load(Ordering::SeqCst) == 0
        }

        /// Nothing stops a thread that writes, so a change that has begun
        /// comes to an end even if nobody waits for it
        async fn to_the_end<T: Send + 'static>(
            &self,
            change: impl Future<Output = T> + Send + 'static,
        ) -> T {
            let changing = self.changing.clone().read_owned().await;
            tokio::spawn(async move {
                let _changing = changing;
                change.await
            })
            .await
            .unwrap()
        }
    }

    #[async_trait]
    impl crate::storage::Storage for Stopping {
        async fn read(&self, path: &str) -> Result<Bytes, StorageError> {
            self.files.read(path).await
        }
        async fn write(&self, path: &str, data: Bytes) -> Result<(), StorageError> {
            let (files, path) = (self.files.clone(), path.to_string());
            if self.stops_while_writing() {
                let (files, path, part) =
                    (files.clone(), path.clone(), data.slice(..data.len() / 2));
                self.to_the_end(async move { files.write(&path, part).await })
                    .await
                    .unwrap();
            }
            self.change().await;
            self.to_the_end(async move { files.write(&path, data).await })
                .await
        }
        async fn copy(&self, from: &str, to: &str) -> Result<(), StorageError> {
            let (files, from, to) = (self.files.clone(), from.to_string(), to.to_string());
            if self.stops_while_writing() {
                let (files, from) = (files.clone(), from.clone());
                let folder = to.rsplit_once('/').map_or("", |(folder, _)| folder);
                let part = format!("{folder}/{}left", tenrankai_storage::STAGING_PREFIX);
                self.to_the_end(async move { files.copy(&from, &part).await })
                    .await
                    .unwrap();
            }
            self.change().await;
            self.to_the_end(async move { files.copy(&from, &to).await })
                .await
                // As from S3
                .map_err(|e| StorageError::Other(e.to_string()))
        }
        async fn delete(&self, path: &str) -> Result<(), StorageError> {
            self.change().await;
            let (files, path) = (self.files.clone(), path.to_string());
            self.to_the_end(async move { files.delete(&path).await })
                .await
        }
        async fn delete_directory(&self, path: &str) -> Result<(), StorageError> {
            self.change().await;
            let (files, path) = (self.files.clone(), path.to_string());
            self.to_the_end(async move { files.delete_directory(&path).await })
                .await
        }
        async fn exists(&self, path: &str) -> Result<bool, StorageError> {
            self.files.exists(path).await
        }
        async fn metadata(&self, path: &str) -> Result<ObjectMetadata, StorageError> {
            self.files.metadata(path).await
        }
        async fn list(&self, path: &str) -> Result<Vec<StorageEntry>, StorageError> {
            self.files.list(path).await
        }
        async fn list_recursive(&self, path: &str) -> Result<Vec<StorageEntry>, StorageError> {
            self.files.list_recursive(path).await
        }
        async fn read_stream(&self, path: &str) -> Result<ByteStream, StorageError> {
            self.files.read_stream(path).await
        }
        async fn read_range(&self, path: &str, at: u64, len: u64) -> Result<Bytes, StorageError> {
            self.files.read_range(path, at, len).await
        }
        async fn write_if_match(
            &self,
            path: &str,
            data: Bytes,
            etag: Option<&str>,
        ) -> Result<String, StorageError> {
            self.change().await;
            let (files, path) = (self.files.clone(), path.to_string());
            let etag = etag.map(str::to_string);
            self.to_the_end(async move { files.write_if_match(&path, data, etag.as_deref()).await })
                .await
        }
        fn storage_type(&self) -> &'static str {
            self.files.storage_type()
        }
        fn root_path(&self) -> String {
            self.files.root_path()
        }
        async fn create_dir(&self, path: &str) -> Result<(), StorageError> {
            self.files.create_dir(path).await
        }
    }

    async fn open(storage: DynStorage, source: &Path, cache: &Path) -> SharedGallery {
        let gallery = Arc::new(Gallery::new(
            crate::GallerySystemConfig {
                source_directory: source.display().to_string(),
                find_duplicates: true,
                ..Default::default()
            },
            storage,
            Arc::new(FilesystemStorage::new(cache)),
        ));
        gallery.initialize_and_check_version().await.unwrap();
        gallery
    }

    fn tree(folder: &Path) -> BTreeMap<String, Vec<u8>> {
        walkdir::WalkDir::new(folder)
            .into_iter()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                let path = entry.path().strip_prefix(folder).unwrap();
                let path = path.display().to_string().replace('\\', "/");
                (path, std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    const HIDDEN: &str = "+++\nhidden_images = [\"b.jpg\"]\ncustom_order = [\"b.jpg\"]\n\
                          [permissions]\npublic_role = \"none\"\n+++\n# Trip";

    fn set_up(source: &Path) {
        for (path, seed) in [
            ("trip/a.jpg", 1),
            ("trip/b.jpg", 2),
            ("trip/__versions/b_v1.jpg", 3),
            ("trip/day 2/c.jpg", 4),
            ("other/copy.jpg", 1),
        ] {
            write(source, path, &photo(seed, 64, 48));
        }
        for (path, text) in [
            ("trip/_folder.md", HIDDEN),
            ("trip/day 2/_folder.md", "+++\n+++\n# Day 2"),
            ("trip/a.jpg.md", "# Pier\n\nA long day"),
            ("trip/b.xmp", "<x/>"),
            (
                "trip/b.toml",
                "tags = [\"sea\"]\n\n[[comments]]\nid = \"1\"\nauthor = \"ann\"\n\
                 text = \"Nice\"\ncreated_at = \"2020-01-01T00:00:00Z\"\n\
                 version_path = \"trip/__versions/b_v1.jpg\"\n",
            ),
        ] {
            std::fs::write(source.join(path), text).unwrap();
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Change {
        MoveFolder,
        MoveImages,
        CopyImages,
        RenameImage,
        DeleteImages,
        DeleteDuplicates,
    }

    async fn start(gallery: &Gallery, change: Change) -> Result<(), String> {
        let images = ["a.jpg".to_string(), "b.jpg".to_string()];
        let text = |e: &dyn std::fmt::Display| e.to_string();
        match change {
            Change::MoveFolder => (gallery.move_folder("trip", "other/trip").await)
                .map(|_| ())
                .map_err(|e| text(&e)),
            Change::MoveImages | Change::CopyImages => {
                let is_move = change == Change::MoveImages;
                (gallery
                    .transfer_images("trip", "other", &images, is_move)
                    .await)
                    .map(|done| assert_eq!((done.count, done.errors.len()), (2, 0), "{done:?}"))
                    .map_err(|e| text(&e))
            }
            Change::RenameImage => (gallery.rename_image("trip/b.jpg", "boat").await)
                .map(|_| ())
                .map_err(|e| text(&e)),
            Change::DeleteImages => {
                let paths = ["trip/a.jpg".to_string(), "trip/b.jpg".to_string()];
                (gallery.delete_images(&paths).await)
                    .map(|done| assert_eq!(done.count, 2, "{done:?}"))
                    .map_err(|e| text(&e))
            }
            Change::DeleteDuplicates => (gallery
                .delete_duplicates(
                    &"other/copy.jpg".to_string(),
                    &["trip/a.jpg".to_string()],
                    true,
                    "ann",
                )
                .await)
                .map_err(|e| text(&e)),
        }
    }

    fn is_part(path: &str) -> bool {
        path.contains(tenrankai_storage::STAGING_PREFIX)
    }

    /// What must hold at any moment
    fn check_meanwhile(
        files: &BTreeMap<String, Vec<u8>>,
        before: &BTreeMap<String, Vec<u8>>,
        change: Change,
    ) {
        // Nobody can see these, and they don't save anything
        let mut files = files.clone();
        files.retain(|path, _| !is_part(path));
        let files = &files;
        for (path, content) in files {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            if content == &before["trip/b.jpg"] {
                let folder_file = files
                    .get(&format!("{folder}/_folder.md"))
                    .unwrap_or_else(|| panic!("{path} is open to everyone"));
                let folder_file = String::from_utf8_lossy(folder_file);
                assert!(folder_file.contains(&format!("\"{name}\"")), "{path} shows");
            }
        }
        if !matches!(change, Change::DeleteImages | Change::DeleteDuplicates) {
            for (path, content) in before.iter().filter(|(path, _)| path.ends_with(".jpg")) {
                assert!(files.values().any(|c| c == content), "{path} is lost");
            }
        }
    }

    async fn stops_anywhere(change: Change) {
        let template = tempfile::tempdir().unwrap();
        set_up(template.path());
        let before = tree(template.path());
        let fresh = || {
            let source = tempfile::tempdir().unwrap();
            set_up(source.path());
            (source, tempfile::tempdir().unwrap())
        };
        let prepare = async |gallery: &SharedGallery| {
            gallery.clone().refresh_all_metadata().await.unwrap();
            gallery.look_for_duplicates().await;
        };

        let (source, cache) = fresh();
        let gallery = open(
            Arc::new(FilesystemStorage::new(source.path())),
            source.path(),
            cache.path(),
        )
        .await;
        prepare(&gallery).await;
        start(&gallery, change).await.unwrap();
        let without_dates = |files: BTreeMap<String, Vec<u8>>| -> BTreeMap<String, String> {
            files
                .into_iter()
                .map(|(path, content)| {
                    let text = String::from_utf8_lossy(&content);
                    let text = text
                        .lines()
                        .filter(|line| !line.starts_with("last_modified"));
                    (path, text.collect::<Vec<_>>().join("\n"))
                })
                .collect()
        };
        let after = without_dates(tree(source.path()));
        assert!(
            !after.keys().any(|path| path.contains(RECORDS)),
            "{after:?}"
        );

        for how in [Stop::Killed, Stop::KilledWhileWriting, Stop::ShutDown] {
            let (mut finished, mut left_over) = (0, 0);
            for changes in 0.. {
                let (source, cache) = fresh();
                let storage = Arc::new(Stopping {
                    files: Arc::new(FilesystemStorage::new(source.path())),
                    how,
                    changes_left: AtomicUsize::new(usize::MAX),
                    stopped: CancellationToken::new(),
                    changing: Default::default(),
                });
                let gallery = open(storage.clone(), source.path(), cache.path()).await;
                prepare(&gallery).await;
                storage.changes_left.store(changes, Ordering::SeqCst);
                if how == Stop::ShutDown {
                    let (stopped, shutdown) =
                        (storage.stopped.clone(), gallery.shutdown_token.clone());
                    tokio::spawn(async move {
                        stopped.cancelled().await;
                        shutdown.cancel();
                    });
                    tokio::task::yield_now().await;
                    let _ = start(&gallery, change).await;
                } else {
                    tokio::select! {
                        biased;
                        _ = storage.stopped.cancelled() => {}
                        result = start(&gallery, change) => result.unwrap(),
                    }
                }
                let stopped = storage.stopped.is_cancelled();
                drop(gallery);
                let _ = storage.changing.write().await;
                let files = tree(source.path());
                left_over += usize::from(files.keys().any(|path| is_part(path)));
                check_meanwhile(&files, &before, change);

                let gallery = open(
                    Arc::new(FilesystemStorage::new(source.path())),
                    source.path(),
                    cache.path(),
                )
                .await;
                for file in walkdir::WalkDir::new(source.path().join(RECORDS))
                    .into_iter()
                    .flatten()
                    .filter(|file| file.path().extension().is_some_and(|e| e == "busy"))
                {
                    // Or this test takes minutes
                    std::fs::remove_file(file.path()).unwrap();
                }
                gallery.finish_all().await.unwrap();
                let files = tree(source.path());
                check_meanwhile(&files, &before, change);
                let is_done = without_dates(files.clone()) == after;
                if is_done {
                    finished += 1;
                }
                // Before the record is complete, nothing has happened yet. A
                // caption can have been merged, which happens again next time.
                let has_all = before.keys().all(|path| files.contains_key(path));
                assert!(
                    is_done || (has_all && finished == 0),
                    "{change:?} {how:?} at {changes}: {:?}",
                    files.keys()
                );
                assert!(
                    !files
                        .keys()
                        .any(|path| path.contains(RECORDS) || is_part(path))
                );
                if !stopped {
                    break;
                }
            }
            assert!(finished > 2, "{change:?} {how:?}: {finished}");
            let copies = !matches!(change, Change::DeleteImages | Change::DeleteDuplicates);
            match how {
                Stop::Killed => {}
                Stop::KilledWhileWriting => assert!(left_over > 0 || !copies, "{change:?}"),
                Stop::ShutDown => assert_eq!(left_over, 0, "{change:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_folder_move_survives_a_stop() {
        stops_anywhere(Change::MoveFolder).await;
    }

    #[tokio::test]
    async fn an_image_move_survives_a_stop() {
        stops_anywhere(Change::MoveImages).await;
    }

    #[tokio::test]
    async fn an_image_copy_survives_a_stop() {
        stops_anywhere(Change::CopyImages).await;
    }

    #[tokio::test]
    async fn a_rename_survives_a_stop() {
        stops_anywhere(Change::RenameImage).await;
    }

    #[tokio::test]
    async fn deleting_images_survives_a_stop() {
        stops_anywhere(Change::DeleteImages).await;
    }

    #[tokio::test]
    async fn deleting_duplicates_survives_a_stop() {
        stops_anywhere(Change::DeleteDuplicates).await;
    }

    #[tokio::test]
    async fn leaves_files_alone_that_changed_after_the_stop() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let text = |path: &str, text: &str| {
            std::fs::create_dir_all(source.path().join(path).parent().unwrap()).unwrap();
            std::fs::write(source.path().join(path), text).unwrap();
        };
        text("a/moved.jpg", "one");
        text("b/moved.jpg", "another");
        text("a/deleted.jpg", "uploaded again");
        let job = FileJob {
            groups: vec![
                FileGroup {
                    name: "moved.jpg".into(),
                    is_move: true,
                    copies: vec![FileCopy {
                        from: "a/moved.jpg".into(),
                        to: "b/moved.jpg".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                FileGroup {
                    name: "deleted.jpg".into(),
                    deletes: vec![FileDelete {
                        path: "a/deleted.jpg".into(),
                        size: 3,
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        text("__unfinished/1.json", &serde_json::to_string(&job).unwrap());
        let before = tree(source.path());
        let gallery = open(
            Arc::new(FilesystemStorage::new(source.path())),
            source.path(),
            cache.path(),
        )
        .await;
        gallery.finish_all().await.unwrap();
        let mut after = before.clone();
        after.remove("__unfinished/1.json");
        assert_eq!(tree(source.path()), after);
    }

    #[tokio::test]
    async fn ends_when_an_original_is_gone_after_the_stop() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        set_up(source.path());
        let storage = Arc::new(Stopping {
            files: Arc::new(FilesystemStorage::new(source.path())),
            how: Stop::ShutDown,
            changes_left: AtomicUsize::new(usize::MAX),
            stopped: CancellationToken::new(),
            changing: Default::default(),
        });
        let gallery = open(storage, source.path(), cache.path()).await;
        let groups = ["gone.jpg", "a.jpg"].map(|name| FileGroup {
            name: name.into(),
            is_move: true,
            copies: vec![FileCopy {
                from: format!("trip/{name}"),
                to: format!("other/{name}"),
                ..Default::default()
            }],
            ..Default::default()
        });
        let job = FileJob {
            groups: groups.into(),
            ..Default::default()
        };
        let folder = source.path().join(RECORDS);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("1.json"), serde_json::to_vec(&job).unwrap()).unwrap();

        let finished = tokio::time::timeout(RETRY_PAUSES[0] / 2, gallery.finish_all());
        finished.await.expect("tries again").unwrap();
        assert!(!folder.exists());
        assert!(source.path().join("other/a.jpg").exists());
        assert!(!source.path().join("trip/a.jpg").exists());
    }

    #[tokio::test]
    async fn waits_while_another_server_is_busy() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        set_up(source.path());
        let gallery = open(
            Arc::new(FilesystemStorage::new(source.path())),
            source.path(),
            cache.path(),
        )
        .await;
        let job = FileJob {
            groups: vec![FileGroup {
                copies: vec![FileCopy {
                    from: "trip/a.jpg".into(),
                    to: "b.jpg".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let folder = source.path().join(RECORDS);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("1.json"), serde_json::to_vec(&job).unwrap()).unwrap();
        let busy = async {
            for n in 0..10 {
                std::fs::write(folder.join("1.busy"), n.to_string()).unwrap();
                tokio::time::sleep(SIGN_OF_LIFE).await;
                assert!(!source.path().join("b.jpg").exists());
            }
            std::future::pending::<()>().await
        };
        tokio::select! {
            _ = busy => {}
            result = async {
                tokio::time::sleep(SIGN_OF_LIFE / 2).await;
                gallery.finish_all().await
            } => result.unwrap(),
        }
        assert!(source.path().join("b.jpg").exists());
        assert!(!folder.exists());
    }
}
