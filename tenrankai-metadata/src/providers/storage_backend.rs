use crate::{ImageUserMetadata, MetadataStorage, MetadataStorageError, TagMatch, WordMatch};
use async_trait::async_trait;
use futures::StreamExt;
use lru::LruCache;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use tenrankai_storage::DynStorage;

/// Default LRU cache size if not configured
const DEFAULT_CACHE_SIZE: usize = 1000;

/// Default cache TTL in seconds
const DEFAULT_CACHE_TTL_SECS: u64 = 60;

const TAG_INDEX_CONCURRENT_READS: usize = 16;

/// Cached entry with timestamp for TTL expiration
struct CacheEntry {
    data: ImageUserMetadata,
    cached_at: Instant,
}

/// Storage-backed metadata storage with LRU caching and TTL
///
/// Stores metadata in two sidecar files using the storage abstraction:
/// - `.md` files: title, description, location, technical overrides (human-editable)
/// - `.toml` files: picks, comments, tags, AI analysis (app-managed)
///
/// Includes a write-through LRU cache with configurable TTL for read performance.
pub struct StorageMetadataBackend {
    storage: DynStorage,
    cache: Mutex<LruCache<String, CacheEntry>>,
    ttl: Duration,
    tag_index: tokio::sync::Mutex<TagIndex>,
}

/// When a file was last changed and its size, if the storage knows
type Version = Option<(SystemTime, u64)>;

/// The tags and AI keywords in every .toml sidecar and, once there was a search, the captions in
/// every .md sidecar, by sidecar path. A refresh only reads the sidecars that changed since the
/// last one.
#[derive(Default)]
struct TagIndex {
    refreshed_at: Option<Instant>,
    sidecars: HashMap<String, TaggedSidecar>,
    has_captions: bool,
    captions: HashMap<String, Caption>,
}

struct Caption {
    version: Version,
    /// Title and description, in lower case
    text: String,
}

impl Caption {
    fn new(version: Version, title: Option<&str>, description: Option<&str>) -> Self {
        Self {
            version,
            text: crate::caption_text(title, description),
        }
    }
}

fn is_caption_file(path: &str) -> bool {
    path.ends_with(".md") && path.rsplit('/').next() != Some("_folder.md")
}

struct TaggedSidecar {
    version: Version,
    tags: Vec<String>,
    keywords: Vec<String>,
}

impl TaggedSidecar {
    fn new(version: Version, tags: Vec<String>, ai_keywords: Vec<String>) -> Self {
        Self {
            version,
            tags: crate::normalize_tags(tags),
            keywords: crate::normalize_tags(ai_keywords),
        }
    }
}

/// Fields stored in the .md sidecar file (TOML frontmatter + markdown body)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct MdFrontmatter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera_make: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutter_speed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telescope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mount: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_exposure_time: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ra: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
}

/// Fields stored in the .toml sidecar file
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct TomlMetadata {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<crate::Comment>,
    #[serde(default)]
    pub highlighted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pick_status: Option<crate::PickStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ai_keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_alt_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_analyzed_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub astro: Option<crate::types::AstroSolution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub face_checks: Vec<crate::FaceCheck>,
}

impl StorageMetadataBackend {
    pub fn new(storage: DynStorage) -> Self {
        Self::with_options(storage, DEFAULT_CACHE_SIZE, DEFAULT_CACHE_TTL_SECS)
    }

    pub fn with_cache_size(storage: DynStorage, cache_size: usize) -> Self {
        Self::with_options(storage, cache_size, DEFAULT_CACHE_TTL_SECS)
    }

    pub fn with_options(storage: DynStorage, cache_size: usize, ttl_secs: u64) -> Self {
        let size = NonZeroUsize::new(cache_size).unwrap_or(NonZeroUsize::new(1).unwrap());
        Self {
            storage,
            cache: Mutex::new(LruCache::new(size)),
            ttl: Duration::from_secs(ttl_secs),
            tag_index: tokio::sync::Mutex::new(TagIndex::default()),
        }
    }

    /// Bring the index up to date. The captions are only read for a search.
    async fn refresh_tag_index(
        &self,
        index: &mut TagIndex,
        with_captions: bool,
    ) -> Result<(), MetadataStorageError> {
        let has_all = index.has_captions || !with_captions;
        if has_all && index.refreshed_at.is_some_and(|at| at.elapsed() < self.ttl) {
            return Ok(());
        }
        let with_captions = with_captions || index.has_captions;
        let entries = self
            .storage
            .list_recursive("")
            .await
            .map_err(|e| MetadataStorageError::Io(std::io::Error::other(e.to_string())))?;

        let mut sidecars = HashMap::new();
        let mut captions = HashMap::new();
        let mut changed_sidecars = Vec::new();
        let mut changed_captions = Vec::new();
        for entry in entries {
            if entry.is_dir {
                continue;
            }
            let version = entry
                .metadata
                .and_then(|m| m.last_modified.map(|modified| (modified, m.size)));
            let unchanged = |known: Version| version.is_some() && known == version;
            if entry.path.ends_with(".toml") {
                match index.sidecars.remove(&entry.path) {
                    Some(known) if unchanged(known.version) => {
                        sidecars.insert(entry.path, known);
                    }
                    _ => changed_sidecars.push((entry.path, version)),
                }
            } else if with_captions && is_caption_file(&entry.path) {
                match index.captions.remove(&entry.path) {
                    Some(known) if unchanged(known.version) => {
                        captions.insert(entry.path, known);
                    }
                    _ => changed_captions.push((entry.path, version)),
                }
            }
        }

        sidecars.extend(
            self.read_changed(changed_sidecars, |version, content| {
                let data = toml_edit::de::from_str::<TomlMetadata>(content).unwrap_or_default();
                TaggedSidecar::new(version, data.tags, data.ai_keywords)
            })
            .await,
        );
        captions.extend(
            self.read_changed(changed_captions, |version, content| {
                let (front, body) = Self::parse_md_content(content).unwrap_or_default();
                Caption::new(version, front.title.as_deref(), Some(&body))
            })
            .await,
        );

        index.sidecars = sidecars;
        index.captions = captions;
        index.has_captions = with_captions;
        index.refreshed_at = Some(Instant::now());
        Ok(())
    }

