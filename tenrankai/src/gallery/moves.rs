//! Moving, copying and deleting images and folders.

use super::file_jobs::{FileCopy, FileDelete, FileGroup, FileJob, FolderEntry, Outcome};
use super::grouping::{FileEntry, extract_base_name};
use super::path_utils::{SidecarPaths, filename};
use super::rename::{in_folder, sidecar_paths};
use super::{Gallery, GalleryError};
use crate::storage::StorageError;
use std::collections::BTreeSet;

#[derive(Debug, thiserror::Error)]
pub(crate) enum MoveError {
    #[error("A folder named '{0}' already exists there")]
    Exists(String),
    #[error("No files in folder: {0}")]
    Empty(String),
    #[error("The folder was copied, but these files are still in the old one too: {0}")]
    NotDeleted(String),
    #[error("Failed to move folder: {0}")]
    Failed(String),
    #[error(transparent)]
    Gallery(#[from] GalleryError),
}

impl From<StorageError> for MoveError {
    fn from(e: StorageError) -> Self {
        Self::Gallery(e.into())
    }
}

/// What came of moving, copying or deleting images
#[derive(Debug, Default)]
pub(crate) struct ImagesDone {
    pub count: usize,
    pub errors: Vec<String>,
    /// New files to make resized images of
    pub new: Vec<String>,
}

impl Gallery {
    /// Give a folder another path, with everything in it. Returns the new
    /// paths of its images.
    pub(crate) async fn move_folder(
        &self,
        folder: &str,
        new_path: &str,
    ) -> Result<Vec<String>, MoveError> {
        let turn = self.change_files().await?;
        let list = async |folder: &str| match self.source_storage.list_recursive(folder).await {
            Err(StorageError::NotFound(_)) => Ok(Vec::new()),
            result => result,
        };
        if !list(new_path).await?.is_empty() {
            return Err(MoveError::Exists(filename(new_path).to_string()));
        }
        // The path of an entry starts at the listed folder
        let (folders, files): (Vec<_>, Vec<_>) =
            (list(folder).await?.into_iter()).partition(|entry| entry.is_dir);
        if files.is_empty() && folders.is_empty() {
            return Err(MoveError::Empty(folder.to_string()));
        }
        // The innermost ones first, because only an empty folder can be deleted
        let folders_in = |parent: &str| {
            let mut paths: Vec<String> = folders
                .iter()
                .map(|entry| format!("{}/{}", parent, entry.path))
                .collect();
            paths.push(parent.to_string());
            paths.sort_by_key(|path| std::cmp::Reverse(path.len()));
            paths
        };

        let mut group = FileGroup {
            name: folder.to_string(),
            is_move: true,
            ..Default::default()
        };
        let mut images = Vec::new();
        for entry in &files {
            let copy = FileCopy {
                from: format!("{}/{}", folder, entry.path),
                to: format!("{}/{}", new_path, entry.path),
                ..Default::default()
            };
            if self.is_media(&copy.from) || self.shows_raw(&copy.from).await {
                group.gone.push(copy.from.clone());
                images.push(copy.to.clone());
            }
            group.copies.push(copy);
        }
        let old_folders = folders_in(folder);
        let job = FileJob {
            title: format!("Moving the folder {folder} to {new_path}"),
            groups: vec![group],
            previews: old_folders.iter().cloned().collect(),
            old_folders,
            new_folders: folders_in(new_path),
        };
        match self.run_file_job(&turn, &job).await?.pop() {
            Some(Outcome::NotDeleted(files)) => Err(MoveError::NotDeleted(files.join(", "))),
            Some(Outcome::Failed(e)) => Err(MoveError::Failed(e)),
            _ => Ok(images),
        }
    }

