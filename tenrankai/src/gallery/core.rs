use super::grouping::{get_extension, is_raw_extension};
use super::{Gallery, GalleryError, GalleryItem, ImageInfo};
use crate::metadata_storage::{WordMatch, has_word, normalize_text};
use pulldown_cmark::{Parser, html};
use std::path::Path as StdPath;
use std::time::SystemTime;
use tenrankai_storage::STAGING_PREFIX;
use tracing::debug;

/// The folder that holds `path`, or "" for the gallery root.
pub(crate) fn parent_folder(path: &str) -> &str {
    path.rfind('/').map_or("", |slash| &path[..slash])
}

/// An image that a user may view, for pages with images from many folders
struct ViewableImage {
    folder: String,
    path: String,
    show_date: bool,
    /// Which of its metadata the user may see
    places: WordMatch,
    /// Titles of its folder and the ones above, in lower case. Without the
    /// folders that the user may not view.
    folder_titles: std::sync::Arc<str>,
    /// Extensions of its RAW files, if the user may download them
    raw_formats: Vec<String>,
}

/// The types in a search, such as "gif" for `type:gif`, and the rest of it
fn split_types(query: &str) -> (Vec<String>, String) {
    let mut types = Vec::new();
    let mut rest = Vec::new();
    for part in query.split_whitespace() {
        match part.split_once(':') {
            Some((key, kind)) if key.eq_ignore_ascii_case("type") && !kind.is_empty() => {
                types.push(kind.to_lowercase());
            }
            _ => rest.push(part),
        }
    }
    (types, rest.join(" "))
}

/// One name for extensions that mean the same format
fn format_name(extension: &str) -> &str {
    match extension {
        "jpeg" => "jpg",
        "heif" => "heic",
        other => other,
    }
}

/// Folders that a user may view, with their titles
type FolderTitles = std::collections::HashMap<String, String>;

/// What a search finds
#[derive(Default)]
pub(crate) struct Found {
    pub images: Vec<GalleryItem>,
    /// The folder that was searched after the ones above it, each with its
    /// title. Empty when it was the whole gallery.
    pub within: Vec<(String, String)>,
    /// Folders to narrow the search to
    pub folders: Vec<FoundFolder>,
    /// How many images there are in the whole gallery
    pub total: usize,
}

pub(crate) struct FoundFolder {
    pub path: String,
    pub title: String,
    /// Images in it and in the folders below
    pub count: usize,
}

/// `folder` and the folders above it, outermost first
fn folder_and_parents(folder: &str) -> impl Iterator<Item = &str> {
    folder
        .match_indices('/')
        .map(|(at, _)| &folder[..at])
        .chain((!folder.is_empty()).then_some(folder))
}

