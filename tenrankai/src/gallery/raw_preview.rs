//! Shows RAW files with the JPEG that the camera put inside them.

use super::core::parent_folder;
use super::image_processing::LoadedImage;
use super::types::{ImageMetadata, RawEdits};
use super::{CameraInfo, Gallery, GalleryError, grouping};
use crate::storage::{DynStorage, storage_read_range_sync};
use bytes::{Bytes, BytesMut};
use image::metadata::Orientation;
use std::collections::HashSet;
use std::time::{Duration, SystemTime};
use tenrankai_raw::CameraRawEdits;
use tenrankai_raw::preview::{RawCamera, RawPreview, exif_offset, find_preview, find_preview_in};
use tokio::runtime::Handle;

/// Enough for the EXIF data
const EXIF_BYTES: u64 = 1024 * 1024;
const MAX_RAW_BYTES: u64 = 512 * 1024 * 1024;
const JPEG_HEADER_BYTES: u64 = 256 * 1024;

pub(crate) fn is_raw(path: &str) -> bool {
    grouping::get_extension(path).is_some_and(grouping::is_raw_extension)
}

fn no_preview(path: &str) -> GalleryError {
    GalleryError::ProcessingError(format!("There is no preview in {path}"))
}

fn find_in_storage(
    storage: &DynStorage,
    path: &str,
    handle: &Handle,
) -> Result<(RawPreview, u64), GalleryError> {
    let size = handle.block_on(storage.metadata(path))?.size;
    find_preview(size, |offset, length| {
        storage_read_range_sync(storage, path, offset, length, handle)
            .map(|data| data.to_vec())
            .map_err(std::io::Error::other)
    })?
    .map(|preview| (preview, size))
    .ok_or_else(|| no_preview(path))
}

fn decode(preview: &RawPreview, jpeg: &[u8], path: &str) -> Result<LoadedImage, GalleryError> {
    let mut image = LoadedImage::decode(jpeg, path)?;
    image
        .image
        .apply_orientation(preview.missing_orientation(jpeg));
    finish(preview, image)
}

fn finish(preview: &RawPreview, mut image: LoadedImage) -> Result<LoadedImage, GalleryError> {
    image.jpeg_gain_map = None;
    if image.icc_profile.is_none() && preview.adobe_rgb {
        image.icc_profile = tenrankai_raw::preview::adobe_rgb_profile();
    }
    Ok(image)
}

fn read_preview(
    storage: &DynStorage,
    path: &str,
    handle: &Handle,
) -> Result<(RawPreview, Bytes), GalleryError> {
    let (preview, _) = find_in_storage(storage, path, handle)?;
    let jpeg = storage_read_range_sync(storage, path, preview.offset, preview.length, handle)?;
    if jpeg.len() as u64 != preview.length {
        return Err(GalleryError::ProcessingError(format!(
            "The preview in {path} is incomplete"
        )));
    }
    Ok((preview, jpeg))
}

pub(crate) fn load(
    storage: &DynStorage,
    path: &str,
    handle: &Handle,
) -> Result<LoadedImage, GalleryError> {
    let (preview, jpeg) = read_preview(storage, path, handle)?;
    decode(&preview, &jpeg, path)
}

/// The preview with Camera Raw settings applied to it, in sRGB
pub(crate) fn load_edited(
    storage: &DynStorage,
    path: &str,
    edits: &CameraRawEdits,
    handle: &Handle,
) -> Result<LoadedImage, GalleryError> {
    let (preview, jpeg) = read_preview(storage, path, handle)?;
    let mut image = finish(&preview, LoadedImage::decode(&jpeg, path)?)?;
    image
        .image
        .apply_orientation(preview.missing_orientation(&jpeg));
    convert_to_srgb(&mut image);
    apply_in_camera_frame(&mut image, edits, preview.full_orientation(&jpeg));
    Ok(image)
}