    /// Move or copy images from one folder to another, with their sidecars
    /// and versions. A hidden image is hidden in the new place too.
    pub(crate) async fn transfer_images(
        &self,
        source: &str,
        target: &str,
        filenames: &[String],
        is_move: bool,
    ) -> Result<ImagesDone, GalleryError> {
        let turn = self.change_files().await?;
        let mut done = ImagesDone::default();
        let is_hidden = self.read_folder_file(source).await?;
        let is_hidden = is_hidden
            .config()
            .map_err(|error| GalleryError::BrokenFolderFile {
                path: source.to_string(),
                error,
            })?;
        let target_file = self.read_folder_file(target).await?;
        let target_hidden = target_file
            .config()
            .map_err(|error| GalleryError::BrokenFolderFile {
                path: target.to_string(),
                error,
            })?
            .hidden_images;

        let mut groups = Vec::new();
        // Images can share sidecars and versions
        let mut taken = BTreeSet::new();
        for name in filenames {
            let from = in_folder(source, name);
            if taken.contains(&from) {
                continue;
            }
            let mut group = match self.plan_image(source, target, name).await {
                Ok(group) => group,
                Err(e) => {
                    done.errors.push(e);
                    continue;
                }
            };
            group.copies.retain(|copy| taken.insert(copy.from.clone()));
            group.is_move = is_move;
            let entry = |folder: &str| FolderEntry {
                folder: folder.to_string(),
                name: name.clone(),
            };
            if is_hidden.hides(name) {
                if !target_hidden.contains(name) {
                    group.hide.push(entry(target));
                }
                if is_move {
                    group.unhide.push(entry(source));
                }
            }
            if is_move {
                let images = group.copies.iter().map(|copy| &copy.from);
                group.gone = images.filter(|p| self.has_cache(p)).cloned().collect();
            }
            groups.push(group);
        }

        let previews = if is_move {
            vec![source, target]
        } else {
            vec![target]
        };
        let job = FileJob {
            title: format!(
                "{} {} images from {source:?} to {target:?}",
                if is_move { "Moving" } else { "Copying" },
                groups.len()
            ),
            groups,
            previews: previews.into_iter().map(str::to_string).collect(),
            ..Default::default()
        };
        let outcomes = self.run_file_job(&turn, &job).await?;
        for (group, outcome) in job.groups.iter().zip(outcomes) {
            match outcome {
                Outcome::Failed(e) => {
                    done.errors
                        .push(format!("Failed to write {}: {e}", group.name));
                    continue;
                }
                Outcome::NotDeleted(files) => done.errors.push(format!(
                    "Failed to delete source {} (it was copied)",
                    files.join(", ")
                )),
                Outcome::Done => {}
            }
            done.count += 1;
            let new = group.copies.iter().map(|copy| &copy.to);
            done.new.extend(new.filter(|p| self.has_cache(p)).cloned());
        }
        Ok(done)
    }

    fn has_cache(&self, path: &str) -> bool {
        self.is_media(path) || super::raw_preview::is_raw(path)
    }

    /// The files of an image, and where they go, with the clip of a Live Photo
    async fn plan_image(
        &self,
        source: &str,
        target: &str,
        name: &str,
    ) -> Result<FileGroup, String> {
        let mut copies = self.plan_file(source, target, name).await?;
        let from = in_folder(source, name);
        let clip = (self.live_clip_file(&from).await)
            .map_err(|e| format!("Failed to look for the clip of {from}: {e}"))?;
        if let Some(clip) = clip {
            copies.extend(self.plan_file(source, target, filename(&clip)).await?);
        }
        Ok(FileGroup {
            name: name.to_string(),
            copies,
            ..Default::default()
        })
    }

    /// The sidecars come first: they can hold which faces to hide.
    async fn plan_file(
        &self,
        source: &str,
        target: &str,
        name: &str,
    ) -> Result<Vec<FileCopy>, String> {
        let storage = &self.source_storage;
        let from = in_folder(source, name);
        let to = in_folder(target, name);
        let looked = |path: &str, e| format!("Failed to look for {path}: {e}");
        if !storage.exists(&from).await.map_err(|e| looked(&from, e))? {
            return Err(format!("{from} is gone"));
        }
        if storage.exists(&to).await.map_err(|e| looked(&to, e))? {
            return Err(format!("File already exists at destination: {name}"));
        }
        let copy = |from: String, to: String| FileCopy {
            from,
            to,
            ..Default::default()
        };

        let paths = |path: &str| {
            let sidecars = SidecarPaths::for_image(path);
            [
                sidecars.toml,
                sidecars.xmp,
                sidecars.markdown_full,
                sidecars.markdown_replaced,
            ]
        };
        let mut copies = Vec::new();
        for (from, to) in paths(&from).into_iter().zip(paths(&to)) {
            if storage.exists(&from).await.map_err(|e| looked(&from, e))? {
                copies.push(FileCopy {
                    // It can be left from an image that was deleted
                    replace: true,
                    ..copy(from, to)
                });
            }
        }
        copies.push(copy(from, to));
        copies.extend(
            (self.versions_of(source, target, name).await?)
                .into_iter()
                .map(|(from, to)| copy(from, to)),
        );
        Ok(copies)
    }

