//! What an owner decides about images that look alike: keep them all, or keep
//! one and delete the others, moving their details to the one that stays.

use super::{
    Gallery, GalleryError,
    file_jobs::{FileDelete, FileGroup, FileJob, Outcome},
    grouping::canonical_metadata_path,
    path_utils::{SidecarPaths, replace_extension},
};
use crate::metadata_storage::{
    ImageUserMetadata, MetadataStorage, StorageMetadataBackend, normalize_tags,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use tenrankai_storage::DynStorage;
use toml_edit::DocumentMut;
use tracing::{info, warn};

/// At the top of the source directory, not in the cache: a cleared cache
/// must not bring back groups that someone already looked at.
const KEPT_FILE: &str = "_duplicates.toml";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// Images that look alike and all stay
    #[serde(default)]
    kept: Vec<Vec<String>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ChoiceError {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Gallery(#[from] GalleryError),
    #[error("{0}")]
    Failed(String),
}

fn refused(message: impl Into<String>) -> ChoiceError {
    ChoiceError::Refused(message.into())
}

/// Front matter and text of a Markdown sidecar
fn split_markdown(content: &str) -> Result<(DocumentMut, &str), ChoiceError> {
    let Some(rest) = content.trim_start().strip_prefix("+++") else {
        return Ok((DocumentMut::new(), content.trim()));
    };
    let (front, text) = rest
        .split_once("+++")
        .ok_or_else(|| refused("The front matter of a caption has no end"))?;
    let front = front
        .parse()
        .map_err(|e| refused(format!("The front matter of a caption can't be read: {e}")))?;
    Ok((front, text.trim()))
}

/// The heading that holds the title, and the text after it
fn split_title(text: &str) -> (Option<&str>, &str) {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    match first.strip_prefix("# ") {
        Some(title) => (Some(title.trim()), rest.trim()),
        None => (None, text),
    }
}

/// `keep` with what only `other` says. Where both say something, `keep` wins
/// in the front matter, and the text of `other` is added below.
fn merge_markdown(keep: &str, other: &str) -> Result<String, ChoiceError> {
    let (mut front, text) = split_markdown(keep)?;
    let (other_front, other_text) = split_markdown(other)?;
    let (title, body) = split_title(text);
    let (other_title, other_body) = split_title(other_text);
    // Two halves of different places are no place
    let has_place = front.contains_key("latitude") || front.contains_key("longitude");
    for (key, value) in other_front.iter() {
        let skip = match key {
            "latitude" | "longitude" => has_place,
            "title" => title.is_some(),
            _ => false,
        };
        if !skip && !front.contains_key(key) {
            front.insert(key, value.clone());
        }
    }

    let mut parts = Vec::new();
    if let Some(title) = title.or(other_title) {
        parts.push(format!("# {title}"));
    }
    if !body.is_empty() {
        parts.push(body.to_string());
    }
    if title.is_some()
        && let Some(other) = other_title
        && title != Some(other)
        && !body.contains(other)
    {
        parts.push(other.to_string());
    }
    if !other_body.is_empty() && !body.contains(other_body) {
        parts.push(other_body.to_string());
    }
    let text = parts.join("\n\n");

    Ok(if front.is_empty() {
        format!("{text}\n")
    } else {
        let front = front.to_string();
        format!("+++\n{}\n+++\n\n{text}\n", front.trim())
    })
}

/// Add the tags, comments and marks of `other` to `keep`. Returns whether
/// that changed anything.
fn merge_details(keep: &mut ImageUserMetadata, other: ImageUserMetadata) -> bool {
    let tags = normalize_tags(keep.tags.iter().chain(&other.tags).cloned().collect());
    let more_tags = tags.len() > normalize_tags(keep.tags.clone()).len();
    if more_tags {
        keep.tags = tags;
    }

    let known: HashSet<String> = keep.comments.iter().map(|c| c.id.clone()).collect();
    let before = keep.comments.len();
    keep.comments.extend(
        other
            .comments
            .into_iter()
            .filter(|comment| !known.contains(&comment.id))
            .map(|mut comment| {
                // The image it was made on is about to go
                comment.version_path = None;
                comment
            }),
    );
    let more_comments = keep.comments.len() > before;
    keep.comments.sort_by_key(|comment| comment.created_at);

    // For exact copies: a check belongs to the content of a file
    let more_faces = !other.face_checks.is_empty();
    for check in other.face_checks {
        if keep.face_checks.iter().all(|c| c.sha256 != check.sha256) {
            keep.face_checks.push(check);
        }
    }

    let highlight = other.highlighted && !keep.highlighted;
    keep.highlighted |= highlight;
    let pick = keep.pick_status.is_none() && other.pick_status.is_some();
    if pick {
        keep.pick_status = other.pick_status;
    }
    more_tags || more_comments || more_faces || highlight || pick
}

async fn read_markdown(storage: &DynStorage, path: &str) -> Result<Option<String>, ChoiceError> {
    for sidecar in SidecarPaths::for_image(path).markdown_paths() {
        if exists(storage, sidecar).await? {
            return storage
                .read_to_string(sidecar)
                .await
                .map(Some)
                .map_err(|e| ChoiceError::Failed(format!("Failed to read {sidecar}: {e}")));
        }
    }
    Ok(None)
}

async fn exists(storage: &DynStorage, path: &str) -> Result<bool, ChoiceError> {
    storage
        .exists(path)
        .await
        .map_err(|e| ChoiceError::Failed(format!("Failed to look for {path}: {e}")))
}

impl Gallery {
    /// Of these groups, those that nobody has decided to keep. A group shows
    /// up again when another image joins it.
    pub(crate) async fn without_kept(
        &self,
        groups: Vec<Vec<String>>,
    ) -> Result<Vec<Vec<String>>, GalleryError> {
        let kept: Vec<HashSet<String>> = self
            .read_kept()
            .await?
            .kept
            .into_iter()
            .map(HashSet::from_iter)
            .collect();
        Ok(groups
            .into_iter()
            .filter(|group| {
                !kept
                    .iter()
                    .any(|kept| group.iter().all(|path| kept.contains(path)))
            })
            .collect())
    }

    async fn read_kept(&self) -> Result<Kept, GalleryError> {
        if !self.source_storage.exists(KEPT_FILE).await? {
            return Ok(Kept::default());
        }
        let content = self.source_storage.read_to_string(KEPT_FILE).await?;
        toml_edit::de::from_str(&content)
            .map_err(|e| GalleryError::ProcessingError(format!("{KEPT_FILE}: {e}")))
    }

    /// Check that these images are in one group now, as the page may be old.
    async fn check_same_group(&self, paths: &[&String]) -> Result<(), ChoiceError> {
        let groups = self.duplicates().await?;
        if groups
            .iter()
            .any(|group| paths.iter().all(|path| group.contains(path)))
        {
            Ok(())
        } else {
            Err(refused(
                "These images are no longer in one group. Reload the page.",
            ))
        }
    }

    /// Keep all of these images, and don't show them as duplicates again.
    pub(crate) async fn keep_all_duplicates(&self, paths: Vec<String>) -> Result<(), ChoiceError> {
        let _turn = self.change_files().await?;
        if paths.len() < 2 {
            return Err(refused("Name the images of a group"));
        }
        self.check_same_group(&paths.iter().collect::<Vec<_>>())
            .await?;
        let mut kept = self.read_kept().await?;
        // Smaller sets of the same images say nothing more
        kept.kept
            .retain(|known| !known.iter().all(|path| paths.contains(path)));
        kept.kept.push(paths);
        self.write_kept(&kept).await
    }

    /// Keep what was decided about images that have new names now. The caller
    /// holds [`Self::change_files`].
    pub(super) async fn rename_in_kept(
        &self,
        renamed: &[(String, String)],
    ) -> Result<(), ChoiceError> {
        let mut kept = self.read_kept().await?;
        let mut changed = false;
        for path in kept.kept.iter_mut().flatten() {
            if let Some((_, new)) = renamed.iter().find(|(old, _)| old == path) {
                path.clone_from(new);
                changed = true;
            }
        }
        if changed {
            self.write_kept(&kept).await?;
        }
        Ok(())
    }

    async fn write_kept(&self, kept: &Kept) -> Result<(), ChoiceError> {
        let content = toml_edit::ser::to_string_pretty(kept)
            .map_err(|e| ChoiceError::Failed(e.to_string()))?;
        self.source_storage
            .write(KEPT_FILE, content.into_bytes().into())
            .await
            .map_err(|e| ChoiceError::Failed(format!("Failed to write {KEPT_FILE}: {e}")))
    }

    /// Why this image can't be deleted on its own, if so. The RAW file or the
    /// older version would take its place in the gallery.
    pub(crate) async fn belongs_to_other_files(
        &self,
        path: &str,
    ) -> Result<Option<&'static str>, ChoiceError> {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if let Some(folder) = self.folder_cache.get(folder).await
            && let Some(group) = folder.image_groups.iter().find(|g| g.primary_path == path)
        {
            if !group.raw_files.is_empty() {
                return Ok(Some("it has a RAW file"));
            }
            if !group.versions.is_empty() {
                return Ok(Some("it has other versions"));
            }
            if group.live_clip.is_some() {
                return Ok(Some("it has the clip of a Live Photo"));
            }
        }
        if exists(&self.source_storage, &SidecarPaths::for_image(path).xmp).await? {
            return Ok(Some("it has an XMP file"));
        }
        Ok(None)
    }

    /// Whether two paths lead to one file, because one of them is a link
    async fn is_same_file(&self, a: &str, b: &str) -> Result<bool, ChoiceError> {
        if self.source_path.as_os_str().is_empty() {
            return Ok(false);
        }
        let resolve = async |path: &str| {
            tokio::fs::canonicalize(self.source_path.join(path))
                .await
                .map_err(|e| ChoiceError::Failed(format!("Failed to look for {path}: {e}")))
        };
        Ok(resolve(a).await? == resolve(b).await?)
    }

    /// Delete images that look like `keep`, after moving their captions,
    /// tags and comments to it if `move_details` is set. If anything can't be
    /// moved, nothing is deleted.
    pub(crate) async fn delete_duplicates(
        &self,
        keep: &String,
        delete: &[String],
        move_details: bool,
        username: &str,
    ) -> Result<(), ChoiceError> {
        // Two requests at once could each delete what the other one keeps
        let turn = self.change_files().await?;
        if delete.is_empty() || delete.contains(keep) {
            return Err(refused("Name one image to keep and the others to delete"));
        }
        let mut all = vec![keep];
        all.extend(delete);
        self.check_same_group(&all).await?;
        if !exists(&self.source_storage, keep).await? {
            return Err(refused(format!("{keep} is gone, so nothing is deleted")));
        }
        for path in delete {
            if self.is_same_file(keep, path).await? {
                return Err(refused(format!(
                    "{path} can't be deleted here: it is the same file as {keep}, through a link"
                )));
            }
            if let Some(reason) = self.belongs_to_other_files(path).await? {
                return Err(refused(format!("{path} can't be deleted here: {reason}")));
            }
        }

        if move_details {
            self.move_details(keep, delete, username).await?;
        }

        let mut groups = Vec::new();
        for path in delete {
            let metadata = (self.source_storage.metadata(path).await)
                .map_err(|e| ChoiceError::Failed(format!("Failed to delete {path}: {e}")))?;
            groups.push(FileGroup {
                name: path.clone(),
                deletes: vec![FileDelete {
                    path: path.clone(),
                    size: metadata.size,
                }],
                gone: vec![path.clone()],
                delete_sidecars: vec![path.clone()],
                ..Default::default()
            });
        }
        let job = FileJob {
            title: format!("Deleting {} copies of {keep}", groups.len()),
            groups,
            previews: delete
                .iter()
                .map(|path| path.rsplit_once('/').map_or("", |(folder, _)| folder))
                .map(str::to_string)
                .collect(),
            ..Default::default()
        };
        let outcomes = self.run_file_job(&turn, &job).await?;
        if let Err(e) = self.refresh_single_image_metadata(keep).await {
            warn!("Failed to read {} again: {}", keep, e);
        }
        let mut result = Ok(());
        for (path, outcome) in delete.iter().zip(outcomes) {
            let reason = match outcome {
                Outcome::Done => {
                    info!(
                        "Deleted {} from gallery {}, a copy of {}",
                        path, self.config.name, keep
                    );
                    continue;
                }
                Outcome::NotDeleted(_) => "the storage refused it".to_string(),
                Outcome::Failed(e) => e,
            };
            result = Err(ChoiceError::Failed(format!(
                "Failed to delete {path}: {reason}"
            )));
        }
        result
    }

    async fn move_details(
        &self,
        keep: &str,
        from: &[String],
        username: &str,
    ) -> Result<(), ChoiceError> {
        let storage = &self.source_storage;
        let keep_sidecars = SidecarPaths::for_image(keep);

        let before = read_markdown(storage, keep).await?;
        let mut markdown = before.clone();
        for path in from {
            if let Some(other) = read_markdown(storage, path).await? {
                markdown = Some(merge_markdown(
                    markdown.as_deref().unwrap_or_default(),
                    &other,
                )?);
            }
        }
        if markdown != before
            && let Some(markdown) = markdown
        {
            storage
                .write(&keep_sidecars.markdown_full, markdown.into_bytes().into())
                .await
                .map_err(|e| ChoiceError::Failed(format!("Failed to move a caption: {e}")))?;
        }

        // Read the files, as the gallery's own copy can be some minutes old
        let files = StorageMetadataBackend::new(storage.clone());
        let load = async |path: &str| {
            let toml = SidecarPaths::for_image(path).toml;
            let details = files
                .load(path)
                .await
                .map_err(|e| ChoiceError::Failed(format!("Failed to read {toml}: {e}")))?;
            // It is read as empty if it can't be parsed
            if exists(storage, &toml).await?
                && let Err(e) = storage
                    .read_to_string(&toml)
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|text| text.parse::<DocumentMut>().map_err(|e| e.to_string()))
            {
                return Err(refused(format!("{toml} can't be read: {e}")));
            }
            Ok(details.unwrap_or_default())
        };
        let keep_details = canonical_metadata_path(keep);
        let mut details = load(&keep_details).await?;
        let mut changed = false;
        for path in from {
            changed |= merge_details(&mut details, load(&canonical_metadata_path(path)).await?);
        }
        if changed {
            details.update_modified(Some(username.to_string()));
            self.user_metadata_storage
                .save(&keep_details, &details)
                .await
                .map_err(|e| ChoiceError::Failed(format!("Failed to move the details: {e}")))?;
        }
        Ok(())
    }

    /// Delete the sidecars of a deleted image, but not those that it shares
    /// with an image of the same name and another extension.
    pub(super) async fn delete_sidecars(&self, path: &str) {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let sidecars = SidecarPaths::for_image(path);
        let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        let own = [path, &sidecars.toml, &sidecars.markdown_replaced].map(name);
        let shared = match self.source_storage.list(folder).await {
            // The entries are names in the folder
            Ok(entries) => entries.iter().any(|entry| {
                !entry.is_dir
                    && !own.contains(&entry.path)
                    && replace_extension(&entry.path, "toml") == own[1]
            }),
            Err(e) => {
                warn!("Failed to list {}: {}", folder, e);
                true
            }
        };
        if !shared {
            // Also forgets its tags
            if let Err(e) = self.user_metadata_storage.delete(path).await {
                warn!("Failed to delete the details of {}: {}", path, e);
            }
        } else if self
            .source_storage
            .exists(&sidecars.markdown_full)
            .await
            .unwrap_or(false)
            && let Err(e) = self.source_storage.delete(&sidecars.markdown_full).await
        {
            warn!("Failed to delete {}: {}", sidecars.markdown_full, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::duplicates::tests::{gallery, photo, scan, write};
    use super::*;
    use std::path::Path;

    fn paths(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    fn text(source: &Path, path: &str, content: &str) {
        std::fs::write(source.join(path), content).unwrap();
    }

    fn message(result: Result<(), ChoiceError>) -> String {
        match result {
            Err(ChoiceError::Refused(message)) => message,
            other => panic!("Not refused: {other:?}"),
        }
    }

    #[test]
    fn merges_captions() {
        let merge = |keep, other| merge_markdown(keep, other).unwrap();
        assert_eq!(merge("", "# A\n\nText"), "# A\n\nText\n");
        assert_eq!(merge("# A\n\nText", ""), "# A\n\nText\n");
        assert_eq!(merge("# A\n\nText", "# A\n\nText"), "# A\n\nText\n");
        assert_eq!(
            merge("# A\n\nOne", "# B\n\nTwo"),
            "# A\n\nOne\n\nB\n\nTwo\n"
        );
        assert_eq!(merge("One", "# B\n\nTwo"), "# B\n\nOne\n\nTwo\n");
        assert_eq!(
            merge(
                "+++\niso = 100\nlatitude = 1.0\nlongitude = 2.0\n+++\n\nOne",
                "+++\niso = 200\nlatitude = 3.0\nlocation = \"Here\"\n+++\n",
            ),
            "+++\niso = 100\nlatitude = 1.0\nlongitude = 2.0\nlocation = \"Here\"\n+++\n\nOne\n"
        );
        assert!(merge_markdown("One", "+++\nbroken\n+++\nTwo").is_err());
    }

    #[tokio::test]
    async fn keeps_all_until_another_copy_shows_up() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        for path in ["one.jpg", "two.jpg"] {
            write(source.path(), path, &photo(1, 640, 480));
        }
        let first = gallery(source.path(), cache.path()).await;
        assert_eq!(scan(&first).await, [["one.jpg", "two.jpg"]]);
        first
            .keep_all_duplicates(paths(&["two.jpg", "one.jpg"]))
            .await
            .unwrap();
        assert!(first.duplicates().await.unwrap().is_empty());

        // Even without the cache
        let cache = tempfile::tempdir().unwrap();
        let second = gallery(source.path(), cache.path()).await;
        assert!(scan(&second).await.is_empty());

        write(source.path(), "three.jpg", &photo(1, 640, 480));
        assert_eq!(scan(&second).await, [["one.jpg", "three.jpg", "two.jpg"]]);
        message(
            second
                .keep_all_duplicates(paths(&["one.jpg", "x.jpg"]))
                .await,
        );
    }

    #[tokio::test]
    async fn moves_the_details_before_deleting() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        for path in ["a/keep.jpg", "b/copy.jpg", "b/more.jpg"] {
            write(source.path(), path, &photo(1, 640, 480));
        }
        text(source.path(), "a/keep.jpg.md", "# Mine\n");
        text(source.path(), "b/copy.jpg.md", "# Yours\n\nA text\n");
        text(source.path(), "a/keep.toml", "tags = [\"sea\"]\n");
        text(
            source.path(),
            "b/copy.toml",
            "highlighted = true\ntags = [\"Sea\", \"boat\"]\n\n[[comments]]\nid = \"1\"\n\
             author = \"ann\"\ntext = \"Nice\"\ncreated_at = \"2020-01-01T00:00:00Z\"\n\
             version_path = \"b/copy.jpg\"\n",
        );
        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(scan(&gallery).await.len(), 1);

        gallery
            .delete_duplicates(
                &"a/keep.jpg".to_string(),
                &paths(&["b/copy.jpg"]),
                true,
                "ed",
            )
            .await
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(source.path().join("a/keep.jpg.md")).unwrap(),
            "# Mine\n\nYours\n\nA text\n"
        );
        let details = gallery
            .user_metadata_storage
            .load("a/keep.jpg")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(details.tags, ["sea", "boat"]);
        assert!(details.highlighted);
        assert_eq!(details.comments.len(), 1);
        assert_eq!(details.comments[0].version_path, None);
        assert!(source.path().join("a/keep.jpg").exists());
        let mut left: Vec<_> = std::fs::read_dir(source.path().join("b"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["more.jpg"]);
        // The rest of the group is still there to decide about
        assert_eq!(
            gallery.duplicates().await.unwrap(),
            [["a/keep.jpg", "b/more.jpg"]]
        );
    }

    #[tokio::test]
    async fn deletes_nothing_when_in_doubt() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        for path in ["keep.jpg", "raw.jpg", "xmp.jpg", "broken.jpg", "edit.jpg"] {
            write(source.path(), path, &photo(1, 640, 480));
        }
        write(source.path(), "edit_v2.jpg", &photo(1, 640, 480));
        write(source.path(), "other.jpg", &photo(2, 640, 480));
        text(source.path(), "raw.cr2", "raw");
        text(source.path(), "xmp.xmp", "<x/>");
        text(source.path(), "broken.toml", "tags = [");
        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(scan(&gallery).await.len(), 1);

        let keep = "keep.jpg".to_string();
        let delete = async |keep: &String, path: &str| {
            message(
                gallery
                    .delete_duplicates(keep, &paths(&[path]), true, "ed")
                    .await,
            )
        };
        assert!(delete(&keep, "raw.jpg").await.contains("RAW"));
        assert!(delete(&keep, "xmp.jpg").await.contains("XMP"));
        assert!(delete(&keep, "edit_v2.jpg").await.contains("versions"));
        assert!(delete(&keep, "broken.jpg").await.contains("can't be read"));
        assert!(delete(&keep, "other.jpg").await.contains("Reload"));
        assert!(delete(&keep, "keep.jpg").await.contains("Name one"));
        // The one to keep was deleted some other way
        std::fs::remove_file(source.path().join("keep.jpg")).unwrap();
        assert!(delete(&keep, "broken.jpg").await.contains("is gone"));
        for path in [
            "raw.jpg",
            "xmp.jpg",
            "broken.jpg",
            "edit_v2.jpg",
            "other.jpg",
        ] {
            assert!(source.path().join(path).exists(), "{path}");
        }
    }

    #[tokio::test]
    async fn never_deletes_both_of_two() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        for path in ["one.jpg", "two.jpg"] {
            write(source.path(), path, &photo(1, 640, 480));
        }
        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(scan(&gallery).await.len(), 1);
        let (one, two) = ("one.jpg".to_string(), "two.jpg".to_string());
        let (first, second) = tokio::join!(
            gallery.delete_duplicates(&one, std::slice::from_ref(&two), false, "ed"),
            gallery.delete_duplicates(&two, std::slice::from_ref(&one), false, "ed"),
        );
        first.unwrap();
        message(second);
        assert!(source.path().join("one.jpg").exists());
    }

    #[tokio::test]
    async fn leaves_the_sidecar_of_a_namesake() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        write(source.path(), "keep.jpg", &photo(1, 640, 480));
        write(source.path(), "b/one.png", &photo(1, 640, 480));
        write(source.path(), "b/one.jpg", &photo(2, 640, 480));
        text(source.path(), "b/one.toml", "tags = [\"sea\"]\n");
        text(source.path(), "b/one.png.md", "PNG\n");
        let gallery = gallery(source.path(), cache.path()).await;
        scan(&gallery).await;
        gallery.delete_sidecars("b/one.png").await;
        assert!(source.path().join("b/one.toml").exists());
        assert!(!source.path().join("b/one.png.md").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn never_deletes_the_file_behind_a_link() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        write(source.path(), "a/one.jpg", &photo(1, 640, 480));
        write(source.path(), "best/other.jpg", &photo(2, 640, 480));
        std::os::unix::fs::symlink("../a/one.jpg", source.path().join("best/one.jpg")).unwrap();
        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(scan(&gallery).await, [["a/one.jpg", "best/one.jpg"]]);

        let refusal = message(
            gallery
                .delete_duplicates(
                    &"best/one.jpg".to_string(),
                    &paths(&["a/one.jpg"]),
                    true,
                    "ed",
                )
                .await,
        );
        assert!(refusal.contains("same file"), "{refusal}");
        assert!(source.path().join("best/one.jpg").exists());
    }
}