    async fn read_changed<T>(
        &self,
        changed: Vec<(String, Version)>,
        parse: impl Fn(Version, &str) -> T,
    ) -> Vec<(String, T)> {
        let parse = &parse;
        futures::stream::iter(changed)
            .map(|(path, version)| async move {
                let content = self.storage.read_to_string(&path).await.ok()?;
                Some((path, parse(version, &content)))
            })
            .buffer_unordered(TAG_INDEX_CONCURRENT_READS)
            .filter_map(futures::future::ready)
            .collect()
            .await
    }

    /// Check if a cache entry is still valid (not expired)
    fn is_entry_valid(&self, entry: &CacheEntry) -> bool {
        entry.cached_at.elapsed() < self.ttl
    }

    /// Get the .toml sidecar file path for an image
    fn get_toml_path(image_path: &str) -> String {
        if tenrankai_video::is_video_path(image_path) {
            return format!("{image_path}.toml");
        }
        if let Some(dot_pos) = image_path.rfind('.') {
            format!("{}.toml", &image_path[..dot_pos])
        } else {
            format!("{}.toml", image_path)
        }
    }

    /// Get the .md sidecar file path for an image (tries IMAGE.jpg.md first, then IMAGE.md)
    fn get_md_paths(image_path: &str) -> (String, String) {
        if tenrankai_video::is_video_path(image_path) {
            let path = format!("{image_path}.md");
            return (path.clone(), path);
        }
        let extension = image_path.rsplit('.').next().unwrap_or("");
        let stem = if let Some(dot_pos) = image_path.rfind('.') {
            &image_path[..dot_pos]
        } else {
            image_path
        };

        // Full extension path: IMAGE.jpg.md
        let full_ext_path = format!("{}.{}.md", stem, extension);
        // Simple path: IMAGE.md
        let simple_path = format!("{}.md", stem);

        (full_ext_path, simple_path)
    }

    /// Read and parse .md sidecar file
    async fn read_md_file(&self, image_path: &str) -> Option<(MdFrontmatter, String)> {
        let (full_ext_path, simple_path) = Self::get_md_paths(image_path);

        // Try full extension path first
        if let Ok(content) = self.storage.read_to_string(&full_ext_path).await {
            return Self::parse_md_content(&content);
        }

        // Then try simple path
        if let Ok(content) = self.storage.read_to_string(&simple_path).await {
            return Self::parse_md_content(&content);
        }

        None
    }

    /// Parse markdown content with TOML frontmatter
    fn parse_md_content(content: &str) -> Option<(MdFrontmatter, String)> {
        let trimmed = content.trim_start();

        if trimmed.starts_with("+++") {
            let parts: Vec<&str> = content.splitn(3, "+++").collect();
            if parts.len() >= 3 {
                let toml_content = parts[1];
                // Trim leading whitespace but preserve internal whitespace, trim trailing newlines
                let markdown_body = parts[2].trim_start().trim_end_matches('\n').to_string();

                match toml_edit::de::from_str::<MdFrontmatter>(toml_content) {
                    Ok(frontmatter) => Some((frontmatter, markdown_body)),
                    Err(_) => Some((
                        MdFrontmatter::default(),
                        content.trim_end_matches('\n').to_string(),
                    )),
                }
            } else {
                Some((
                    MdFrontmatter::default(),
                    content.trim_end_matches('\n').to_string(),
                ))
            }
        } else {
            // No frontmatter, just markdown body
            Some((
                MdFrontmatter::default(),
                content.trim_end_matches('\n').to_string(),
            ))
        }
    }

    /// Read and parse .toml sidecar file
    async fn read_toml_file(&self, image_path: &str) -> Option<TomlMetadata> {
        let toml_path = Self::get_toml_path(image_path);

        match self.storage.read_to_string(&toml_path).await {
            Ok(content) => toml_edit::de::from_str(&content).ok(),
            Err(_) => None,
        }
    }

    /// Like `read_toml_file`, but tells a missing file from one that can't be read
    async fn read_toml_strictly(
        &self,
        image_path: &str,
    ) -> Result<Option<TomlMetadata>, MetadataStorageError> {
        match self
            .storage
            .read_to_string(&Self::get_toml_path(image_path))
            .await
        {
            Ok(content) => toml_edit::de::from_str(&content)
                .map(Some)
                .map_err(|e| MetadataStorageError::Serialization(e.to_string())),
            Err(tenrankai_storage::StorageError::NotFound(_)) => Ok(None),
            Err(e) => Err(MetadataStorageError::Io(std::io::Error::other(
                e.to_string(),
            ))),
        }
    }

    /// Write .md sidecar file
    async fn write_md_file(
        &self,
        image_path: &str,
        frontmatter: &MdFrontmatter,
        description: Option<&str>,
    ) -> Result<(), MetadataStorageError> {
        // Use the simple .md path for writing
        let (_, simple_path) = Self::get_md_paths(image_path);

        // Only write if there's actual content
        let has_frontmatter = frontmatter.title.is_some()
            || frontmatter.location.is_some()
            || frontmatter.camera_make.is_some()
            || frontmatter.camera_model.is_some()
            || frontmatter.lens_model.is_some()
            || frontmatter.iso.is_some()
            || frontmatter.aperture.is_some()
            || frontmatter.shutter_speed.is_some()
            || frontmatter.focal_length.is_some()
            || frontmatter.capture_date.is_some()
            || frontmatter.telescope.is_some()
            || frontmatter.mount.is_some()
            || frontmatter.filters.is_some()
            || frontmatter.total_exposure_time.is_some()
            || frontmatter.ra.is_some()
            || frontmatter.dec.is_some()
            || frontmatter.additional_details.is_some()
            || frontmatter.latitude.is_some()
            || frontmatter.longitude.is_some();

        let has_description = description.is_some_and(|d| !d.is_empty());

        if !has_frontmatter && !has_description {
            // Nothing to write, delete file if it exists
            let _ = self.storage.delete(&simple_path).await;
            return Ok(());
        }

        let mut content = String::new();

        if has_frontmatter {
            let toml = toml_edit::ser::to_string_pretty(frontmatter)
                .map_err(|e| MetadataStorageError::Serialization(e.to_string()))?;
            content.push_str("+++\n");
            content.push_str(&toml);
            content.push_str("+++\n\n");
        }

        if let Some(desc) = description {
            content.push_str(desc);
            if !desc.ends_with('\n') {
                content.push('\n');
            }
        }

        self.storage
            .write(&simple_path, bytes::Bytes::from(content))
            .await
            .map_err(|e| MetadataStorageError::Io(std::io::Error::other(e.to_string())))?;

        Ok(())
    }

