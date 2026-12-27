//! Finds images that are in the gallery more than once: exact copies, and the
//! same photo in another size or with other edits.
//!
//! Each image gets a small fingerprint, made from its thumbnail. Images whose
//! fingerprints hardly differ look alike, and make a group. Nothing here
//! changes or deletes an image.

use super::{Gallery, GalleryError};
use crate::gallery::image_processing::OutputFormat;
use image::{GrayImage, imageops};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    time::SystemTime,
};
use tracing::{debug, error, info, warn};

/// Bits of a [`Look`] that may differ between two copies of a photo. Another
/// size, JPEG quality or brightness changes up to about 30, most of them in
/// plain areas such as the sky; between different photos it is rarely below 40.
pub(crate) const MAX_DIFFERENT_BITS: u32 = 32;

/// An image with less difference between its darkest and brightest spot has no
/// look of its own: all black frames look alike.
const MIN_CONTRAST: u8 = 10;

/// Save the fingerprints after this many new ones, so that a restart doesn't
/// lose much work.
const SAVE_EVERY: usize = 200;

/// For each spot of a 17x16 gray copy but the last in a row: is it brighter
/// than the one to its right?
type Look = [u64; 4];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Fingerprint {
    /// Of the image file, to notice when it is replaced
    modified: Option<SystemTime>,
    /// None if the image can't be read or is a single color
    look: Option<Look>,
}

#[derive(Debug)]
struct Candidate {
    path: String,
    look: Look,
    capture_date: Option<SystemTime>,
    pixels: u64,
}

fn look(image: &GrayImage) -> Option<Look> {
    let small = imageops::resize(image, 17, 16, imageops::FilterType::Lanczos3);
    let darkest = small.pixels().map(|p| p.0[0]).min()?;
    let brightest = small.pixels().map(|p| p.0[0]).max()?;
    if brightest - darkest < MIN_CONTRAST {
        return None;
    }
    let mut look = Look::default();
    for y in 0..16 {
        for x in 0..16 {
            if small.get_pixel(x, y).0[0] > small.get_pixel(x + 1, y).0[0] {
                look[y as usize / 4] |= 1 << ((y % 4) * 16 + x);
            }
        }
    }
    Some(look)
}

fn different_bits(a: &Look, b: &Look) -> u32 {
    a.iter().zip(b).map(|(a, b)| (a ^ b).count_ones()).sum()
}

fn same_photo(a: &Candidate, b: &Candidate) -> bool {
    different_bits(&a.look, &b.look) <= MAX_DIFFERENT_BITS
        // Taken at different times, they are two photos, such as a burst
        && !matches!((a.capture_date, b.capture_date), (Some(a), Some(b)) if a != b)
}

/// Groups of two or more images that look alike, the largest image first.
fn group(candidates: Vec<Candidate>) -> Vec<Vec<String>> {
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }

    let mut parent: Vec<usize> = (0..candidates.len()).collect();
    for (i, a) in candidates.iter().enumerate() {
        for (j, b) in candidates.iter().enumerate().skip(i + 1) {
            if same_photo(a, b) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a] = b;
            }
        }
    }

    let mut groups: BTreeMap<usize, Vec<Candidate>> = BTreeMap::new();
    for (i, candidate) in candidates.into_iter().enumerate() {
        groups
            .entry(find(&mut parent, i))
            .or_default()
            .push(candidate);
    }
    let mut groups: Vec<Vec<String>> = groups
        .into_values()
        .filter(|group| group.len() > 1)
        .map(|mut group| {
            group.sort_by(|a, b| b.pixels.cmp(&a.pixels).then_with(|| a.path.cmp(&b.path)));
            group.into_iter().map(|image| image.path).collect()
        })
        .collect();
    groups.sort();
    groups
}

