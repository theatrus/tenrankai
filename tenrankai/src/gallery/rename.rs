//! Giving an image another file name. Its versions, its RAW file and all
//! sidecars go with it.

use super::{
    Gallery, GalleryError,
    core::parent_folder,
    grouping::{
        FileEntry, canonical_metadata_path, extract_base_name, extract_version_number, get_stem,
        listed_folder,
    },
    path_utils::SidecarPaths,
};
use crate::storage::StorageError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use toml_edit::DocumentMut;
use tracing::{info, warn};

#[derive(Debug, thiserror::Error)]
pub(crate) enum RenameError {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Gallery(#[from] GalleryError),
}

impl From<StorageError> for RenameError {
    fn from(e: StorageError) -> Self {
        Self::Gallery(e.into())
    }
}

fn refused(message: impl Into<String>) -> RenameError {
    RenameError::Refused(message.into())
}

/// An image that got another name
#[derive(Debug)]
pub(crate) struct Renamed {
    /// Where the image is now
    pub path: String,
    /// Old and new paths of the image, its versions and its RAW file
    pub files: Vec<(String, String)>,
}

/// The part of a file name that an owner can change. It leaves out the
/// extension and, for an image, the version.
fn changeable_name(filename: &str) -> String {
    if tenrankai_video::is_video_path(filename) {
        get_stem(filename).to_string()
    } else {
        extract_base_name(filename)
    }
}

fn check_new_name(name: &str, is_video: bool) -> Result<(), RenameError> {
    if name.is_empty() {
        return Err(refused("The name is empty"));
    }
    if name.starts_with('.') || name.starts_with("__") {
        return Err(refused("The name can't start with a dot or with \"__\""));
    }
    if name
        .chars()
        .any(|c| c.is_control() || "/\\:*?\"<>|#%".contains(c))
    {
        return Err(refused(
            "The name can't contain any of / \\ : * ? \" < > | # %",
        ));
    }
    if !is_video && extract_version_number(name).is_some() {
        return Err(refused(
            "The name can't end like that of a version, such as \"_v2\"",
        ));
    }
    Ok(())
}

/// Where the details of an image can be. Its versions share them, and the
/// file that they are named after can be gone.
pub(crate) fn sidecar_paths(file: &str) -> impl Iterator<Item = String> {
    [file.to_string(), canonical_metadata_path(file)]
        .into_iter()
        .flat_map(|image| {
            let paths = SidecarPaths::for_image(&image);
            [
                paths.toml,
                paths.xmp,
                paths.markdown_full,
                paths.markdown_replaced,
            ]
        })
}

/// Whether a file only has details of an image or video
pub(crate) fn is_sidecar(file: &str) -> bool {
    file.rsplit_once('.').is_some_and(|(_, extension)| {
        ["toml", "xmp", "md"].contains(&extension.to_lowercase().as_str())
    })
}

fn in_folder(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A TOML sidecar, with the new paths in the comments on versions
fn with_new_version_paths(content: &str, new_paths: &HashMap<&str, &str>) -> Option<String> {
    let mut document: DocumentMut = content.parse().ok()?;
    for comment in document
        .get_mut("comments")?
        .as_array_of_tables_mut()?
        .iter_mut()
    {
        if let Some(path) = comment.get("version_path").and_then(|path| path.as_str())
            && let Some(new_path) = new_paths.get(path)
        {
            comment["version_path"] = toml_edit::value(*new_path);
        }
    }
    Some(document.to_string())
}

impl Gallery {
    /// Delete the captions, tags and other details of a file that was deleted.
    /// They stay while another version of the image is there, or its RAW file.
    pub(crate) async fn delete_unused_sidecars(&self, path: &str) {
        let sidecars: BTreeSet<String> = sidecar_paths(path).collect();
        let folder = listed_folder(parent_folder(path));
        let name = extract_base_name(file_name(path));
        for folder in [in_folder(&folder, "__versions"), folder] {
            let entries = match self.source_storage.list(&folder).await {
                Ok(entries) => entries,
                Err(StorageError::NotFound(_)) => continue,
                Err(e) => {
                    warn!(
                        "Failed to list {}, so details of {} stay: {}",
                        folder, path, e
                    );
                    return;
                }
            };
            // The entries are names in the folder
            let still_used = entries.iter().any(|entry| {
                !entry.is_dir
                    && !tenrankai_video::is_video_path(path)
                    && !tenrankai_video::is_video_path(&entry.path)
                    && !is_sidecar(&entry.path)
                    && extract_base_name(&entry.path) == name
            });
            if still_used {
                return;
            }
        }
        // This also forgets the tags
        for file in [path.to_string(), canonical_metadata_path(path)] {
            if let Err(e) = self.user_metadata_storage.delete(&file).await {
                warn!("Failed to delete the details of {}: {}", file, e);
            }
        }
        for sidecar in sidecars {
            if self.source_storage.exists(&sidecar).await.unwrap_or(false)
                && let Err(e) = self.source_storage.delete(&sidecar).await
            {
                warn!("Failed to delete {}: {}", sidecar, e);
            }
        }
    }

    /// Give the image at `path` the name `new_name`, without an extension:
    /// that stays, and so does the number of a version. It copies all files
    /// before it deletes any.
    pub(crate) async fn rename_image(
        &self,
        path: &str,
        new_name: &str,
    ) -> Result<Renamed, RenameError> {
        // The page with duplicates also moves details and deletes images
        let _one_at_a_time = self.duplicates_lock.lock().await;
        let storage = &self.source_storage;
        let new_name = new_name.trim();
        let filename = file_name(path);
        let is_video = tenrankai_video::is_video_path(filename);
        let shown = self.is_media(filename) || self.shows_raw(path).await;
        if !shown || path.split('/').any(|part| part.is_empty() || part == "..") {
            return Err(refused(format!("{path} isn't an image")));
        }
        check_new_name(new_name, is_video)?;
        let old_name = changeable_name(filename);
        if new_name == old_name {
            return Err(refused("The image already has that name"));
        }

        // The files with that name, in the folder and among its old versions
        let folder = listed_folder(path.rsplit_once('/').map_or("", |(folder, _)| folder));
        let mut entries = BTreeMap::new();
        for folder in [folder.clone(), in_folder(&folder, "__versions")] {
            match storage.list(&folder).await {
                Ok(list) => entries.extend(
                    list.into_iter()
                        .filter(|entry| !entry.is_dir)
                        .map(|entry| (in_folder(&folder, &entry.path), entry.metadata)),
                ),
                Err(StorageError::NotFound(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if !entries.contains_key(path) {
            return Err(refused(format!("{path} is gone. Reload the page.")));
        }
        let belongs = |file: &str| {
            if is_video {
                file == path
            } else {
                !tenrankai_video::is_video_path(file)
                    && FileEntry::from_path(file, None, 0).is_some_and(|f| f.base_name == old_name)
            }
        };
        let mut files: Vec<&String> = entries.keys().filter(|file| belongs(file)).collect();
        // Without a number in its name, the newest file is the current version
        files.sort_by_key(|file| entries[*file].as_ref().and_then(|file| file.last_modified));

        let possible_sidecars: BTreeSet<String> =
            files.iter().flat_map(|file| sidecar_paths(file)).collect();

        let new_path = |old: &str| {
            let start = old.len() - file_name(old).len();
            let rest = &old[start + old_name.len()..];
            format!("{}{new_name}{rest}", &old[..start])
        };
        let renames = |paths: &mut dyn Iterator<Item = &String>| -> Vec<(String, String)> {
            paths.map(|old| (old.clone(), new_path(old))).collect()
        };
        let sidecars = renames(
            &mut possible_sidecars
                .iter()
                .filter(|sidecar| entries.contains_key(*sidecar)),
        );
        let files = renames(&mut files.into_iter());

        // Two images with one name would become versions of each other
        let taken = entries.keys().map(|file| file_name(file)).any(|file| {
            !is_video
                && !tenrankai_video::is_video_path(file)
                && extract_base_name(file) == new_name
        });
        if taken {
            return Err(refused(format!(
                "Another image in this folder is called {new_name}"
            )));
        }
        // A caption can be left from an image that is gone
        let mut new_paths: BTreeSet<String> = files.iter().map(|(_, new)| new.clone()).collect();
        new_paths.extend(possible_sidecars.iter().map(|sidecar| new_path(sidecar)));
        for new in &new_paths {
            // Ask the storage: a file system may take "A.jpg" for "a.jpg"
            if storage.exists(new).await? {
                return Err(refused(format!("{new} already exists")));
            }
        }

        // A hidden image stays hidden at its new place, so say that first
        let mut folder_file = self.read_folder_file(&folder).await?;
        let config = folder_file.config().map_err(RenameError::Refused)?;
        let new_entry = |entry: &String| {
            let same = tenrankai_video::is_video_path(entry) == is_video
                && if is_video {
                    entry == filename
                } else {
                    extract_base_name(entry) == old_name
                };
            same.then(|| new_path(entry))
        };
        let new_hidden: Vec<String> = config.hidden_images.iter().filter_map(new_entry).collect();
        if !new_hidden.is_empty() {
            let mut both = config.hidden_images.clone();
            both.extend(new_hidden);
            folder_file.set_list("hidden_images", &both);
            self.write_folder_file(&folder, &folder_file).await?;
        }

        // The sidecars first: they can hold which faces to hide
        let all: Vec<&(String, String)> = sidecars.iter().chain(&files).collect();
        if let Err(e) = self.copy_renamed(&all, &files).await {
            for (_, new) in &all {
                if let Err(e) = storage.delete(new).await
                    && !matches!(e, StorageError::NotFound(_))
                {
                    warn!("Failed to delete {new} after a failed rename: {e}");
                }
            }
            if folder_file.settings.contains_key("hidden_images") {
                folder_file.set_list("hidden_images", &config.hidden_images);
                self.write_folder_file(&folder, &folder_file).await?;
            }
            return Err(e);
        }

        let renamed_list = |list: &[String]| -> Vec<String> {
            list.iter()
                .map(|entry| new_entry(entry).unwrap_or_else(|| entry.clone()))
                .collect()
        };
        // The gallery has to show what is there now, also if this failed
        let deleted = self.delete_old_names(&files, &sidecars).await;
        // A file that is still there has to stay hidden
        if deleted.is_ok()
            && (config.hidden_images.iter())
                .chain(&config.custom_order)
                .any(|entry| new_entry(entry).is_some())
        {
            folder_file.set_list("hidden_images", &renamed_list(&config.hidden_images));
            folder_file.set_list("custom_order", &renamed_list(&config.custom_order));
            self.write_folder_file(&folder, &folder_file).await?;
        }
        if let Err(e) = self.rename_in_kept(&files).await {
            warn!("Failed to rename {path} among the duplicates to keep: {e}");
        }

        for (old, new) in &files {
            self.refresh_single_image_metadata(old).await?;
            self.refresh_single_image_metadata(new).await?;
        }
        self.refresh_folder_cache().await?;
        self.remove_folder_preview(&folder).await;

        deleted?;
        let path_now = new_path(path);
        info!(
            "Renamed {} to {} in gallery {}",
            path, path_now, self.config.name
        );
        Ok(Renamed {
            path: path_now,
            files,
        })
    }

    async fn copy_renamed(
        &self,
        all: &[&(String, String)],
        files: &[(String, String)],
    ) -> Result<(), RenameError> {
        let storage = &self.source_storage;
        let new_paths: HashMap<&str, &str> = files
            .iter()
            .map(|(old, new)| (old.as_str(), new.as_str()))
            .collect();
        for (_, new) in files {
            // What is known about an earlier image with this name
            let details = canonical_metadata_path(new);
            if let Err(e) = self.user_metadata_storage.delete(&details).await {
                warn!("Failed to forget the details of {new}: {e}");
            }
            self.remove_image_cache(new).await;
        }
        for (old, new) in all {
            if old.ends_with(".toml")
                && let Ok(content) = storage.read_to_string(old).await
                && let Some(content) = with_new_version_paths(&content, &new_paths)
            {
                storage.write(new, content.into_bytes().into()).await?;
            } else {
                storage.copy(old, new).await?;
            }
        }
        Ok(())
    }

    async fn delete_old_names(
        &self,
        files: &[(String, String)],
        sidecars: &[(String, String)],
    ) -> Result<(), StorageError> {
        let mut result = Ok(());
        for (old, _) in files {
            // Before its metadata goes, which says how many tiles there are
            self.remove_image_cache(old).await;
        }
        for (old, _) in files.iter().chain(sidecars) {
            if let Err(e) = self.source_storage.delete(old).await {
                warn!("Failed to delete {old} after copying it: {e}");
                result = Err(e);
            }
        }
        // This also forgets the tags
        for (old, _) in files {
            let details = canonical_metadata_path(old);
            if let Err(e) = self.user_metadata_storage.delete(&details).await {
                warn!("Failed to forget the details of {old}: {e}");
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::super::duplicates::tests::{gallery, photo, scan, write};
    use super::*;
    use std::path::Path;

    fn text(source: &Path, path: &str, content: &str) {
        std::fs::write(source.join(path), content).unwrap();
    }

    fn read(source: &Path, path: &str) -> String {
        std::fs::read_to_string(source.join(path)).unwrap()
    }

    fn files(folder: &Path) -> Vec<String> {
        let mut files: Vec<String> = walkdir::WalkDir::new(folder)
            .into_iter()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                entry
                    .path()
                    .strip_prefix(folder)
                    .unwrap()
                    .display()
                    .to_string()
                    .replace('\\', "/")
            })
            .collect();
        files.sort();
        files
    }

    #[tokio::test]
    async fn everything_of_an_image_gets_the_new_name() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let folder = source.path().join("trip");
        for path in [
            "IMG_1.jpg",
            "IMG_1_v2.jpg",
            "__versions/IMG_1_v1.jpg",
            "IMG_10.jpg",
        ] {
            write(&folder, path, &photo(1, 640, 480));
        }
        for (path, content) in [
            ("IMG_1.cr2", "raw"),
            ("IMG_1.xmp", "<x/>"),
            ("IMG_1.jpg.md", "# Pier\n"),
            ("IMG_1_v2.md", "# Second\n"),
            ("IMG_1.mov", "video"),
            ("IMG_1.mov.toml", "tags = [\"video\"]\n"),
            (
                "IMG_1.toml",
                "tags = [\"sea\"]\n\n[[comments]]\nid = \"1\"\nauthor = \"ann\"\ntext = \"Nice\"\n\
                 created_at = \"2020-01-01T00:00:00Z\"\nversion_path = \"trip/IMG_1_v2.jpg\"\n",
            ),
            (
                "_folder.md",
                "+++\nhidden_images = [\"IMG_1.jpg\"]\nsort_order = \"custom\"\n\
                 custom_order = [\"IMG_10.jpg\", \"IMG_1_v2.jpg\", \"IMG_1.mov\"]\n+++\n# Trip",
            ),
        ] {
            text(&folder, path, content);
        }
        let gallery = gallery(source.path(), cache.path()).await;

        let renamed = gallery
            .rename_image("trip/IMG_1_v2.jpg", " Pier at night ")
            .await
            .unwrap();
        assert_eq!(renamed.path, "trip/Pier at night_v2.jpg");
        assert_eq!(renamed.files.len(), 4);
        assert_eq!(
            files(&folder),
            [
                "IMG_1.mov",
                "IMG_1.mov.toml",
                "IMG_10.jpg",
                "Pier at night.cr2",
                "Pier at night.jpg",
                "Pier at night.jpg.md",
                "Pier at night.toml",
                "Pier at night.xmp",
                "Pier at night_v2.jpg",
                "Pier at night_v2.md",
                "__versions/Pier at night_v1.jpg",
                "_folder.md",
            ]
        );
        let details = gallery
            .user_metadata_storage
            .load("trip/Pier at night.jpg")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(details.tags, ["sea"]);
        assert_eq!(details.description.as_deref(), Some("# Pier"));
        assert_eq!(
            details.comments[0].version_path.as_deref(),
            Some("trip/Pier at night_v2.jpg")
        );
        let config = gallery
            .read_folder_file("trip")
            .await
            .unwrap()
            .config()
            .unwrap();
        assert_eq!(config.hidden_images, ["Pier at night.jpg"]);
        assert_eq!(
            config.custom_order,
            ["IMG_10.jpg", "Pier at night_v2.jpg", "IMG_1.mov"]
        );
        assert!(gallery.is_hidden_image("trip/Pier at night_v2.jpg").await);

        gallery
            .rename_image("trip/IMG_1.mov", "Waves")
            .await
            .unwrap();
        assert_eq!(read(&folder, "Waves.mov.toml"), "tags = [\"video\"]\n");
        assert!(!folder.join("IMG_1.mov").exists());
        assert!(read(&folder, "_folder.md").contains("\"Waves.mov\""));
    }

    #[tokio::test]
    async fn never_replaces_or_joins_another_image() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        for path in ["one.jpg", "two.png", "three_v2.jpg"] {
            write(source.path(), path, &photo(1, 640, 480));
        }
        text(source.path(), "gone.jpg.md", "# From a deleted image\n");
        text(source.path(), "left.toml", "tags = [\"left\"]\n");
        text(source.path(), "one.toml", "tags = [\"one\"]\n");
        let gallery = gallery(source.path(), cache.path()).await;
        let before = files(source.path());

        for (name, reason) in [
            ("two", "Another image"),
            ("three", "Another image"),
            ("left", "Another image"),
            ("gone", "gone.jpg.md already exists"),
            ("one", "already has"),
            ("  ", "empty"),
            ("a/b", "can't contain"),
            ("..", "can't start"),
            ("__versions", "can't start"),
            ("four_v3", "version"),
        ] {
            match gallery.rename_image("one.jpg", name).await {
                Err(RenameError::Refused(message)) => {
                    assert!(message.contains(reason), "{name}: {message}")
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        for path in ["no.jpg", "one.toml", "../one.jpg"] {
            assert!(gallery.rename_image(path, "new").await.is_err(), "{path}");
        }
        assert_eq!(files(source.path()), before);
        assert_eq!(
            read(source.path(), "gone.jpg.md"),
            "# From a deleted image\n"
        );
        assert_eq!(read(source.path(), "one.toml"), "tags = [\"one\"]\n");
    }

    #[tokio::test]
    async fn stays_a_duplicate_to_keep() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        for path in ["a/one.jpg", "b/two.jpg"] {
            write(source.path(), path, &photo(1, 640, 480));
        }
        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(scan(&gallery).await.len(), 1);
        gallery
            .keep_all_duplicates(vec!["a/one.jpg".into(), "b/two.jpg".into()])
            .await
            .unwrap();
        gallery.rename_image("a/one.jpg", "new").await.unwrap();
        assert!(scan(&gallery).await.is_empty());
    }
}