    /// Write .toml sidecar file
    async fn write_toml_file(
        &self,
        image_path: &str,
        toml_data: &TomlMetadata,
    ) -> Result<(), MetadataStorageError> {
        let toml_path = Self::get_toml_path(image_path);

        // Check if there's actual content to write
        let has_content = !toml_data.comments.is_empty()
            || toml_data.highlighted
            || toml_data.pick_status.is_some()
            || !toml_data.tags.is_empty()
            || !toml_data.ai_keywords.is_empty()
            || toml_data.ai_alt_text.is_some()
            || toml_data.ai_analyzed_at.is_some()
            || toml_data.astro.is_some()
            || !toml_data.face_checks.is_empty();

        if !has_content {
            // Nothing to write, delete file if it exists
            let _ = self.storage.delete(&toml_path).await;
            return Ok(());
        }

        let content = toml_edit::ser::to_string_pretty(toml_data)
            .map_err(|e| MetadataStorageError::Serialization(e.to_string()))?;

        self.storage
            .write(&toml_path, bytes::Bytes::from(content))
            .await
            .map_err(|e| MetadataStorageError::Io(std::io::Error::other(e.to_string())))?;

        Ok(())
    }

    /// Merge data from .md and .toml files into ImageUserMetadata
    fn merge_metadata(
        md_data: Option<(MdFrontmatter, String)>,
        toml_data: Option<TomlMetadata>,
    ) -> Option<ImageUserMetadata> {
        // If both are None, return None
        if md_data.is_none() && toml_data.is_none() {
            return None;
        }

        let mut metadata = ImageUserMetadata::default();

        // Apply .md data
        if let Some((frontmatter, description)) = md_data {
            metadata.title = frontmatter.title;
            metadata.description = if description.is_empty() {
                None
            } else {
                Some(description)
            };
            metadata.location = frontmatter.location;
            metadata.camera_make = frontmatter.camera_make;
            metadata.camera_model = frontmatter.camera_model;
            metadata.lens_model = frontmatter.lens_model;
            metadata.iso = frontmatter.iso;
            metadata.aperture = frontmatter.aperture;
            metadata.shutter_speed = frontmatter.shutter_speed;
            metadata.focal_length = frontmatter.focal_length;
            metadata.capture_date = frontmatter.capture_date;
            metadata.telescope = frontmatter.telescope;
            metadata.mount = frontmatter.mount;
            metadata.filters = frontmatter.filters;
            metadata.total_exposure_time = frontmatter.total_exposure_time;
            metadata.ra = frontmatter.ra;
            metadata.dec = frontmatter.dec;
            metadata.additional_details = frontmatter.additional_details;
            metadata.latitude = frontmatter.latitude;
            metadata.longitude = frontmatter.longitude;
        }

        // Apply .toml data
        if let Some(toml) = toml_data {
            metadata.comments = toml.comments;
            metadata.highlighted = toml.highlighted;
            metadata.pick_status = toml.pick_status;
            metadata.tags = toml.tags;
            metadata.last_modified = toml.last_modified;
            metadata.modified_by = toml.modified_by;
            metadata.ai_keywords = toml.ai_keywords;
            metadata.ai_alt_text = toml.ai_alt_text;
            metadata.ai_analyzed_at = toml.ai_analyzed_at;
            metadata.astro = toml.astro;
            metadata.face_checks = toml.face_checks;
        }

        Some(metadata)
    }

    /// Split ImageUserMetadata into .md and .toml components
    fn split_metadata(
        metadata: &ImageUserMetadata,
    ) -> (MdFrontmatter, Option<String>, TomlMetadata) {
        let frontmatter = MdFrontmatter {
            title: metadata.title.clone(),
            location: metadata.location.clone(),
            camera_make: metadata.camera_make.clone(),
            camera_model: metadata.camera_model.clone(),
            lens_model: metadata.lens_model.clone(),
            iso: metadata.iso,
            aperture: metadata.aperture.clone(),
            shutter_speed: metadata.shutter_speed.clone(),
            focal_length: metadata.focal_length.clone(),
            capture_date: metadata.capture_date.clone(),
            telescope: metadata.telescope.clone(),
            mount: metadata.mount.clone(),
            filters: metadata.filters.clone(),
            total_exposure_time: metadata.total_exposure_time,
            ra: metadata.ra.clone(),
            dec: metadata.dec.clone(),
            additional_details: metadata.additional_details.clone(),
            latitude: metadata.latitude,
            longitude: metadata.longitude,
        };

        let toml_data = TomlMetadata {
            comments: metadata.comments.clone(),
            highlighted: metadata.highlighted,
            pick_status: metadata.pick_status,
            tags: metadata.tags.clone(),
            last_modified: metadata.last_modified,
            modified_by: metadata.modified_by.clone(),
            ai_keywords: metadata.ai_keywords.clone(),
            ai_alt_text: metadata.ai_alt_text.clone(),
            ai_analyzed_at: metadata.ai_analyzed_at,
            astro: metadata.astro.clone(),
            face_checks: metadata.face_checks.clone(),
        };

        (frontmatter, metadata.description.clone(), toml_data)
    }

