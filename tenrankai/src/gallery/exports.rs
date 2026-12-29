//! Finds the edited images in other folders that were made from a RAW file.

use super::core::parent_folder;
use super::grouping::{extract_base_name, listed_folder};
use super::raw_preview::is_raw;
use super::{Gallery, ImageInfo, LinkedImage, RawFileInfo};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::UNIX_EPOCH;

#[derive(Debug, Default)]
pub(crate) struct ExportLinks {
    /// For each original: its exports, the best one first
    exports: HashMap<String, Vec<String>>,
    /// For each export: the nearest original
    originals: HashMap<String, String>,
}

#[derive(Debug, Clone, Default)]
struct Photo {
    path: String,
    camera: Option<String>,
    second: u64,
    area: u64,
}

impl Photo {
    fn name(&self) -> String {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        extract_base_name(name).to_lowercase()
    }
}

/// Whether `name` has `original` in it as a word: "IMG_1234-2" and
/// "Trip IMG_1234" are made from "IMG_1234", but "IMG_12345" isn't.
fn is_named_after(name: &str, original: &str) -> bool {
    !original.is_empty()
        && name.match_indices(original).any(|(start, _)| {
            !name[..start].ends_with(char::is_alphanumeric)
                && !name[start + original.len()..].starts_with(char::is_alphanumeric)
        })
}

fn shared_folders(a: &str, b: &str) -> usize {
    parent_folder(a)
        .split('/')
        .zip(parent_folder(b).split('/'))
        .take_while(|(a, b)| a == b)
        .count()
}

/// An export has the name of its original, and the same camera and second.
/// The time alone is not enough: many cameras take several photos a second.
fn find_links(originals: &[Photo], exports: &[Photo]) -> ExportLinks {
    let mut by_second: HashMap<u64, Vec<(&Photo, String)>> = HashMap::new();
    for original in originals {
        by_second
            .entry(original.second)
            .or_default()
            .push((original, original.name()));
    }
    let mut exports: Vec<_> = exports.iter().collect();
    exports.sort_by_key(|export| (Reverse(export.area), &export.path));
    let mut links = ExportLinks::default();
    for export in exports {
        let name = export.name();
        let found: Vec<_> = by_second
            .get(&export.second)
            .into_iter()
            .flatten()
            .filter(|(original, original_name)| {
                let same_camera = match (&original.camera, &export.camera) {
                    (Some(original), Some(export)) => original.eq_ignore_ascii_case(export),
                    _ => true,
                };
                same_camera && is_named_after(&name, original_name)
            })
            .map(|(original, _)| &original.path)
            .collect();
        for original in &found {
            links
                .exports
                .entry(original.to_string())
                .or_default()
                .push(export.path.clone());
        }
        let nearest = found.into_iter().min_by_key(|original| {
            (
                Reverse(shared_folders(original, &export.path)),
                original.as_str(),
            )
        });
        if let Some(original) = nearest {
            links
                .originals
                .insert(export.path.clone(), original.clone());
        }
    }
    links
}

impl Gallery {
    /// Call this when the images or their metadata may have changed.
    pub(crate) async fn link_exports(&self) {
        let links = if self.links_exports_anywhere() {
            self.find_export_links().await
        } else {
            ExportLinks::default()
        };
        *self.export_links.write().unwrap_or_else(|e| e.into_inner()) = links;
    }

