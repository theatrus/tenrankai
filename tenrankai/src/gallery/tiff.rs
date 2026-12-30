//! Reads TIFF files piece by piece. They are often hundreds of megabytes.

use super::image_processing::{LoadedImage, extract_icc_profile_name};
use super::{Gallery, GalleryError, grouping};
use crate::storage::{DynStorage, SyncStorageReader};
use bytes::Bytes;
use std::io::Seek;
use tenrankai_image::formats::tiff::{TiffImage, decode, read_header, read_tags};
use tokio::runtime::Handle;

const READ_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn is_tiff(path: &str) -> bool {
    grouping::get_extension(path).is_some_and(grouping::is_tiff_extension)
}

pub(crate) fn load(
    storage: &DynStorage,
    path: &str,
    handle: &Handle,
) -> Result<LoadedImage, GalleryError> {
    let reader = SyncStorageReader::open_with_chunk_size(storage, path, handle, READ_BYTES)?;
    Ok(loaded(decode(reader)?, path))
}

pub(crate) fn loaded(tiff: TiffImage, path: &str) -> LoadedImage {
    LoadedImage {
        icc_profile: tiff.icc_profile,
        format: Some(image::ImageFormat::Tiff),
        ..LoadedImage::new(tiff.image, path.into())
    }
}

/// What the gallery needs to know about a TIFF file, without reading all of it
pub(crate) struct TiffDetails {
    /// A small TIFF file with only the tags of this one
    pub tags: Bytes,
    pub dimensions: (u32, u32),
    pub transformed: bool,
    pub color_profile: Option<String>,
}

fn details(storage: &DynStorage, path: &str, handle: &Handle) -> Result<TiffDetails, GalleryError> {
    let mut reader = SyncStorageReader::open(storage, path, handle)?;
    let tags = read_tags(&mut reader).unwrap_or_default();
    reader.rewind()?;
    let (dimensions, transformed, icc_profile) = match read_header(reader) {
        Ok(header) => (header.dimensions, header.transformed, header.icc_profile),
        Err(e) => {
            tracing::debug!("Failed to read {}: {}", path, e);
            Default::default()
        }
    };
    Ok(TiffDetails {
        tags: tags.into(),
        dimensions,
        transformed,
        color_profile: icc_profile.and_then(|icc| extract_icc_profile_name(&icc)),
    })
}

impl Gallery {
    pub(crate) async fn tiff_details(&self, path: &str) -> Result<TiffDetails, GalleryError> {
        let storage = self.source_storage.clone();
        let path = path.to_string();
        let handle = Handle::current();
        tokio::task::spawn_blocking(move || details(&storage, &path, &handle)).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FilesystemStorage;
    use axum::http::{HeaderMap, StatusCode, header};
    use image::{ImageBuffer, Rgb};
    use std::sync::Arc;

    #[tokio::test]
    async fn shows_a_tiff_file() {
        let directory = tempfile::TempDir::new().unwrap();
        let photos = directory.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        ImageBuffer::from_pixel(80, 40, Rgb([60_000u16, 1_000, 1_000]))
            .save_with_format(photos.join("a.tif"), image::ImageFormat::Tiff)
            .unwrap();
        std::fs::write(photos.join("broken.tiff"), b"II\x2a\0\x08\0\0\0").unwrap();
        std::fs::write(photos.join("._a.tif"), b"not an image").unwrap();
        let gallery = Gallery::new(
            crate::GallerySystemConfig {
                name: "main".to_string(),
                url_prefix: "/gallery".to_string(),
                ..Default::default()
            },
            Arc::new(FilesystemStorage::new(photos)),
            Arc::new(FilesystemStorage::new(directory.path().join("cache"))),
        );
        gallery.cache_storage.create_dir("").await.unwrap();
        gallery.refresh_all_metadata().await.unwrap();

        let info = gallery.get_image_info("a.tif").await.unwrap();
        assert_eq!(info.dimensions, (80, 40));
        assert!(!gallery.image_cache.read_all().await.contains_key("._a.tif"));

        let show = async |path: &str, accept: &str| {
            gallery
                .serve_image(path, Some("gallery".into()), accept, &HeaderMap::new())
                .await
        };
        for (accept, expected) in [("image/webp", "image/webp"), ("*/*", "image/jpeg")] {
            let response = show("a.tif", accept).await;
            assert_eq!(response.headers()[header::CONTENT_TYPE], expected);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX);
            let image = image::load_from_memory(&body.await.unwrap()).unwrap();
            let [red, green, _] = image.to_rgb8().get_pixel(40, 20).0;
            assert!(red > 220 && green < 20, "{red} {green}");
        }
        let broken = show("broken.tiff", "*/*").await;
        assert_eq!(broken.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