    /// Invalidate cache entry for a path
    pub fn invalidate(&self, relative_path: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.pop(relative_path);
        }
    }

    /// Clear the entire cache
    pub fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }

    /// Get current cache size
    pub fn cache_len(&self) -> usize {
        self.cache.lock().map(|c| c.len()).unwrap_or(0)
    }
}

#[async_trait]
impl MetadataStorage for StorageMetadataBackend {
    async fn load(
        &self,
        relative_path: &str,
    ) -> Result<Option<ImageUserMetadata>, MetadataStorageError> {
        // Check cache first (with TTL validation)
        if let Ok(mut cache) = self.cache.lock()
            && let Some(entry) = cache.get(relative_path)
        {
            if self.is_entry_valid(entry) {
                return Ok(Some(entry.data.clone()));
            }
            // Entry expired, remove it
            cache.pop(relative_path);
        }

        // Cache miss or expired - read from storage
        let md_data = self.read_md_file(relative_path).await;
        let toml_data = self.read_toml_file(relative_path).await;

        let metadata = Self::merge_metadata(md_data, toml_data);

        // Update cache if we got data
        if let Some(ref data) = metadata
            && let Ok(mut cache) = self.cache.lock()
        {
            cache.put(
                relative_path.to_string(),
                CacheEntry {
                    data: data.clone(),
                    cached_at: Instant::now(),
                },
            );
        }

        Ok(metadata)
    }

    async fn save(
        &self,
        relative_path: &str,
        metadata: &ImageUserMetadata,
    ) -> Result<(), MetadataStorageError> {
        let (frontmatter, description, toml_data) = Self::split_metadata(metadata);

        // Write both files
        self.write_md_file(relative_path, &frontmatter, description.as_deref())
            .await?;
        self.write_toml_file(relative_path, &toml_data).await?;
        let caption = Caption::new(None, metadata.title.as_deref(), description.as_deref());
        let mut index = self.tag_index.lock().await;
        index.sidecars.insert(
            Self::get_toml_path(relative_path),
            TaggedSidecar::new(None, metadata.tags.clone(), metadata.ai_keywords.clone()),
        );
        index
            .captions
            .insert(Self::get_md_paths(relative_path).1, caption);
        drop(index);

        // Update cache (write-through)
        if let Ok(mut cache) = self.cache.lock() {
            cache.put(
                relative_path.to_string(),
                CacheEntry {
                    data: metadata.clone(),
                    cached_at: Instant::now(),
                },
            );
        }

        Ok(())
    }

    async fn save_astro(
        &self,
        relative_path: &str,
        astro: Option<&crate::types::AstroSolution>,
    ) -> Result<(), MetadataStorageError> {
        // Only the app-managed .toml is touched; the .md stays untouched
        let mut toml_data = self.read_toml_file(relative_path).await.unwrap_or_default();
        toml_data.astro = astro.cloned();
        self.write_toml_file(relative_path, &toml_data).await?;
        self.invalidate(relative_path);
        Ok(())
    }

    async fn load_face_checks(
        &self,
        relative_path: &str,
    ) -> Result<Vec<crate::FaceCheck>, MetadataStorageError> {
        Ok(self
            .read_toml_strictly(relative_path)
            .await?
            .unwrap_or_default()
            .face_checks)
    }

    async fn save_face_checks(
        &self,
        relative_path: &str,
        face_checks: Vec<crate::FaceCheck>,
    ) -> Result<(), MetadataStorageError> {
        let mut toml_data = self
            .read_toml_strictly(relative_path)
            .await?
            .unwrap_or_default();
        toml_data.face_checks = face_checks;
        self.write_toml_file(relative_path, &toml_data).await?;
        self.invalidate(relative_path);
        Ok(())
    }

    async fn delete(&self, relative_path: &str) -> Result<(), MetadataStorageError> {
        let toml_path = Self::get_toml_path(relative_path);
        let (full_ext_path, simple_path) = Self::get_md_paths(relative_path);

        // Delete all possible sidecar files
        let _ = self.storage.delete(&toml_path).await;
        let _ = self.storage.delete(&full_ext_path).await;
        let _ = self.storage.delete(&simple_path).await;
        let mut index = self.tag_index.lock().await;
        index.sidecars.remove(&toml_path);
        index.captions.remove(&full_ext_path);
        index.captions.remove(&simple_path);
        drop(index);

        // Invalidate cache
        self.invalidate(relative_path);

        Ok(())
    }

    async fn find_tag(
        &self,
        tag: &str,
        relative_paths: Vec<String>,
    ) -> Result<HashMap<String, TagMatch>, MetadataStorageError> {
        let tag = crate::normalize_tag(tag);
        let mut index = self.tag_index.lock().await;
        self.refresh_tag_index(&mut index, false).await?;
        Ok(relative_paths
            .into_iter()
            .filter_map(|path| {
                let sidecar = index.sidecars.get(&Self::get_toml_path(&path))?;
                let tag_match = TagMatch {
                    tag: sidecar.tags.contains(&tag),
                    keyword: sidecar.keywords.contains(&tag),
                };
                tag_match.any().then_some((path, tag_match))
            })
            .collect())
    }

    async fn prepare_search(&self) -> Result<(), MetadataStorageError> {
        let mut index = self.tag_index.lock().await;
        self.refresh_tag_index(&mut index, true).await
    }

    async fn find_words(
        &self,
        starts: &[String],
        relative_paths: Vec<String>,
    ) -> Result<HashMap<String, Vec<WordMatch>>, MetadataStorageError> {
        let mut index = self.tag_index.lock().await;
        self.refresh_tag_index(&mut index, true).await?;
        Ok(relative_paths
            .into_iter()
            .filter_map(|path| {
                let (full_ext_path, simple_path) = Self::get_md_paths(&path);
                let caption = index
                    .captions
                    .get(&full_ext_path)
                    .or_else(|| index.captions.get(&simple_path));
                let sidecar = index.sidecars.get(&Self::get_toml_path(&path));
                let matches = crate::match_words(
                    starts,
                    sidecar.map_or(&[], |s| &s.tags),
                    sidecar.map_or(&[], |s| &s.keywords),
                    caption.map_or("", |c| &c.text),
                );
                matches.iter().any(|m| m.any()).then_some((path, matches))
            })
            .collect())
    }