pub(crate) fn convert_to_srgb(image: &mut LoadedImage) {
    if let Some(icc) = image.icc_profile.take() {
        let rgb = image.image.to_rgb8();
        image.image = tenrankai_image::icc::to_srgb(&rgb, &icc)
            .unwrap_or(rgb)
            .into();
    }
}

/// Apply edits to an image that is upright as the camera had it. A crop is
/// for the image before it is turned.
pub(crate) fn apply_in_camera_frame(
    image: &mut LoadedImage,
    edits: &CameraRawEdits,
    camera: Orientation,
) {
    image.image.apply_orientation(inverse(camera));
    image.image = edits.apply(std::mem::take(&mut image.image));
    image
        .image
        .apply_orientation(edited_orientation(edits, camera));
}

pub(crate) fn camera_orientation(raw: &[u8]) -> Orientation {
    find_preview_in(raw).map_or(Orientation::NoTransforms, |preview| {
        let jpeg = &raw[preview.offset as usize..(preview.offset + preview.length) as usize];
        preview.full_orientation(jpeg)
    })
}

fn edited_orientation(edits: &CameraRawEdits, camera: Orientation) -> Orientation {
    edits
        .orientation
        .and_then(Orientation::from_exif)
        .unwrap_or(camera)
}

fn inverse(orientation: Orientation) -> Orientation {
    match orientation {
        Orientation::Rotate90 => Orientation::Rotate270,
        Orientation::Rotate270 => Orientation::Rotate90,
        other => other,
    }
}

pub(crate) fn load_from_bytes(data: &[u8], path: &str) -> Result<LoadedImage, GalleryError> {
    let preview = find_preview_in(data).ok_or_else(|| no_preview(path))?;
    let jpeg = &data[preview.offset as usize..(preview.offset + preview.length) as usize];
    decode(&preview, jpeg, path)
}

/// The start of the file, and where that isn't enough, only the EXIF data with
/// zeros in place of the pictures before it
fn read_exif(
    storage: &DynStorage,
    path: &str,
    size: u64,
    handle: &Handle,
) -> Result<Bytes, GalleryError> {
    let start = storage_read_range_sync(storage, path, 0, EXIF_BYTES.min(size), handle)?;
    let Some(offset) = exif_offset(&start)
        .filter(|offset| *offset < size && *offset > EXIF_BYTES / 2 && size < MAX_RAW_BYTES)
    else {
        return Ok(start);
    };
    let length = EXIF_BYTES.min(size - offset);
    let exif = storage_read_range_sync(storage, path, offset, length, handle)?;
    let mut data = BytesMut::zeroed((offset + length) as usize);
    data[..start.len().min(offset as usize)]
        .copy_from_slice(&start[..start.len().min(offset as usize)]);
    data[offset as usize..][..exif.len()].copy_from_slice(&exif);
    Ok(data.freeze())
}

/// What the gallery needs to know about a RAW file, without reading all of it
pub(crate) struct RawDetails {
    pub exif: Bytes,
    pub dimensions: (u32, u32),
    pub transformed: bool,
    pub color_profile: Option<String>,
    camera: RawCamera,
    /// The size of the preview as it is in the file, and how to turn it
    stored: ((u32, u32), Orientation),
}

impl RawDetails {
    /// What to apply from an XMP file. Adobe's own DNG files can have a
    /// preview that shows the edits already.
    pub(crate) fn edits(&self, path: &str, xmp: &str) -> Option<RawEdits> {
        if path.to_lowercase().ends_with(".dng") {
            return None;
        }
        let ((width, height), orientation) = self.stored;
        let settings = tenrankai_raw::xmp::applicable_edits(xmp, orientation.to_exif())?;
        let (width, height) = settings.cropped_size(width, height);
        let turned = edited_orientation(&settings, orientation);
        let dimensions = if tenrankai_image::formats::swaps_axes(turned) {
            (height, width)
        } else {
            (width, height)
        };
        Some(RawEdits {
            settings,
            dimensions,
        })
    }