    /// The versions of an image in the `__versions` folder of `source`, and
    /// their sidecars. Returns the path of each, and the one that it gets in
    /// `target`, or an error if a file is there already.
    async fn versions_of(
        &self,
        source: &str,
        target: &str,
        name: &str,
    ) -> Result<Vec<(String, String)>, String> {
        if tenrankai_video::is_video_path(name) {
            return Ok(Vec::new());
        }
        let source = in_folder(source, "__versions");
        let target = in_folder(target, "__versions");
        let failed = |e| format!("Failed to look for versions of {}: {}", name, e);
        let entries = match self.source_storage.list(&source).await {
            Ok(entries) => entries,
            Err(StorageError::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(failed(e)),
        };

        // The path of an entry starts at the listed folder
        let names: BTreeSet<String> = entries
            .into_iter()
            .filter(|entry| !entry.is_dir)
            .map(|entry| entry.path)
            .collect();
        let base_name = extract_base_name(name);
        let versions: Vec<&String> = names
            .iter()
            .filter(|name| {
                !tenrankai_video::is_video_path(name)
                    && FileEntry::from_path(name, None, 0).is_some_and(|f| f.base_name == base_name)
            })
            .collect();
        // Versions can share a sidecar
        let sidecars: BTreeSet<String> = versions
            .iter()
            .flat_map(|name| sidecar_paths(name))
            .filter(|name| names.contains(name))
            .collect();

        let mut version_files = Vec::new();
        for name in sidecars.iter().chain(versions) {
            let to = in_folder(&target, name);
            if self.source_storage.exists(&to).await.map_err(failed)? {
                return Err(format!("File already exists at destination: {to}"));
            }
            version_files.push((in_folder(&source, name), to));
        }
        Ok(version_files)
    }

    pub(crate) async fn delete_images(&self, paths: &[String]) -> Result<ImagesDone, GalleryError> {
        let turn = self.change_files().await?;
        let mut done = ImagesDone::default();
        let mut groups = Vec::new();
        // They would show as videos of their own
        let clips = self.clips_without(paths).await?;
        for path in paths.iter().collect::<BTreeSet<_>>() {
            let mut files = vec![path.clone()];
            files.extend(clips.get(path).cloned());
            let mut deletes = Vec::new();
            for file in &files {
                match self.source_storage.metadata(file).await {
                    Ok(metadata) => deletes.push(FileDelete {
                        path: file.clone(),
                        size: metadata.size,
                    }),
                    Err(e) => done.errors.push(format!("Failed to delete {path}: {e}")),
                }
            }
            if deletes.len() == files.len() {
                groups.push(FileGroup {
                    name: path.clone(),
                    deletes,
                    gone: files.clone(),
                    delete_unused_sidecars: files,
                    ..Default::default()
                });
            }
        }
        let folder = |path: &String| path.rsplit_once('/').map_or("", |(f, _)| f).to_string();
        let job = FileJob {
            title: format!("Deleting {} images", groups.len()),
            groups,
            previews: paths.iter().map(folder).collect(),
            ..Default::default()
        };
        let outcomes = self.run_file_job(&turn, &job).await?;
        for (group, outcome) in job.groups.iter().zip(outcomes) {
            match outcome {
                Outcome::Done => done.count += 1,
                Outcome::NotDeleted(_) => {
                    done.errors.push(format!("Failed to delete {}", group.name))
                }
                Outcome::Failed(e) => {
                    (done.errors).push(format!("Failed to delete {}: {e}", group.name))
                }
            }
        }
        Ok(done)
    }
}