    async fn list_all(&self) -> Result<Vec<String>, MetadataStorageError> {
        // List all .toml and .md files and extract image paths
        match self.storage.list_recursive("").await {
            Ok(entries) => {
                let mut image_paths = std::collections::HashSet::new();

                for entry in entries {
                    if entry.is_dir {
                        continue;
                    }

                    // Check for .toml files
                    if entry.path.ends_with(".toml") {
                        if let Some(pos) = entry.path.rfind(".toml") {
                            image_paths.insert(entry.path[..pos].to_string());
                        }
                    }
                    // Check for .md files (but not _folder.md)
                    else if entry.path.ends_with(".md") && !entry.path.ends_with("_folder.md") {
                        // Handle IMAGE.jpg.md format
                        if let Some(pos) = entry.path.rfind(".md") {
                            let base = &entry.path[..pos];
                            // Check if it ends with an image extension
                            let extensions = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];
                            let mut found = false;
                            for ext in &extensions {
                                if base.to_lowercase().ends_with(ext) {
                                    // It's IMAGE.jpg.md format
                                    image_paths.insert(base.to_string());
                                    found = true;
                                    break;
                                }
                            }
                            if !found {
                                // It's IMAGE.md format - base is the stem
                                image_paths.insert(base.to_string());
                            }
                        }
                    }
                }

                Ok(image_paths.into_iter().collect())
            }
            Err(e) => Err(MetadataStorageError::Io(std::io::Error::other(
                e.to_string(),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PickStatus;
    use std::sync::Arc;
    use tenrankai_storage::FilesystemStorage;

    fn create_test_storage(dir: &std::path::Path) -> DynStorage {
        std::fs::create_dir_all(dir).ok();
        Arc::new(FilesystemStorage::new(dir))
    }

    #[test]
    fn test_sidecar_path_generation() {
        assert_eq!(
            StorageMetadataBackend::get_toml_path("photos/vacation/beach.jpg"),
            "photos/vacation/beach.toml"
        );
        assert_eq!(
            StorageMetadataBackend::get_toml_path("photos/vacation/sunset.png"),
            "photos/vacation/sunset.toml"
        );

        let (full, simple) = StorageMetadataBackend::get_md_paths("photos/beach.jpg");
        assert_eq!(full, "photos/beach.jpg.md");
        assert_eq!(simple, "photos/beach.md");
    }

    #[tokio::test]
    async fn tag_index_follows_saves_deletes_and_edited_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::with_options(create_test_storage(dir.path()), 10, 0);
        let mut tagged = ImageUserMetadata::new();
        tagged.tags = vec!["Sea".into()];
        let paths = || vec!["a.jpg".to_string(), "sub/b.jpg".to_string()];
        let find = async |tag| {
            let mut found: Vec<_> = backend
                .find_tag(tag, paths())
                .await
                .unwrap()
                .into_keys()
                .collect();
            found.sort();
            found
        };

        backend.save("a.jpg", &tagged).await.unwrap();
        backend.save("sub/b.jpg", &tagged).await.unwrap();
        assert_eq!(find("SEA ").await, paths());

        std::fs::write(dir.path().join("a.toml"), "tags = [\"mountains\"]").unwrap();
        assert_eq!(find("sea").await, ["sub/b.jpg"]);
        assert_eq!(find("mountains").await, ["a.jpg"]);

        backend.delete("sub/b.jpg").await.unwrap();
        assert!(find("sea").await.is_empty());
    }

    #[tokio::test]
    async fn tag_index_keeps_tags_and_ai_keywords_apart() {
        let dir = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::with_options(create_test_storage(dir.path()), 10, 0);
        let mut saved = ImageUserMetadata::new();
        saved.tags = vec!["sea".into()];
        saved.ai_keywords = vec!["Boat".into()];
        backend.save("saved.jpg", &saved).await.unwrap();
        std::fs::write(
            dir.path().join("read.toml"),
            "tags = [\"boat\"]\nai_keywords = [\"Sea\", \"BOAT\"]",
        )
        .unwrap();
        let paths = vec!["saved.jpg".to_string(), "read.jpg".to_string()];
        let only = |tag, keyword| TagMatch { tag, keyword };

        let sea = backend.find_tag("sea", paths.clone()).await.unwrap();
        assert_eq!(sea["saved.jpg"], only(true, false));
        assert_eq!(sea["read.jpg"], only(false, true));
        let boat = backend.find_tag("boat", paths.clone()).await.unwrap();
        assert_eq!(boat["saved.jpg"], only(false, true));
        assert_eq!(boat["read.jpg"], only(true, true));
        assert!(backend.find_tag("sand", paths).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn face_checks_survive_other_edits_and_a_broken_sidecar_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::new(create_test_storage(directory.path()));
        let checks = vec![crate::FaceCheck {
            sha256: "abc".into(),
            faces: vec![crate::FaceBox {
                x: 0.25,
                y: 0.5,
                width: 0.125,
                height: 0.25,
            }],
        }];
        assert!(backend.load_face_checks("a.jpg").await.unwrap().is_empty());
        backend
            .save_face_checks("a.jpg", checks.clone())
            .await
            .unwrap();

        let mut metadata = backend.load("a.jpg").await.unwrap().unwrap();
        metadata.tags = vec!["sea".into()];
        backend.save("a.jpg", &metadata).await.unwrap();
        metadata.tags.clear();
        backend.save("a.jpg", &metadata).await.unwrap();
        assert_eq!(backend.load_face_checks("a.jpg").await.unwrap(), checks);

        std::fs::write(directory.path().join("a.toml"), "face_checks = [").unwrap();
        assert!(backend.load_face_checks("a.jpg").await.is_err());
        assert!(backend.save_face_checks("a.jpg", vec![]).await.is_err());
    }

    #[tokio::test]
    async fn word_search_follows_captions_and_keeps_places_apart() {
        let dir = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::with_options(create_test_storage(dir.path()), 10, 0);
        let mut saved = ImageUserMetadata::new();
        saved.title = Some("Two Boats".into());
        saved.tags = vec!["black & white".into()];
        saved.ai_keywords = vec!["boat".into()];
        backend.save("saved.jpg", &saved).await.unwrap();
        let read = dir.path().join("read.jpg.md");
        std::fs::write(&read, "+++\nlocation = \"Hidden\"\n+++\n\nAt the *Harbor*").unwrap();
        std::fs::write(dir.path().join("_folder.md"), "# Harbor").unwrap();
        let find = async |text| {
            let paths = vec!["saved.jpg".to_string(), "read.jpg".to_string()];
            backend
                .find_words(&crate::words(text), paths)
                .await
                .unwrap()
        };
        let places = |tag, keyword, caption| WordMatch {
            tag,
            keyword,
            caption,
        };

        let found = find("BOAT whit").await;
        assert_eq!(found.len(), 1);
        assert_eq!(
            found["saved.jpg"],
            [places(false, true, true), places(true, false, false)]
        );
        assert_eq!(find("harb").await["read.jpg"], [places(false, false, true)]);
        assert!(find("hidden").await.is_empty());

        std::fs::write(&read, "At the lighthouse").unwrap();
        assert!(find("harbor").await.is_empty());
        assert_eq!(find("lighthouse").await.len(), 1);
        backend.delete("saved.jpg").await.unwrap();
        assert!(find("boat").await.is_empty());
    }

    #[tokio::test]
    async fn a_search_after_a_tag_page_reads_the_captions_too() {
        let dir = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::new(create_test_storage(dir.path()));
        std::fs::write(dir.path().join("a.md"), "A boat").unwrap();
        let paths = vec!["a.jpg".to_string()];
        assert!(
            backend
                .find_tag("boat", paths.clone())
                .await
                .unwrap()
                .is_empty()
        );
        let found = backend.find_words(&crate::words("boat"), paths).await;
        assert_eq!(found.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_prepared_search_reads_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::new(create_test_storage(dir.path()));
        std::fs::write(dir.path().join("a.md"), "A boat").unwrap();
        std::fs::write(dir.path().join("b.toml"), "tags = [\"boat\"]\n").unwrap();
        backend.prepare_search().await.unwrap();
        std::fs::remove_file(dir.path().join("a.md")).unwrap();
        std::fs::remove_file(dir.path().join("b.toml")).unwrap();

        let paths = vec!["a.jpg".to_string(), "b.jpg".to_string()];
        let found = backend
            .find_words(&crate::words("boat"), paths.clone())
            .await;
        assert_eq!(found.unwrap().len(), 2);
        let found = backend.find_tag("boat", paths).await;
        assert_eq!(found.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn same_stem_photo_and_video_keep_independent_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let backend = StorageMetadataBackend::new(create_test_storage(dir.path()));
        let mut photo = ImageUserMetadata::new();
        photo.title = Some("Photo caption".into());
        photo.pick_status = Some(PickStatus::Pick);
        let mut video = ImageUserMetadata::new();
        video.title = Some("Video caption".into());
        video.pick_status = Some(PickStatus::NoPick);
        backend.save("scene.jpg", &photo).await.unwrap();
        backend.save("scene.mov", &video).await.unwrap();
        backend.clear_cache();
        assert_eq!(
            backend.load("scene.jpg").await.unwrap().unwrap().title,
            photo.title
        );
        assert_eq!(
            backend
                .load("scene.mov")
                .await
                .unwrap()
                .unwrap()
                .pick_status,
            video.pick_status
        );
        backend.delete("scene.mov").await.unwrap();
        backend.clear_cache();
        assert!(backend.load("scene.mov").await.unwrap().is_none());
        assert_eq!(
            backend.load("scene.jpg").await.unwrap().unwrap().title,
            photo.title
        );
        assert!(dir.path().join("scene.md").exists());
        assert!(!dir.path().join("scene.mov.md").exists());
    }

    #[tokio::test]
    async fn test_save_and_load() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        let mut metadata = ImageUserMetadata::new();
        metadata.title = Some("Test Image".to_string());
        metadata.description = Some("A beautiful sunset".to_string());
        metadata.highlighted = true;
        metadata.pick_status = Some(PickStatus::Pick);
        metadata.add_comment("user1".to_string(), "Great shot!".to_string(), None, None);
        metadata.tags = vec!["landscape".to_string(), "sunset".to_string()];

        // Save metadata
        backend.save("test_image.jpg", &metadata).await.unwrap();

        // Verify .md file exists
        let md_path = temp_dir.path().join("test_image.md");
        assert!(md_path.exists());
        let md_content = std::fs::read_to_string(&md_path).unwrap();
        assert!(md_content.contains("title = \"Test Image\""));
        assert!(md_content.contains("A beautiful sunset"));

        // Verify .toml file exists
        let toml_path = temp_dir.path().join("test_image.toml");
        assert!(toml_path.exists());
        let toml_content = std::fs::read_to_string(&toml_path).unwrap();
        assert!(toml_content.contains("highlighted = true"));
        assert!(toml_content.contains("pick_status = \"pick\""));

        // Clear cache and load back
        backend.clear_cache();
        let loaded = backend.load("test_image.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Test Image".to_string()));
        assert_eq!(loaded.description, Some("A beautiful sunset".to_string()));
        assert!(loaded.highlighted);
        assert_eq!(loaded.pick_status, Some(PickStatus::Pick));
        assert_eq!(loaded.comments.len(), 1);
        assert_eq!(loaded.comments[0].text, "Great shot!");
        assert_eq!(loaded.tags.len(), 2);
    }

    #[tokio::test]
    async fn test_cache_hit() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        let mut metadata = ImageUserMetadata::new();
        metadata.title = Some("Cached".to_string());

        backend.save("cached.jpg", &metadata).await.unwrap();

        // First load populates cache
        let _ = backend.load("cached.jpg").await.unwrap();
        assert_eq!(backend.cache_len(), 1);

        // Second load should hit cache
        let loaded = backend.load("cached.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Cached".to_string()));
    }

    #[tokio::test]
    async fn an_analysis_without_keywords_is_saved_too() {
        let dir = tempfile::tempdir().unwrap();
        let backend = || StorageMetadataBackend::new(create_test_storage(dir.path()));
        let mut metadata = ImageUserMetadata::new();
        metadata.set_ai_analysis(vec![], String::new());
        assert!(!metadata.is_toml_empty());
        backend().save("a.jpg", &metadata).await.unwrap();
        assert!(
            backend()
                .load("a.jpg")
                .await
                .unwrap()
                .is_some_and(|metadata| metadata.has_ai_analysis())
        );

        metadata.clear_ai_analysis();
        backend().save("a.jpg", &metadata).await.unwrap();
        assert!(!dir.path().join("a.toml").exists());
    }

    #[tokio::test]
    async fn test_load_nonexistent() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        let loaded = backend.load("nonexistent.jpg").await.unwrap();
        assert!(loaded.is_none());
    }

    #[tokio::test]
    async fn test_read_existing_md_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        // Create an existing .md file
        let md_content = r#"+++
title = "Existing Title"
telescope = "RedCat 51"
+++

This is a pre-existing description.
"#;
        std::fs::write(temp_dir.path().join("existing.md"), md_content).unwrap();

        let loaded = backend.load("existing.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Existing Title".to_string()));
        assert_eq!(loaded.telescope, Some("RedCat 51".to_string()));
        assert!(
            loaded
                .description
                .as_ref()
                .unwrap()
                .contains("pre-existing")
        );
    }

    #[tokio::test]
    async fn test_delete_clears_both_files() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        let mut metadata = ImageUserMetadata::new();
        metadata.title = Some("To Delete".to_string());
        metadata.highlighted = true;

        backend.save("delete_me.jpg", &metadata).await.unwrap();

        // Verify files exist
        assert!(temp_dir.path().join("delete_me.md").exists());
        assert!(temp_dir.path().join("delete_me.toml").exists());

        // Delete
        backend.delete("delete_me.jpg").await.unwrap();

        // Verify files are gone
        assert!(!temp_dir.path().join("delete_me.md").exists());
        assert!(!temp_dir.path().join("delete_me.toml").exists());

        // Cache should be invalidated
        let loaded = backend.load("delete_me.jpg").await.unwrap();
        assert!(loaded.is_none());
    }

    #[tokio::test]
    async fn test_ttl_expiry() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        // Create backend with 1 second TTL
        let backend = StorageMetadataBackend::with_options(storage, 100, 1);

        let mut metadata = ImageUserMetadata::new();
        metadata.title = Some("TTL Test".to_string());

        backend.save("ttl_test.jpg", &metadata).await.unwrap();

        // First load should populate cache
        let _ = backend.load("ttl_test.jpg").await.unwrap();
        assert_eq!(backend.cache_len(), 1);

        // Modify the file directly (simulating external change)
        let md_content = r#"+++
