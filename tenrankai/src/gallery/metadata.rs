use super::cache::can_be_animated;
use super::core::parent_folder;
use super::indexing::ImageIndexer;
use super::metadata_sources::{merge_metadata_sources, parse_xmp_content};
use super::path_utils::{FileExtension, SidecarPaths};
use super::{CameraInfo, Gallery, ImageMetadata, LocationInfo, SourceTimes};
use crate::storage::header_sizes;
use chrono::{DateTime, NaiveDateTime, Utc};
use futures::stream::{self, StreamExt};
use rand::rng;
use rand::seq::SliceRandom;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;
use tenrankai_raw::xmp;
use tenrankai_storage::StorageEntry;
use tracing::{debug, info, trace};

/// Result of classifying a folder's entries for caching
struct FolderEntryClassification {
    /// Visible subdirectory names (excludes __ prefixed)
    subdirectories: Vec<String>,
    /// Image paths in this folder (displayable images only)
    images: Vec<String>,
    /// Files for grouping algorithm: (path, modification_time, size)
    groupable_files: Vec<(String, Option<SystemTime>, u64)>,
    /// Total size of all files in this folder (bytes)
    total_size: u64,
    /// RAW files shown as images
    shown_raws: std::collections::HashSet<String>,
    /// Clips of Live Photos that belong to an image
    live_clips: std::collections::HashSet<String>,
}

#[derive(Default)]
pub(crate) struct ExifDetails {
    pub capture_date: Option<SystemTime>,
    pub camera_info: Option<CameraInfo>,
    pub location_info: Option<LocationInfo>,
    /// The camera's firmware or the program that wrote the file
    pub software: Option<String>,
}

impl From<&rexif::ExifData> for ExifDetails {
    fn from(exif: &rexif::ExifData) -> Self {
        Self {
            capture_date: extract_capture_date(exif),
            camera_info: extract_camera_info(exif),
            location_info: extract_location_info(exif),
            software: exif
                .entries
                .iter()
                .find(|entry| entry.tag == rexif::ExifTag::Software)
                .map(|entry| entry.value_more_readable.trim().to_string()),
        }
    }
}

fn extract_camera_info(exif: &rexif::ExifData) -> Option<CameraInfo> {
    let mut camera_info = CameraInfo {
        camera_make: None,
        camera_model: None,
        lens_model: None,
        iso: None,
        aperture: None,
        shutter_speed: None,
        focal_length: None,
        telescope: None,
        mount: None,
        filters: None,
        total_exposure_time: None,
        ra: None,
        dec: None,
        additional_details: None,
    };

    let mut has_data = false;

    for entry in &exif.entries {
        match entry.tag {
            rexif::ExifTag::Make => {
                camera_info.camera_make = Some(entry.value_more_readable.trim().to_string());
                has_data = true;
            }
            rexif::ExifTag::Model => {
                camera_info.camera_model = Some(entry.value_more_readable.trim().to_string());
                has_data = true;
            }
            rexif::ExifTag::LensModel => {
                camera_info.lens_model = Some(entry.value_more_readable.trim().to_string());
                has_data = true;
            }
            rexif::ExifTag::ISOSpeedRatings => {
                let iso_str = entry
                    .value_more_readable
                    .strip_prefix("ISO ")
                    .unwrap_or(&entry.value_more_readable);
                if let Ok(iso) = iso_str.parse::<u32>() {
                    camera_info.iso = Some(iso);
                    has_data = true;
                }
            }
            rexif::ExifTag::FNumber => {
                let aperture_str = entry.value_more_readable.to_string();
                camera_info.aperture = if aperture_str.starts_with("f/") {
                    Some(aperture_str)
                } else {
                    Some(format!("f/{}", aperture_str))
                };
                has_data = true;
            }
            rexif::ExifTag::ExposureTime => {
                camera_info.shutter_speed = Some(entry.value_more_readable.to_string());
                has_data = true;
            }
            rexif::ExifTag::FocalLength => {
                let focal_str = entry.value_more_readable.to_string();
                camera_info.focal_length = if focal_str.ends_with("mm") {
                    Some(focal_str)
                } else {
                    Some(format!("{}mm", focal_str))
                };
                has_data = true;
            }
            _ => {}
        }
    }

    if has_data { Some(camera_info) } else { None }
}

fn extract_capture_date(exif: &rexif::ExifData) -> Option<SystemTime> {
    let date_fields = [
        rexif::ExifTag::DateTimeOriginal,
        rexif::ExifTag::DateTimeDigitized,
        rexif::ExifTag::DateTime,
    ];

    for field in &date_fields {
        if let Some(entry) = exif.entries.iter().find(|e| e.tag == *field)
            && let Some(date) = parse_exif_datetime(&entry.value_more_readable)
        {
            debug!("Found capture date in {:?}: {:?}", field, date);
            return Some(date);
        }
    }

    None
}

fn parse_exif_datetime(datetime_str: &str) -> Option<SystemTime> {
    if let Ok(naive_dt) = NaiveDateTime::parse_from_str(datetime_str, "%Y:%m:%d %H:%M:%S") {
        let datetime_utc = DateTime::<Utc>::from_naive_utc_and_offset(naive_dt, Utc);
        return Some(SystemTime::from(datetime_utc));
    }

    if let Ok(naive_date) =
        NaiveDateTime::parse_from_str(&format!("{} 00:00:00", datetime_str), "%Y:%m:%d %H:%M:%S")
    {
        let datetime_utc = DateTime::<Utc>::from_naive_utc_and_offset(naive_date, Utc);
        return Some(SystemTime::from(datetime_utc));
    }

    let formats = [
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y:%m:%d",
        "%Y-%m-%d",
        "%Y/%m/%d",
    ];

    for format in &formats {
        if let Ok(naive_dt) = NaiveDateTime::parse_from_str(datetime_str, format) {
            let datetime_utc = DateTime::<Utc>::from_naive_utc_and_offset(naive_dt, Utc);
            return Some(SystemTime::from(datetime_utc));
        }

        if !format.contains("%H") {
            let with_time = format!("{} 00:00:00", datetime_str);
            let format_with_time = format!("{} %H:%M:%S", format);
            if let Ok(naive_dt) = NaiveDateTime::parse_from_str(&with_time, &format_with_time) {
                let datetime_utc = DateTime::<Utc>::from_naive_utc_and_offset(naive_dt, Utc);
                return Some(SystemTime::from(datetime_utc));
            }
        }
    }

    None
}

fn extract_location_info(exif: &rexif::ExifData) -> Option<LocationInfo> {
    let mut latitude: Option<f64> = None;
    let mut longitude: Option<f64> = None;
    let mut lat_ref: Option<String> = None;
    let mut lon_ref: Option<String> = None;

    for entry in &exif.entries {
        match entry.tag {
            rexif::ExifTag::GPSLatitude => {
                if let Ok(lat) = parse_gps_coordinate(&entry.value_more_readable) {
                    latitude = Some(lat);
                }
            }
            rexif::ExifTag::GPSLongitude => {
                if let Ok(lon) = parse_gps_coordinate(&entry.value_more_readable) {
                    longitude = Some(lon);
                }
            }
            rexif::ExifTag::GPSLatitudeRef => {
                lat_ref = Some(entry.value_more_readable.to_string());
            }
            rexif::ExifTag::GPSLongitudeRef => {
                lon_ref = Some(entry.value_more_readable.to_string());
            }
            _ => {}
        }
    }

    if let (Some(mut lat), Some(mut lon), Some(lat_r), Some(lon_r)) =
        (latitude, longitude, lat_ref, lon_ref)
    {
        if lat_r == "S" {
            lat = -lat;
        }
        if lon_r == "W" {
            lon = -lon;
        }

        Some(LocationInfo {
            latitude: lat,
            longitude: lon,
            google_maps_url: format!("https://maps.google.com/?q={},{}", lat, lon),
            apple_maps_url: format!("https://maps.apple.com/?ll={},{}", lat, lon),
        })
    } else {
        None
    }
}

