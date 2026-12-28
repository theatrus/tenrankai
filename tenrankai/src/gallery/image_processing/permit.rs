use crate::gallery::{Gallery, GalleryError, grouping};
use tokio::sync::{AcquireError, OwnedSemaphorePermit};

/// For an image that the server hasn't scanned yet
const UNKNOWN_PIXELS: u64 = 50_000_000;

/// What any image needs besides its pixels, such as the face detector
const FIXED_BYTES: u64 = 64 * 1024 * 1024;

/// The most memory that processing an image was seen to take: when many sizes
/// are made at once, and for AVIF with a gain map in 10 bits.
fn peak_bytes(path: &str, pixels: u64) -> u64 {
    let extension = grouping::get_extension(path).map(str::to_lowercase);
    let bytes_per_pixel = match extension.as_deref() {
        Some("jpg" | "jpeg" | "webp" | "gif") => 7,
        Some("avif") => 64,
        _ => 14,
    };
    pixels
        .saturating_mul(bytes_per_pixel)
        .saturating_add(FIXED_BYTES)
}

/// Held while an image is processed
pub(crate) struct ImagePermit {
    _memory: OwnedSemaphorePermit,
    _pool: OwnedSemaphorePermit,
}

impl Gallery {
    /// Wait until there is enough memory for an image, and then for a place in
    /// the processing pool, so that it doesn't hold up videos and downloads
    /// while it waits for memory.
    pub(crate) async fn image_permit(&self, path: &str) -> Result<ImagePermit, GalleryError> {
        let closed = |_: AcquireError| {
            GalleryError::ProcessingError("Image processing semaphore closed".to_string())
        };
        let pixels = self
            .image_cache
            .read_all()
            .await
            .get(path)
            .map(|metadata| u64::from(metadata.dimensions.0) * u64::from(metadata.dimensions.1))
            .filter(|pixels| *pixels > 0)
            .unwrap_or(UNKNOWN_PIXELS);
        Ok(ImagePermit {
            _memory: self
                .memory_budget
                .reserve(peak_bytes(path, pixels))
                .await
                .map_err(closed)?,
            _pool: self
                .image_processing_semaphore
                .clone()
                .acquire_owned()
                .await
                .map_err(closed)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::MemoryBudget;
    use super::*;
    use crate::storage::FilesystemStorage;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Semaphore;

    async fn gallery(directory: &std::path::Path, budget: u64) -> Gallery {
        let storage = || Arc::new(FilesystemStorage::new(directory));
        let mut gallery = Gallery::new(crate::GallerySystemConfig::default(), storage(), storage());
        gallery.image_processing_semaphore = Arc::new(Semaphore::new(8));
        gallery.memory_budget = Arc::new(MemoryBudget::new(budget));
        for (path, dimensions) in [
            ("panorama.jpg", (35_000, 10_000)),
            ("photo.jpg", (6_000, 4_000)),
            ("hdr.avif", (6_000, 4_000)),
        ] {
            let metadata = serde_json::from_value(serde_json::json!({ "dimensions": dimensions }));
            gallery
                .image_cache
                .insert(path.to_string(), metadata.unwrap())
                .await;
        }
        gallery
    }

    async fn permit(gallery: &Gallery, path: &str) -> Option<ImagePermit> {
        tokio::time::timeout(Duration::from_millis(50), gallery.image_permit(path))
            .await
            .ok()
            .map(Result::unwrap)
    }

    #[tokio::test]
    async fn images_wait_until_there_is_memory_for_them() {
        let directory = tempfile::tempdir().unwrap();
        let gallery = gallery(directory.path(), 2_000_000_000).await;

        // Same size, but the AVIF needs far more memory
        let avif = permit(&gallery, "hdr.avif").await.unwrap();
        assert!(permit(&gallery, "hdr.avif").await.is_none());
        let photo = permit(&gallery, "photo.jpg").await.unwrap();
        assert!(permit(&gallery, "photo.jpg").await.is_none());
        assert_eq!(gallery.image_processing_semaphore.available_permits(), 6);

        drop(avif);
        assert!(permit(&gallery, "unknown.jpg").await.is_some());
        drop(photo);
        assert!(permit(&gallery, "hdr.avif").await.is_some());
    }

    #[tokio::test]
    async fn an_image_larger_than_the_budget_runs_alone() {
        let directory = tempfile::tempdir().unwrap();
        let gallery = gallery(directory.path(), 1_000_000_000).await;

        let photo = permit(&gallery, "photo.jpg").await.unwrap();
        assert!(permit(&gallery, "panorama.jpg").await.is_none());
        drop(photo);
        let panorama = permit(&gallery, "panorama.jpg").await.unwrap();
        assert!(permit(&gallery, "photo.jpg").await.is_none());
        drop(panorama);
        assert!(permit(&gallery, "photo.jpg").await.is_some());
    }

    #[tokio::test]
    async fn small_images_do_not_overtake_a_large_one_that_waits() {
        let directory = tempfile::tempdir().unwrap();
        let gallery = Arc::new(gallery(directory.path(), 1_000_000_000).await);
        let photo = permit(&gallery, "photo.jpg").await.unwrap();
        let waiting = tokio::spawn({
            let gallery = gallery.clone();
            async move { gallery.image_permit("panorama.jpg").await.map(drop) }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(permit(&gallery, "photo.jpg").await.is_none());
        drop(photo);
        waiting.await.unwrap().unwrap();
    }
}