fn is_in_folder(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The folders right below `within` that have some of these images. When one
/// of them has all, the ones below that.
fn folders_with_images(
    images: &[ViewableImage],
    within: &str,
    titles: &FolderTitles,
) -> Vec<FoundFolder> {
    let mut within = within;
    loop {
        let mut counts = std::collections::BTreeMap::new();
        for image in images {
            let below = folder_and_parents(&image.folder)
                .find(|path| path.len() > within.len() && titles.contains_key(*path));
            if let Some(path) = below {
                *counts.entry(path).or_insert(0) += 1;
            }
        }
        if let Some((path, count)) = counts.first_key_value()
            && *count == images.len()
        {
            within = *path;
            continue;
        }
        let mut folders: Vec<_> = counts
            .into_iter()
            .map(|(path, count)| FoundFolder {
                path: path.to_string(),
                title: titles[path].clone(),
                count,
            })
            .collect();
        folders.sort_by_key(|folder| std::cmp::Reverse(folder.count));
        return folders;
    }
}

impl ViewableImage {
    fn metadata_path(&self) -> String {
        super::grouping::canonical_metadata_path(&self.path)
    }
}

impl Gallery {
    pub async fn scan_directory(
        &self,
        relative_path: &str,
    ) -> Result<Vec<GalleryItem>, GalleryError> {
        self.scan_directory_with_user(relative_path, None).await
    }

    pub async fn scan_directory_with_user(
        &self,
        relative_path: &str,
        user: Option<&str>,
    ) -> Result<Vec<GalleryItem>, GalleryError> {
        debug!("Scanning directory: {:?}", relative_path);

        // Use cached folder data (cache is mandatory, populated on startup)
        let cached = self
            .get_cached_folder_data(relative_path)
            .await
            .ok_or_else(|| {
                tracing::debug!("Folder '{}' not found in cache", relative_path);
                GalleryError::NotFound(format!("Folder not found: {}", relative_path))
            })?;

        self.build_gallery_items_from_cache(relative_path, &cached, user)
            .await
    }

    /// Build gallery items from cached folder data (fast path - no S3 calls)
    async fn build_gallery_items_from_cache(
        &self,
        relative_path: &str,
        cached: &super::CachedFolderMetadata,
        user: Option<&str>,
    ) -> Result<Vec<GalleryItem>, GalleryError> {
        let mut items = Vec::new();

        // Pre-compute set of ready images
        let ready_images: Option<std::collections::HashSet<String>> =
            if self.is_pregeneration_enabled() {
                let cache = self.image_cache.read_all().await;
                Some(
                    cache
                        .iter()
                        .filter(|(path, m)| m.preview_ready || tenrankai_video::is_video_path(path))
                        .map(|(k, _)| k.clone())
                        .collect(),
                )
            } else {
                None
            };

        // A folder's image count and preview images cover everything below it,
        // which can include folders this user may not view.
        let mut viewable_folders: std::collections::HashMap<String, bool> =
            std::collections::HashMap::new();

        // Add subdirectories from cache
        for subdir_name in &cached.subdirectories {
            let subdir_path = if relative_path.is_empty() {
                subdir_name.clone()
            } else {
                format!("{}/{}", relative_path, subdir_name)
            };

            // Get cached data for this subdirectory
            let subdir_cached = self.get_cached_folder_data(&subdir_path).await;

            let (display_name, description, _description_markdown) =
                if let Some(ref sc) = subdir_cached {
                    Self::extract_folder_display_info(sc.metadata.clone())
                } else {
                    (None, None, None)
                };

            let item_count = self
                .count_viewable_images(
                    &subdir_path,
                    user,
                    ready_images.as_ref(),
                    &mut viewable_folders,
                )
                .await;

            let preview_items = subdir_cached
                .map(|cached| cached.preview_items)
                .unwrap_or_default();
            let preview_images: Vec<String> = self
                .viewable_preview_items(preview_items, user, &mut viewable_folders)
                .await
                .into_iter()
                .filter(|item| {
                    ready_images
                        .as_ref()
                        .is_none_or(|ready| ready.contains(&item.path))
                })
                .map(|item| item.thumbnail_url)
                .collect();

            items.push(GalleryItem {
                media_kind: "directory",
                video: None,
                label: subdir_name.clone(),
                display_name,
                description,
                path: subdir_path,
                file_path: None,
                parent_path: Some(relative_path.to_string()),
                is_directory: true,
                thumbnail_url: None,
                gallery_url: None,
                preview_images: Some(preview_images),
                item_count: Some(item_count),
                dimensions: None,
                capture_date: None,
                is_new: false,
                animation_seconds: None,
                edited: None,
                user_metadata: None,
            });
        }

        // Add images from cache
        // Use image_groups if available (shows only primary images), otherwise fall back to flat list
        let image_paths: Vec<&str> = if !cached.image_groups.is_empty() {
            // Only show primary images from each group
            cached
                .image_groups
                .iter()
                .map(|g| g.primary_path.as_str())
                .collect()
        } else {
            // Fall back to flat image list for backward compatibility
            cached.images.iter().map(|s| s.as_str()).collect()
        };

        // Filter out non-ready images when pregeneration is enabled
        let image_paths: Vec<&str> = if let Some(ref ready) = ready_images {
            image_paths
                .into_iter()
                .filter(|path| tenrankai_video::is_video_path(path) || ready.contains(*path))
                .collect()
        } else {
            image_paths
        };

        let folder_config = cached.metadata.as_ref().map(|m| &m.config);
        let can_see_hidden = crate::permissions::PermissionResolver::new(
            &self.config.permissions,
            folder_config.map(|config| &config.permissions),
        )
        .resolve_user_permissions(user)
        .unwrap_or_default()
        .can_see_hidden;
        let image_paths = image_paths.into_iter().filter(|path| {
            can_see_hidden || !folder_config.is_some_and(|config| config.hides(path))
        });

        for image_path in image_paths {
            // Load user metadata based on permissions
            // Use canonical path so all versions share the same metadata
            let canonical_path = super::grouping::canonical_metadata_path(image_path);
            let user_metadata = if user.is_some() {
                let folder_metadata = cached.metadata.as_ref();
                let resolver = crate::permissions::PermissionResolver::new(
                    &self.config.permissions,
                    folder_metadata.map(|m| &m.config.permissions),
                );
                let permissions = resolver.resolve_user_permissions(user).unwrap_or_default();

                if permissions.can_read_metadata {
                    self.user_metadata_storage
                        .load(&canonical_path)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                }
            } else {
                None
            };

            items.push(
                self.build_image_item(image_path, relative_path, user_metadata, user)
                    .await,
            );
        }

        // Sort items using folder config for sort order
        let folder_config = cached.metadata.as_ref().map(|m| &m.config);
        self.sort_gallery_items(&mut items, folder_config);

        self.number_image_names(&mut items);

        let resolver = crate::permissions::PermissionResolver::new(
            &self.config.permissions,
            cached.metadata.as_ref().map(|m| &m.config.permissions),
        );
        if !resolver
            .resolve_user_permissions(user)
            .unwrap_or_default()
            .can_see_exact_dates
        {
            for item in &mut items {
                if item.media_kind == "video" {
                    item.capture_date = None;
                }
            }
        }

        debug!(
            "Built {} items from cache ({} directories, {} images)",
            items.len(),
            items.iter().filter(|i| i.is_directory).count(),
            items.iter().filter(|i| !i.is_directory).count()
        );

        Ok(items)
    }

    async fn build_image_item(
        &self,
        image_path: &str,
        folder_path: &str,
        user_metadata: Option<crate::metadata_storage::ImageUserMetadata>,
        user: Option<&str>,
    ) -> GalleryItem {
        let url_identifier = self.build_url_identifier(image_path).await;
        let export = self.export_shown_for(image_path, user).await;
        let picture = match &export {
            Some(export) => self.build_url_identifier(export).await,
            None => url_identifier.clone(),
        };
        let thumbnail_url = self.build_thumbnail_url(&picture);
        let gallery_url = self.build_gallery_url(&picture);

        let (dimensions, capture_date, modification_date, edited) = {
            let cache = self.image_cache.read_all().await;
            let export = export.as_ref().and_then(|export| cache.get(export));
            if let Some(metadata) = cache.get(image_path) {
                (
                    Some(export.map_or_else(
                        || self.shown_dimensions(image_path, metadata),
                        |export| export.dimensions,
                    )),
                    metadata.capture_date,
                    metadata.modification_date,
                    if export.is_some() {
                        Some(true)
                    } else {
                        metadata.edited
                    },
                )
            } else {
                (None, None, None, None)
            }
        };

        let display_name = {
            let indexer = self.image_indexer.read().await;
            indexer.get_display_name(image_path)
        };

        GalleryItem {
            media_kind: if tenrankai_video::is_video_path(image_path) {
                "video"
            } else {
                "image"
            },
            video: self.video_info(image_path, &url_identifier, false).await,
            label: display_name,
            display_name: None,
            description: None,
            path: url_identifier,
            file_path: Some(image_path.to_string()),
            parent_path: Some(folder_path.to_string()),
            is_directory: false,
            thumbnail_url: Some(thumbnail_url),
            gallery_url: Some(gallery_url),
            preview_images: None,
            item_count: None,
            dimensions,
            capture_date,
            is_new: self.is_new(modification_date),
            animation_seconds: self.animation_seconds(image_path).await,
            edited: edited.filter(|_| self.edited_view_in(folder_path)),
            user_metadata,
        }
    }

    /// Reassign sequential display names after sorting so numbering matches
    /// the display order (capture date), not the alphabetical filename order
    /// used by the indexer. Only needed for modes that use "Image N" names.
    fn number_image_names(&self, items: &mut [GalleryItem]) {
        if !matches!(
            self.config.image_indexing,
            crate::config::ImageIndexingMode::UniqueId | crate::config::ImageIndexingMode::Sequence
        ) {
            return;
        }
        for (i, item) in items
            .iter_mut()
            .filter(|item| !item.is_directory)
            .enumerate()
        {
            let kind = if item.media_kind == "video" {
                "Video"
            } else {
                "Image"
            };
            item.label = format!("{} {}", kind, i + 1);
        }
    }

    /// The images in every folder that is listed and that `user` may view,
    /// with what the user may see of them, and the titles of these folders.
    async fn viewable_images(&self, user: Option<&str>) -> (Vec<ViewableImage>, FolderTitles) {
        let mut folders = Vec::new();
        {
            let cache = self.folder_cache.read_all().await;
            let mut queue = vec![(String::new(), Vec::new())];
            while let Some((folder, parents)) = queue.pop() {
                let Some(cached) = cache.get(&folder) else {
                    continue;
                };
                // Hidden folders are not in `subdirectories`.
                let mut path = parents.clone();
                path.push(folder.clone());
                queue.extend(cached.subdirectories.iter().map(|name| {
                    let subfolder = if folder.is_empty() {
                        name.clone()
                    } else {
                        format!("{folder}/{name}")
                    };
                    (subfolder, path.clone())
                }));
                let images: Vec<(String, Vec<String>)> = if cached.image_groups.is_empty() {
                    let images = cached.images.iter();
                    images.map(|path| (path.clone(), Vec::new())).collect()
                } else {
                    cached
                        .image_groups
                        .iter()
                        .map(|group| {
                            let raw_files = group.raw_files.iter();
                            let raw_formats = raw_files.map(|raw| raw.format.to_lowercase());
                            (group.primary_path.clone(), raw_formats.collect())
                        })
                        .collect()
                };
                let config = cached.metadata.as_ref().map(|m| m.config.clone());
                let title = cached
                    .metadata
                    .as_ref()
                    .and_then(Self::folder_title)
                    .unwrap_or_else(|| folder.rsplit('/').next().unwrap_or_default().to_string());
                folders.push((folder, parents, title, images, config));
            }
        }

        let mut viewable = Vec::new();
        let mut titles = FolderTitles::new();
        for (folder, parents, title, images, config) in folders {
            let permissions = self
                .resolve_folder_permissions(&folder, user)
                .await
                .unwrap_or_default();
            if !permissions.can_view {
                continue;
            }
            // The gallery's own title would match every image.
            if !folder.is_empty() {
                titles.insert(folder.clone(), title);
            }
            let folder_titles = parents
                .iter()
                .chain([&folder])
                .filter_map(|path| titles.get(path))
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            let folder_titles: std::sync::Arc<str> = normalize_text(&folder_titles).into();
            let places = WordMatch {
                tag: permissions.shows_tags(user.is_some()),
                keyword: permissions.can_see_ai_analysis,
                caption: true,
            };
            for (image, raw_formats) in images {
                if !permissions.can_see_hidden && config.as_ref().is_some_and(|c| c.hides(&image)) {
                    continue;
                }
                let is_video = tenrankai_video::is_video_path(&image);
                if self.leaves_out_video(&image) {
                    continue;
                }
                viewable.push(ViewableImage {
                    folder: folder.clone(),
                    path: image,
                    show_date: !is_video || permissions.can_see_exact_dates,
                    places,
                    folder_titles: folder_titles.clone(),
                    raw_formats: if permissions.can_download_raw {
                        raw_formats
                    } else {
                        Vec::new()
                    },
                });
            }
        }

        if self.is_pregeneration_enabled() {
            let cache = self.image_cache.read_all().await;
            viewable.retain(|image| {
                tenrankai_video::is_video_path(&image.path)
                    || cache.get(&image.path).is_some_and(|m| m.preview_ready)
            });
        }
        (viewable, titles)
    }

    /// Images from several folders, sorted and ready for a page
    async fn build_found_items(
        &self,
        images: Vec<ViewableImage>,
        user: Option<&str>,
    ) -> Vec<GalleryItem> {
        let mut items = Vec::new();
        for image in images {
            let mut item = self
                .build_image_item(&image.path, &image.folder, None, user)
                .await;
            if !image.show_date {
                item.capture_date = None;
            }
            items.push(item);
        }
        self.sort_gallery_items(&mut items, None);
        self.number_image_names(&mut items);
        items
    }

    /// The images with a tag or an AI keyword, from every folder that is
    /// listed. Each counts only in folders where `user` may see it.
    pub(crate) async fn images_with_tag(
        &self,
        tag: &str,
        user: Option<&str>,
    ) -> Result<Vec<GalleryItem>, GalleryError> {
        let (mut images, _) = self.viewable_images(user).await;
        images.retain(|image| image.places.tag || image.places.keyword);
        let paths = images.iter().map(ViewableImage::metadata_path).collect();
        let found = self.user_metadata_storage.find_tag(tag, paths).await?;
        images.retain(|image| {
            let has = found
                .get(&image.metadata_path())
                .copied()
                .unwrap_or_default();
            has.tag && image.places.tag || has.keyword && image.places.keyword
        });
        Ok(self.build_found_items(images, user).await)
    }

    /// Whether an image is of a type that people can search for: `image`,
    /// `video`, `raw`, `animated`, or a file extension.
    async fn has_type(&self, image: &ViewableImage, kind: &str) -> bool {
        let extension = get_extension(&image.path)
            .unwrap_or_default()
            .to_lowercase();
        match kind {
            "image" => !tenrankai_video::is_video_path(&image.path),
            "video" => tenrankai_video::is_video_path(&image.path),
            "raw" => !image.raw_formats.is_empty() || is_raw_extension(&extension),
            "animated" => self.animation_seconds(&image.path).await.is_some(),
            _ => {
                format_name(&extension) == format_name(kind)
                    || image.raw_formats.iter().any(|format| format == kind)
            }
        }
    }

    /// The images that have every word of `query` somewhere: in a tag, an AI
    /// keyword, the caption, the filename or the title of a folder they are
    /// in. A word also finds longer words that start with it. Only places
    /// that `user` may see count, for each word, so that a search can't tell
    /// what is in the others.
    ///
    /// A word like `type:gif` leaves out images of other types, see
    /// [`Self::has_type`].
    ///
    /// `within` is the folder to search, with the ones below it. If `user`
    /// may not view it or it isn't listed, this searches the whole gallery.
    pub(crate) async fn search_images(
        &self,
        query: &str,
        within: &str,
        user: Option<&str>,
    ) -> Result<Found, GalleryError> {
        let (types, query) = split_types(query);
        let mut words = crate::metadata_storage::words(&query);
        words.sort();
        words.dedup();
        if words.is_empty() && types.is_empty() {
            return Ok(Found::default());
        }
        let show_filenames =
            self.config.image_indexing == crate::config::ImageIndexingMode::Filename;

        let (viewable, titles) = self.viewable_images(user).await;
        let mut images = Vec::with_capacity(viewable.len());
        'images: for image in viewable {
            for kind in &types {
                if !self.has_type(&image, kind).await {
                    continue 'images;
                }
            }
            images.push(image);
        }
        // Versions of an image share its tags, but have captions of their own.
        let mut paths = Vec::with_capacity(images.len());
        for image in &images {
            let metadata_path = image.metadata_path();
            if metadata_path != image.path {
                paths.push(metadata_path);
            }
            paths.push(image.path.clone());
        }
        let found = if words.is_empty() {
            Default::default()
        } else {
            self.user_metadata_storage.find_words(&words, paths).await?
        };
        images.retain(|image| {
            let shared = found.get(&image.metadata_path());
            let own = found.get(&image.path);
            let filename = normalize_text(if show_filenames {
                let name = image.path.rsplit('/').next().unwrap_or_default();
                name.rsplit_once('.').map_or(name, |(stem, _)| stem)
            } else {
                ""
            });
            words.iter().enumerate().all(|(i, word)| {
                shared.is_some_and(|m| {
                    m[i].tag && image.places.tag || m[i].keyword && image.places.keyword
                }) || own.is_some_and(|m| m[i].caption && image.places.caption)
                    || has_word(&filename, word)
                    || has_word(&image.folder_titles, word)
            })
        });

        let total = images.len();
        let within = if titles.contains_key(within) {
            within
        } else {
            ""
        };
        images.retain(|image| is_in_folder(&image.folder, within));
        Ok(Found {
            within: folder_and_parents(within)
                .filter_map(|path| Some((path.to_string(), titles.get(path)?.clone())))
                .collect(),
            folders: folders_with_images(&images, within, &titles),
            images: self.build_found_items(images, user).await,
            total,
        })
    }

    fn sort_gallery_items(
        &self,
        items: &mut [GalleryItem],
        folder_config: Option<&super::FolderConfig>,
    ) {
        use super::types::{SortDirection, SortOrder};
        use std::collections::HashMap;

        let sort_order = folder_config.and_then(|c| c.sort_order).unwrap_or_default();
        let sort_direction = folder_config
            .and_then(|c| c.sort_direction)
            .unwrap_or_default();

        let custom_positions: HashMap<&str, usize> = if sort_order == SortOrder::Custom {
            folder_config
                .map(|c| {
                    c.custom_order
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (name.as_str(), i))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        items.sort_by(|a, b| {
            match (a.is_directory, b.is_directory) {
                (true, false) => return std::cmp::Ordering::Less,
                (false, true) => return std::cmp::Ordering::Greater,
                (true, true) => {
                    let a_name = a.display_name.as_ref().unwrap_or(&a.label);
                    let b_name = b.display_name.as_ref().unwrap_or(&b.label);
                    return a_name.cmp(b_name);
                }
                _ => {}
            }

            let ordering = match sort_order {
                SortOrder::CaptureTime => Self::compare_by_capture_time(a, b),
                SortOrder::Filename => {
                    let a_file = Self::sort_filename(a);
                    let b_file = Self::sort_filename(b);
                    a_file.cmp(b_file)
                }
                SortOrder::Custom => {
                    let a_file = Self::sort_filename(a);
                    let b_file = Self::sort_filename(b);
                    let a_pos = custom_positions.get(a_file);
                    let b_pos = custom_positions.get(b_file);
                    match (a_pos, b_pos) {
                        (Some(a_i), Some(b_i)) => a_i.cmp(b_i),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => Self::compare_by_capture_time(a, b),
                    }
                }
            };

            match sort_direction {
                SortDirection::Asc => ordering,
                SortDirection::Desc => ordering.reverse(),
            }
        });
    }

    /// The filenames of images in a folder, from the IDs in their URLs. None
    /// if one of them isn't in that folder.
    pub(crate) async fn filenames_in_folder(
        &self,
        folder: &str,
        url_ids: &[String],
    ) -> Option<Vec<String>> {
        let indexer = self.image_indexer.read().await;
        url_ids
            .iter()
            .map(|id| {
                let path = indexer.get_path(id)?;
                let (parent, filename) = path.rsplit_once('/').unwrap_or(("", path));
                (parent == folder).then(|| filename.to_string())
            })
            .collect()
    }

    /// Get the display name for an image path, consistent with the sorted listing order.
    /// For unique_id/sequence modes, returns "Image N" where N reflects the image's
    /// position in the capture-date-sorted folder listing.
    pub async fn get_sorted_display_name(&self, image_path: &str) -> String {
        if !matches!(
            self.config.image_indexing,
            crate::config::ImageIndexingMode::UniqueId | crate::config::ImageIndexingMode::Sequence
        ) {
            let indexer = self.image_indexer.read().await;
            return indexer.get_display_name(image_path);
        }

        let folder = std::path::Path::new(image_path)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("");

        if let Ok(items) = self.scan_directory_with_user(folder, None).await {
            for item in &items {
                if item.file_path.as_deref() == Some(image_path) {
                    return item.label.clone();
                }
            }
        }

        let indexer = self.image_indexer.read().await;
        indexer.get_display_name(image_path)
    }

    fn sort_filename(item: &GalleryItem) -> &str {
        item.file_path
            .as_ref()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or(&item.label)
    }

    fn compare_by_capture_time(a: &GalleryItem, b: &GalleryItem) -> std::cmp::Ordering {
        match (&a.capture_date, &b.capture_date) {
            (Some(a_date), Some(b_date)) => a_date.cmp(b_date),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => Self::sort_filename(a).cmp(Self::sort_filename(b)),
        }
    }

    pub async fn list_directory(
        &self,
        path: &str,
    ) -> Result<(Vec<GalleryItem>, Vec<GalleryItem>), GalleryError> {
        self.list_directory_with_user(path, None).await
    }

    pub async fn list_directory_with_user(
        &self,
        path: &str,
        user: Option<&str>,
    ) -> Result<(Vec<GalleryItem>, Vec<GalleryItem>), GalleryError> {
        let items = self.scan_directory_with_user(path, user).await?;

        // Separate directories and images
        let (all_directories, images): (Vec<_>, Vec<_>) =
            items.into_iter().partition(|item| item.is_directory);

        // Leave out folders this user may not view, so that a private folder
        // doesn't give away its name, description or size.
        let mut directories = Vec::with_capacity(all_directories.len());
        for directory in all_directories {
            if self.can_view_folder(&directory.path, user).await {
                directories.push(directory);
            }
        }

        debug!(
            "list_directory: {} directories, {} images for path '{}'",
            directories.len(),
            images.len(),
            path
        );

        Ok((directories, images))
    }

    pub async fn get_image_info(&self, relative_path: &str) -> Result<ImageInfo, GalleryError> {
        self.get_image_info_with_user(relative_path, None).await
    }

    /// Find the image group that contains a given image path.
    /// Returns the group and whether this path is the primary image.
    ///
    /// TODO: For folders with many images, consider adding a HashMap<path, group_index>
    /// to CachedFolderMetadata for O(1) lookups instead of O(n) iteration.
    pub(crate) async fn find_image_group(
        &self,
        image_path: &str,
    ) -> Option<(super::ImageGroup, bool)> {
        let parent_path = if let Some(last_slash) = image_path.rfind('/') {
            &image_path[..last_slash]
        } else {
            ""
        };

        let cached = self.get_cached_folder_data(parent_path).await?;

        for group in &cached.image_groups {
            if group.primary_path == image_path {
                return Some((group.clone(), true));
            }
            if group.all_image_paths.contains(&image_path.to_string()) {
                return Some((group.clone(), false));
            }
        }

        None
    }

    pub async fn get_image_info_with_user(
        &self,
        relative_path: &str,
        user: Option<&str>,
    ) -> Result<ImageInfo, GalleryError> {
        // A copy that is not complete yet
        let name = relative_path.rsplit('/').next().unwrap_or_default();
        if self.leaves_out_video(relative_path) || name.starts_with(STAGING_PREFIX) {
            return Err(GalleryError::NotFound(relative_path.to_string()));
        }
        // Security check - prevent path traversal attacks
        if relative_path.contains("..") || relative_path.starts_with('/') {
            return Err(GalleryError::InvalidPath);
        }

        // Get cached metadata (includes dimensions and file size)
        let cached_metadata = self.get_image_metadata_cached(relative_path).await?;
        let file_size = cached_metadata.file_size;
        let raw_picture = self.raw_picture_of(relative_path);
        let dimensions = raw_picture
            .as_ref()
            .map_or(cached_metadata.dimensions, |picture| picture.dimensions());

        // Extract title and description from user metadata and XMP
        let (title, description) = {
            // Build XMP sidecar path (replace extension with .xmp)
            let xmp_path = if tenrankai_video::is_video_path(relative_path) {
                format!("{relative_path}.xmp")
            } else if let Some(dot_pos) = relative_path.rfind('.') {
                format!("{}.xmp", &relative_path[..dot_pos])
            } else {
                format!("{}.xmp", relative_path)
            };

            // Check for XMP sidecar file using storage
            let xmp_metadata = super::metadata_sources::read_xmp_metadata_from_storage(
                &self.source_storage,
                &xmp_path,
            )
            .await;

            // Load user metadata from storage (handles both .md and .toml sidecars with caching)
            match self
                .user_metadata_storage
                .load(relative_path)
                .await
                .ok()
                .flatten()
            {
                Some(user_metadata) => {
                    // Use title from user metadata if available
                    let title = user_metadata
                        .title
                        .clone()
                        .or_else(|| {
                            // Fall back to extracting title from description markdown content
                            user_metadata.description.as_ref().and_then(|desc| {
                                desc.lines()
                                    .find(|line| line.trim().starts_with("# "))
                                    .map(|line| line.trim_start_matches("# ").trim().to_string())
                            })
                        })
                        .or_else(|| {
                            // Fall back to XMP title
                            xmp_metadata.as_ref().and_then(|xmp| xmp.title.clone())
                        });

                    // Process markdown description to HTML, removing title if present
                    let description_html = user_metadata.description.as_ref().map(|description| {
                        let content_without_title = if title.is_some() && description.contains("# ")
                        {
                            description
                                .lines()
                                .skip_while(|line| !line.trim().starts_with("# "))
                                .skip(1)
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            description.clone()
                        };

                        let parser = Parser::new(&content_without_title);
                        let mut html_output = String::new();
                        html::push_html(&mut html_output, parser);
                        html_output
                    });

                    (title, description_html)
                }
                None => {
                    // Fall back to XMP title/description if no user metadata exists
                    let title = xmp_metadata.as_ref().and_then(|xmp| xmp.title.clone());
                    let description = xmp_metadata
                        .as_ref()
                        .and_then(|xmp| xmp.description.clone());
                    (title, description)
                }
            }
        };

        // Get the indexed identifier for this image
        let url_identifier = self.build_url_identifier(relative_path).await;

        // Format capture date if available
        let capture_date = cached_metadata.capture_date.and_then(|date| {
            match date.duration_since(SystemTime::UNIX_EPOCH) {
                Ok(duration) => {
                    let datetime = chrono::DateTime::<chrono::Utc>::from_timestamp(
                        duration.as_secs() as i64,
                        0,
                    )?;
                    Some(datetime.format("%B %d, %Y at %H:%M:%S").to_string())
                }
                Err(_) => None,
            }
        });

        let is_new = self.is_new(cached_metadata.modification_date);

        // Get parent path for permission checking
        let parent_path = std::path::Path::new(relative_path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        let permissions = match self.resolve_folder_permissions(&parent_path, user).await {
            Ok(perms) => perms,
            Err(_) => {
                // On error, use most restrictive permissions
                crate::permissions::RolePermissions {
                    can_view: true, // They can view if they got this far
                    can_see_hidden: false,
                    can_see_location: false,
                    can_see_technical_details: false,
                    can_see_exact_dates: false,
                    can_download_medium: false,
                    can_download_large: false,
                    can_download_original: false,
                    can_download_gallery: false,
                    can_download_raw: false,
                    can_see_versions: false,
                    can_read_metadata: false,
                    can_edit_content: false,
                    can_add_comments: false,
                    can_edit_own_comments: false,
                    can_delete_own_comments: false,
                    can_set_picks: false,
                    can_add_tags: false,
                    can_see_tags: false,
                    can_edit_any_comments: false,
                    can_delete_any_comments: false,
                    can_manage_images: false,
                    can_use_zoom: false,
                    can_use_tile_zoom: false,
                    can_analyze_images: false,
                    can_see_ai_analysis: false,
                    can_see_ai_alt_text: false,
                    owner_access: false,
                }
            }
        };

        // Filter location info based on permissions
        let location_info = if permissions.can_see_location {
            cached_metadata.location_info
        } else {
            None
        };

        // Filter technical details based on permissions
        let (camera_info, color_profile) = if permissions.can_see_technical_details {
            (cached_metadata.camera_info, cached_metadata.color_profile)
        } else {
            (None, None)
        };

        // Load user metadata if the user has permission to see any part of it
        // Use canonical path so all versions share the same metadata
        let canonical_path = super::grouping::canonical_metadata_path(relative_path);
        let user_metadata = if permissions.can_read_metadata
            || permissions.can_see_ai_analysis
            || permissions.can_see_tags
        {
            match self.user_metadata_storage.load(&canonical_path).await {
                Ok(Some(metadata))
                    if !permissions.can_read_metadata && !permissions.can_see_ai_analysis =>
                {
                    Some(crate::metadata_storage::ImageUserMetadata {
                        tags: metadata.tags,
                        ..Default::default()
                    })
                }
                Ok(Some(mut metadata)) => {
                    // Filter metadata based on permissions
                    if !permissions.can_read_metadata {
                        // User can only see AI analysis, not other metadata
                        metadata.comments = vec![];
                        metadata.highlighted = false;
                        metadata.pick_status = None;
                        if !permissions.can_see_tags {
                            metadata.tags = vec![];
                        }
                        metadata.last_modified = None;
                        metadata.modified_by = None;
                    }
                    if !permissions.can_see_ai_analysis {
                        // User cannot see AI analysis
                        metadata.ai_keywords = vec![];
                        metadata.ai_alt_text = None;
                        metadata.ai_analyzed_at = None;
                    }
                    Some(metadata)
                }
                Ok(None) => None,
                Err(e) => {
                    debug!("Failed to load user metadata for {}: {}", relative_path, e);
                    None
                }
            }
        } else {
            None
        };

        // Look up the image group for RAW files and versions
        let (raw_files, versions, is_primary) =
            if let Some((group, is_primary)) = self.find_image_group(relative_path).await {
                // Include RAW files only if user has permission
                let raw_files = if permissions.can_download_raw && !group.raw_files.is_empty() {
                    Some(
                        group
                            .raw_files
                            .into_iter()
                            .map(|mut raw| {
                                raw.download_url =
                                    Some(format!("{}/_raw/{}", self.config.url_prefix, raw.path));
                                raw
                            })
                            .collect(),
                    )
                } else {
                    None
                };

                // Include versions only if user has permission
                // Build complete version list including the primary so users can navigate
                // between all versions from any version
                let versions = if permissions.can_see_versions {
                    let mut all_versions = group.versions.clone();

                    // Add the primary version to the list so it can be navigated to
                    // when viewing an older version
                    let primary_url_id = self.build_url_identifier(&group.primary_path).await;
                    let primary_version = super::ImageVersion {
                        path: group.primary_path.clone(),
                        version_number: super::grouping::extract_version_number(
                            std::path::Path::new(&group.primary_path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(""),
                        ),
                        modification_date: None, // Will be filled from cache if needed
                        url_id: primary_url_id.clone(),
                        thumbnail_url: self.build_thumbnail_url(&primary_url_id),
                    };
                    all_versions.push(primary_version);

                    if all_versions.len() > 1 {
                        Some(all_versions)
                    } else {
                        None
                    }
                } else {
                    None
                };

                (raw_files, versions, is_primary)
            } else {
                (None, None, true) // No group found, assume primary
            };

        let live_clip = match self.live_clip_of(relative_path).await {
            Some(clip) => {
                let url_id = self.build_url_identifier(&clip).await;
                let technical = permissions.can_see_technical_details;
                self.video_info(&clip, &url_id, technical).await
            }
            None => None,
        };

        let mut info = ImageInfo {
            media_kind: if tenrankai_video::is_video_path(relative_path) {
                "video"
            } else {
                "image"
            },
            video: self
                .video_info(
                    relative_path,
                    &url_identifier,
                    permissions.can_see_technical_details,
                )
                .await,
            live_clip,
            label: StdPath::new(relative_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string(),
            title,
            path: url_identifier.clone(),
            url: self.build_image_base_url(&url_identifier),
            thumbnail_url: self.build_thumbnail_url(&url_identifier),
            gallery_url: self.build_gallery_url(&url_identifier),
            medium_url: self.build_medium_url(&url_identifier),
            description,
            camera_info,
            location_info,
            file_size,
            dimensions,
            capture_date,
            is_new,
            color_profile: color_profile.filter(|_| raw_picture.is_none()),
            user_metadata,
            raw_files,
            versions,
            is_primary,
            exports: Vec::new(),
            original: None,
            approximate_edits: raw_picture.is_some(),
            shows_export: false,
        };
        self.add_export_links(&mut info, relative_path, user, permissions.can_download_raw)
            .await;
        Ok(info)
    }

    pub(crate) async fn read_folder_metadata(
        &self,
        folder_path: &str,
    ) -> (Option<String>, Option<String>) {
        let metadata = self.read_folder_metadata_full(folder_path).await;
        let (title, description, _markdown) = Self::extract_folder_display_info(metadata);
        (title, description)
    }

    pub(super) fn folder_title(metadata: &super::FolderMetadata) -> Option<String> {
        metadata
            .description_markdown
            .lines()
            .find(|line| line.trim().starts_with("# "))
            .map(|line| line.trim_start_matches("# ").trim().to_string())
    }

    /// Extract display name, description HTML, and description markdown from pre-fetched FolderMetadata.
    /// Use this when you already have the FolderMetadata to avoid duplicate S3 calls.
    /// Returns (title, description_html, description_markdown):
    /// - title: extracted from # Title in markdown (for display in <h2>)
    /// - description_html: HTML with title stripped (to avoid showing title twice)
    /// - description_markdown: full markdown including # Title (for editing)
    pub(crate) fn extract_folder_display_info(
        metadata: Option<super::FolderMetadata>,
    ) -> (Option<String>, Option<String>, Option<String>) {
        match metadata {
            Some(meta) => {
                // Title is always extracted from markdown (# Title), never from config
                let title = Self::folder_title(&meta);

                // For display HTML, strip the title heading to avoid showing it twice
                let description = if meta.description_markdown.trim().is_empty() {
                    None
                } else {
                    // Remove title line from HTML rendering
                    let desc_for_html = if title.is_some() {
                        meta.description_markdown
                            .lines()
                            .skip_while(|line| !line.trim().starts_with("# "))
                            .skip(1)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .trim()
                            .to_string()
                    } else {
                        meta.description_markdown.clone()
                    };

                    if desc_for_html.is_empty() {
                        None
                    } else {
                        let parser = Parser::new(&desc_for_html);
                        let mut html_output = String::new();
                        html::push_html(&mut html_output, parser);
                        Some(html_output)
                    }
                };

                // Return full markdown for editing (includes # Title)
                let description_markdown = if meta.description_markdown.trim().is_empty() {
                    None
                } else {
                    Some(meta.description_markdown)
                };

                (title, description, description_markdown)
            }
            None => (None, None, None),
        }
    }

    /// Get folder metadata (permissions, hidden status, title, description)
    /// Returns cached metadata only - cache is mandatory and populated on startup.
    pub(crate) async fn read_folder_metadata_full(
        &self,
        folder_path: &str,
    ) -> Option<super::FolderMetadata> {
        if let Some(cached) = self.folder_cache.get(folder_path).await {
            return cached.metadata;
        }

        tracing::debug!("Folder metadata cache miss for '{}'", folder_path);
        None
    }

    pub(crate) async fn resolve_folder_permissions(
        &self,
        folder_path: &str,
        user: Option<&str>,
    ) -> Result<crate::permissions::RolePermissions, crate::permissions::PermissionError> {
        let folder = super::grouping::listed_folder(folder_path);
        let cache = self.folder_cache.read_all().await;
        let Some(cached) = cache.get(&folder) else {
            debug!(
                "Folder '{}' is not in the folder cache; denying access",
                folder
            );
            return Ok(crate::permissions::RolePermissions::default());
        };
        let resolve = |config: Option<&crate::permissions::PermissionConfig>| {
            crate::permissions::PermissionResolver::new(&self.config.permissions, config)
                .resolve_user_permissions(user)
        };
        let config = cached.metadata.as_ref().map(|m| &m.config.permissions);

        if !config.is_some_and(|config| config.applies_to(user))
            && self.closed_by_parents(&cache, &folder, user)?
        {
            return Ok(crate::permissions::RolePermissions::default());
        }

        resolve(config).map(|permissions| self.limit_permissions(&folder, permissions))
    }

    /// A folder that says nothing about this user is closed to them if the
    /// nearest parent that does is. Parents only take access away: what they
    /// grant beyond the gallery's permissions stays with them.
    fn closed_by_parents(
        &self,
        cache: &std::collections::HashMap<String, super::CachedFolderMetadata>,
        folder: &str,
        user: Option<&str>,
    ) -> Result<bool, crate::permissions::PermissionError> {
        let mut parent = folder;
        while !parent.is_empty() {
            parent = parent_folder(parent);
            let config = cache
                .get(parent)
                .and_then(|cached| cached.metadata.as_ref())
                .map(|metadata| &metadata.config.permissions)
                .filter(|config| config.applies_to(user));
            if config.is_some() {
                let resolver =
                    crate::permissions::PermissionResolver::new(&self.config.permissions, config);
                return Ok(!resolver.resolve_user_permissions(user)?.can_view);
            }
        }
        Ok(false)
    }

    /// What more people get to see when `folder` moves to `new_path`, because
    /// only the folders above it kept that from them.
    pub(crate) async fn opened_by_move(
        &self,
        folder: &str,
        new_path: &str,
    ) -> Result<Vec<&'static str>, crate::permissions::PermissionError> {
        let cache = self.folder_cache.read_all().await;
        let config = |folder: &str| {
            let metadata = cache.get(folder)?.metadata.as_ref()?;
            Some(&metadata.config)
        };
        let own = config(folder);
        let parents = |folder: &str| {
            std::iter::successors(Some(parent_folder(folder).to_string()), |folder| {
                (!folder.is_empty()).then(|| parent_folder(folder).to_string())
            })
            .collect::<Vec<_>>()
        };

        // Besides visitors and everyone who is signed in, the people that the
        // gallery or a folder above names
        let mut users = std::collections::BTreeSet::from([None, Some("")]);
        let permissions = parents(folder)
            .iter()
            .filter_map(|parent| config(parent))
            .map(|config| &config.permissions)
            .chain([&self.config.permissions])
            .collect::<Vec<_>>();
        for config in permissions {
            users.extend(config.user_roles.iter().map(|user| Some(&*user.username)));
        }
        let mut opened = Vec::new();
        for user in users {
            // Then the folders above it don't matter, for its subfolders neither
            if own.is_some_and(|own| own.permissions.applies_to(user)) {
                continue;
            }
            let permissions = own.map(|own| &own.permissions);
            if self.closed_by_parents(&cache, folder, user)?
                && !self.closed_by_parents(&cache, new_path, user)?
                && crate::permissions::PermissionResolver::new(
                    &self.config.permissions,
                    permissions,
                )
                .resolve_user_permissions(user)?
                .can_view
            {
                opened.push("More people will be able to see it, because it is private now only through the folder that it is in.");
                break;
            }
        }

        let in_hidden = |folder: &str| {
            parents(folder)
                .iter()
                .any(|parent| config(parent).is_some_and(|config| config.hidden))
        };
        if !own.is_some_and(|own| own.hidden) && in_hidden(folder) && !in_hidden(new_path) {
            opened.push("It will be listed in the gallery, because it is hidden now only through the folder that it is in.");
        }
        if own.is_none_or(|own| own.hide_faces.is_none())
            && let Some(old) = self.hide_faces_in(folder)
        {
            let new = self.hide_faces_in(parent_folder(new_path));
            if new.is_none() {
                opened.push("The faces in its images will no longer be covered.");
            }
            if old.check_first && !new.is_some_and(|new| new.check_first) {
                opened.push("Images that no owner has checked yet will be shown.");
            }
        }
        Ok(opened)
    }

    /// Whether `permissions` keep this image from someone because it is hidden.
    pub(crate) async fn hides_image(
        &self,
        image_path: &str,
        permissions: &crate::permissions::RolePermissions,
    ) -> bool {
        !permissions.can_see_hidden && self.is_hidden_image(image_path).await
    }

    pub(crate) async fn is_hidden_image(&self, image_path: &str) -> bool {
        let folder = super::grouping::listed_folder(parent_folder(image_path));
        let folders = self.folder_cache.read_all().await;
        let Some(cached) = folders.get(&folder) else {
            return false;
        };
        cached.metadata.as_ref().is_some_and(|metadata| {
            metadata.config.hides(image_path)
                || cached.image_groups.iter().any(|group| {
                    group.live_clip.as_deref() == Some(image_path)
                        && metadata.config.hides(&group.primary_path)
                })
        })
    }

    async fn can_view_folder(&self, folder_path: &str, user: Option<&str>) -> bool {
        self.resolve_folder_permissions(folder_path, user)
            .await
            .is_ok_and(|permissions| permissions.can_view)
    }

    /// The items that `user` may view, without hidden images. The answers for
    /// their folders are kept in `folders`.
    async fn viewable_preview_items(
        &self,
        mut items: Vec<super::CachedPreviewItem>,
        user: Option<&str>,
        folders: &mut std::collections::HashMap<String, bool>,
    ) -> Vec<super::CachedPreviewItem> {
        for item in &items {
            self.can_view_folder_once(parent_folder(&item.path), user, folders)
                .await;
        }
        let cache = self.folder_cache.read_all().await;
        items.retain(|item| {
            let folder = parent_folder(&item.path);
            folders.get(folder) == Some(&true)
                && !cache
                    .get(folder)
                    .and_then(|cached| cached.metadata.as_ref())
                    .is_some_and(|metadata| metadata.config.hides(&item.path))
        });
        items
    }

    /// `can_view_folder`, with the answers kept in `folders`.
    async fn can_view_folder_once(
        &self,
        folder: &str,
        user: Option<&str>,
        folders: &mut std::collections::HashMap<String, bool>,
    ) -> bool {
        if let Some(&can_view) = folders.get(folder) {
            return can_view;
        }
        let can_view = self.can_view_folder(folder, user).await;
        folders.insert(folder.to_string(), can_view);
        can_view
    }

    /// Count the images in a folder and below it, without those in folders
    /// that are hidden or that `user` may not view. With `ready`, only the
    /// images in it count.
    async fn count_viewable_images(
        &self,
        folder_path: &str,
        user: Option<&str>,
        ready: Option<&std::collections::HashSet<String>>,
        folders: &mut std::collections::HashMap<String, bool>,
    ) -> usize {
        let mut counts = Vec::new();
        {
            let cache = self.folder_cache.read_all().await;
            let mut queue = vec![folder_path.to_string()];
            while let Some(folder) = queue.pop() {
                let Some(cached) = cache.get(&folder) else {
                    continue;
                };
                let count = cached
                    .images
                    .iter()
                    .filter(|path| !self.leaves_out_video(path))
                    .filter(|path| ready.is_none_or(|ready| ready.contains(*path)))
                    .count();
                // Hidden folders are not in `subdirectories`.
                queue.extend(
                    cached
                        .subdirectories
                        .iter()
                        .map(|name| format!("{folder}/{name}")),
                );
                counts.push((folder, count));
            }
        }

        let mut total = 0;
        for (folder, count) in counts {
            if count > 0 && self.can_view_folder_once(&folder, user, folders).await {
                total += count;
            }
        }
        total
    }

    /// Get the full cached folder data (metadata, contents, counts, previews)
    /// Returns None if not in cache - use this for fast directory listings
    pub(crate) async fn get_cached_folder_data(
        &self,
        folder_path: &str,
    ) -> Option<super::CachedFolderMetadata> {
        let mut cached = self.folder_cache.get(folder_path).await?;
        // Also guard callers against a cache written by a retired worker
        // during reload, before the full discovery refresh completes.
        cached.images.retain(|path| !self.leaves_out_video(path));
        cached
            .image_groups
            .retain(|group| !self.leaves_out_video(&group.primary_path));
        cached
            .preview_items
            .retain(|preview| !self.leaves_out_video(&preview.path));
        Some(cached)
    }

    pub(crate) async fn get_image_metadata_cached(
        &self,
        relative_path: &str,
    ) -> Result<ImageMetadataWithSize, GalleryError> {
        // Check if we have cached metadata
        {
            let cache = self.image_cache.read_all().await;
            if let Some(metadata) = cache.get(relative_path) {
                // We have metadata, just need to add file size from storage
                let storage_metadata = self.source_storage.metadata(relative_path).await?;

                return Ok(ImageMetadataWithSize {
                    dimensions: metadata.dimensions,
                    capture_date: metadata.capture_date,
                    camera_info: metadata.camera_info.clone(),
                    location_info: metadata.location_info.clone(),
                    file_size: storage_metadata.size,
                    modification_date: metadata.modification_date,
                    color_profile: metadata.color_profile.clone(),
                });
            }
        }

        // No cached metadata, extract it using storage
        let storage_metadata = self.source_storage.metadata(relative_path).await?;
        let file_size = storage_metadata.size;
        let modification_date = storage_metadata.last_modified;

        // Extract metadata using storage
        let metadata = self
            .extract_image_metadata(relative_path, modification_date)
            .await?;

        // Cache it with tracking
        self.insert_metadata_with_tracking(relative_path.to_string(), metadata.clone())
            .await;

        Ok(ImageMetadataWithSize {
            dimensions: metadata.dimensions,
            capture_date: metadata.capture_date,
            camera_info: metadata.camera_info,
            location_info: metadata.location_info,
            file_size,
            modification_date: metadata.modification_date,
            color_profile: metadata.color_profile,
        })
    }

    pub async fn get_gallery_preview(
        &self,
        max_items: usize,
    ) -> Result<Vec<GalleryItem>, GalleryError> {
        self.get_gallery_preview_for_user(max_items, None).await
    }

    pub async fn get_gallery_preview_for_user(
        &self,
        max_items: usize,
        user: Option<&str>,
    ) -> Result<Vec<GalleryItem>, GalleryError> {
        use rand::seq::SliceRandom;
        use rand::{RngExt, rng};

        // Use pre-computed preview items from root folder cache (mandatory)
        let cached = self.get_cached_folder_data("").await.ok_or_else(|| {
            tracing::warn!("Root folder cache miss - cache should be populated on startup");
            GalleryError::NotFound("Gallery root folder not found in cache".to_string())
        })?;

        // Check permission for root folder
        let resolver = crate::permissions::PermissionResolver::new(
            &self.config.permissions,
            cached.metadata.as_ref().map(|m| &m.config.permissions),
        );

        if let Ok(perms) = resolver.resolve_user_permissions(user)
            && perms.can_view
        {
            // The root's preview items come from the whole gallery, so check the
            // folder of each one as well.
            let mut preview_items = self
                .viewable_preview_items(cached.preview_items, user, &mut Default::default())
                .await;

            // Filter out non-ready images when pregeneration is enabled
            if self.is_pregeneration_enabled() {
                let cache = self.image_cache.read_all().await;
                preview_items.retain(|p| cache.get(&p.path).is_some_and(|m| m.preview_ready));
            }

            // Convert cached preview items to GalleryItem (minimal conversion)
            let mut items: Vec<GalleryItem> = preview_items
                .iter()
                .map(|p| GalleryItem {
                    media_kind: if tenrankai_video::is_video_path(&p.path) {
                        "video"
                    } else {
                        "image"
                    },
                    video: None,
                    label: String::new(),
                    display_name: None,
                    description: None,
                    path: p.url_id.clone(),
                    file_path: Some(p.path.clone()),
                    parent_path: Some(
                        p.path
                            .rfind('/')
                            .map(|pos| p.path[..pos].to_string())
                            .unwrap_or_default(),
                    ),
                    is_directory: false,
                    thumbnail_url: Some(p.thumbnail_url.clone()),
                    gallery_url: Some(p.gallery_url.clone()),
                    preview_images: None,
                    item_count: None,
                    dimensions: p.dimensions,
                    capture_date: None, // Not needed for preview
                    is_new: false,      // Not needed for preview
                    animation_seconds: None,
                    edited: None, // Not needed for preview
                    user_metadata: None,
                })
                .collect();

            // Shuffle items for variety, then truncate to requested count
            if !items.is_empty() {
                let mut rng = rng();
                for _ in 0..rng.random_range(1..4) {
                    items.shuffle(&mut rng);
                }
                if items.len() > max_items {
                    items.truncate(max_items);
                }
            }
            let indexer = self.image_indexer.read().await;
            for item in &mut items {
                item.label = indexer.get_display_name(item.file_path.as_deref().unwrap_or(""));
            }

            return Ok(items);
        }

        // No permission to view
        Ok(Vec::new())
    }

    pub async fn build_breadcrumbs(&self, path: &str) -> Vec<BreadcrumbItem> {
        self.build_breadcrumbs_with_mode(path, false).await
    }

    pub async fn build_breadcrumbs_with_mode(
        &self,
        path: &str,
        all_clickable: bool,
    ) -> Vec<BreadcrumbItem> {
        let mut breadcrumbs = vec![BreadcrumbItem {
            name: "Gallery".to_string(),
            display_name: "Gallery".to_string(),
            path: "".to_string(),
            is_current: path.is_empty() && !all_clickable,
        }];

        if !path.is_empty() {
            let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            let mut current_path = String::new();

            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    current_path.push('/');
                }
                current_path.push_str(part);

                // Check if this folder has a custom display name
                let (display_name, _) = self.read_folder_metadata(&current_path).await;
                let display_name = display_name.unwrap_or_else(|| part.to_string());

                breadcrumbs.push(BreadcrumbItem {
                    name: part.to_string(),
                    display_name,
                    path: current_path.clone(),
                    is_current: i == parts.len() - 1 && !all_clickable,
                });
            }
        }

        breadcrumbs
    }
}

// Helper struct that includes file size
pub(crate) struct ImageMetadataWithSize {
    pub dimensions: (u32, u32),
    pub capture_date: Option<SystemTime>,
    pub camera_info: Option<super::CameraInfo>,
    pub location_info: Option<super::LocationInfo>,
    pub file_size: u64,
    pub modification_date: Option<SystemTime>,
    pub color_profile: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BreadcrumbItem {
    pub name: String,
    pub display_name: String,
    pub path: String,
    pub is_current: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FilesystemStorage;
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio::fs;

    fn create_test_storage(dir: &str) -> crate::storage::DynStorage {
        let path = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&path).ok();
        Arc::new(FilesystemStorage::new(path))
    }

    fn create_test_storage_from_path(path: &std::path::Path) -> crate::storage::DynStorage {
        std::fs::create_dir_all(path).ok();
        Arc::new(FilesystemStorage::new(path))
    }

    #[tokio::test]
    async fn test_folder_config_no_toml_defaults_to_false() {
        let temp_dir = TempDir::new().unwrap();
        let config = crate::GallerySystemConfig {
            name: "test".to_string(),
            source_directory: temp_dir.path().to_string_lossy().to_string(),
            ..Default::default()
        };
        let source_storage = create_test_storage_from_path(temp_dir.path());
        let cache_storage = create_test_storage(&config.cache_directory);
        let gallery = Gallery::new(config, source_storage, cache_storage);

        // Test folder with just markdown (no TOML front matter)
        let folder_path = temp_dir.path().join("markdown-only");
        fs::create_dir_all(&folder_path).await.unwrap();

        let folder_md_content = "# Markdown Only Gallery\n\nJust markdown content.";

        let folder_md_path = folder_path.join("_folder.md");
        fs::write(&folder_md_path, folder_md_content).await.unwrap();

        // Populate the folder cache first (mandatory for read_folder_metadata_full)
        gallery.refresh_folder_cache().await.unwrap();

        // Test reading the folder metadata
        let metadata = gallery.read_folder_metadata_full("markdown-only").await;
        assert!(
            metadata.is_some(),
            "metadata should be cached after refresh"
        );

        let metadata = metadata.unwrap();
        assert!(
            metadata
                .description_markdown
                .contains("Just markdown content.")
        );
    }

    #[tokio::test]
    async fn test_folder_permissions_deny_unknown_and_follow_listed_parent() {
        let temp_dir = TempDir::new().unwrap();
        let config = crate::GallerySystemConfig {
            name: "test".to_string(),
            source_directory: temp_dir.path().to_string_lossy().to_string(),
            ..Default::default()
        };
        let source_storage = create_test_storage_from_path(temp_dir.path());
        let cache_storage = create_test_storage(&config.cache_directory);
        let gallery = Gallery::new(config, source_storage, cache_storage);

        for dir in ["public/__versions", "private/__versions"] {
            let dir = temp_dir.path().join(dir);
            fs::create_dir_all(&dir).await.unwrap();
            fs::write(dir.join("a.jpg"), b"x").await.unwrap();
            fs::write(dir.parent().unwrap().join("a.jpg"), b"x")
                .await
                .unwrap();
        }
        fs::write(
            temp_dir.path().join("private/_folder.md"),
            "+++\n[permissions]\npublic_role = \"none\"\n+++\n",
        )
        .await
        .unwrap();

        let can_view = |path: &'static str| {
            let gallery = &gallery;
            async move {
                gallery
                    .resolve_folder_permissions(path, None)
                    .await
                    .unwrap()
                    .can_view
            }
        };

        assert!(!can_view("public").await, "unscanned folders are denied");

        gallery.refresh_folder_cache().await.unwrap();
        assert!(can_view("public").await);
        assert!(can_view("public/__versions").await);
        assert!(!can_view("private").await);
        assert!(!can_view("private/__versions").await);
        assert!(!can_view("missing").await);
    }

    #[tokio::test]
    async fn test_parent_folder_restrictions_apply_to_children() {
        let temp_dir = TempDir::new().unwrap();
        let mut config = crate::GallerySystemConfig {
            name: "test".to_string(),
            source_directory: temp_dir.path().to_string_lossy().to_string(),
            ..Default::default()
        };
        config.permissions = toml_edit::de::from_str(
            r#"
            public_role = "none"
            default_authenticated_role = "nobody"
            [roles.nobody]
            name = "nobody"
            [roles.nobody.permissions]
            [[user_roles]]
            username = "owner"
            roles = ["viewer"]
            "#,
        )
        .unwrap();
        let mut open_config = config.clone();
        open_config.permissions = toml_edit::de::from_str(
            r#"
            public_role = "viewer"
            default_authenticated_role = "viewer"
            [[user_roles]]
            username = "owner"
            roles = ["viewer"]
            "#,
        )
        .unwrap();

        let closed = "public_role = \"none\"\ndefault_authenticated_role = \"none\"\n";
        let alice = "[[permissions.user_roles]]\nusername = \"alice\"\nroles = [\"viewer\"]\n";
        for (folder, permissions) in [
            ("private", format!("{closed}{alice}")),
            ("private/sub/deep", String::new()),
            ("private/open", "public_role = \"viewer\"\n".to_string()),
            ("private/open/sub", String::new()),
            ("public", "public_role = \"viewer\"\n".to_string()),
            ("public/sub", String::new()),
        ] {
            let dir = temp_dir.path().join(folder);
            fs::create_dir_all(&dir).await.unwrap();
            fs::write(dir.join("a.jpg"), b"x").await.unwrap();
            if !permissions.is_empty() {
                fs::write(
                    dir.join("_folder.md"),
                    format!("+++\n[permissions]\n{permissions}+++\n"),
                )
                .await
                .unwrap();
            }
        }

        let source_storage = create_test_storage_from_path(temp_dir.path());
        let cache_storage = create_test_storage(&config.cache_directory);
        for (config, public_sub_is_open) in [(open_config, true), (config, false)] {
            let gallery = Gallery::new(config, source_storage.clone(), cache_storage.clone());
            gallery.refresh_folder_cache().await.unwrap();
            for (path, user, expected) in [
                ("private", None, false),
                ("private/sub", None, false),
                ("private/sub/deep", None, false),
                ("private/sub/deep", Some("bob"), false),
                ("private/sub/deep", Some("owner"), true),
                // A folder's own setting wins, and holds for its children.
                ("private/open", None, true),
                ("private/open/sub", None, public_sub_is_open),
                // An open folder doesn't open its children in a closed gallery.
                ("public", None, true),
                ("public/sub", None, public_sub_is_open),
                ("private", Some("alice"), true),
                ("private/sub", Some("alice"), public_sub_is_open),
            ] {
                let permissions = gallery
                    .resolve_folder_permissions(path, user)
                    .await
                    .unwrap();
                assert_eq!(permissions.can_view, expected, "{path} for {user:?}");
            }
        }
    }

    #[tokio::test]
    async fn test_private_folders_stay_out_of_listings_and_previews() {
        let temp_dir = TempDir::new().unwrap();
        let mut config = crate::GallerySystemConfig {
            name: "test".to_string(),
            source_directory: temp_dir.path().to_string_lossy().to_string(),
            ..Default::default()
        };
        config.permissions = toml_edit::de::from_str(
            r#"
            public_role = "viewer"
            [roles.viewer]
            name = "viewer"
            [roles.viewer.permissions]
            can_view = true
            [roles.owner]
            name = "owner"
            [roles.owner.permissions]
            owner_access = true
            can_view = true
            [[user_roles]]
            username = "alice"
            roles = ["owner"]
            "#,
        )
        .unwrap();
        let source_storage = create_test_storage_from_path(temp_dir.path());
        let cache_storage = create_test_storage(&config.cache_directory);
        let gallery = Gallery::new(config, source_storage, cache_storage);

        for image in ["public/a.jpg", "public/secret/b.jpg", "private/c.jpg"] {
            let path = temp_dir.path().join(image);
            fs::create_dir_all(path.parent().unwrap()).await.unwrap();
            fs::write(path, b"x").await.unwrap();
        }
        for folder in ["public/secret", "private"] {
            fs::write(
                temp_dir.path().join(folder).join("_folder.md"),
                "+++\n[permissions]\npublic_role = \"none\"\n+++\n",
            )
            .await
            .unwrap();
        }
        gallery.refresh_folder_cache().await.unwrap();

        let listed = |path: &'static str, user: Option<&'static str>| {
            let gallery = &gallery;
            async move {
                let (directories, _) = gallery.list_directory_with_user(path, user).await.unwrap();
                directories
            }
        };
        let paths = |items: &[GalleryItem]| {
            let mut paths: Vec<_> = items
                .iter()
                .map(|item| item.file_path.clone().unwrap_or_else(|| item.path.clone()))
                .collect();
            paths.sort();
            paths
        };

        // A visitor sees the public folder only, without the photo below it
        // in a private one.
        let root = listed("", None).await;
        assert_eq!(paths(&root), ["public"]);
        let previews = root[0].preview_images.as_ref().unwrap();
        assert_eq!(previews.len(), 1, "{previews:?}");
        assert!(previews[0].contains("a.jpg"), "{previews:?}");
        assert_eq!(root[0].item_count, Some(1));
        assert!(listed("public", None).await.is_empty());
        let previews = gallery.get_gallery_preview(20).await.unwrap();
        assert_eq!(paths(&previews), ["public/a.jpg"]);

        // The owner sees everything.
        let root = listed("", Some("alice")).await;
        assert_eq!(paths(&root), ["private", "public"]);
        assert_eq!(root[1].preview_images.as_ref().unwrap().len(), 2);
        assert_eq!(root[1].item_count, Some(2));
        assert_eq!(
            paths(&listed("public", Some("alice")).await),
            ["public/secret"]
        );
        let previews = gallery
            .get_gallery_preview_for_user(20, Some("alice"))
            .await
            .unwrap();
        assert_eq!(
            paths(&previews),
            ["private/c.jpg", "public/a.jpg", "public/secret/b.jpg"]
        );
    }
}