impl Gallery {
    /// Make the missing fingerprints and log how many images look alike. Does
    /// nothing if it is still running.
    pub(crate) async fn look_for_duplicates(&self) {
        let Ok(_running) = self.fingerprints_running.try_lock() else {
            return;
        };
        self.update_fingerprints().await;
        if self.shutdown_token.is_cancelled() {
            return;
        }
        match self.duplicates().await {
            Ok(groups) => info!(
                "Gallery '{}' has {} groups of images that look alike",
                self.config.name,
                groups.len()
            ),
            Err(e) => error!("Failed to look for duplicates: {}", e),
        }
    }

    /// Images that look alike, in groups with the largest image first, but not
    /// the groups that an owner decided to keep. Covers
    /// all folders, private ones too: only for people who may see everything.
    pub(crate) async fn duplicates(&self) -> Result<Vec<Vec<String>>, GalleryError> {
        let shown = self.images_to_compare().await;
        let candidates = {
            let images = self.image_cache.read_all().await;
            self.fingerprints
                .read_all()
                .await
                .iter()
                .filter(|(path, _)| shown.contains(*path))
                .filter_map(|(path, fingerprint)| {
                    let image = images.get(path)?;
                    Some(Candidate {
                        path: path.clone(),
                        look: fingerprint.look?,
                        capture_date: image.capture_date,
                        pixels: u64::from(image.dimensions.0) * u64::from(image.dimensions.1),
                    })
                })
                .collect()
        };
        // Compares each image with each other one
        let groups = tokio::task::spawn_blocking(move || group(candidates))
            .await
            .map_err(|e| GalleryError::ProcessingError(e.to_string()))?;
        self.without_kept(groups).await
    }

    /// For each of these images, the bits that differ from each of them. In a
    /// group these can be more than the limit, as two images can be there
    /// because both look like a third one.
    pub(crate) async fn different_bits(&self, paths: &[String]) -> Vec<Vec<u32>> {
        let fingerprints = self.fingerprints.read_all().await;
        let looks: Vec<Look> = paths
            .iter()
            .map(|path| fingerprints.get(path).and_then(|f| f.look))
            .map(Option::unwrap_or_default)
            .collect();
        looks
            .iter()
            .map(|a| looks.iter().map(|b| different_bits(a, b)).collect())
            .collect()
    }

    /// All images but videos, and only the newest of the versions of an image
    /// or of a RAW file and its JPEG, which look alike on purpose.
    async fn images_to_compare(&self) -> HashSet<String> {
        self.folder_cache
            .read_all()
            .await
            .values()
            .flat_map(|folder| {
                if folder.image_groups.is_empty() {
                    folder.images.clone()
                } else {
                    folder
                        .image_groups
                        .iter()
                        .map(|group| group.primary_path.clone())
                        .collect()
                }
            })
            .filter(|path| !tenrankai_video::is_video_path(path))
            .collect()
    }

    async fn update_fingerprints(&self) {
        let wanted = self.images_to_compare().await;
        let gone: Vec<String> = self
            .fingerprints
            .read_all()
            .await
            .keys()
            .filter(|path| !wanted.contains(*path))
            .cloned()
            .collect();
        for path in gone {
            self.fingerprints.remove(&path).await;
        }

        let mut made = 0;
        for path in wanted {
            if self.shutdown_token.is_cancelled() {
                break;
            }
            let Some(image) = self.image_cache.get(&path).await else {
                continue; // Not read yet; the next rescan does that
            };
            if self
                .fingerprints
                .get(&path)
                .await
                .is_some_and(|known| known.modified == image.modification_date)
            {
                continue;
            }
            let look = match self.look_of(&path).await {
                Ok(look) => look,
                Err(e) => {
                    warn!("Failed to make a fingerprint of {}: {}", path, e);
                    // The image may be fine if its storage is away, or if the
                    // server is stopping: try again after the next rescan
                    if self.shutdown_token.is_cancelled()
                        || matches!(
                            e,
                            GalleryError::StorageError(_)
                                | GalleryError::IoError(_)
                                | GalleryError::FacesNotChecked
                        )
                    {
                        continue;
                    }
                    // Broken: not again until the file changes
                    None
                }
            };
            let fingerprint = Fingerprint {
                modified: image.modification_date,
                look,
            };
            self.fingerprints.insert(path, fingerprint).await;
            made += 1;
            if made % SAVE_EVERY == 0 {
                self.save_fingerprints().await;
            }
        }
        if made > 0 {
            debug!("Made {} fingerprints", made);
        }
        self.save_fingerprints().await;
    }

