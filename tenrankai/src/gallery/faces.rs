//! Hides faces in galleries and folders with a `hide_faces` setting.
//!
//! All resized images, tiles and previews are made from what
//! [`ImageLoader::load`] returns, so faces are already covered there. When
//! anything goes wrong it returns an error, and visitors get a placeholder:
//! never the original.

use super::core::parent_folder;
use super::{CachedFolderMetadata, Gallery, GalleryError, grouping};
use crate::gallery::image_processing::{LoadedImage, OutputFormat};
use crate::metadata_storage::{FaceBox, FaceCheck, MetadataStorage};
use crate::storage::{DynStorage, StorageError, storage_read_sync, storage_write_sync};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tenrankai_faces::{DETECTOR_VERSION, FaceDetector, HideFaces, Region};
use tokio::runtime::Handle;
use tracing::{debug, warn};

/// How often to look for face checks that another server, or a person with an
/// editor, wrote to a sidecar.
const CHECKS_REFRESH: Duration = Duration::from_secs(60);

/// For each folder that has a setting: how to hide faces, or None to show them.
pub(crate) type FolderSettings = HashMap<String, Option<HideFaces>>;

fn detector() -> Result<&'static FaceDetector, GalleryError> {
    static DETECTOR: OnceLock<Result<FaceDetector, String>> = OnceLock::new();
    DETECTOR
        .get_or_init(|| FaceDetector::new().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| GalleryError::ProcessingError(e.clone()))
}

/// The faces found in one image file, kept in the cache.
#[derive(Debug, Serialize, Deserialize)]
struct FoundFaces {
    detector: String,
    sha256: String,
    faces: Vec<Region>,
}

/// What an owner sees of the faces in an image.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImageFaces {
    /// Of the image file. Send it back to save a check.
    pub sha256: String,
    /// Whether an owner has checked this file
    pub checked: bool,
    pub faces: Vec<FaceBox>,
}