title = "Modified Title"
+++

Modified content
"#;
        std::fs::write(temp_dir.path().join("ttl_test.md"), md_content).unwrap();

        // Immediate re-load should return cached value (not modified)
        let loaded = backend.load("ttl_test.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("TTL Test".to_string()));

        // Wait for TTL to expire
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

        // Now load should fetch fresh data
        let loaded = backend.load("ttl_test.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Modified Title".to_string()));
    }

    #[tokio::test]
    async fn test_lru_eviction() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        // Create backend with max 2 entries
        let backend = StorageMetadataBackend::with_options(storage, 2, 60);

        // Create and load 3 files
        for i in 0..3 {
            let mut metadata = ImageUserMetadata::new();
            metadata.title = Some(format!("Image {}", i));
            backend
                .save(&format!("img{}.jpg", i), &metadata)
                .await
                .unwrap();
            let _ = backend.load(&format!("img{}.jpg", i)).await.unwrap();
        }

        // Cache should only have 2 entries (LRU limit)
        assert_eq!(backend.cache_len(), 2);

        // The oldest (img0) should have been evicted
        // Access img1 and img2 to verify they're still cached
        let _ = backend.load("img1.jpg").await.unwrap();
        let _ = backend.load("img2.jpg").await.unwrap();
        // Cache still at limit
        assert_eq!(backend.cache_len(), 2);
    }

    #[tokio::test]
    async fn test_merge_md_and_toml() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        // Create .md file with title and description
        let md_content = r#"+++
