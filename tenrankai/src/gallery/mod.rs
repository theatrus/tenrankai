// Gallery module - Main entry point
mod cache;
mod core;
pub(crate) mod duplicate_choices;
pub(crate) mod duplicates;
mod error;
mod exports;
mod faces;
mod file_jobs;
mod folder_file;
mod folder_settings;
pub mod grouping;
mod handlers;
pub mod image_processing;
mod indexing;
mod live_photos;
mod metadata;
pub mod metadata_sources;
pub(crate) mod moves;
pub mod path_utils;
pub(crate) mod raw_preview;
pub mod raw_render;
pub(crate) mod rename;
mod task_deduplicator;
mod tiff;
mod types;
pub(crate) mod video;
mod video_http;
pub use video_http::video_handler_for_named;

// Re-export public items
pub use cache::{CacheFile, CacheFileKind, MAX_TILE_DIMENSION};
pub use core::BreadcrumbItem;
pub use error::GalleryError;
pub use faces::ImageFaces;
pub use handlers::{
    DownloadFolderQuery, download_folder_handler, gallery_handler_for_named,
    gallery_root_handler_for_named, image_detail_handler_for_named, image_handler_for_named,
    image_handler_for_named_v2, raw_download_handler, search_handler_for_named,
    tag_handler_for_named,
};
pub use types::*;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize},
    },
    time::SystemTime,
};
use tokio::sync::{Mutex, RwLock, Semaphore};

use crate::cache::PersistentCache;
use tokio_util::sync::CancellationToken;
use tracing::error;
use tracing::info;
use tracing::warn;

use crate::storage::DynStorage;

use self::task_deduplicator::TaskDeduplicator;

pub type SharedGallery = Arc<Gallery>;

const NEW_IMAGES_FILE: &str = "new_images.json";

/// Images that a rescan or an upload has added, for whoever listens
#[derive(Default)]
pub(crate) struct NewImages {
    state: std::sync::Mutex<NewImagesState>,
    added: tokio::sync::Notify,
}

#[derive(Default)]
struct NewImagesState {
    /// None until someone listens
    paths: Option<Vec<String>>,
    /// Taken, but not done yet
    in_work: Vec<String>,
    /// From before a restart
    restored: Vec<String>,
    /// What the file says
    saved: Vec<String>,
}

impl NewImages {
    pub(crate) fn listen(&self) {
        let mut state = self.lock();
        let restored = std::mem::take(&mut state.restored);
        state.paths.get_or_insert_default().extend(restored);
        drop(state);
        self.add([]);
    }

    pub(crate) fn add(&self, new: impl IntoIterator<Item = String>) {
        if let Some(paths) = self.lock().paths.as_mut() {
            paths.extend(new);
            if !paths.is_empty() {
                self.added.notify_one();
            }
        }
    }

    pub(crate) async fn added(&self) {
        self.added.notified().await;
    }

    pub(crate) fn has_any(&self) -> bool {
        (self.lock().paths.as_ref()).is_some_and(|paths| !paths.is_empty())
    }

    /// Say [`Self::done`] when these are done.
    pub(crate) fn take(&self) -> Vec<String> {
        let mut state = self.lock();
        let paths = state.paths.as_mut().map(std::mem::take).unwrap_or_default();
        state.in_work.clone_from(&paths);
        paths
    }

    pub(crate) fn done(&self) {
        self.lock().in_work.clear();
    }

    /// Remember those that nobody is done with, to go on after a restart
    pub(crate) async fn save(&self, storage: &DynStorage) -> Result<(), GalleryError> {
        let unfinished = {
            let state = self.lock();
            let Some(paths) = &state.paths else {
                return Ok(());
            };
            let unfinished: Vec<String> = state.in_work.iter().chain(paths).cloned().collect();
            if unfinished == state.saved {
                return Ok(());
            }
            unfinished
        };
        let content = serde_json::to_vec(&unfinished)?;
        storage.write(NEW_IMAGES_FILE, content.into()).await?;
        self.lock().saved = unfinished;
        Ok(())
    }