    async fn save_fingerprints(&self) {
        if let Err(e) = self.fingerprints.save_if_dirty(&self.cache_storage).await {
            error!("Failed to save fingerprints: {}", e);
        }
    }

    async fn look_of(&self, path: &str) -> Result<Option<Look>, GalleryError> {
        self.get_resized_image(path, "thumbnail", OutputFormat::Jpeg)
            .await?;
        let watermark = self.should_apply_watermark(path, "thumbnail");
        let thumbnail = self.generate_cache_filename(path, "thumbnail", "jpg", watermark);
        let data = self.cache_storage.read(&thumbnail).await?;
        tokio::task::spawn_blocking(move || {
            image::load_from_memory(&data)
                .map(|image| look(&image.to_luma8()))
                .map_err(|e| GalleryError::ProcessingError(e.to_string()))
        })
        .await
        .map_err(|e| GalleryError::ProcessingError(e.to_string()))?
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::storage::FilesystemStorage;
    use image::{Rgb, RgbImage};
    use std::{path::Path, sync::Arc, time::Duration};

    /// Some soft shapes, different for each seed
    pub(in crate::gallery) fn photo(seed: u32, width: u32, height: u32) -> RgbImage {
        let phase = seed as f32 * 1.7;
        RgbImage::from_fn(width, height, |x, y| {
            let (x, y) = (x as f32 / width as f32, y as f32 / height as f32);
            let wave = |a: f32, b: f32| ((x * a + y * b + phase).sin() * 60.0 + 128.0) as u8;
            Rgb([
                wave(9.0 + phase, 4.0),
                wave(5.0, 11.0 + phase),
                wave(3.0, 7.0),
            ])
        })
    }

    pub(in crate::gallery) fn write(source: &Path, path: &str, photo: &RgbImage) {
        let path = source.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        photo.save(path).unwrap();
    }

    pub(in crate::gallery) async fn gallery(source: &Path, cache: &Path) -> Arc<Gallery> {
        let gallery = Arc::new(Gallery::new(
            crate::GallerySystemConfig {
                source_directory: source.display().to_string(),
                cache_directory: cache.display().to_string(),
                find_duplicates: true,
                video: Some(Default::default()),
                ..Default::default()
            },
            Arc::new(FilesystemStorage::new(source)),
            Arc::new(FilesystemStorage::new(cache)),
        ));
        gallery.initialize_and_check_version().await.unwrap();
        gallery
    }

    pub(in crate::gallery) async fn scan(gallery: &Arc<Gallery>) -> Vec<Vec<String>> {
        gallery.clone().refresh_all_metadata().await.unwrap();
        gallery.look_for_duplicates().await;
        gallery.duplicates().await.unwrap()
    }

    #[tokio::test]
    async fn finds_copies_in_other_folders_sizes_and_formats() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let one = photo(1, 640, 480);
        write(source.path(), "a/one.jpg", &one);
        write(source.path(), "b/copy.jpg", &one);
        write(
            source.path(),
            "b/deep/small.png",
            &imageops::resize(&one, 320, 240, imageops::FilterType::Triangle),
        );
        write(source.path(), "a/two.jpg", &photo(2, 640, 480));
        write(source.path(), "a/three.jpg", &photo(3, 480, 640));
        // The versions of an image are meant to look alike
        write(source.path(), "c/edit.jpg", &photo(4, 640, 480));
        write(source.path(), "c/edit_v2.jpg", &photo(4, 640, 480));
        // Two black frames aren't the same photo
        write(source.path(), "d/black.jpg", &RgbImage::new(640, 480));
        write(source.path(), "d/dark.jpg", &RgbImage::new(640, 480));
        std::fs::write(source.path().join("d/broken.jpg"), b"no image").unwrap();
        std::fs::write(source.path().join("d/clip.mp4"), b"video").unwrap();

        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(
            scan(&gallery).await,
            [["a/one.jpg", "b/copy.jpg", "b/deep/small.png"]]
        );
    }

