//! Finds the clips of Live Photos, to keep each with its photo.

use super::core::parent_folder;
use super::types::ImageGroup;
use super::{Gallery, grouping};
use crate::storage::StorageError;
use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

/// QuickTime metadata that iPhones write only in the clip of a Live Photo
const MARK: &[u8] = b"com.apple.quicktime.content.identifier";

/// A clip takes about 3 seconds, so there's no need to read longer videos
const MAX_CLIP_BYTES: u64 = 64 * 1024 * 1024;
const MAX_INDEX_BYTES: u64 = 1024 * 1024;
const MAX_BOXES: usize = 64;

impl Gallery {
    pub(crate) fn is_live_photo_clip(&self, path: &str) -> bool {
        self.live_photo_clips
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(path)
    }

    pub(crate) fn set_live_photo_clip(&self, path: &str, is_clip: bool) {
        if !tenrankai_video::is_video_path(path) {
            return;
        }
        let mut clips = self
            .live_photo_clips
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if is_clip {
            clips.insert(path.to_string());
        } else {
            clips.remove(path);
        }
    }

    /// Call this whenever the metadata of all images was loaded.
    pub(crate) async fn collect_live_photo_clips(&self) {
        let found = self
            .image_cache
            .read_all()
            .await
            .iter()
            .filter(|(_, metadata)| metadata.live_photo_clip == Some(true))
            .map(|(path, _)| path.clone())
            .collect();
        *self
            .live_photo_clips
            .write()
            .unwrap_or_else(|e| e.into_inner()) = found;
    }