    async fn find_export_links(&self) -> ExportLinks {
        // The images in folders that are listed, and whether each has a RAW file
        let mut images = Vec::new();
        {
            let folders = self.folder_cache.read_all().await;
            let mut queue = vec![String::new()];
            while let Some(path) = queue.pop() {
                let Some(folder) = folders.get(&path) else {
                    continue;
                };
                queue.extend(folder.subdirectories.iter().map(|name| {
                    if path.is_empty() {
                        name.clone()
                    } else {
                        format!("{path}/{name}")
                    }
                }));
                let config = folder.metadata.as_ref().map(|metadata| &metadata.config);
                for group in &folder.image_groups {
                    let image = &group.primary_path;
                    if !config.is_some_and(|config| config.hides(image)) {
                        let has_raw = is_raw(image) || !group.raw_files.is_empty();
                        images.push((image.clone(), has_raw));
                    }
                }
            }
        }
        let (mut originals, mut exports) = (Vec::new(), Vec::new());
        {
            let cache = self.image_cache.read_all().await;
            for (path, has_raw) in images {
                let Some(metadata) = cache.get(&path) else {
                    continue;
                };
                let Some(second) = metadata
                    .capture_date
                    .and_then(|date| date.duration_since(UNIX_EPOCH).ok())
                else {
                    continue;
                };
                let wanted = if has_raw {
                    self.link_exports_in(parent_folder(&path))
                } else {
                    metadata.edited == Some(true)
                };
                if !wanted {
                    continue;
                }
                let photo = Photo {
                    path,
                    camera: metadata
                        .camera_info
                        .as_ref()
                        .and_then(|camera| camera.camera_model.clone()),
                    second: second.as_secs(),
                    area: u64::from(metadata.dimensions.0) * u64::from(metadata.dimensions.1),
                };
                if has_raw {
                    originals.push(photo);
                } else {
                    exports.push(photo);
                }
            }
        }
        tokio::task::spawn_blocking(move || find_links(&originals, &exports))
            .await
            .unwrap_or_default()
    }

    async fn can_see_image(&self, path: &str, user: Option<&str>) -> bool {
        let folder = listed_folder(parent_folder(path));
        match self.resolve_folder_permissions(&folder, user).await {
            Ok(permissions) => permissions.can_view && !self.hides_image(path, &permissions).await,
            Err(_) => false,
        }
    }

    async fn exports_for(&self, path: &str, user: Option<&str>) -> Vec<String> {
        let exports = {
            let links = self.export_links.read().unwrap_or_else(|e| e.into_inner());
            links.exports.get(path).cloned().unwrap_or_default()
        };
        let mut visible = Vec::new();
        for export in exports {
            if self.can_see_image(&export, user).await {
                visible.push(export);
            }
        }
        visible
    }

    /// Whether [`Self::export_shown_for`] finds one for people who may see all
    pub(crate) fn has_export_to_show(&self, raw: &str) -> bool {
        let links = self.export_links.read().unwrap_or_else(|e| e.into_inner());
        links.exports.get(raw).is_some_and(|exports| {
            exports.iter().any(|export| {
                parent_folder(export) != parent_folder(raw) && !self.hides_faces(export)
            })
        })
    }

    /// The export to show in place of the preview in a RAW file, for a user
    /// who may see it. One in the same folder is in the same list already.
    pub(crate) async fn export_shown_for(&self, raw: &str, user: Option<&str>) -> Option<String> {
        if !is_raw(raw) || self.hides_faces(raw) {
            return None;
        }
        let folder = parent_folder(raw);
        for export in self.exports_for(raw, user).await {
            if parent_folder(&export) == folder || self.hides_faces(&export) {
                continue;
            }
            let ready = !self.is_pregeneration_enabled()
                || self
                    .image_cache
                    .get(&export)
                    .await
                    .is_some_and(|metadata| metadata.preview_ready);
            if ready {
                return Some(export);
            }
        }
        None
    }

    async fn linked_image(&self, path: &str) -> LinkedImage {
        let folder = parent_folder(path);
        let title = self
            .get_cached_folder_data(folder)
            .await
            .and_then(|cached| cached.metadata.as_ref().and_then(Self::folder_title))
            .unwrap_or_else(|| folder.rsplit('/').next().unwrap_or_default().to_string());
        LinkedImage {
            path: self.build_url_identifier(path).await,
            folder: title,
        }
    }

