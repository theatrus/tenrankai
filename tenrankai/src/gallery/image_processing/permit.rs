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
        // Shown with the JPEG inside it
        Some(extension) if grouping::is_raw_extension(extension) => 7,
        Some("avif") => 64,
        _ => 14,
    };
    pixels
        .saturating_mul(bytes_per_pixel)
        .saturating_add(FIXED_BYTES)
}

/// Held while an image is processed
pub(crate) struct ImagePermit {
    _memory: super::Reservation,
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

    #[tokio::test]
    async fn photos_do_not_overtake_a_very_large_image_in_line() {
        let directory = tempfile::tempdir().unwrap();
        let gallery = Arc::new(gallery(directory.path(), 1_000_000_000).await);
        let photos = [
            permit(&gallery, "photo.jpg").await.unwrap(),
            permit(&gallery, "photo.jpg").await.unwrap(),
        ];
        let panorama = tokio::spawn({
            let gallery = gallery.clone();
            async move { gallery.image_permit("panorama.jpg").await.map(drop) }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(permit(&gallery, "photo.jpg").await.is_none());
        drop(photos);
        panorama.await.unwrap().unwrap();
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
        let photos = [
            permit(&gallery, "photo.jpg").await.unwrap(),
            permit(&gallery, "photo.jpg").await.unwrap(),
        ];
        assert!(permit(&gallery, "photo.jpg").await.is_none());
        assert_eq!(gallery.image_processing_semaphore.available_permits(), 5);

        drop(avif);
        assert!(permit(&gallery, "unknown.jpg").await.is_some());
        drop(photos);
        assert!(permit(&gallery, "hdr.avif").await.is_some());
    }

    #[tokio::test]
    async fn photos_get_through_while_very_large_images_wait() {
        let directory = tempfile::tempdir().unwrap();
        let gallery = Arc::new(gallery(directory.path(), 1_000_000_000).await);
        let wait_for_panorama = || {
            let gallery = gallery.clone();
            tokio::spawn(async move { gallery.image_permit("panorama.jpg").await.unwrap() })
        };

        let panorama = permit(&gallery, "panorama.jpg").await.unwrap();
        assert!(permit(&gallery, "photo.jpg").await.is_some());

        let [second, third] = [wait_for_panorama(), wait_for_panorama()];
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(permit(&gallery, "photo.jpg").await.is_some());
        assert!(!second.is_finished() && !third.is_finished());

        drop(panorama);
        drop(second.await.unwrap());
        drop(third.await.unwrap());
    }
}