fn parse_gps_coordinate(coord_str: &str) -> Result<f64, String> {
    let cleaned = coord_str.trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace());

    if cleaned.contains('°') {
        let parts: Vec<&str> = cleaned.split('°').collect();
        if parts.len() == 2 {
            let degrees = parts[0]
                .trim()
                .parse::<f64>()
                .map_err(|_| "Invalid degrees")?;
            let minutes_str = parts[1].trim_end_matches('\'').trim();
            let minutes = minutes_str.parse::<f64>().map_err(|_| "Invalid minutes")?;
            return Ok(degrees + minutes / 60.0);
        }
    }

    let parts: Vec<&str> = coord_str.split_whitespace().collect();
    if parts.len() >= 6 {
        let degrees = parts[0].parse::<f64>().map_err(|_| "Invalid degrees")?;
        let minutes = parts[2]
            .trim_end_matches('\'')
            .parse::<f64>()
            .map_err(|_| "Invalid minutes")?;
        let seconds = parts[4]
            .trim_end_matches('"')
            .parse::<f64>()
            .map_err(|_| "Invalid seconds")?;

        Ok(degrees + minutes / 60.0 + seconds / 3600.0)
    } else {
        Err(format!("Invalid GPS coordinate format: {}", coord_str))
    }
}

impl Gallery {
    /// Classify a folder's entries into subdirectories, images, and groupable files.
    /// This shared logic is used by both single-folder and full refresh operations.
    ///
    /// The `folder_path` parameter is the path of the folder being listed. Entry paths
    /// returned by storage are just filenames, so we prepend the folder path to build
    /// full relative paths for indexer lookups.
    fn classify_folder_entries(
        &self,
        folder_path: &str,
        entries: &[StorageEntry],
        versions: &[StorageEntry],
    ) -> FolderEntryClassification {
        let mut subdirectories = Vec::new();
        let mut images = Vec::new();
        let mut groupable_files = Vec::new();
        let mut total_size: u64 = 0;
        let in_folder = |name: &str| {
            if folder_path.is_empty() {
                name.to_string()
            } else {
                format!("{}/{}", folder_path, name)
            }
        };
        let files: Vec<String> = entries
            .iter()
            .chain(versions)
            .filter(|entry| !entry.is_dir)
            .map(|entry| in_folder(&entry.path))
            .collect();
        let shown_raws = self.shown_raws(files.iter().map(String::as_str));
        let live_clips = self.live_clips(files.iter().map(String::as_str));

        for entry in entries {
            let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);

            // Skip hidden files and markdown
            if name.starts_with('.') || name.ends_with(".md") {
                continue;
            }

            // Build full relative path by prepending folder_path
            let full_path = in_folder(&entry.path);

            if entry.is_dir {
                // Skip __ prefixed directories from visible list
                if !name.starts_with("__") {
                    subdirectories.push(name.to_string());
                }
            } else {
                // Count file size for all non-hidden files
                total_size += entry.metadata.as_ref().map(|m| m.size).unwrap_or(0);

                let ext = super::grouping::get_extension(name).map(|e| e.to_lowercase());
                let is_displayable_image = self.is_media(name) || shown_raws.contains(&full_path);
                let is_raw = ext
                    .as_ref()
                    .is_some_and(|e| super::grouping::is_raw_extension(e));

                if is_displayable_image && !live_clips.contains(&full_path) {
                    images.push(full_path.clone());
                }

                if is_displayable_image || is_raw {
                    let mod_time = entry.metadata.as_ref().and_then(|m| m.last_modified);
                    let file_size = entry.metadata.as_ref().map(|m| m.size).unwrap_or(0);
                    groupable_files.push((full_path, mod_time, file_size));
                }
            }
        }

