use crate::gallery::{Gallery, GalleryError};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// From this size on, only one image at a time is processed. Decoded, it takes
/// at least 150 MB, and a 340-megapixel panorama takes 1 GB.
const LARGE_IMAGE_PIXELS: u64 = 50_000_000;

/// Held while an image is processed
pub(crate) struct ImagePermit {
    _large: Option<OwnedSemaphorePermit>,
    _pool: OwnedSemaphorePermit,
}

impl Gallery {
    /// Wait for a place in the processing pool. A very large image first waits
    /// for the other ones, and meanwhile takes no place from smaller images.
    pub(crate) async fn image_permit(&self, path: &str) -> Result<ImagePermit, GalleryError> {
        let acquire = async |semaphore: &Arc<Semaphore>| {
            semaphore.clone().acquire_owned().await.map_err(|_| {
                GalleryError::ProcessingError("Image processing semaphore closed".to_string())
            })
        };
        let large = self
            .image_cache
            .read_all()
            .await
            .get(path)
            .is_some_and(|metadata| {
                let (width, height) = metadata.dimensions;
                u64::from(width) * u64::from(height) >= LARGE_IMAGE_PIXELS
            });
        Ok(ImagePermit {
            _large: match large {
                true => Some(acquire(&self.large_image_semaphore).await?),
                false => None,
            },
            _pool: acquire(&self.image_processing_semaphore).await?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FilesystemStorage;
    use std::time::Duration;

    #[tokio::test]
    async fn very_large_images_wait_for_each_other_but_not_for_small_ones() {
        let directory = tempfile::tempdir().unwrap();
        let storage = || Arc::new(FilesystemStorage::new(directory.path()));
        let mut gallery = Gallery::new(crate::GallerySystemConfig::default(), storage(), storage());
        gallery.image_processing_semaphore = Arc::new(Semaphore::new(3));
        for (path, dimensions) in [
            ("large.jpg", (10_000, 5_000)),
            ("small.jpg", (8_000, 6_000)),
        ] {
            let metadata = serde_json::from_value(serde_json::json!({ "dimensions": dimensions }));
            gallery
                .image_cache
                .insert(path.to_string(), metadata.unwrap())
                .await;
        }
        let wait = Duration::from_millis(50);
        let permit = async |path| tokio::time::timeout(wait, gallery.image_permit(path)).await;

        let first = permit("large.jpg").await.unwrap().unwrap();
        assert!(permit("large.jpg").await.is_err());
        let small = [permit("small.jpg").await, permit("unknown.jpg").await];
        assert!(small.iter().all(|result| matches!(result, Ok(Ok(_)))));
        assert!(permit("small.jpg").await.is_err());

        drop((first, small));
        assert!(permit("large.jpg").await.is_ok());
    }
}