    /// The videos among these files that belong to a Live Photo among them
    pub(crate) fn live_clips<'a>(
        &self,
        files: impl Iterator<Item = &'a str> + Clone,
    ) -> HashSet<String> {
        if self.config.video.is_none() {
            return HashSet::new();
        }
        let clips = {
            let known = self
                .live_photo_clips
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if known.is_empty() {
                return HashSet::new();
            }
            files.clone().filter(|path| known.contains(*path)).collect()
        };
        grouping::clips_with_photo(clips, files)
    }

    async fn in_group<T>(&self, photo: &str, read: impl FnOnce(&ImageGroup) -> T) -> Option<T> {
        let folder = grouping::listed_folder(parent_folder(photo));
        let folders = self.folder_cache.read_all().await;
        let group = (folders.get(&folder)?.image_groups.iter())
            .find(|group| group.all_image_paths.iter().any(|path| path == photo))?;
        Some(read(group))
    }

    /// The clip that belongs to a photo, if the photo is a Live Photo
    pub(crate) async fn live_clip_of(&self, photo: &str) -> Option<String> {
        self.in_group(photo, |group| group.live_clip.clone())
            .await?
    }

    /// The same, but only if the file is still there
    pub(crate) async fn live_clip_file(&self, photo: &str) -> Result<Option<String>, StorageError> {
        let Some(clip) = self.live_clip_of(photo).await else {
            return Ok(None);
        };
        Ok(self.source_storage.exists(&clip).await?.then_some(clip))
    }

    /// The clips that are left without a photo when these are deleted
    pub(crate) async fn clips_without(
        &self,
        photos: &[String],
    ) -> Result<HashMap<String, String>, StorageError> {
        let mut clips = HashMap::new();
        let mut found = HashSet::new();
        for photo in photos {
            let all_versions = self
                .in_group(photo, |group| {
                    (group.all_image_paths.iter()).all(|path| photos.contains(path))
                })
                .await;
            if all_versions == Some(true)
                && let Some(clip) = self.live_clip_file(photo).await?
                && found.insert(clip.clone())
            {
                clips.insert(photo.clone(), clip);
            }
        }
        Ok(clips)
    }

    /// Whether a video is the clip of a Live Photo. None if it can't be read
    /// now.
    pub(crate) async fn live_photo_clip(
        &self,
        path: &str,
        modified: Option<SystemTime>,
    ) -> Option<bool> {
        if let Some(known) = self.image_cache.get(path).await
            && known.live_photo_clip.is_some()
            && known.modification_date == modified
        {
            return known.live_photo_clip;
        }
        match self.has_live_photo_mark(path).await {
            Ok(is_clip) => Some(is_clip),
            Err(e) => {
                tracing::warn!("Failed to read {}: {}", path, e);
                None
            }
        }
    }

    async fn has_live_photo_mark(&self, path: &str) -> Result<bool, StorageError> {
        let storage = &self.source_storage;
        let size = storage.metadata(path).await?.size;
        if size > MAX_CLIP_BYTES {
            return Ok(false);
        }
        // The file is a list of boxes: a size, a type and the content
        let mut start = 0;
        for _ in 0..MAX_BOXES {
            if start + 8 > size {
                break;
            }
            let header = storage
                .read_range(path, start, 16.min(size - start))
                .await?;
            let number = |bytes: Option<&[u8]>| {
                bytes.map(|b| b.iter().fold(0u64, |n, byte| n << 8 | u64::from(*byte)))
            };
            let length = match number(header.get(..4)) {
                Some(0) => size - start,
                Some(1) => number(header.get(8..16)).unwrap_or(0),
                Some(length) => length,
                None => break,
            };
            if length < 8 {
                break;
            }
            if header.get(4..8) == Some(b"moov") {
                let length = length.min(size - start).min(MAX_INDEX_BYTES);
                let index = storage.read_range(path, start, length).await?;
                return Ok(index.windows(MARK.len()).any(|part| part == MARK));
            }
            start = start.saturating_add(length);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::super::duplicates::tests::{gallery, photo, scan, write};
    use super::*;
    use std::path::Path;
    use std::sync::Arc;

    fn part(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let length = (content.len() as u32 + 8).to_be_bytes();
        [&length, &kind[..], content].concat()
    }

    fn video(source: &Path, path: &str, is_clip: bool) {
        let index = if is_clip { MARK } else { b"other metadata" };
        let mut media = 1u32.to_be_bytes().to_vec();
        media.extend(b"mdat");
        media.extend((16 + 500u64).to_be_bytes());
        media.extend([7; 500]);
        let file = [part(b"ftyp", b"qt  "), media, part(b"moov", index)].concat();
        std::fs::write(source.join(path), file).unwrap();
    }

    async fn listed(gallery: &Arc<Gallery>, folder: &str) -> Vec<String> {
        let cached = gallery.get_cached_folder_data(folder).await.unwrap();
        let mut shown: Vec<_> = (cached.image_groups.iter())
            .map(|group| group.primary_path.clone())
            .collect();
        shown.sort();
        let clips = (cached.image_groups.iter()).filter_map(|group| group.live_clip.as_ref());
        for clip in clips {
            assert!(!cached.images.contains(clip));
        }
        shown
    }

    fn files(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "_folder.md")
            .collect();
        names.sort();
        names
    }

    async fn trip(source: &Path, cache: &Path) -> Arc<Gallery> {
        write(source, "trip/IMG_1.jpg", &photo(1, 64, 48));
        video(source, "trip/IMG_1.MOV", true);
        std::fs::create_dir_all(source.join("other")).unwrap();
        let gallery = gallery(source, cache).await;
        scan(&gallery).await;
        gallery
    }

    #[tokio::test]
    async fn hides_only_clips_that_have_their_photo() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let source = source.path();
        let names = ["IMG_2", "IMG_3"];
        for (seed, name) in names.iter().enumerate() {
            write(
                source,
                &format!("trip/{name}.jpg"),
                &photo(seed as u32 + 2, 64, 48),
            );
        }
        video(source, "trip/IMG_2.mov", false);
        video(source, "trip/IMG_4.mov", true);
        std::fs::create_dir_all(source.join("clips")).unwrap();
        video(source, "clips/IMG_3.mov", true);
        let first = trip(source, cache.path()).await;
        first.save_metadata_cache().await.unwrap();
        let restarted = gallery(source, cache.path()).await;

        for gallery in [first, restarted] {
            let shown = [
                "trip/IMG_1.jpg",
                "trip/IMG_2.jpg",
                "trip/IMG_2.mov",
                "trip/IMG_3.jpg",
                "trip/IMG_4.mov",
            ];
            assert_eq!(listed(&gallery, "trip").await, shown);
            assert_eq!(listed(&gallery, "clips").await, ["clips/IMG_3.mov"]);
            gallery.refresh_single_folder_cache("trip").await.unwrap();
            assert_eq!(listed(&gallery, "trip").await, shown);

            let image = gallery.get_image_info("trip/IMG_1.jpg").await.unwrap();
            assert!(image.live_clip.is_some());
            let image = gallery.get_image_info("trip/IMG_2.jpg").await.unwrap();
            assert!(image.live_clip.is_none());
        }
    }

    #[tokio::test]
    async fn a_hidden_photo_hides_its_clip() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(source.path().join("trip")).unwrap();
        std::fs::write(
            source.path().join("trip/_folder.md"),
            "+++\nhidden_images = [\"IMG_1.jpg\"]\n+++\n",
        )
        .unwrap();
        video(source.path(), "trip/IMG_5.mov", true);
        let gallery = trip(source.path(), cache.path()).await;

        assert!(gallery.is_hidden_image("trip/IMG_1.MOV").await);
        assert!(!gallery.is_hidden_image("trip/IMG_5.mov").await);
    }

    #[tokio::test]
    async fn a_clip_goes_where_its_photo_goes() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let folder = |name: &str| source.path().join(name);
        let gallery = trip(source.path(), cache.path()).await;

        let names = ["IMG_1.jpg".to_string()];
        let done = gallery
            .transfer_images("trip", "other", &names, false)
            .await
            .unwrap();
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(files(&folder("trip")), ["IMG_1.MOV", "IMG_1.jpg"]);
        assert_eq!(files(&folder("other")), ["IMG_1.MOV", "IMG_1.jpg"]);
        assert_eq!(listed(&gallery, "other").await, ["other/IMG_1.jpg"]);

        gallery
            .rename_image("other/IMG_1.jpg", "Waves")
            .await
            .unwrap();
        assert_eq!(files(&folder("other")), ["Waves.MOV", "Waves.jpg"]);
        assert_eq!(listed(&gallery, "other").await, ["other/Waves.jpg"]);

        let names = ["Waves.jpg".to_string()];
        let done = gallery
            .transfer_images("other", "trip", &names, true)
            .await
            .unwrap();
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert!(files(&folder("other")).is_empty());
        assert_eq!(
            listed(&gallery, "trip").await,
            ["trip/IMG_1.jpg", "trip/Waves.jpg"]
        );

        let paths = ["trip/Waves.jpg".to_string()];
        let done = gallery.delete_images(&paths).await.unwrap();
        assert_eq!((done.count, done.errors.len()), (1, 0));
        assert_eq!(files(&folder("trip")), ["IMG_1.MOV", "IMG_1.jpg"]);
    }

    #[tokio::test]
    async fn a_clip_stays_with_the_other_versions() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        write(source.path(), "trip/IMG_1_v2.jpg", &photo(7, 64, 48));
        let gallery = trip(source.path(), cache.path()).await;
        assert_eq!(listed(&gallery, "trip").await.len(), 1);

        let paths = ["trip/IMG_1_v2.jpg", "trip/IMG_1.jpg"].map(String::from);
        let done = gallery.delete_images(&paths[..1]).await.unwrap();
        assert_eq!((done.count, done.errors.len()), (1, 0));
        assert_eq!(
            files(&source.path().join("trip")),
            ["IMG_1.MOV", "IMG_1.jpg"]
        );

        std::fs::remove_file(source.path().join("trip/IMG_1.MOV")).unwrap();
        let done = gallery.delete_images(&paths[1..]).await.unwrap();
        assert_eq!((done.count, done.errors.len()), (1, 0));
    }
}