fn file_hash(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn found_faces_file(path: &str) -> String {
    format!("faces_{}.json", file_hash(path.as_bytes()))
}

/// Which face checks the cached files of an image were made with.
fn applied_checks_file(path: &str) -> String {
    format!("face_checks_{}.txt", file_hash(path.as_bytes()))
}

fn checks_key(checks: &[FaceCheck]) -> Result<String, GalleryError> {
    if checks.is_empty() {
        return Ok(String::new());
    }
    Ok(file_hash(&serde_json::to_vec(checks)?))
}

/// Loads images for resizing, with the faces covered if the gallery hides them.
#[derive(Clone)]
pub(crate) struct ImageLoader {
    source: DynStorage,
    cache: DynStorage,
    metadata: Arc<dyn MetadataStorage>,
    hide_faces: Option<HideFaces>,
    revision: String,
}

/// The face checks an image was loaded with.
pub(crate) struct ChecksUsed(Vec<FaceCheck>);

impl ImageLoader {
    pub(crate) fn load(
        &self,
        path: &str,
        handle: &Handle,
    ) -> Result<(LoadedImage, ChecksUsed), GalleryError> {
        let Some(settings) = &self.hide_faces else {
            let image = LoadedImage::load_from_storage(&self.source, path, handle)?;
            return Ok((image, ChecksUsed(Vec::new())));
        };
        let checks = self.checks(path, handle)?;
        if settings.check_first && checks.is_empty() {
            return Err(GalleryError::FacesNotChecked);
        }
        let data = storage_read_sync(&self.source, path, handle)?;
        let sha256 = file_hash(&data);
        let check = checks.iter().find(|check| check.sha256 == sha256);
        if settings.check_first && check.is_none() {
            return Err(GalleryError::FacesNotChecked);
        }
        let mut image = LoadedImage::load_from_bytes(&data, path)?;
        let faces: Vec<Region> = match check {
            Some(check) => check.faces.iter().map(region).collect(),
            None => self.find(path, &sha256, &image, handle)?,
        };
        image.hide_faces(&faces, settings.style)?;
        Ok((image, ChecksUsed(checks)))
    }

    /// Whether files made from a loaded image may stay. An owner can add a
    /// face while they are being made.
    pub(crate) fn still_current(
        &self,
        path: &str,
        used: &ChecksUsed,
        handle: &Handle,
    ) -> Result<bool, GalleryError> {
        Ok(self.hide_faces.is_none() || self.checks(path, handle)? == used.0)
    }

    pub(crate) fn tile_cache_filename(
        &self,
        path: &str,
        position: (u32, u32),
        tile_size: u32,
        is_retina: bool,
        format: &str,
    ) -> String {
        super::cache::tile_cache_filename(
            path,
            position,
            tile_size,
            is_retina,
            format,
            &self.revision,
        )
    }

    pub(crate) fn delete(&self, filename: &str, handle: &Handle) {
        if let Err(e) = handle.block_on(self.cache.delete(filename)) {
            warn!("Failed to delete outdated cache file {}: {}", filename, e);
        }
    }

    fn checks(&self, path: &str, handle: &Handle) -> Result<Vec<FaceCheck>, GalleryError> {
        let sidecar = grouping::canonical_metadata_path(path);
        Ok(handle.block_on(self.metadata.load_face_checks(&sidecar))?)
    }

    fn find(
        &self,
        path: &str,
        sha256: &str,
        image: &LoadedImage,
        handle: &Handle,
    ) -> Result<Vec<Region>, GalleryError> {
        let filename = found_faces_file(path);
        if let Ok(data) = storage_read_sync(&self.cache, &filename, handle)
            && let Ok(found) = serde_json::from_slice::<FoundFaces>(&data)
            && found.detector == DETECTOR_VERSION
            && found.sha256 == sha256
        {
            return Ok(found.faces);
        }
        let faces = detector()?
            .detect(&image.image)
            .map_err(|e| GalleryError::ProcessingError(e.to_string()))?;
        debug!("Found {} faces in {}", faces.len(), path);
        let found = FoundFaces {
            detector: DETECTOR_VERSION.to_string(),
            sha256: sha256.to_string(),
            faces,
        };
        let data = Bytes::from(serde_json::to_vec(&found)?);
        if let Err(e) = storage_write_sync(&self.cache, &filename, data, handle) {
            warn!("Failed to save the faces found in {}: {}", path, e);
        }
        Ok(found.faces)
    }

    fn describe(&self, path: &str, handle: &Handle) -> Result<ImageFaces, GalleryError> {
        let data = storage_read_sync(&self.source, path, handle)?;
        let sha256 = file_hash(&data);
        if let Some(check) = self
            .checks(path, handle)?
            .into_iter()
            .find(|check| check.sha256 == sha256)
        {
            return Ok(ImageFaces {
                sha256,
                checked: true,
                faces: check.faces,
            });
        }
        let image = LoadedImage::load_from_bytes(&data, path)?;
        let faces = self.find(path, &sha256, &image, handle)?;
        Ok(ImageFaces {
            sha256,
            checked: false,
            faces: faces
                .into_iter()
                .map(|face| FaceBox {
                    x: face.x,
                    y: face.y,
                    width: face.width,
                    height: face.height,
                })
                .collect(),
        })
    }
}

fn faces_revision(settings: Option<&HideFaces>) -> String {
    settings.map_or_else(String::new, |settings| {
        format!(
            "_faces_{}_{}{}",
            settings.style.as_str(),
            DETECTOR_VERSION,
            if settings.check_first { "_checked" } else { "" }
        )
    })
}

fn region(face: &FaceBox) -> Region {
    Region {
        x: face.x,
        y: face.y,
        width: face.width,
        height: face.height,
    }
}

impl Gallery {
    /// Call this whenever the settings of folders may have changed, before
    /// images are served with them.
    pub(crate) fn set_folder_hide_faces<'a>(
        &self,
        folders: impl Iterator<Item = (&'a String, &'a CachedFolderMetadata)>,
    ) {
        let settings = folders
            .filter_map(|(folder, cached)| {
                let setting = cached.metadata.as_ref()?.config.hide_faces.as_ref()?;
                Some((folder.clone(), setting.settings()))
            })
            .collect();
        *self
            .folder_hide_faces
            .write()
            .unwrap_or_else(|e| e.into_inner()) = settings;
    }

    /// How to hide the faces of images in a folder: as the folder says, or the
    /// nearest one above it that says something, or else the gallery.
    pub(crate) fn hide_faces_in(&self, folder: &str) -> Option<HideFaces> {
        let settings = self
            .folder_hide_faces
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if !settings.is_empty() {
            let mut folder = folder.trim_matches('/');
            loop {
                if let Some(setting) = settings.get(folder) {
                    return setting.clone();
                }
                if folder.is_empty() {
                    break;
                }
                folder = parent_folder(folder);
            }
        }
        self.config.hide_faces.clone()
    }

    pub(crate) fn hide_faces_of(&self, path: &str) -> Option<HideFaces> {
        self.hide_faces_in(parent_folder(path))
    }

    pub(crate) fn hides_faces(&self, path: &str) -> bool {
        self.hide_faces_of(path).is_some()
    }

    /// Whether to leave out a file because it's a video. Faces in videos can't
    /// be hidden.
    pub(crate) fn leaves_out_video(&self, path: &str) -> bool {
        tenrankai_video::is_video_path(path)
            && (self.config.video.is_none() || self.hides_faces(path))
    }

    pub(crate) fn image_loader(&self, path: &str) -> ImageLoader {
        let hide_faces = self.hide_faces_of(path);
        ImageLoader {
            source: self.source_storage.clone(),
            cache: self.cache_storage.clone(),
            metadata: self.user_metadata_storage.clone(),
            revision: faces_revision(hide_faces.as_ref()),
            hide_faces,
        }
    }

    /// The loader for files with names made after `revision` was read. An
    /// error if the setting has changed since: an image that shows faces must
    /// never get the name of one that hides them.
    pub(crate) fn image_loader_for(
        &self,
        path: &str,
        revision: &str,
    ) -> Result<ImageLoader, GalleryError> {
        let loader = self.image_loader(path);
        if loader.revision != revision {
            return Err(GalleryError::ProcessingError(
                "The setting for hiding faces has just changed".to_string(),
            ));
        }
        Ok(loader)
    }

    /// Part of the name of every cached image, so that files made with other
    /// settings, or before faces were hidden, are never served.
    pub(crate) fn faces_revision_of(&self, path: &str) -> String {
        faces_revision(self.hide_faces_of(path).as_ref())
    }

    pub(crate) fn faces_revision_in(&self, folder: &str) -> String {
        faces_revision(self.hide_faces_in(folder).as_ref())
    }

    /// Originals show faces, so only owners can download them.
    pub(crate) fn limit_permissions(
        &self,
        folder: &str,
        mut permissions: crate::permissions::RolePermissions,
    ) -> crate::permissions::RolePermissions {
        if self.hide_faces_in(folder).is_some() && !permissions.owner_access {
            permissions.can_download_original = false;
            permissions.can_download_gallery = false;
            permissions.can_download_raw = false;
        }
        permissions
    }

    /// Call this before serving a cached file of an image. If the face checks
    /// have changed since the file was made, it deletes all files of the image.
    pub(crate) async fn apply_face_checks(&self, path: &str) -> Result<(), GalleryError> {
        if !self.hides_faces(path) {
            return Ok(());
        }
        let known = self.face_checks_applied.read().await.get(path).cloned();
        if let Some((_, seen)) = &known
            && seen.elapsed() < CHECKS_REFRESH
        {
            return Ok(());
        }
        let sidecar = grouping::canonical_metadata_path(path);
        let checks = self
            .user_metadata_storage
            .load_face_checks(&sidecar)
            .await?;
        let key = checks_key(&checks)?;
        let filename = applied_checks_file(path);
        let applied = match known {
            Some((applied, _)) => applied,
            None => match self.cache_storage.read(&filename).await {
                Ok(data) => String::from_utf8_lossy(&data).into_owned(),
                Err(StorageError::NotFound(_)) => String::new(),
                Err(e) => return Err(e.into()),
            },
        };
        if applied != key {
            self.remove_image_cache(path).await;
            let mut folder = path;
            while let Some((parent, _)) = folder.rsplit_once('/') {
                self.remove_folder_preview(parent).await;
                folder = parent;
            }
            self.remove_folder_preview("").await;
            self.cache_storage.create_dir("").await?;
            self.cache_storage
                .write(&filename, Bytes::from(key.clone()))
                .await?;
        }
        self.face_checks_applied
            .write()
            .await
            .insert(path.to_string(), (key, Instant::now()));
        Ok(())
    }

    pub(crate) async fn remove_found_faces(&self, path: &str) {
        if self.hides_faces(path) {
            let _ = self.cache_storage.delete(&found_faces_file(path)).await;
        }
    }

    async fn with_loader<T: Send + 'static>(
        &self,
        path: &str,
        work: impl FnOnce(ImageLoader, &Handle) -> Result<T, GalleryError> + Send + 'static,
    ) -> Result<T, GalleryError> {
        self.cache_storage.create_dir("").await?;
        let permit = self
            .image_processing_semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| GalleryError::ProcessingError(e.to_string()))?;
        let loader = self.image_loader(path);
        let handle = Handle::current();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(loader, &handle)
        })
        .await?
    }

    pub async fn image_faces(&self, path: &str) -> Result<ImageFaces, GalleryError> {
        let owned_path = path.to_string();
        self.with_loader(path, move |loader, handle| {
            loader.describe(&owned_path, handle)
        })
        .await
    }

    /// Save which faces to hide in an image, or with None go back to the ones
    /// that are found. `sha256` is the file the owner looked at.
    pub async fn check_faces(
        &self,
        path: &str,
        sha256: &str,
        faces: Option<Vec<FaceBox>>,
    ) -> Result<(), GalleryError> {
        if file_hash(&self.source_storage.read(path).await?) != sha256 {
            return Err(GalleryError::ImageChanged);
        }
        let sidecar = grouping::canonical_metadata_path(path);
        let _saving = self.saving_face_checks.lock().await;
        let mut checks = self
            .user_metadata_storage
            .load_face_checks(&sidecar)
            .await?;
        checks.retain(|check| check.sha256 != sha256);
        if let Some(faces) = faces {
            let faces = faces
                .iter()
                .filter_map(|face| region(face).clamped())
                .map(|face| FaceBox {
                    x: face.x,
                    y: face.y,
                    width: face.width,
                    height: face.height,
                })
                .collect();
            checks.push(FaceCheck {
                sha256: sha256.to_string(),
                faces,
            });
        }
        self.user_metadata_storage
            .save_face_checks(&sidecar, checks)
            .await?;
        self.face_checks_applied.write().await.remove(path);
        self.apply_face_checks(path).await
    }

    /// The image as it is, for owners who check faces. Never goes in the cache.
    pub async fn uncovered_jpeg(&self, path: &str) -> Result<Vec<u8>, GalleryError> {
        let owned_path = path.to_string();
        let size = (self.config.large.width, self.config.large.height);
        let quality = self.config.jpeg_quality.unwrap_or(85);
        self.with_loader(path, move |loader, handle| {
            let mut image = LoadedImage::load_from_storage(&loader.source, &owned_path, handle)?;
            image.jpeg_gain_map = None;
            image.resize(size.0, size.1)?;
            image.encode(OutputFormat::Jpeg, quality, 85.0)
        })
        .await
    }

    pub(crate) async fn covered_jpeg(&self, path: &str, size: &str) -> Result<Bytes, GalleryError> {
        self.apply_face_checks(path).await?;
        self.get_resized_image(path, size, OutputFormat::Jpeg)
            .await?;
        let watermark = self.should_apply_watermark(path, size);
        let filename = self.generate_cache_filename(path, size, "jpg", watermark);
        Ok(self.cache_storage.read(&filename).await?)
    }

    /// The image to send to the AI model: a cached medium one if there is one,
    /// or else the original. In a gallery that hides faces, always a covered one.
    pub(crate) async fn image_for_analysis(&self, path: &str) -> Result<Vec<u8>, GalleryError> {
        if self.hides_faces(path) {
            return Ok(self.covered_jpeg(path, "medium").await?.to_vec());
        }
        let filename = self.generate_cache_filename(path, "medium", "jpg", false);
        if self.cache_storage.exists(&filename).await.unwrap_or(false) {
            debug!("Using cached medium image for analysis");
            return Ok(self.cache_storage.read(&filename).await?.to_vec());
        }
        // The models can't read RAW, HEIC and AVIF files.
        let is_common = super::grouping::get_extension(path).is_some_and(|extension| {
            ["jpg", "jpeg", "png", "webp"].contains(&extension.to_lowercase().as_str())
        });
        if !is_common {
            return self.uncovered_jpeg(path).await;
        }
        debug!("Using original image for analysis");
        Ok(self.source_storage.read(path).await?.to_vec())
    }
}

/// Shown instead of an image whose faces can't be hidden, or not yet.
pub(crate) fn placeholder(error: &GalleryError) -> Response {
    let (status, label) = match error {
        GalleryError::FacesNotChecked => (StatusCode::OK, "Not checked yet"),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "Image unavailable"),
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 480"><rect width="640" height="480" fill="#25282d"/><text x="320" y="250" text-anchor="middle" font-family="sans-serif" font-size="28" fill="#ddd">{label}</text></svg>"##
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        svg,
    )
        .into_response()
}