    pub(crate) async fn load(&self, storage: &DynStorage) {
        let paths: Vec<String> = match storage.read(NEW_IMAGES_FILE).await {
            Ok(content) => serde_json::from_slice(&content).unwrap_or_default(),
            Err(_) => return,
        };
        let mut state = self.lock();
        state.saved.clone_from(&paths);
        state.restored = paths;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, NewImagesState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub struct Gallery {
    pub(crate) config: crate::GallerySystemConfig,
    /// Resolved source directory path (for filesystem sources only, for security checks)
    pub(crate) source_path: PathBuf,
    /// Storage backend for source images (will be used in upcoming phases)
    #[allow(dead_code)]
    pub(crate) source_storage: DynStorage,
    /// Resolved cache directory path (parsed from config.cache_directory URL)
    pub(crate) cache_path: PathBuf,
    /// Storage backend for cache files
    pub(crate) cache_storage: DynStorage,
    /// Image metadata cache (dimensions, EXIF, etc.)
    pub(crate) image_cache: Arc<PersistentCache<ImageMetadata>>,
    /// Folder cache (metadata, contents, counts, previews - unified)
    pub(crate) folder_cache: Arc<PersistentCache<CachedFolderMetadata>>,
    /// Cache version and refresh timestamp
    pub(crate) cache_metadata: Arc<RwLock<CacheMetadata>>,
    pub(crate) image_indexer: Arc<RwLock<indexing::ImageIndexer>>,
    pub(crate) user_metadata_storage: Arc<dyn crate::metadata_storage::MetadataStorage>,
    pub(crate) task_deduplicator: TaskDeduplicator,
    /// Cancellation token for background tasks
    pub(crate) shutdown_token: CancellationToken,
    /// Token for cancelling pre-generation tasks
    pub(crate) pregeneration_token: Arc<Mutex<CancellationToken>>,
    /// Atomic flag for synchronous cancellation checks (e.g., in spawn_blocking)
    pub(crate) shutdown_flag: Arc<AtomicBool>,
    /// Shared processing pool for images and videos (prevents resource exhaustion)
    pub(crate) image_processing_semaphore: Arc<Semaphore>,
    /// What images need before they enter the processing pool
    pub(crate) memory_budget: Arc<image_processing::MemoryBudget>,
    /// Counter for active processing tasks, including async video jobs (for shutdown)
    pub(crate) active_blocking_tasks: Arc<AtomicUsize>,
    /// Loaded image watermark (if configured)
    pub(crate) image_watermark: Option<Arc<tenrankai_image::ImageWatermark>>,
    /// Hash of watermark file modification time (for cache invalidation)
    pub(crate) image_watermark_hash: Option<String>,
    /// Notifies listeners when metadata refresh completes (for shortcode index rebuild)
    pub(crate) metadata_generation: Arc<tokio::sync::Notify>,
    pub(crate) new_images: NewImages,
    /// What each image looks like, to find the same one elsewhere in the gallery
    pub(crate) fingerprints: PersistentCache<duplicates::Fingerprint>,
    /// Held while fingerprints are being made
    pub(crate) fingerprints_running: Mutex<()>,
    /// Held while files are moved, copied, renamed or deleted
    pub(crate) file_changes: Arc<Mutex<()>>,
    /// The face checks that the cached files of an image were made with, and
    /// when the sidecar was last read
    pub(crate) face_checks_applied:
        RwLock<std::collections::HashMap<String, (String, std::time::Instant)>>,
    pub(crate) saving_face_checks: Mutex<()>,
    /// The folders with settings of their own
    pub(crate) folder_settings:
        std::sync::RwLock<std::collections::HashMap<String, folder_settings::FolderSettings>>,
    pub(crate) export_links: std::sync::RwLock<exports::ExportLinks>,
    /// The same as in `image_cache`, for the names of cached files
    pub(crate) raw_edits: std::sync::RwLock<std::collections::HashMap<String, types::RawEdits>>,
    /// The videos that are clips of Live Photos, with or without their photo
    pub(crate) live_photo_clips: std::sync::RwLock<std::collections::HashSet<String>>,
    pub(crate) raw_renders: raw_render::RawRenders,
    pub(crate) raw_processor: Option<Arc<raw_render::RawProcessor>>,
    pub(crate) raw_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Asks for a rescan before the next one is due
    pub(crate) rescan: tokio::sync::Notify,
    pub(crate) video_records: RwLock<std::collections::HashMap<String, video::VideoRecord>>,
    pub(crate) video_wakeup: tokio::sync::Notify,
    pub(crate) video_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Gallery {
    pub fn new(
        mut config: crate::GallerySystemConfig,
        source_storage: DynStorage,
        cache_storage: DynStorage,
    ) -> Self {
        if config.hide_faces.is_some() && config.video.take().is_some() {
            warn!(
                "Gallery '{}' hides faces, which doesn't work for videos: leaving them out",
                config.name
            );
        }
        // Parse the source_directory URL to get the path (for filesystem security checks)
        // For filesystem: actual path. For S3: use empty path (security handled by storage abstraction)
        let source_path = crate::storage::StorageUrl::parse(&config.source_directory)
            .ok()
            .and_then(|url| url.filesystem_path().cloned())
            .unwrap_or_default(); // Empty for S3 (not used)

        // Parse the cache_directory URL to get the clean path
        // For filesystem: actual path. For S3: use a placeholder (we use storage abstraction)
        let cache_path = crate::storage::StorageUrl::parse(&config.cache_directory)
            .ok()
            .and_then(|url| url.filesystem_path().cloned())
            .unwrap_or_else(|| PathBuf::from("cache")); // Placeholder for S3

        // Start with empty caches - they will be loaded asynchronously via initialize_and_check_version()
        let image_cache = Arc::new(PersistentCache::new("metadata_cache.json"));
        let folder_cache = Arc::new(PersistentCache::new("folder_cache.json"));
        let cache_metadata = CacheMetadata {
            version: String::new(), // Empty version will trigger loading in initialize
            last_full_refresh: SystemTime::UNIX_EPOCH,
            purge_transformed_derivatives: false,
        };

        let image_indexer = indexing::ImageIndexer::new(config.image_indexing);

        // Create storage-backed metadata storage using source storage
        // User metadata is stored alongside source images in the same storage backend
        let user_metadata_storage: Arc<dyn crate::metadata_storage::MetadataStorage> = Arc::new(
            crate::metadata_storage::StorageMetadataBackend::with_cache_size(
                source_storage.clone(),
                config.metadata_cache_size,
            ),
        );

        Self {
            fingerprints: PersistentCache::new("fingerprints.json"),
            fingerprints_running: Mutex::new(()),
            file_changes: Default::default(),
            face_checks_applied: RwLock::new(std::collections::HashMap::new()),
            saving_face_checks: Mutex::new(()),
            folder_settings: Default::default(),
            export_links: Default::default(),
            raw_edits: Default::default(),
            live_photo_clips: Default::default(),
            raw_renders: Default::default(),
            raw_processor: raw_render::RawProcessor::shared(),
            raw_task: Mutex::new(None),
            rescan: Default::default(),
            video_records: RwLock::new(std::collections::HashMap::new()),
            video_wakeup: tokio::sync::Notify::new(),
            video_task: Mutex::new(None),
            config,
            source_path,
            source_storage,
            cache_path,
            cache_storage,
            image_cache,
            folder_cache,
            cache_metadata: Arc::new(RwLock::new(cache_metadata)),
            image_indexer: Arc::new(RwLock::new(image_indexer)),
            user_metadata_storage,
            task_deduplicator: TaskDeduplicator::new(),
            shutdown_token: CancellationToken::new(),
            pregeneration_token: Arc::new(Mutex::new(CancellationToken::new())),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            // Limit concurrent image processing to prevent memory exhaustion
            // Use number of CPUs as the limit for a reasonable balance
            image_processing_semaphore: Arc::new(Semaphore::new(num_cpus::get())),
            memory_budget: image_processing::MemoryBudget::shared(),
            active_blocking_tasks: Arc::new(AtomicUsize::new(0)),
            image_watermark: None,
            image_watermark_hash: None,
            metadata_generation: Arc::new(tokio::sync::Notify::new()),
            new_images: NewImages::default(),
        }
    }

    pub async fn load_image_watermark(&mut self) -> Result<(), GalleryError> {
        let wm_config = match &self.config.image_watermark {
            Some(cfg) => cfg,
            None => return Ok(()),
        };

        match self.source_storage.read(&wm_config.image).await {
            Ok(bytes) => match tenrankai_image::ImageWatermark::load(&bytes) {
                Ok(wm) => {
                    let hash = self.compute_watermark_hash(wm_config).await;
                    info!(
                        "Loaded image watermark '{}' ({}x{}, hash: {})",
                        wm_config.image,
                        wm.width(),
                        wm.height(),
                        hash.as_deref().unwrap_or("none")
                    );
                    self.image_watermark = Some(Arc::new(wm));
                    self.image_watermark_hash = hash;
                }
                Err(e) => {
                    error!(
                        "Failed to parse watermark image '{}': {}",
                        wm_config.image, e
                    );
                }
            },
            Err(e) => {
                error!(
                    "Failed to load watermark image '{}': {}",
                    wm_config.image, e
                );
            }
        }

        Ok(())
    }

    async fn compute_watermark_hash(
        &self,
        config: &crate::config::ImageWatermarkConfig,
    ) -> Option<String> {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();

        // Include file modification time
        if let Ok(meta) = self.source_storage.metadata(&config.image).await
            && let Some(mtime) = meta.last_modified
        {
            let timestamp = mtime
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            hasher.update(timestamp.to_le_bytes());
        }

        // Include all config settings so cache is invalidated when they change
        hasher.update(config.image.as_bytes());
        hasher.update(format!("{:?}", config.position).as_bytes());
        hasher.update(config.opacity.to_le_bytes());
        hasher.update(config.scale.to_le_bytes());
        hasher.update(config.padding.to_le_bytes());
        hasher.update([config.adaptive as u8]);

        let hash = hex::encode(hasher.finalize());
        Some(hash[..8].to_string())
    }

    pub fn get_image_watermark(&self) -> Option<&Arc<tenrankai_image::ImageWatermark>> {
        self.image_watermark.as_ref()
    }

    pub fn get_image_watermark_hash(&self) -> Option<&str> {
        self.image_watermark_hash.as_deref()
    }

    /// Determine if watermark should be applied to an image at the given path and size
    /// Returns false for images in the _watermark folder to avoid recursive watermarking
    pub fn should_apply_watermark(&self, relative_path: &str, size: &str) -> bool {
        // Check if watermarking is configured at all
        let has_watermark =
            self.config.copyright_holder.is_some() || self.image_watermark.is_some();
        if !has_watermark {
            return false;
        }

        // Don't apply watermarks to images in the watermark folder
        if relative_path.starts_with("_watermark/") || relative_path == "_watermark" {
            return false;
        }

        // Check if this size should be watermarked based on config
        // For image watermarks, check the apply_to_* settings
        // For text-only watermarks (copyright_holder), default to medium only for backward compat
        let size_lower = size.to_lowercase();
        let base_size = size_lower.trim_end_matches("@2x");

        if let Some(ref wm_config) = self.config.image_watermark {
            match base_size {
                "gallery" => wm_config.apply_to_gallery,
                "medium" => wm_config.apply_to_medium,
                "large" => wm_config.apply_to_large,
                _ => false, // thumbnails and tiles never get watermarked
            }
        } else {
            // Text-only watermark (copyright_holder): medium only for backward compat
            base_size == "medium"
        }
    }

    pub(crate) fn is_image(&self, path: &str) -> bool {
        !grouping::is_hidden_file(path)
            && grouping::get_extension(path).is_some_and(grouping::is_image_extension)
    }

    pub(crate) fn is_media(&self, path: &str) -> bool {
        self.is_image(path)
            || (self.config.video.is_some()
                && !grouping::is_hidden_file(path)
                && tenrankai_video::is_video_path(path))
    }

    /// Returns the source directory path for filesystem-based sources.
    /// For S3-backed sources, this returns an empty path.
    pub fn source_directory(&self) -> &std::path::Path {
        &self.source_path
    }

    /// Returns true if the source is backed by S3 storage
    pub fn is_source_remote(&self) -> bool {
        self.source_path.as_os_str().is_empty()
    }

    /// Returns the source storage backend
    pub fn source_storage(&self) -> &DynStorage {
        &self.source_storage
    }

    /// Returns the cache storage backend
    pub fn cache_storage(&self) -> &DynStorage {
        &self.cache_storage
    }

    pub async fn is_metadata_cache_empty(&self) -> bool {
        self.image_cache.is_empty().await
    }

    pub(crate) fn is_new(&self, modification_date: Option<SystemTime>) -> bool {
        match (self.config.new_threshold_days, modification_date) {
            (Some(days), Some(mod_date)) => {
                if let Ok(elapsed) = SystemTime::now().duration_since(mod_date) {
                    let seconds_in_day = 86400;
                    let threshold_seconds = days as u64 * seconds_in_day;
                    elapsed.as_secs() <= threshold_seconds
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    // === URL Building Helpers ===

    /// Build an image URL for a specific size variant.
    /// Format: `{url_prefix}/_image/{url_id}/{size}`
    pub(crate) fn build_image_url(&self, url_id: &str, size: &str) -> String {
        format!("{}/_image/{}/{}", self.config.url_prefix, url_id, size)
    }

    /// Build a thumbnail URL for an image.
    pub(crate) fn build_thumbnail_url(&self, url_id: &str) -> String {
        self.build_image_url(url_id, "thumbnail")
    }

    /// Build a gallery-size URL for an image.
    pub(crate) fn build_gallery_url(&self, url_id: &str) -> String {
        self.build_image_url(url_id, "gallery")
    }

    /// Build a medium-size URL for an image.
    pub(crate) fn build_medium_url(&self, url_id: &str) -> String {
        self.build_image_url(url_id, "medium")
    }

    /// Build the base image URL (without size).
    /// Format: `{url_prefix}/_image/{url_id}`
    pub(crate) fn build_image_base_url(&self, url_id: &str) -> String {
        format!("{}/_image/{}", self.config.url_prefix, url_id)
    }

    /// Build a URL identifier for an image path.
    /// Uses the image indexer if available, otherwise URL-encodes the path.
    pub(crate) async fn build_url_identifier(&self, path: &str) -> String {
        let indexer = self.image_indexer.read().await;
        indexer
            .get_index(path)
            .map(|s| s.to_string())
            .unwrap_or_else(|| urlencoding::encode(path).to_string())
    }

    pub async fn refresh_metadata_and_pregenerate_cache(
        self: Arc<Self>,
        pregenerate: bool,
    ) -> Result<(), GalleryError> {
        // Cancel any existing pre-generation tasks
        {
            let mut token_guard = self.pregeneration_token.lock().await;
            token_guard.cancel();
            *token_guard = CancellationToken::new();
        }

        // First refresh metadata
        self.clone().refresh_all_metadata().await?;
        self.purge_transformed_derivatives_if_pending().await;

        self.metadata_generation.notify_one();

        // Validate preview readiness flags against current cache state
        if self.is_pregeneration_enabled() {
            info!("Validating preview readiness flags...");
            let cache_files = self.load_cache_file_set().await;
            let all_paths: Vec<String> = {
                let cache = self.image_cache.read_all().await;
                cache.keys().cloned().collect()
            };
            let mut ready = 0usize;
            let mut not_ready = 0usize;
            for path in &all_paths {
                if self.update_preview_readiness(path, &cache_files).await {
                    ready += 1;
                } else {
                    not_ready += 1;
                }
            }
            info!(
                "Preview readiness validation: {} ready, {} not ready out of {} images",
                ready,
                not_ready,
                all_paths.len()
            );
            if let Err(e) = self.save_metadata_cache().await {
                error!("Failed to save readiness flags: {}", e);
            }
        }

        // Pre-generate missing formats if enabled
        if pregenerate {
            info!("Spawning background task for cache pre-generation (missing formats only)");
            let gallery_clone = self.clone();
            let token = self.pregeneration_token.lock().await.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = token.cancelled() => {
                        info!("Cache pre-generation cancelled");
                    }
                    _ = async {
                        info!("Starting cache pre-generation in background after metadata refresh");
                        if let Err(e) = gallery_clone.pregenerate_all_images_cache().await {
                            error!("Failed to pre-generate image cache: {}", e);
                        } else {
                            info!("Background cache pre-generation completed successfully");
                        }
                    } => {}
                }
            });
        }

        Ok(())
    }

    pub fn get_config(&self) -> &crate::GallerySystemConfig {
        &self.config
    }

    pub fn metadata_generation_notify(&self) -> &Arc<tokio::sync::Notify> {
        &self.metadata_generation
    }

    /// Trigger shutdown of all background tasks and wait for them to complete
    pub async fn shutdown(&self) {
        info!("Shutting down gallery '{}'", self.config.name);
        // Set atomic flag for synchronous code (e.g., blocking tile generation)
        self.shutdown_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.shutdown_token.cancel();
        // Also cancel any running pre-generation tasks
        self.pregeneration_token.lock().await.cancel();

        for task in [&self.video_task, &self.raw_task] {
            if let Some(task) = task.lock().await.take() {
                let _ = task.await;
            }
        }

        // It stops after the current file, and the next start finishes it
        drop(self.file_changes.lock().await);

        // Wait for blocking image tasks and queue-dispatched video jobs to complete
        let mut wait_count = 0;
        loop {
            let active = self
                .active_blocking_tasks
                .load(std::sync::atomic::Ordering::SeqCst);
            if active == 0 {
                break;
            }
            wait_count += 1;
            if wait_count == 1 {
                info!(
                    "Waiting for {} active media processing task(s) to complete...",
                    active
                );
            } else if wait_count % 20 == 0 {
                // Log every 2 seconds
                info!(
                    "Still waiting for {} active media processing task(s)...",
                    active
                );
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        }
        if wait_count > 0 {
            info!("All media processing tasks completed");
        }
    }

    /// Create a guard that tracks an active image or video processing task.
    /// The counter is incremented when created and decremented when dropped.
    pub(crate) fn track_blocking_task(&self) -> BlockingTaskGuard {
        self.active_blocking_tasks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        BlockingTaskGuard {
            counter: self.active_blocking_tasks.clone(),
        }
    }
}

/// RAII guard for tracking active blocking tasks.
/// Increments counter on creation, decrements on drop.
pub(crate) struct BlockingTaskGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for BlockingTaskGuard {
    fn drop(&mut self) {
        self.counter
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod new_images_tests {
    use super::*;

    #[tokio::test]
    async fn new_images_are_remembered_until_they_are_done() {
        let cache = tempfile::tempdir().unwrap();
        let storage: DynStorage = Arc::new(crate::storage::FilesystemStorage::new(cache.path()));
        let after_restart = async || {
            let images = NewImages::default();
            images.load(&storage).await;
            images.listen();
            images
        };
        let images = after_restart().await;
        images.add(["a.jpg".to_string(), "b.jpg".to_string()]);
        assert_eq!(images.take().len(), 2);
        images.add(["c.jpg".to_string()]);
        images.save(&storage).await.unwrap();

        let images = after_restart().await;
        images.added().await;
        assert_eq!(images.take(), ["a.jpg", "b.jpg", "c.jpg"]);
        images.done();
        images.save(&storage).await.unwrap();
        assert!(!after_restart().await.has_any());
    }
}