        FolderEntryClassification {
            subdirectories,
            images,
            shown_raws,
            live_clips,
            groupable_files,
            total_size,
        }
    }

    /// Build a CachedPreviewItem for an image path.
    /// Used by both single-folder and full refresh operations.
    fn build_preview_item(
        &self,
        img_path: &str,
        indexer: &ImageIndexer,
        image_cache: &HashMap<String, ImageMetadata>,
    ) -> super::CachedPreviewItem {
        let url_id = indexer
            .get_index(img_path)
            .map(|s| s.to_string())
            .unwrap_or_else(|| urlencoding::encode(img_path).to_string());
        let thumbnail_url = self.build_thumbnail_url(&url_id);
        let gallery_url = self.build_gallery_url(&url_id);
        let dimensions = image_cache
            .get(img_path)
            .map(|metadata| self.shown_dimensions(img_path, metadata));

        super::CachedPreviewItem {
            path: img_path.to_string(),
            url_id,
            thumbnail_url,
            gallery_url,
            dimensions,
        }
    }
    /// Extract EXIF data from image bytes
    pub(crate) fn extract_all_exif_data_from_bytes(
        &self,
        image_data: &[u8],
        relative_path: &str,
    ) -> ExifDetails {
        // Check file extension to determine extraction method
        let extension = relative_path.rsplit('.').next().map(|s| s.to_lowercase());

        match extension.as_deref() {
            #[cfg(feature = "avif")]
            Some("avif") => {
                // For AVIF files, extract EXIF data using libavif
                match super::image_processing::formats::avif::extract_exif_data_from_bytes(
                    image_data,
                ) {
                    Some(exif_bytes) => {
                        // Parse the EXIF data from bytes (use quiet version to avoid stderr spam)
                        let (result, _warnings) = rexif::parse_buffer_quiet(&exif_bytes);
                        match result {
                            Ok(exif_data) => {
                                let details = ExifDetails::from(&exif_data);
                                debug!("Successfully extracted EXIF from AVIF: {}", relative_path);
                                details
                            }
                            Err(e) => {
                                trace!(
                                    "Failed to parse EXIF data from AVIF {}: {}",
                                    relative_path, e
                                );
                                ExifDetails::default()
                            }
                        }
                    }
                    None => {
                        trace!("No EXIF data found in AVIF: {}", relative_path);
                        ExifDetails::default()
                    }
                }
            }
            #[cfg(feature = "heif")]
            Some("heic") | Some("heif") => {
                // For HEIF/HEIC files, extract EXIF data using libheif
                match tenrankai_image::formats::heif::extract_exif_data_from_bytes(image_data) {
                    Some(exif_bytes) => {
                        let (result, _warnings) = rexif::parse_buffer_quiet(&exif_bytes);
                        match result {
                            Ok(exif_data) => {
                                let details = ExifDetails::from(&exif_data);
                                debug!("Successfully extracted EXIF from HEIC: {}", relative_path);
                                details
                            }
                            Err(e) => {
                                trace!(
                                    "Failed to parse EXIF data from HEIC {}: {}",
                                    relative_path, e
                                );
                                ExifDetails::default()
                            }
                        }
                    }
                    None => {
                        trace!("No EXIF data found in HEIC: {}", relative_path);
                        ExifDetails::default()
                    }
                }
            }
            _ => {
                // For other formats (JPEG, etc), use rexif's buffer parser
                // Use quiet version to avoid stderr spam from malformed EXIF tags
                let (result, _warnings) = rexif::parse_buffer_quiet(image_data);
                match result {
                    Ok(exif_data) => ExifDetails::from(&exif_data),
                    Err(e) => {
                        trace!("No EXIF data for {}: {}", relative_path, e);
                        ExifDetails::default()
                    }
                }
            }
        }
    }

    pub async fn refresh_single_image_metadata(
        &self,
        relative_path: &str,
    ) -> Result<(), super::GalleryError> {
        // Check if image exists using storage
        if !self
            .source_storage
            .exists(relative_path)
            .await
            .unwrap_or(false)
        {
            // If image doesn't exist, remove from cache (marks dirty automatically)
            if self.image_cache.remove(relative_path).await.is_some() {
                debug!("Removed deleted image from cache: {}", relative_path);
            }

            // Also update the indexer - rebuild it without this image
            let all_paths: Vec<String> = {
                let cache = self.image_cache.read_all().await;
                cache
                    .keys()
                    .filter(|p| *p != relative_path)
                    .cloned()
                    .collect()
            };
            let mut indexer = self.image_indexer.write().await;
            indexer.build_index(&all_paths);

            return Ok(());
        }

        // Get modification date for this file
        let modification_date = self
            .source_storage
            .metadata(relative_path)
            .await
            .ok()
            .and_then(|m| m.last_modified);

        // Extract and cache metadata using storage
        if let Ok(metadata) = self
            .extract_image_metadata(relative_path, modification_date)
            .await
        {
            self.insert_metadata_with_tracking(relative_path.to_string(), metadata)
                .await;
            debug!("Updated metadata for: {}", relative_path);

            // Update the indexer with all current images
            let all_paths: Vec<String> = {
                let cache = self.image_cache.read_all().await;
                cache.keys().cloned().collect()
            };
            let mut indexer = self.image_indexer.write().await;
            indexer.build_index(&all_paths);
        }

        Ok(())
    }

    /// Refresh the folder cache for a single folder after an upload.
    /// This updates the folder's image list, groups, preview items, and
    /// bubbles up recursive_image_count changes to parent folders.
    pub async fn refresh_single_folder_cache(
        &self,
        folder_path: &str,
    ) -> Result<(), super::GalleryError> {
        debug!("Refreshing folder cache for: {}", folder_path);

        // List and classify this folder's contents
        let entries = self.source_storage.list(folder_path).await?;
        // Also collect groupable files from __versions subfolder if it exists
        let versions_path = if folder_path.is_empty() {
            "__versions".to_string()
        } else {
            format!("{}/__versions", folder_path)
        };
        let version_entries = self
            .source_storage
            .list(&versions_path)
            .await
            .unwrap_or_default();
        let mut classified = self.classify_folder_entries(folder_path, &entries, &version_entries);
        classified.groupable_files.extend(
            self.classify_folder_entries(&versions_path, &version_entries, &[])
                .groupable_files,
        );

        // Build image groups
        let indexer = self.image_indexer.read().await;
        let image_groups = super::grouping::group_files(
            classified
                .groupable_files
                .iter()
                .map(|(p, m, s)| (p.as_str(), *m, *s)),
            &classified.shown_raws,
            &classified.live_clips,
            |path| {
                indexer
                    .get_index(path)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| urlencoding::encode(path).to_string())
            },
            |url_id| self.build_thumbnail_url(url_id),
        );

        // Build preview items for this folder's images
        let image_cache_guard = self.image_cache.read_all().await;
        let image_cache: HashMap<String, ImageMetadata> = image_cache_guard.clone();
        drop(image_cache_guard);

        let preview_items: Vec<super::CachedPreviewItem> = classified
            .images
            .iter()
            .take(self.config.preview.max_images)
            .map(|img_path| self.build_preview_item(img_path, &indexer, &image_cache))
            .collect();
        drop(indexer);

        // Always re-read _folder.md from storage so changes (sort order, grid
        // mode, permissions, description) are picked up — a refresh that kept the
        // cached copy would silently ignore edits made via the admin API. Fall
        // back to any cached metadata only if the file can't be read right now.
        let metadata = match self.read_folder_metadata_from_storage(folder_path).await {
            Some(meta) => Some(meta),
            None => self
                .folder_cache
                .get(folder_path)
                .await
                .and_then(|existing| existing.metadata),
        };
        let metadata_last_modified = None;

        // Calculate direct counts and sizes for this folder
        let direct_count = classified.images.len();
        let direct_size = classified.total_size;

        // Calculate recursive values: direct + all subdirectories
        let (recursive_image_count, recursive_size) = {
            let mut count = direct_count;
            let mut size = direct_size;
            for subdir_name in &classified.subdirectories {
                let subdir_path = if folder_path.is_empty() {
                    subdir_name.clone()
                } else {
                    format!("{}/{}", folder_path, subdir_name)
                };
                if let Some(subdir_cache) = self.folder_cache.get(&subdir_path).await {
                    count += subdir_cache.recursive_image_count;
                    size += subdir_cache.recursive_size;
                }
            }
            (count, size)
        };

        let updated = HashMap::from([(
            folder_path.to_string(),
            super::CachedFolderMetadata {
                metadata,
                metadata_last_modified,
                subdirectories: classified.subdirectories,
                images: classified.images,
                recursive_image_count,
                direct_size,
                recursive_size,
                preview_items,
                image_groups,
            },
        )]);
        let new_images = self.images_not_cached_yet(&updated).await;
        for (path, folder) in updated {
            self.folder_cache.insert(path, folder).await;
        }
        self.new_images.add(new_images);

        self.set_folder_settings_from(self.folder_cache.read_all().await.iter());

        // Bubble up count and size changes to parent folders
        let mut current = folder_path.to_string();
        while let Some(last_slash) = current.rfind('/') {
            let parent = &current[..last_slash];
            if let Some(mut parent_cache) = self.folder_cache.get(parent).await {
                // Recalculate parent's recursive values from its subdirectories
                let mut new_count = parent_cache.images.len();
                let mut new_size = parent_cache.direct_size;
                for subdir_name in &parent_cache.subdirectories {
                    let subdir_path = if parent.is_empty() {
                        subdir_name.clone()
                    } else {
                        format!("{}/{}", parent, subdir_name)
                    };
                    if let Some(subdir_cache) = self.folder_cache.get(&subdir_path).await {
                        new_count += subdir_cache.recursive_image_count;
                        new_size += subdir_cache.recursive_size;
                    }
                }
                parent_cache.recursive_image_count = new_count;
                parent_cache.recursive_size = new_size;
                self.folder_cache
                    .insert(parent.to_string(), parent_cache)
                    .await;
            }
            current = parent.to_string();
        }

        // Also update root folder if we're not already at root
        if !folder_path.is_empty()
            && let Some(mut root_cache) = self.folder_cache.get("").await
        {
            let mut new_count = root_cache.images.len();
            let mut new_size = root_cache.direct_size;
            for subdir_name in &root_cache.subdirectories {
                if let Some(subdir_cache) = self.folder_cache.get(subdir_name).await {
                    new_count += subdir_cache.recursive_image_count;
                    new_size += subdir_cache.recursive_size;
                }
            }
            root_cache.recursive_image_count = new_count;
            root_cache.recursive_size = new_size;
            self.folder_cache.insert(String::new(), root_cache).await;
        }

        debug!(
            "Folder cache updated for {}: {} images, {} subdirs",
            if folder_path.is_empty() {
                "(root)"
            } else {
                folder_path
            },
            direct_count,
            self.folder_cache
                .get(folder_path)
                .await
                .map(|c| c.subdirectories.len())
                .unwrap_or(0)
        );

        Ok(())
    }

    pub async fn refresh_directory_metadata(
        &self,
        directory_path: &str,
    ) -> Result<(), super::GalleryError> {
        let mut count = 0;

        // Use storage abstraction to list immediate children
        let entries = self.source_storage.list(directory_path).await?;
        let classified = self.classify_folder_entries(directory_path, &entries, &[]);

        for entry in entries {
            // Skip directories
            if entry.is_dir {
                continue;
            }

            // Build full relative path
            let relative_str = if directory_path.is_empty() {
                entry.path.clone()
            } else {
                format!("{}/{}", directory_path, entry.path)
            };

            // Extract filename and check if it's an image
            let file_name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
            if !self.is_media(file_name) && !classified.shown_raws.contains(&relative_str) {
                continue;
            }

            // Get modification date from entry metadata if available
            let modification_date = entry.metadata.and_then(|m| m.last_modified);

            // Extract metadata using storage
            if let Ok(metadata) = self
                .extract_image_metadata(&relative_str, modification_date)
                .await
            {
                self.insert_metadata_with_tracking(relative_str, metadata)
                    .await;
                count += 1;
            }
        }

        if count > 0 {
            info!(
                "Refreshed metadata for {} images in {}",
                count, directory_path
            );

            // Rebuild the index with all current images
            let all_paths: Vec<String> = {
                let cache = self.image_cache.read_all().await;
                cache.keys().cloned().collect()
            };
            let mut indexer = self.image_indexer.write().await;
            indexer.build_index(&all_paths);
            debug!("Rebuilt image index after directory refresh");
        }

        Ok(())
    }

    pub async fn refresh_all_metadata(&self) -> Result<(), super::GalleryError> {
        // Check if storage has a newer cache file before expensive refresh
        match self.image_cache.load_if_newer(&self.cache_storage).await {
            Ok(true) => {
                info!(
                    "Image metadata cache reloaded from storage ({} entries)",
                    self.image_cache.len().await
                );
                // Still need to rebuild index from reloaded cache
                let all_paths: Vec<String> = {
                    let cache = self.image_cache.read_all().await;
                    cache.keys().cloned().collect()
                };
                let mut indexer = self.image_indexer.write().await;
                indexer.build_index(&all_paths);
                drop(indexer);
                self.collect_raw_edits().await;
                self.collect_live_photo_clips().await;
                self.link_exports().await;
                return Ok(());
            }
            Ok(false) => {} // Storage not newer, proceed with refresh
            Err(e) => {
                tracing::warn!("Failed to check image cache staleness: {}", e);
                // Continue with refresh on error
            }
        }

        info!("Starting metadata refresh (checking modification dates)");
        let start_time = std::time::Instant::now();
        let mut refreshed_count = 0;
        let mut skipped_count = 0;
        let mut all_image_paths = Vec::new();

        // Use storage abstraction for recursive listing
        debug!("Fetching file listing from storage...");
        let list_start = std::time::Instant::now();
        let entries = self.source_storage.list_recursive("").await?;
        info!(
            "Storage listing completed in {:.2}s: {} entries",
            list_start.elapsed().as_secs_f64(),
            entries.len()
        );

        // Build a map of path -> last_modified for efficient lookups
        // This avoids individual metadata() calls for each file
        let mut file_mtimes: std::collections::HashMap<String, std::time::SystemTime> =
            std::collections::HashMap::new();
        for entry in &entries {
            if !entry.is_dir
                && let Some(ref meta) = entry.metadata
                && let Some(mtime) = meta.last_modified
            {
                file_mtimes.insert(entry.path.clone(), mtime);
            }
        }

        let loop_start = std::time::Instant::now();

        self.read_folder_settings(&entries).await;
        let shown_raws = self.shown_raws(files_in(&entries));

        // First pass: collect all image paths and determine which need refresh
        let mut paths_needing_refresh: Vec<String> = Vec::new();
        for entry in entries {
            // Skip directories
            if entry.is_dir {
                continue;
            }

            // Extract filename and check if it's an image
            let file_name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
            if !self.is_media(file_name) && !shown_raws.contains(&entry.path) {
                continue;
            }

            let relative_str = entry.path.clone();

            // Collect all image paths for indexing
            all_image_paths.push(relative_str.clone());

            // Check if we need to refresh this file's metadata using pre-fetched mtimes
            let needs_refresh = self
                .needs_metadata_refresh_with_mtimes(&relative_str, &file_mtimes)
                .await;

            if needs_refresh {
                paths_needing_refresh.push(relative_str);
            } else {
                skipped_count += 1;
            }
        }

        info!(
            "Found {} images needing metadata refresh, {} unchanged ({:.2}s)",
            paths_needing_refresh.len(),
            skipped_count,
            loop_start.elapsed().as_secs_f64()
        );

        // Second pass: parallel metadata extraction
        // Use Arc to share self reference across async tasks
        const PARALLEL_EXTRACTIONS: usize = 16;
        let total_to_refresh = paths_needing_refresh.len();

        if !paths_needing_refresh.is_empty() {
            let extraction_start = std::time::Instant::now();
            let refreshed_counter = Arc::new(std::sync::atomic::AtomicU32::new(0));

            // Build list of (path, mtime) tuples using pre-fetched modification times
            let paths_with_mtimes: Vec<(String, Option<SystemTime>)> = paths_needing_refresh
                .into_iter()
                .map(|path| {
                    let mtime = file_mtimes.get(&path).copied();
                    (path, mtime)
                })
                .collect();

            // Process in parallel with buffer_unordered
            let results: Vec<(String, Option<ImageMetadata>)> = stream::iter(paths_with_mtimes)
                .map(|(path, mtime)| {
                    let counter = Arc::clone(&refreshed_counter);
                    async move {
                        let extract_start = std::time::Instant::now();
                        let result = self.extract_image_metadata(&path, mtime).await.ok();

                        let extract_time = extract_start.elapsed();
                        if extract_time.as_millis() > 500 {
                            info!(
                                "Slow metadata extraction for {}: {:.2}s",
                                path,
                                extract_time.as_secs_f64()
                            );
                        }

                        // Update progress
                        let count = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        if count.is_multiple_of(50) {
                            info!("Progress: extracted {}/{}", count, total_to_refresh,);
                        }

                        (path, result)
                    }
                })
                .buffer_unordered(PARALLEL_EXTRACTIONS)
                .collect()
                .await;

            // Insert all results into cache
            for (path, metadata_opt) in results {
                if let Some(mut metadata) = metadata_opt {
                    metadata.source_times = Some(source_times(&path, &file_mtimes));
                    self.insert_metadata_with_tracking(path, metadata).await;
                    refreshed_count += 1;
                }
            }

            info!(
                "Parallel extraction completed: {} images in {:.2}s ({:.1} images/sec)",
                refreshed_count,
                extraction_start.elapsed().as_secs_f64(),
                refreshed_count as f64 / extraction_start.elapsed().as_secs_f64()
            );
        }

        info!(
            "Loop completed: {} total images in {:.2}s",
            all_image_paths.len(),
            loop_start.elapsed().as_secs_f64()
        );

        // Build the image index with all collected paths
        {
            let mut indexer = self.image_indexer.write().await;
            indexer.build_index(&all_image_paths);
            info!("Built image index with {} images", all_image_paths.len());
        }

        // Remove stale metadata cache entries (images that no longer exist)
        let removed_count = self.remove_stale_metadata_entries(&all_image_paths).await;

        // Refresh folder metadata cache
        self.refresh_folder_metadata().await?;

        // Save caches (only saves if dirty)
        self.save_metadata_cache().await?;

        let elapsed = start_time.elapsed();
        info!(
            "Metadata refresh completed in {:.2}s: {} refreshed, {} unchanged, {} removed (stale)",
            elapsed.as_secs_f64(),
            refreshed_count,
            skipped_count,
            removed_count
        );

        Ok(())
    }

    /// Refresh folder cache with metadata, contents, counts, and preview images
    /// This does a single recursive listing and pre-computes everything.
    /// This must be called before any gallery operations can succeed.
    ///
    /// Before doing an expensive refresh, this checks if the cache storage has
    /// a newer version of the cache file (e.g., from another process). If so,
    /// it reloads from storage instead of regenerating.
    pub async fn refresh_folder_cache(&self) -> Result<(), super::GalleryError> {
        self.scan_folders().await?;
        self.link_exports().await;
        Ok(())
    }

    async fn scan_folders(&self) -> Result<(), super::GalleryError> {
        use std::collections::{HashMap, HashSet};

        // Check if storage has a newer cache file before expensive refresh
        match self.folder_cache.load_if_newer(&self.cache_storage).await {
            Ok(true) => {
                self.set_folder_settings_from(self.folder_cache.read_all().await.iter());
                info!(
                    "Folder cache reloaded from storage ({} entries)",
                    self.folder_cache.len().await
                );
                return Ok(());
            }
            Ok(false) => {} // Storage not newer, proceed with refresh
            Err(e) => {
                tracing::warn!("Failed to check folder cache staleness: {}", e);
                // Continue with refresh on error
            }
        }

        info!("Refreshing folder cache (metadata, contents, counts, previews)");
        let start_time = std::time::Instant::now();

        // 1. Get all entries in a single recursive call
        let all_entries = self.source_storage.list_recursive("").await?;

        // 2. Collect all folder paths (including root)
        let mut folder_paths: HashSet<String> = HashSet::new();
        folder_paths.insert(String::new()); // root folder

        for entry in &all_entries {
            if entry.is_dir {
                folder_paths.insert(entry.path.clone());
            }
        }

        // 3. Read _folder.md for each folder and identify hidden folders
        let mut folder_metadata: HashMap<
            String,
            (Option<super::FolderMetadata>, Option<std::time::SystemTime>),
        > = HashMap::new();
        let mut hidden_folders: HashSet<String> = HashSet::new();

        for folder_path in &folder_paths {
            let metadata = self.read_folder_metadata_from_storage(folder_path).await;

            // Get the last modified time of the _folder.md file
            let folder_md_path = if folder_path.is_empty() {
                "_folder.md".to_string()
            } else {
                format!("{}/_folder.md", folder_path)
            };
            let last_modified = self
                .source_storage
                .metadata(&folder_md_path)
                .await
                .ok()
                .and_then(|m| m.last_modified);

            // Check if this folder is hidden
            if metadata.as_ref().map(|m| m.config.hidden).unwrap_or(false) {
                hidden_folders.insert(folder_path.clone());
            }

            folder_metadata.insert(folder_path.clone(), (metadata, last_modified));
        }

        self.set_folder_settings(
            folder_metadata
                .iter()
                .filter_map(|(folder, (metadata, _))| Some((folder, &metadata.as_ref()?.config))),
        );
        let shown_raws = self.shown_raws(files_in(&all_entries));
        let live_clips = self.live_clips(files_in(&all_entries));

        // 4. Build parent -> direct children mapping
        // For each folder: (subdirectory names, image paths)
        let mut folder_children: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
        // Also collect all groupable files (images + RAW) with metadata for grouping
        // Key is folder path, value is Vec<(path, modification_date, file_size)>
        let mut folder_groupable_files: HashMap<
            String,
            Vec<(String, Option<std::time::SystemTime>, u64)>,
        > = HashMap::new();
        // Track direct size per folder (sum of all non-hidden files)
        let mut folder_direct_sizes: HashMap<String, u64> = HashMap::new();

        for entry in &all_entries {
            // Get parent folder path
            let parent = if let Some(last_slash) = entry.path.rfind('/') {
                entry.path[..last_slash].to_string()
            } else {
                String::new() // root
            };

            // Get entry name
            let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);

            // Skip hidden files and markdown files
            if name.starts_with('.') || name.ends_with(".md") {
                continue;
            }

            // Get extension for checking file type
            let ext = super::grouping::get_extension(name).map(|e| e.to_lowercase());
            let is_displayable_image = self.is_media(name) || shown_raws.contains(&entry.path);
            let is_raw = ext
                .as_ref()
                .map(|e| super::grouping::is_raw_extension(e))
                .unwrap_or(false);

            let children = folder_children.entry(parent.clone()).or_default();
            if entry.is_dir {
                children.0.push(name.to_string()); // subdirectory name
            } else {
                // Track file size for all non-hidden files
                let file_size = entry.metadata.as_ref().map(|m| m.size).unwrap_or(0);
                *folder_direct_sizes.entry(parent.clone()).or_default() += file_size;

                if is_displayable_image && !live_clips.contains(&entry.path) {
                    children.1.push(entry.path.clone()); // full image path
                }
            }

            // Collect groupable files (images + RAW) for the grouping algorithm
            if is_displayable_image || is_raw {
                let mod_time = entry.metadata.as_ref().and_then(|m| m.last_modified);
                let file_size = entry.metadata.as_ref().map(|m| m.size).unwrap_or(0);
                folder_groupable_files.entry(parent).or_default().push((
                    entry.path.clone(),
                    mod_time,
                    file_size,
                ));
            }
        }

        // 5. Check if a folder is effectively hidden (it or any ancestor is hidden, or has __ prefix)
        let is_effectively_hidden = |path: &str| -> bool {
            // Check for __ prefix in any path component
            if super::grouping::path_contains_hidden_folder(path) {
                return true;
            }
            if hidden_folders.contains(path) {
                return true;
            }
            // Check ancestors
            let mut current = path;
            while let Some(last_slash) = current.rfind('/') {
                current = &current[..last_slash];
                if hidden_folders.contains(current) {
                    return true;
                }
            }
            // Check root
            hidden_folders.contains("")
        };

        // 6. Compute recursive image counts and sizes (bottom-up)
        // First, sort folders by depth (deepest first) for bottom-up processing
        let mut folders_by_depth: Vec<&String> = folder_paths.iter().collect();
        folders_by_depth.sort_by_key(|p| std::cmp::Reverse(p.matches('/').count()));

        let mut recursive_counts: HashMap<String, usize> = HashMap::new();
        let mut recursive_sizes: HashMap<String, u64> = HashMap::new();

        for folder_path in &folders_by_depth {
            if is_effectively_hidden(folder_path) {
                recursive_counts.insert((*folder_path).clone(), 0);
                recursive_sizes.insert((*folder_path).clone(), 0);
                continue;
            }

            let (subdirs, images) = folder_children
                .get(*folder_path)
                .cloned()
                .unwrap_or_default();

            // Direct values for this folder
            let direct_count = images.len();
            let direct_size = folder_direct_sizes.get(*folder_path).copied().unwrap_or(0);

            // Add values from visible subdirectories
            let (subdir_count, subdir_size): (usize, u64) = subdirs
                .iter()
                .filter_map(|subdir_name| {
                    let subdir_path = if folder_path.is_empty() {
                        subdir_name.clone()
                    } else {
                        format!("{}/{}", folder_path, subdir_name)
                    };
                    if !is_effectively_hidden(&subdir_path) {
                        Some((
                            recursive_counts.get(&subdir_path).copied().unwrap_or(0),
                            recursive_sizes.get(&subdir_path).copied().unwrap_or(0),
                        ))
                    } else {
                        None
                    }
                })
                .fold((0, 0), |(acc_count, acc_size), (count, size)| {
                    (acc_count + count, acc_size + size)
                });

            recursive_counts.insert((*folder_path).clone(), direct_count + subdir_count);
            recursive_sizes.insert((*folder_path).clone(), direct_size + subdir_size);
        }

        // 7. Select preview images for each folder (BFS with depth limit)
        let max_preview = self.config.preview.max_images;
        let max_depth = self.config.preview.max_depth;
        let max_per_folder = self.config.preview.max_per_folder;

        // Pre-build image path -> preview item data (avoids lookups in closure)
        let image_preview_data: HashMap<String, super::CachedPreviewItem> = {
            let indexer = self.image_indexer.read().await;
            let image_cache_guard = self.image_cache.read_all().await;
            let image_cache: HashMap<String, ImageMetadata> = image_cache_guard.clone();
            drop(image_cache_guard);

            folder_children
                .values()
                .flat_map(|(_, images)| images.iter())
                .map(|img_path| {
                    (
                        img_path.clone(),
                        self.build_preview_item(img_path, &indexer, &image_cache),
                    )
                })
                .collect()
        };

        let select_preview_items = |folder_path: &str| -> Vec<super::CachedPreviewItem> {
            if is_effectively_hidden(folder_path) {
                return Vec::new();
            }

            let mut rng = rng();
            let mut previews = Vec::new();
            let mut queue: std::collections::VecDeque<(String, usize)> =
                std::collections::VecDeque::new();
            queue.push_back((folder_path.to_string(), 0));

            while let Some((current_path, depth)) = queue.pop_front() {
                if previews.len() >= max_preview || depth > max_depth {
                    break;
                }

                if is_effectively_hidden(&current_path) {
                    continue;
                }

                if let Some((subdirs, images)) = folder_children.get(&current_path) {
                    // Shuffle images for variety in preview selection
                    let mut images_shuffled: Vec<_> = images.iter().collect();
                    images_shuffled.shuffle(&mut rng);

                    // Add images from this folder using pre-built preview data
                    // Limited by both max_per_folder and max_preview
                    let mut folder_count = 0;
                    for img_path in images_shuffled {
                        if previews.len() >= max_preview || folder_count >= max_per_folder {
                            break;
                        }
                        if let Some(preview_item) = image_preview_data.get(img_path) {
                            previews.push(preview_item.clone());
                            folder_count += 1;
                        }
                    }

                    // Queue subdirectories in random order for variety
                    if depth < max_depth {
                        let mut subdirs_shuffled: Vec<_> = subdirs.iter().collect();
                        subdirs_shuffled.shuffle(&mut rng);
                        for subdir_name in subdirs_shuffled {
                            let subdir_path = if current_path.is_empty() {
                                subdir_name.clone()
                            } else {
                                format!("{}/{}", current_path, subdir_name)
                            };
                            queue.push_back((subdir_path, depth + 1));
                        }
                    }
                }
            }

            previews
        };

        // 8. Build final cache entries
        let mut new_cache: HashMap<String, super::CachedFolderMetadata> = HashMap::new();

        // Get the indexer for URL building
        let indexer = self.image_indexer.read().await;

        for folder_path in &folder_paths {
            // Skip __ prefixed folders (they contain version files, not browsable content)
            // Note: folders marked hidden via _folder.md should still have cache entries
            // so they can be accessed directly - they just don't appear in listings
            if super::grouping::path_contains_hidden_folder(folder_path) {
                continue;
            }

            let (metadata, metadata_last_modified) = folder_metadata
                .get(folder_path)
                .cloned()
                .unwrap_or((None, None));

            let (subdirs, images) = folder_children
                .get(folder_path)
                .cloned()
                .unwrap_or_default();

            // Filter out hidden subdirectories from the list
            let visible_subdirs: Vec<String> = subdirs
                .into_iter()
                .filter(|subdir_name| {
                    let subdir_path = if folder_path.is_empty() {
                        subdir_name.clone()
                    } else {
                        format!("{}/{}", folder_path, subdir_name)
                    };
                    !is_effectively_hidden(&subdir_path)
                })
                .collect();

            let recursive_count = recursive_counts.get(folder_path).copied().unwrap_or(0);
            let direct_size = folder_direct_sizes.get(folder_path).copied().unwrap_or(0);
            let recursive_size = recursive_sizes.get(folder_path).copied().unwrap_or(0);
            let preview_items = select_preview_items(folder_path);

            // Build image groups for this folder
            // Collect files from this folder and any __versions subfolder
            let mut groupable_files: Vec<(String, Option<std::time::SystemTime>, u64)> = Vec::new();

            // Files directly in this folder
            if let Some(files) = folder_groupable_files.get(folder_path) {
                groupable_files.extend(files.iter().cloned());
            }

            // Files in __versions subfolder (if it exists)
            let versions_path = if folder_path.is_empty() {
                "__versions".to_string()
            } else {
                format!("{}/__versions", folder_path)
            };
            if let Some(version_files) = folder_groupable_files.get(&versions_path) {
                groupable_files.extend(version_files.iter().cloned());
            }

            // Build image groups using the grouping algorithm
            let image_groups = super::grouping::group_files(
                groupable_files.iter().map(|(p, m, s)| (p.as_str(), *m, *s)),
                &shown_raws,
                &live_clips,
                |path| {
                    indexer
                        .get_index(path)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| urlencoding::encode(path).to_string())
                },
                |url_id| self.build_thumbnail_url(url_id),
            );

            new_cache.insert(
                folder_path.clone(),
                super::CachedFolderMetadata {
                    metadata,
                    metadata_last_modified,
                    subdirectories: visible_subdirs,
                    images,
                    recursive_image_count: recursive_count,
                    direct_size,
                    recursive_size,
                    preview_items,
                    image_groups,
                },
            );
        }

        // Drop the read lock before replacing cache (we're done with indexer now)
        drop(indexer);

        self.set_folder_settings_from(new_cache.iter());

        let new_images = self.images_not_cached_yet(&new_cache).await;

        // Replace entire folder cache
        self.folder_cache.replace_all(new_cache.clone()).await;
        self.new_images.add(new_images);

        // Rebuild image index from the collected image paths
        let all_image_paths: Vec<String> = folder_children
            .values()
            .flat_map(|(_, images)| images.iter().cloned())
            .collect();

        {
            let mut indexer = self.image_indexer.write().await;
            indexer.build_index(&all_image_paths);
            debug!(
                "Rebuilt image index with {} images during folder cache refresh",
                all_image_paths.len()
            );
        }

        info!(
            "Folder cache refresh completed in {:.2}s: {} folders cached, {} images indexed",
            start_time.elapsed().as_secs_f64(),
            new_cache.len(),
            all_image_paths.len()
        );

        Ok(())
    }

    /// The images shown in these folders that the folder cache doesn't have.
    /// None when it is empty, since the server has just started then.
    async fn images_not_cached_yet(
        &self,
        folders: &std::collections::HashMap<String, super::CachedFolderMetadata>,
    ) -> Vec<String> {
        let cached = self.folder_cache.read_all().await;
        if cached.is_empty() {
            return Vec::new();
        }
        let known: std::collections::HashSet<&String> =
            cached.values().flat_map(|folder| &folder.images).collect();
        folders
            .values()
            .flat_map(|folder| {
                let hides = folder.metadata.as_ref().map(|m| &m.config);
                folder
                    .image_groups
                    .iter()
                    .map(|group| &group.primary_path)
                    .filter(move |path| !hides.is_some_and(|config| config.hides(path)))
            })
            .filter(|path| !known.contains(path))
            .cloned()
            .collect()
    }

    /// Legacy alias for refresh_folder_cache
    pub(crate) async fn refresh_folder_metadata(&self) -> Result<(), super::GalleryError> {
        self.refresh_folder_cache().await
    }

    /// Remove metadata cache entries for images that no longer exist on disk
    pub(crate) async fn remove_stale_metadata_entries(
        &self,
        current_image_paths: &[String],
    ) -> usize {
        use std::collections::HashSet;

        let current_paths: HashSet<&String> = current_image_paths.iter().collect();

        // Find stale entries (in cache but not on disk)
        let stale_paths: Vec<String> = {
            let cache = self.image_cache.read_all().await;
            cache
                .keys()
                .filter(|path| !current_paths.contains(path))
                .cloned()
                .collect()
        };

        if stale_paths.is_empty() {
            return 0;
        }

        // Remove stale entries (PersistentCache marks dirty automatically)
        let mut removed_count = 0;
        for path in &stale_paths {
            if self.image_cache.remove(path).await.is_some() {
                debug!("Removed stale metadata entry: {}", path);
                removed_count += 1;
            }
        }

        if removed_count > 0 {
            info!(
                "Removed {} stale metadata entries for deleted/moved images",
                removed_count
            );
        }

        removed_count
    }

    /// Check if a file's metadata needs to be refreshed based on modification date.
    /// Uses pre-fetched modification times from list_recursive() to avoid individual
    /// storage.metadata() calls which are slow for S3.
    async fn needs_metadata_refresh_with_mtimes(
        &self,
        relative_path: &str,
        file_mtimes: &std::collections::HashMap<String, std::time::SystemTime>,
    ) -> bool {
        // Get cached metadata
        let cache = self.image_cache.read_all().await;
        let cached = cache.get(relative_path);

        let Some(cached) = cached else {
            // No cached metadata, need to extract
            return true;
        };
        if cached.jpeg_gain_map.is_none()
            && FileExtension::from_path(relative_path).is_some_and(|ext| ext.is_jpeg())
        {
            return true;
        }

        if cached.animation_ms.is_none() && can_be_animated(relative_path) {
            return true;
        }

        if cached.live_photo_clip.is_none() && tenrankai_video::is_video_path(relative_path) {
            return true;
        }

        if cached.edited.is_none()
            && !tenrankai_video::is_video_path(relative_path)
            && (self.edited_view_in(parent_folder(relative_path))
                || self.apply_raw_edits_in(parent_folder(relative_path))
                || self.raw_processor_in(parent_folder(relative_path))
                || self.links_exports_anywhere())
        {
            return true;
        }

        let current = source_times(relative_path, file_mtimes);
        match cached.source_times {
            // Any difference counts, not only a later time: sync tools keep a
            // file's own time, so a new version can be older than the rescan.
            Some(seen) => current != seen,
            // Not from a rescan, or from before the field existed.
            None => current.into_iter().max().flatten() > cached.modification_date,
        }
    }

    /// Extract image metadata using storage abstraction.
    ///
    /// # Arguments
    /// * `relative_path` - Path to the image relative to the gallery source
    /// * `modification_date` - Pre-fetched modification date (avoids extra API call)
    pub(crate) async fn extract_image_metadata(
        &self,
        relative_path: &str,
        modification_date: Option<SystemTime>,
    ) -> Result<ImageMetadata, super::GalleryError> {
        if tenrankai_video::is_video_path(relative_path) {
            self.video_wakeup.notify_one();
            return Ok(self
                .video_image_metadata(relative_path, modification_date)
                .await);
        }

        // Get file extension
        let ext = FileExtension::from_path(relative_path);

        let raw = if super::raw_preview::is_raw(relative_path) {
            Some(self.raw_details(relative_path).await?)
        } else {
            None
        };
        let tiff = if super::tiff::is_tiff(relative_path) {
            Some(self.tiff_details(relative_path).await?)
        } else {
            None
        };

        // Read image data with format-aware optimization
        let image_data = match (&raw, &tiff) {
            (Some(raw), _) => raw.exif.clone(),
            (_, Some(tiff)) => tiff.tags.clone(),
            _ => {
                self.read_image_for_metadata(relative_path, ext.as_ref())
                    .await?
            }
        };

        // Extract EXIF data from the image bytes
        let ExifDetails {
            mut capture_date,
            camera_info: mut exif_camera_info,
            location_info: exif_location_info,
            software,
        } = self.extract_all_exif_data_from_bytes(&image_data, relative_path);

        // Get image dimensions from the data we have
        let (dimensions, transformed) = match (&raw, &tiff) {
            (Some(raw), _) => {
                capture_date = capture_date.or_else(|| raw.captured());
                exif_camera_info = exif_camera_info.or_else(|| raw.camera_info());
                (raw.dimensions, raw.transformed)
            }
            (_, Some(tiff)) => (tiff.dimensions, tiff.transformed),
            _ => self.extract_dimensions_from_bytes(&image_data, ext.as_ref().map(|e| e.as_str())),
        };

        // Get sidecar paths
        let sidecars = SidecarPaths::for_image(relative_path);

        // Check for XMP sidecar file using storage
        let xmp = self.source_storage.read_to_string(&sidecars.xmp).await.ok();
        let xmp_metadata = xmp.as_deref().and_then(parse_xmp_content);
        let raw_edits = raw
            .as_ref()
            .zip(xmp.as_deref())
            .and_then(|(raw, xmp)| raw.edits(relative_path, xmp));
        let edited = xmp.as_deref().is_some_and(xmp::has_changes)
            || xmp::embedded_xmp(&image_data).is_some_and(|xmp| xmp::has_changes(&xmp))
            || (raw.is_none() && software.as_deref().is_some_and(xmp::is_editor));

        // Load user metadata from storage (handles both .md and .toml sidecars with caching)
        let user_metadata = self
            .user_metadata_storage
            .load(relative_path)
            .await
            .ok()
            .flatten();

        // Merge metadata from all sources
        let (camera_info, location_info) = merge_metadata_sources(
            exif_camera_info,
            exif_location_info,
            xmp_metadata,
            user_metadata.as_ref(),
        );

        // Override capture date if specified in user metadata
        let capture_date = if let Some(ref um) = user_metadata
            && let Some(ref date_str) = um.capture_date
            && let Ok(dt) = DateTime::parse_from_rfc3339(date_str)
        {
            Some(SystemTime::from(dt))
        } else {
            capture_date
        };

        // Extract ICC profile name / color description from bytes
        let color_profile = match (raw, tiff) {
            (Some(raw), _) => raw.color_profile,
            (_, Some(tiff)) => tiff.color_profile,
            _ => {
                self.extract_color_profile_from_bytes(&image_data, ext.as_ref().map(|e| e.as_str()))
            }
        };

        let jpeg_gain_map = if ext.as_ref().is_some_and(FileExtension::is_jpeg) {
            Some(
                self.inspect_jpeg_gain_map(relative_path, &image_data)
                    .await?,
            )
        } else {
            None
        };

        let animation_ms = if can_be_animated(relative_path) {
            // Decodes all frames
            let duration = tokio::task::spawn_blocking(move || {
                tenrankai_image::animation_duration(&image_data)
            })
            .await?;
            Some(duration.map_or(0, |duration| duration.as_millis() as u64))
        } else {
            None
        };

        Ok(ImageMetadata {
            dimensions,
            capture_date,
            camera_info,
            location_info,
            modification_date,
            color_profile,
            preview_ready: false,
            transformed,
            jpeg_gain_map,
            animation_ms,
            live_photo_clip: None,
            edited: Some(edited),
            raw_edits,
            source_times: None,
        })
    }

    /// How long an image takes that moves in the sizes that show animations.
    /// It doesn't where faces are hidden, because only its first frame is
    /// checked.
    pub(crate) async fn animation_seconds(&self, path: &str) -> Option<f64> {
        if !can_be_animated(path) || self.hides_faces(path) {
            return None;
        }
        let cache = self.image_cache.read_all().await;
        let duration = cache.get(path)?.animation_ms.filter(|&ms| ms > 0)?;
        Some(duration as f64 / 1000.0)
    }

    pub(crate) async fn jpeg_has_gain_map(&self, path: &str) -> Result<bool, super::GalleryError> {
        if !FileExtension::from_path(path).is_some_and(|ext| ext.is_jpeg()) {
            return Ok(false);
        }

        if let Some(present) = self
            .image_cache
            .read_all()
            .await
            .get(path)
            .and_then(|metadata| metadata.jpeg_gain_map)
        {
            return Ok(present);
        }

        let header = self
            .source_storage
            .read_header(path, header_sizes::JPEG_EXIF)
            .await?;
        self.inspect_jpeg_gain_map(path, &header).await
    }

    async fn inspect_jpeg_gain_map(
        &self,
        path: &str,
        header: &[u8],
    ) -> Result<bool, super::GalleryError> {
        use tenrankai_image::formats::jpeg::JpegGainMap;

        if header.len() < header_sizes::JPEG_EXIF as usize {
            return Ok(JpegGainMap::is_present(header));
        }
        if !JpegGainMap::has_mpf(header) && JpegGainMap::has_complete_header(header) {
            return Ok(false);
        }
        if JpegGainMap::is_present(header) {
            return Ok(true);
        }

        // A large JPEG can have its MPF after other APP segments, and the
        // auxiliary image itself usually starts well after the primary header.
        let data = self.source_storage.read(path).await?;
        Ok(JpegGainMap::is_present(&data))
    }

    /// Read image data optimized for metadata extraction.
    ///
    /// Uses header-only reads for formats where metadata is at the start of the file,
    /// falling back to full reads when necessary.
    async fn read_image_for_metadata(
        &self,
        relative_path: &str,
        ext: Option<&FileExtension>,
    ) -> Result<bytes::Bytes, super::GalleryError> {
        let is_jpeg = ext.is_some_and(|e| e.is_jpeg());

        #[cfg(feature = "avif")]
        let is_avif = ext.is_some_and(|e| e.is_avif());
        #[cfg(not(feature = "avif"))]
        let is_avif = false;

        if is_jpeg {
            // JPEG EXIF is in the first 256KB
            Ok(self
                .source_storage
                .read_header(relative_path, header_sizes::JPEG_EXIF)
                .await?)
        } else if is_avif {
            // AVIF: always do full read because libavif needs the complete file
            // to decode and extract EXIF metadata. Header-only reads break EXIF extraction.
            Ok(self.source_storage.read(relative_path).await?)
        } else {
            // Other formats: full read
            Ok(self.source_storage.read(relative_path).await?)
        }
    }

    fn extract_dimensions_from_bytes(
        &self,
        image_data: &[u8],
        ext: Option<&str>,
    ) -> ((u32, u32), bool) {
        #[cfg(feature = "avif")]
        if tenrankai_image::is_avif_format(image_data)
            && let Some(header) = super::image_processing::formats::avif::parse_header(image_data)
        {
            return ((header.width, header.height), header.transformed);
        }

        #[cfg(feature = "heif")]
        if matches!(ext, Some("heic") | Some("heif"))
            && let Some(dimensions) =
                tenrankai_image::formats::heif::extract_dimensions_from_bytes(image_data)
        {
            return (dimensions, false);
        }

        #[cfg(not(feature = "heif"))]
        let _ = ext;

        tenrankai_image::oriented_dimensions(image_data).unwrap_or(((0, 0), false))
    }

    /// Extract color profile name from image bytes
    fn extract_color_profile_from_bytes(
        &self,
        image_data: &[u8],
        ext: Option<&str>,
    ) -> Option<String> {
        match ext {
            Some("jpg") | Some("jpeg") => {
                if let Some(icc_data) =
                    super::image_processing::extract_icc_profile_from_jpeg_bytes(image_data)
                {
                    super::image_processing::extract_icc_profile_name(&icc_data)
                } else {
                    None
                }
            }
            Some("png") => {
                if let Some(icc_data) =
                    super::image_processing::extract_icc_profile_from_png_bytes(image_data)
                {
                    super::image_processing::extract_icc_profile_name(&icc_data)
                } else {
                    None
                }
            }
            #[cfg(feature = "avif")]
            Some("avif") => {
                // For AVIF files, generate a descriptive color space string
                super::image_processing::extract_avif_color_description_from_bytes(image_data)
            }
            #[cfg(feature = "heif")]
            Some("heic") | Some("heif") => {
                // For HEIC/HEIF files, extract ICC profile or generate color description
                tenrankai_image::formats::heif::extract_color_description_from_bytes(image_data)
            }
            _ => None,
        }
    }

    pub(crate) async fn insert_metadata_with_tracking(
        &self,
        path: String,
        metadata: ImageMetadata,
    ) {
        // PersistentCache handles dirty tracking automatically
        self.set_raw_edits(&path, metadata.raw_edits.as_ref());
        self.set_live_photo_clip(&path, metadata.live_photo_clip == Some(true));
        self.image_cache.insert(path, metadata).await;
    }
}