    #[tokio::test]
    async fn keeps_fingerprints_and_notices_changes() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        write(source.path(), "one.jpg", &photo(1, 640, 480));
        write(source.path(), "two.jpg", &photo(1, 640, 480));
        assert_eq!(
            scan(&gallery(source.path(), cache.path()).await).await,
            [["one.jpg", "two.jpg"]]
        );

        // After a restart, without the thumbnails
        let gallery = gallery(source.path(), cache.path()).await;
        assert_eq!(gallery.fingerprints.len().await, 2);

        write(source.path(), "two.jpg", &photo(2, 640, 480));
        std::fs::File::options()
            .write(true)
            .open(source.path().join("two.jpg"))
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        assert!(scan(&gallery).await.is_empty());

        std::fs::remove_file(source.path().join("two.jpg")).unwrap();
        assert!(scan(&gallery).await.is_empty());
        assert_eq!(gallery.fingerprints.len().await, 1);
    }

    #[test]
    fn photos_taken_at_different_times_are_not_copies() {
        let look = look(&image::DynamicImage::from(photo(1, 64, 48)).to_luma8()).unwrap();
        let candidate = |path: &str, second: Option<u64>| Candidate {
            path: path.into(),
            look,
            capture_date: second.map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)),
            pixels: 1,
        };
        assert!(group(vec![candidate("a", Some(1)), candidate("b", Some(2))]).is_empty());
        assert_eq!(
            group(vec![candidate("b", Some(1)), candidate("a", None)]),
            [["a", "b"]]
        );
    }

    #[tokio::test]
    async fn tries_again_after_the_storage_was_away() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        write(source.path(), "one.jpg", &photo(1, 640, 480));
        write(source.path(), "two.jpg", &photo(1, 640, 480));
        std::fs::write(source.path().join("broken.jpg"), b"no image").unwrap();
        let gallery = gallery(source.path(), cache.path()).await;
        gallery.clone().refresh_all_metadata().await.unwrap();

        let away = source.path().join("away");
        std::fs::rename(source.path().join("two.jpg"), &away).unwrap();
        gallery.look_for_duplicates().await;
        assert!(gallery.fingerprints.get("one.jpg").await.is_some());
        assert!(gallery.fingerprints.get("two.jpg").await.is_none());

        std::fs::rename(&away, source.path().join("two.jpg")).unwrap();
        gallery.look_for_duplicates().await;
        assert_eq!(
            gallery.duplicates().await.unwrap(),
            [["one.jpg", "two.jpg"]]
        );
        // Broken, and that won't change
        let broken = gallery.fingerprints.get("broken.jpg").await;
        assert!(broken.is_none_or(|fingerprint| fingerprint.look.is_none()));
    }

    #[tokio::test]
    async fn tells_how_much_the_images_of_a_chain_differ() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let gallery = gallery(source.path(), cache.path()).await;
        for (path, look) in [
            ("a", [0, 0, 0, 0]),
            ("b", [u64::MAX >> 40, 0, 0, 0]),
            ("c", [u64::MAX >> 16, 0, 0, 0]),
        ] {
            let fingerprint = Fingerprint {
                modified: None,
                look: Some(look),
            };
            gallery.fingerprints.insert(path.into(), fingerprint).await;
        }
        let paths = ["a", "b", "c"].map(String::from);
        assert_eq!(
            gallery.different_bits(&paths).await,
            [[0, 24, 48], [24, 0, 24], [48, 24, 0]]
        );
    }
}