title = "MD Title"
telescope = "RedCat 51"
+++

Description from MD file.
"#;
        std::fs::write(temp_dir.path().join("merge_test.md"), md_content).unwrap();

        // Create .toml file with different data
        let toml_content = r#"
highlighted = true
pick_status = "pick"
tags = ["tag1", "tag2"]

[[comments]]
id = "comment-1"
author = "user1"
text = "Nice!"
created_at = "2024-01-01T00:00:00Z"
"#;
        std::fs::write(temp_dir.path().join("merge_test.toml"), toml_content).unwrap();

        // Load should merge both files
        let loaded = backend.load("merge_test.jpg").await.unwrap().unwrap();

        // From .md file
        assert_eq!(loaded.title, Some("MD Title".to_string()));
        assert_eq!(loaded.telescope, Some("RedCat 51".to_string()));
        assert!(
            loaded
                .description
                .as_ref()
                .unwrap()
                .contains("Description from MD")
        );

        // From .toml file
        assert!(loaded.highlighted);
        assert_eq!(loaded.pick_status, Some(PickStatus::Pick));
        assert_eq!(loaded.tags.len(), 2);
        assert_eq!(loaded.comments.len(), 1);
    }

    #[tokio::test]
    async fn test_full_extension_md_priority() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        // Create both image.jpg.md and image.md with different content
        let full_ext_content = r#"+++
title = "Full Extension"
+++
Full extension content
"#;
        let simple_content = r#"+++