fn files_in(entries: &[StorageEntry]) -> impl Iterator<Item = &str> + Clone {
    entries
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.path.as_str())
}

fn source_times(
    relative_path: &str,
    file_mtimes: &std::collections::HashMap<String, SystemTime>,
) -> SourceTimes {
    let sidecars = SidecarPaths::for_image(relative_path);
    [
        relative_path,
        &sidecars.xmp,
        &sidecars.markdown_full,
        &sidecars.markdown_replaced,
    ]
    .map(|path| file_mtimes.get(path).copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FilesystemStorage;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn create_test_storage(dir: &str) -> crate::storage::DynStorage {
        let path = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&path).ok();
        Arc::new(FilesystemStorage::new(path))
    }

    #[tokio::test]
    async fn the_scan_leaves_out_hidden_files() {
        let directory = tempfile::TempDir::new().unwrap();
        let photos = directory.path().join("photos");
        std::fs::create_dir_all(photos.join("trip")).unwrap();
        for name in ["trip/a.png", "trip/._a.png", ".b.png"] {
            image::RgbImage::new(4, 4).save(photos.join(name)).unwrap();
        }
        let cache = directory.path().join("cache");
        let gallery = Gallery::new(
            crate::GallerySystemConfig::default(),
            create_test_storage(photos.to_str().unwrap()),
            create_test_storage(cache.to_str().unwrap()),
        );
        gallery.refresh_all_metadata().await.unwrap();

        let cache = gallery.image_cache.read_all().await;
        assert_eq!(cache.keys().collect::<Vec<_>>(), ["trip/a.png"]);
    }

    #[tokio::test]
    #[ignore = "requires specific test image that isn't in repository"]
    async fn test_location_extraction_a7c5795() {
        // Create a test gallery instance
        let gallery_config = crate::GallerySystemConfig {
            name: "test".to_string(),
            url_prefix: "/gallery".to_string(),
            source_directory: "photos".to_string(),
            cache_directory: "test_cache".to_string(),
            cache_refresh_interval_minutes: Some(60),
            ..Default::default()
        };

        let source_storage = create_test_storage(&gallery_config.source_directory);
        let cache_storage = create_test_storage(&gallery_config.cache_directory);
        let gallery = Gallery::new(gallery_config, source_storage, cache_storage);

        // Test the specific image
        let image_path = PathBuf::from("photos/landscapes/_A7C5795.jpg");
        let relative_path = "landscapes/_A7C5795.jpg";

        // First check if file exists
        if !image_path.exists() {
            println!("Working directory: {:?}", std::env::current_dir().unwrap());
            println!("Looking for file at: {:?}", image_path);
            panic!("Test image file not found");
        }

        // Extract EXIF data
        println!("Extracting EXIF data from: {:?}", image_path);

        // Read image data
        let image_data = std::fs::read(&image_path).expect("Failed to read image file");

        // Try parsing with rexif directly to debug
        let (result, warnings) = rexif::parse_buffer_quiet(&image_data);
        if !warnings.is_empty() {
            println!("EXIF warnings: {:?}", warnings);
        }
        match result {
            Ok(exif_data) => {
                println!("Successfully parsed EXIF data");
                println!("Number of EXIF entries: {}", exif_data.entries.len());

                // Look for GPS tags
                for entry in &exif_data.entries {
                    if entry.tag.to_string().contains("GPS") {
                        println!("GPS Tag: {:?} = {:?}", entry.tag, entry.value_more_readable);
                    }
                }
            }
            Err(e) => {
                println!("Failed to parse EXIF data: {}", e);
            }
        }

        let ExifDetails {
            camera_info,
            location_info,
            ..
        } = gallery.extract_all_exif_data_from_bytes(&image_data, relative_path);

        // Verify GPS coordinates were extracted
        assert!(
            location_info.is_some(),
            "Location info should be extracted from _A7C5795.jpg"
        );

        if let Some(location) = location_info {
            // Print the extracted coordinates for verification
            println!("Extracted GPS coordinates:");
            println!("  Latitude: {}", location.latitude);
            println!("  Longitude: {}", location.longitude);
            println!("  Google Maps URL: {}", location.google_maps_url);
            println!("  Apple Maps URL: {}", location.apple_maps_url);

            // Basic sanity checks for coordinates
            assert!(
                location.latitude >= -90.0 && location.latitude <= 90.0,
                "Latitude should be between -90 and 90"
            );
            assert!(
                location.longitude >= -180.0 && location.longitude <= 180.0,
                "Longitude should be between -180 and 180"
            );

            // Check that map URLs are properly formatted
            assert!(
                location
                    .google_maps_url
                    .contains(&location.latitude.to_string())
            );
            assert!(
                location
                    .google_maps_url
                    .contains(&location.longitude.to_string())
            );
            assert!(
                location
                    .apple_maps_url
                    .contains(&location.latitude.to_string())
            );
            assert!(
                location
                    .apple_maps_url
                    .contains(&location.longitude.to_string())
            );
        }

        // Also check camera info was extracted
        if let Some(camera) = camera_info {
            println!("\nExtracted camera info:");
            println!("  Make: {:?}", camera.camera_make);
            println!("  Model: {:?}", camera.camera_model);
            println!("  ISO: {:?}", camera.iso);
            println!("  Aperture: {:?}", camera.aperture);
            println!("  Shutter Speed: {:?}", camera.shutter_speed);
            println!("  Focal Length: {:?}", camera.focal_length);
        }
    }

    #[test]
    #[ignore = "requires specific test image that isn't in repository"]
    fn test_exif_extraction() {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let path = std::path::Path::new(&manifest)
            .parent()
            .unwrap()
            .join("photos/landscapes/_A7C5795.jpg");
        let data = std::fs::read(&path).expect("reference image");
        let exif = rexif::parse_buffer(&data).expect("EXIF parse");

        // Camera info
        let camera = extract_camera_info(&exif).expect("should extract camera info");
        assert_eq!(camera.camera_make.as_deref(), Some("SONY"));
        assert_eq!(camera.camera_model.as_deref(), Some("ILCE-7CR"));
        assert_eq!(camera.lens_model.as_deref(), Some("FE 24-50mm F2.8 G"));
        assert_eq!(camera.iso, Some(500));
        assert_eq!(camera.aperture.as_deref(), Some("f/4.0"));
        assert_eq!(camera.shutter_speed.as_deref(), Some("1/100 s"));
        assert!(
            camera.focal_length.as_deref().unwrap().starts_with("41"),
            "focal length should start with 41, got {:?}",
            camera.focal_length
        );

        // Capture date (2025:05:25 19:20:59 from EXIF)
        let capture_date = extract_capture_date(&exif).expect("should extract capture date");
        let datetime: DateTime<Utc> = capture_date.into();
        assert_eq!(datetime.format("%Y-%m-%d").to_string(), "2025-05-25");

        // Location info (this image has GPS data)
        if let Some(location) = extract_location_info(&exif) {
            assert!(
                location.latitude >= -90.0 && location.latitude <= 90.0,
                "latitude out of range: {}",
                location.latitude
            );
            assert!(
                location.longitude >= -180.0 && location.longitude <= 180.0,
                "longitude out of range: {}",
                location.longitude
            );
            assert!(
                location
                    .google_maps_url
                    .starts_with("https://maps.google.com/")
            );
            assert!(
                location
                    .apple_maps_url
                    .starts_with("https://maps.apple.com/")
            );
        }
    }
}