    pub(crate) fn captured(&self) -> Option<SystemTime> {
        let seconds = u64::from(self.camera.captured?);
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
    }

    pub(crate) fn camera_info(&self) -> Option<CameraInfo> {
        self.camera.model.as_ref()?;
        Some(CameraInfo {
            camera_make: self.camera.make.clone(),
            camera_model: self.camera.model.clone(),
            ..Default::default()
        })
    }
}

fn details(storage: &DynStorage, path: &str, handle: &Handle) -> Result<RawDetails, GalleryError> {
    let (preview, size) = find_in_storage(storage, path, handle)?;
    let exif = read_exif(storage, path, size, handle)?;
    let jpeg = storage_read_range_sync(
        storage,
        path,
        preview.offset,
        JPEG_HEADER_BYTES.min(preview.length),
        handle,
    )?;
    let (dimensions, transformed) = preview.dimensions(&jpeg);
    let color_profile = super::image_processing::extract_icc_profile_from_jpeg_bytes(&jpeg)
        .and_then(|profile| super::image_processing::extract_icc_profile_name(&profile))
        .or_else(|| preview.adobe_rgb.then(|| "Adobe RGB".to_string()));
    Ok(RawDetails {
        exif,
        dimensions,
        transformed,
        color_profile,
        stored: (
            (preview.width, preview.height),
            preview.full_orientation(&jpeg),
        ),
        camera: preview.camera,
    })
}

impl Gallery {
    pub(crate) async fn raw_details(&self, path: &str) -> Result<RawDetails, GalleryError> {
        let storage = self.source_storage.clone();
        let path = path.to_string();
        let handle = Handle::current();
        tokio::task::spawn_blocking(move || details(&storage, &path, &handle)).await?
    }

    /// The Camera Raw settings to apply to the preview in this file
    pub(crate) fn raw_edits_of(&self, path: &str) -> Option<RawEdits> {
        if !is_raw(path) || !self.apply_raw_edits_in(parent_folder(path)) || self.hides_faces(path)
        {
            return None;
        }
        let edits = self.raw_edits.read().unwrap_or_else(|e| e.into_inner());
        edits.get(path).cloned()
    }

    /// The size of the image as the gallery shows it
    pub(crate) fn shown_dimensions(&self, path: &str, metadata: &ImageMetadata) -> (u32, u32) {
        self.raw_picture_of(path)
            .map_or(metadata.dimensions, |picture| picture.dimensions())
    }

    pub(crate) fn set_raw_edits(&self, path: &str, new: Option<&RawEdits>) {
        if !is_raw(path) {
            return;
        }
        let mut edits = self.raw_edits.write().unwrap_or_else(|e| e.into_inner());
        match new {
            Some(new) => edits.insert(path.to_string(), new.clone()),
            None => edits.remove(path),
        };
    }

    /// Call this whenever the metadata of all images was loaded.
    pub(crate) async fn collect_raw_edits(&self) {
        let found = self
            .image_cache
            .read_all()
            .await
            .iter()
            .filter_map(|(path, metadata)| Some((path.clone(), metadata.raw_edits.clone()?)))
            .collect();
        *self.raw_edits.write().unwrap_or_else(|e| e.into_inner()) = found;
    }

    /// The RAW files among these that the gallery shows as images
    pub fn shown_raws<'a>(&self, paths: impl Iterator<Item = &'a str>) -> HashSet<String> {
        if !self.shows_raw_anywhere() {
            return HashSet::new();
        }
        let mut raws = grouping::raws_without_image(paths);
        raws.retain(|path| self.show_raw_in(parent_folder(path)));
        raws
    }

    /// Whether this is a RAW file that the gallery shows as an image
    pub(crate) async fn shows_raw(&self, path: &str) -> bool {
        is_raw(path)
            && self.show_raw_in(parent_folder(path))
            && self.image_indexer.read().await.get_index(path).is_some()
    }
}