title = "Simple Name"
+++
Simple name content
"#;

        std::fs::write(temp_dir.path().join("priority.jpg.md"), full_ext_content).unwrap();
        std::fs::write(temp_dir.path().join("priority.md"), simple_content).unwrap();

        // Full extension path should take priority
        let loaded = backend.load("priority.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Full Extension".to_string()));
    }

    #[tokio::test]
    async fn test_md_without_frontmatter() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        // Create .md file without frontmatter
        let md_content = "# My Image Title\n\nThis is just plain markdown without frontmatter.";
        std::fs::write(temp_dir.path().join("plain.md"), md_content).unwrap();

        let loaded = backend.load("plain.jpg").await.unwrap().unwrap();

        // Title should be None (not extracted from markdown H1)
        assert!(loaded.title.is_none());
        // Description should contain the full content
        assert!(
            loaded
                .description
                .as_ref()
                .unwrap()
                .contains("My Image Title")
        );
        assert!(
            loaded
                .description
                .as_ref()
                .unwrap()
                .contains("plain markdown")
        );
    }

    #[tokio::test]
    async fn test_astronomical_and_location_roundtrip() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        let mut metadata = ImageUserMetadata::new();
        metadata.title = Some("Andromeda Galaxy".to_string());
        metadata.description = Some("M31 from my backyard".to_string());
        metadata.telescope = Some("William Optics RedCat 51".to_string());
        metadata.mount = Some("Sky-Watcher EQ6-R Pro".to_string());
        metadata.filters = Some("Optolong L-eXtreme".to_string());
        metadata.total_exposure_time = Some(4.5);
        metadata.ra = Some("00h 42m 44s".to_string());
        metadata.dec = Some("+41° 16' 09\"".to_string());
        metadata.additional_details = Some("120x120s subs, Bortle 4".to_string());
        metadata.camera_make = Some("ZWO".to_string());
        metadata.camera_model = Some("ASI2600MC Pro".to_string());
        metadata.iso = Some(100);
        metadata.latitude = Some(45.5231);
        metadata.longitude = Some(-122.6765);

        backend.save("astro.jpg", &metadata).await.unwrap();
        backend.clear_cache();

        let loaded = backend.load("astro.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Andromeda Galaxy".to_string()));
        assert_eq!(loaded.description, Some("M31 from my backyard".to_string()));
        assert_eq!(
            loaded.telescope,
            Some("William Optics RedCat 51".to_string())
        );
        assert_eq!(loaded.mount, Some("Sky-Watcher EQ6-R Pro".to_string()));
        assert_eq!(loaded.filters, Some("Optolong L-eXtreme".to_string()));
        assert_eq!(loaded.total_exposure_time, Some(4.5));
        assert_eq!(loaded.ra, Some("00h 42m 44s".to_string()));
        assert_eq!(loaded.dec, Some("+41° 16' 09\"".to_string()));
        assert_eq!(
            loaded.additional_details,
            Some("120x120s subs, Bortle 4".to_string())
        );
        assert_eq!(loaded.camera_make, Some("ZWO".to_string()));
        assert_eq!(loaded.camera_model, Some("ASI2600MC Pro".to_string()));
        assert_eq!(loaded.iso, Some(100));
        assert_eq!(loaded.latitude, Some(45.5231));
        assert_eq!(loaded.longitude, Some(-122.6765));
    }

    #[tokio::test]
    async fn test_read_existing_md_with_astronomical_fields() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        let backend = StorageMetadataBackend::new(storage);

        let md_content = r#"+++
title = "Andromeda Galaxy"
telescope = "William Optics RedCat 51"
mount = "Sky-Watcher EQ6-R Pro"
filters = "Optolong L-eXtreme"
total_exposure_time = 4.5
ra = "00h 42m 44s"
dec = "+41° 16' 09\""
additional_details = "120x120s subs, Bortle 4"
camera_make = "ZWO"
camera_model = "ASI2600MC Pro"
iso = 100
latitude = 45.5231
longitude = -122.6765
+++

This is a beautiful capture of the Andromeda Galaxy (M31).
"#;
        std::fs::write(temp_dir.path().join("astro.md"), md_content).unwrap();

        let loaded = backend.load("astro.jpg").await.unwrap().unwrap();
        assert_eq!(loaded.title, Some("Andromeda Galaxy".to_string()));
        assert_eq!(
            loaded.telescope,
            Some("William Optics RedCat 51".to_string())
        );
        assert_eq!(loaded.mount, Some("Sky-Watcher EQ6-R Pro".to_string()));
        assert_eq!(loaded.filters, Some("Optolong L-eXtreme".to_string()));
        assert_eq!(loaded.total_exposure_time, Some(4.5));
        assert_eq!(loaded.ra, Some("00h 42m 44s".to_string()));
        assert_eq!(loaded.dec, Some("+41° 16' 09\"".to_string()));
        assert_eq!(
            loaded.additional_details,
            Some("120x120s subs, Bortle 4".to_string())
        );
        assert_eq!(loaded.camera_make, Some("ZWO".to_string()));
        assert_eq!(loaded.camera_model, Some("ASI2600MC Pro".to_string()));
        assert_eq!(loaded.iso, Some(100));
        assert_eq!(loaded.latitude, Some(45.5231));
        assert_eq!(loaded.longitude, Some(-122.6765));
        assert!(
            loaded
                .description
                .as_ref()
                .unwrap()
                .contains("beautiful capture")
        );
    }

    #[tokio::test]
    async fn test_custom_cache_size() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = create_test_storage(temp_dir.path());
        // Create backend with custom cache size of 5
        let backend = StorageMetadataBackend::with_cache_size(storage, 5);

        // Create and load 6 files
        for i in 0..6 {
            let mut metadata = ImageUserMetadata::new();
            metadata.title = Some(format!("Image {}", i));
            backend
                .save(&format!("custom{}.jpg", i), &metadata)
                .await
                .unwrap();
            let _ = backend.load(&format!("custom{}.jpg", i)).await.unwrap();
        }

        // Cache should respect the custom size limit
        assert_eq!(backend.cache_len(), 5);
    }
}