    /// Add what `user` may know about the exports or the original of an
    /// image, and show the export of a RAW file.
    pub(crate) async fn add_export_links(
        &self,
        image: &mut ImageInfo,
        path: &str,
        user: Option<&str>,
        can_download_raw: bool,
    ) {
        for export in self.exports_for(path, user).await {
            image.exports.push(self.linked_image(&export).await);
        }
        let original = {
            let links = self.export_links.read().unwrap_or_else(|e| e.into_inner());
            links.originals.get(path).cloned()
        };
        if let Some(original) = original
            && self.can_see_image(&original, user).await
        {
            image.original = Some(self.linked_image(&original).await);
        }
        let Some(export) = self.export_shown_for(path, user).await else {
            return;
        };
        let Ok(metadata) = self.get_image_metadata_cached(&export).await else {
            return;
        };
        let id = self.build_url_identifier(&export).await;
        image.thumbnail_url = self.build_thumbnail_url(&id);
        image.gallery_url = self.build_gallery_url(&id);
        image.medium_url = self.build_medium_url(&id);
        image.dimensions = metadata.dimensions;
        image.color_profile = image.color_profile.take().and(metadata.color_profile);
        image.shows_export = true;
        image.approximate_edits = false;
        if can_download_raw && image.raw_files.is_none() {
            image.raw_files = Some(vec![RawFileInfo {
                path: path.to_string(),
                format: path.rsplit('.').next().unwrap_or_default().to_lowercase(),
                file_size: image.file_size,
                download_url: Some(format!("{}/_raw/{path}", self.config.url_prefix)),
            }]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ImageMetadata;
    use super::*;
    use crate::permissions::{PermissionConfig, Role, RolePermissions};
    use crate::storage::FilesystemStorage;
    use std::sync::Arc;
    use std::time::Duration;

    fn photo(path: &str, second: u64, area: u64) -> Photo {
        Photo {
            path: path.to_string(),
            camera: Some("X10".to_string()),
            second,
            area,
        }
    }

    #[test]
    fn names_that_come_from_the_original() {
        for name in ["img_1234", "img_1234-2", "img_1234-edit", "trip img_1234"] {
            assert!(is_named_after(name, "img_1234"), "{name}");
        }
        for name in ["img_12345", "ximg_1234", "img_123", "pier"] {
            assert!(!is_named_after(name, "img_1234"), "{name}");
        }
        assert!(!is_named_after("img", ""));
    }

    #[test]
    fn links_need_the_same_name_second_and_camera() {
        let originals = [
            photo("trip/IMG_1.CR2", 10, 0),
            photo("backup/IMG_1.CR2", 10, 0),
            photo("trip/IMG_2.CR2", 10, 0),
            photo("other/IMG_1.CR2", 99, 0),
        ];
        let mut other_camera = photo("trip/export/IMG_2.jpg", 10, 9);
        other_camera.camera = Some("X20".to_string());
        let exports = [
            photo("trip/export/small/IMG_1.jpg", 10, 100),
            photo("trip/export/IMG_1-2.jpg", 10, 5000),
            photo("trip/export/sunset.jpg", 10, 5000),
            other_camera,
        ];
        let links = find_links(&originals, &exports);
        let both = [
            "trip/export/IMG_1-2.jpg".to_string(),
            "trip/export/small/IMG_1.jpg".to_string(),
        ];
        assert_eq!(links.exports["trip/IMG_1.CR2"], both);
        assert_eq!(links.exports["backup/IMG_1.CR2"], both);
        assert_eq!(links.exports.len(), 2);
        assert_eq!(links.originals.len(), 2);
        assert_eq!(links.originals["trip/export/IMG_1-2.jpg"], "trip/IMG_1.CR2");
    }

    fn metadata(second: u64, width: u32, edited: bool) -> ImageMetadata {
        ImageMetadata {
            dimensions: (width, width),
            capture_date: Some(UNIX_EPOCH + Duration::from_secs(second)),
            camera_info: None,
            location_info: None,
            modification_date: None,
            color_profile: None,
            preview_ready: false,
            transformed: false,
            jpeg_gain_map: Some(false),
            animation_ms: None,
            live_photo_clip: None,
            edited: Some(edited),
            raw_edits: None,
            source_times: None,
        }
    }

    /// A RAW file with an export in another folder, which has this `_folder.md`
    async fn gallery(export_folder: &str, link_exports: bool) -> (Gallery, tempfile::TempDir) {
        let directory = tempfile::TempDir::new().unwrap();
        let photos = directory.path().join("photos");
        std::fs::create_dir_all(photos.join("trip")).unwrap();
        std::fs::create_dir_all(photos.join("exports")).unwrap();
        for file in ["trip/IMG_1.CR2", "trip/IMG_2.CR2", "exports/IMG_1.jpg"] {
            std::fs::write(photos.join(file), "photo").unwrap();
        }
        std::fs::write(photos.join("exports/_folder.md"), export_folder).unwrap();
        let viewer = Role::new(
            "viewer".to_string(),
            RolePermissions {
                can_view: true,
                ..Default::default()
            },
        );
        let config = crate::GallerySystemConfig {
            name: "main".to_string(),
            url_prefix: "/gallery".to_string(),
            show_raw: true,
            link_exports,
            permissions: PermissionConfig {
                public_role: Some("viewer".to_string()),
                roles: HashMap::from([("viewer".to_string(), viewer)]),
                ..Default::default()
            },
            ..Default::default()
        };
        let cache = Arc::new(FilesystemStorage::new(directory.path().join("cache")));
        let gallery = Gallery::new(config, Arc::new(FilesystemStorage::new(photos)), cache);
        for (path, metadata) in [
            ("trip/IMG_1.CR2", metadata(10, 100, false)),
            ("trip/IMG_2.CR2", metadata(20, 100, false)),
            ("exports/IMG_1.jpg", metadata(10, 900, true)),
        ] {
            gallery.image_cache.insert(path.to_string(), metadata).await;
        }
        gallery.refresh_folder_cache().await.unwrap();
        (gallery, directory)
    }

    #[tokio::test]
    async fn a_raw_file_appears_with_its_export() {
        let (gallery, _directory) = gallery("", true).await;
        let items = gallery.scan_directory("trip").await.unwrap();
        let picture = |name: &str| {
            let item = items.iter().find(|item| item.path == name).unwrap();
            (item.gallery_url.clone().unwrap(), item.dimensions)
        };
        let (url, dimensions) = picture("trip/IMG_1.CR2");
        assert!(url.contains("exports/IMG_1.jpg"), "{url}");
        assert_eq!(dimensions, Some((900, 900)));
        let (url, dimensions) = picture("trip/IMG_2.CR2");
        assert!(url.contains("trip/IMG_2.CR2"), "{url}");
        assert_eq!(dimensions, Some((100, 100)));

        let raw = gallery.get_image_info("trip/IMG_1.CR2").await.unwrap();
        assert!(raw.shows_export && raw.medium_url.contains("exports/IMG_1.jpg"));
        assert_eq!(raw.exports[0].path, "exports/IMG_1.jpg");
        assert_eq!(raw.exports[0].folder, "exports");
        assert!(raw.raw_files.is_none());
        let export = gallery.get_image_info("exports/IMG_1.jpg").await.unwrap();
        assert_eq!(export.original.unwrap().path, "trip/IMG_1.CR2");
    }

    #[tokio::test]
    async fn an_export_that_someone_may_not_see_stays_secret() {
        for folder in [
            "+++\n[permissions]\npublic_role = \"none\"\n+++\n",
            "+++\nhidden = true\n+++\n",
            "+++\nhidden_images = [\"IMG_1.jpg\"]\n+++\n",
        ] {
            let (gallery, _directory) = gallery(folder, true).await;
            let items = gallery.scan_directory("trip").await.unwrap();
            assert!(
                items
                    .iter()
                    .all(|item| !item.gallery_url.as_ref().unwrap().contains("exports")),
                "{folder}"
            );
            let raw = gallery.get_image_info("trip/IMG_1.CR2").await.unwrap();
            assert!(raw.exports.is_empty() && !raw.shows_export, "{folder}");
            assert_eq!(raw.dimensions, (100, 100), "{folder}");
        }
    }

    #[tokio::test]
    async fn exports_are_not_shown_where_faces_are_hidden_or_the_setting_is_off() {
        for (folder, link_exports) in [("+++\nhide_faces = true\n+++\n", true), ("", false)] {
            let (gallery, _directory) = gallery(folder, link_exports).await;
            let raw = gallery.get_image_info("trip/IMG_1.CR2").await.unwrap();
            assert!(!raw.shows_export, "{folder}");
            assert_eq!(raw.exports.len(), usize::from(link_exports));
        }
    }
}
