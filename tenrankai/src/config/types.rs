use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::{LogLevel, email, openai};

/// Main application configuration (from config.toml)
///
/// This is the bootstrap configuration that specifies server settings and
/// points to ConfigStorage for site-specific configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub app: AppConfig,
    #[serde(default)]
    pub email: Option<email::EmailConfig>,
    #[serde(default)]
    pub openai: Option<openai::OpenAIConfig>,
    /// Keywords from a model that runs in the server
    #[serde(default)]
    pub image_tagger: Option<crate::image_analyzer::ImageTaggerConfig>,
    /// Image analysis on a server of one's own
    #[serde(default)]
    pub image_analysis: Option<crate::image_analyzer::ImageAnalysisConfig>,
    #[serde(default)]
    pub cache_queue: Option<CacheQueueConfig>,
    /// A program that makes pictures of RAW files
    #[serde(default)]
    pub raw_processor: Option<tenrankai_raw::RawProcessorConfig>,
    /// Plate-solving data files (seiza star tiles and object catalog).
    /// When configured, images with RA/Dec sidecar metadata get on-demand
    /// WCS solutions and object overlays.
    #[serde(default)]
    pub astro: Option<AstroConfig>,
}

/// Plate-solving data configuration (`[astro]`).
///
/// Paths resolve through `seiza::data_paths`, the same rules as the seiza
/// CLI's `--data`: each key takes a file or a directory (a directory picks
/// the right catalog inside). `data` names one directory for everything;
/// the per-kind keys override it. With neither `data` nor `star_data` set,
/// the star catalog and blind index are searched for in seiza's standard
/// locations (`SEIZA_STAR_DATA`, `SEIZA_BLIND_INDEX`, `seiza setup`
/// directories); the annotation catalogs stay disabled unless configured.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AstroConfig {
    /// Directory holding every catalog (star tiles, blind index, objects,
    /// transients, minor bodies), e.g. the `seiza download-data prebuilt`
    /// output directory
    #[serde(default)]
    pub data: Option<std::path::PathBuf>,
    /// Star tile catalog built by `seiza build-data` (SEIZAST1);
    /// overrides `data`
    #[serde(default)]
    pub star_data: Option<std::path::PathBuf>,
    /// Prebuilt blind pattern index built by `seiza build-blind-index`
    /// (SEIZABI1), memory-mapped at startup. Without it the index is built
    /// from `star_data` on the first blind solve, which only covers the
    /// bright tiers — small, fine-scale fields need the prebuilt index
    /// (and it must come from the same catalog as `star_data`).
    #[serde(default)]
    pub blind_index: Option<std::path::PathBuf>,
    /// Object catalog built by `seiza build-data objects` (SEIZAOB1)
    #[serde(default)]
    pub object_data: Option<std::path::PathBuf>,
    /// Transient catalog built by `seiza build-data transients`; reloaded
    /// automatically when the file changes, so a cron can refresh it
    #[serde(default)]
    pub transient_data: Option<std::path::PathBuf>,
    /// Minor-body elements built by `seiza build-data minor-bodies`
    /// (comets + asteroids); positions are propagated to each image's
    /// capture time. Reloaded when the file changes.
    #[serde(default)]
    pub minor_body_data: Option<std::path::PathBuf>,
}

/// Configuration for the cache generation queue.
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct CacheQueueConfig {
    /// Enable the cache generation queue (default: false)
    #[serde(default)]
    pub enabled: bool,
    /// Buffer size for in-memory queue (default: 1000)
    #[serde(default)]
    pub buffer_size: Option<usize>,
    /// Number of concurrent workers (default: num_cpus)
    #[serde(default)]
    pub concurrency: Option<usize>,
}

/// Server configuration for host and port settings
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    /// How much of the free memory images may take while they are processed,
    /// from 0.05 to 1
    #[serde(default = "super::defaults::default_memory_budget_fraction")]
    pub memory_budget_fraction: f64,
}

/// Application-level configuration
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    pub name: String,
    #[serde(default)]
    pub log_level: LogLevel,
    /// Log level for AWS SDK (defaults to warn to reduce noise).
    /// Set to "debug" or "trace" to see detailed AWS API calls.
    #[serde(default = "super::defaults::default_aws_log_level")]
    pub aws_log_level: LogLevel,
    pub cookie_secret: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub user_database: Option<PathBuf>,
    /// Config storage backend for admin UI changes
    /// Supports file directories or S3 URLs:
    /// - `"config.d"` - relative directory path
    /// - `"/var/lib/tenrankai/config.d"` - absolute directory path
    /// - `"s3://bucket/config"` - S3 storage
    #[serde(default)]
    pub config_storage: Option<String>,
    /// Interval in seconds to poll ConfigStorage for changes.
    /// When set, the server periodically reloads configuration, allowing
    /// changes made by other instances to propagate automatically.
    #[serde(default)]
    pub config_reload_interval_seconds: Option<u64>,
    #[serde(default)]
    pub hosted_mode: bool,
}

/// Template directory configuration with custom serialization
///
/// Directories can be filesystem paths or S3 URLs:
/// - `"templates"` - relative filesystem path
/// - `"/var/data/templates"` - absolute filesystem path
/// - `"s3://bucket/prefix"` - S3 bucket with optional prefix
/// - `"s3://bucket/prefix?region=us-east-1"` - S3 with region
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateConfig {
    #[serde(
        deserialize_with = "super::serialization::deserialize_storage_urls",
        serialize_with = "super::serialization::serialize_storage_urls"
    )]
    pub directories: Vec<String>,
}

/// Static files directory configuration with custom serialization
///
/// Directories can be filesystem paths or S3 URLs:
/// - `"static"` - relative filesystem path
/// - `"/var/data/static"` - absolute filesystem path
/// - `"s3://bucket/prefix"` - S3 bucket with optional prefix
/// - `"s3://bucket/prefix?region=us-east-1"` - S3 with region
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StaticConfig {
    #[serde(
        deserialize_with = "super::serialization::deserialize_storage_urls",
        serialize_with = "super::serialization::serialize_storage_urls"
    )]
    pub directories: Vec<String>,
    /// Whether to use signed URL redirects for S3 backends (default: false).
    /// When true, requests for S3-backed files return a 307 redirect to a signed S3 URL.
    /// When false, the server proxies the content through itself.
    #[serde(default)]
    pub use_redirects: bool,
}

/// Gallery system configuration with image processing settings
///
/// Both source and cache directories can be filesystem paths or storage URLs:
/// - `"photos"` - relative filesystem path
/// - `"/var/data/photos"` - absolute filesystem path
/// - `"s3://bucket/prefix"` - S3 bucket with optional prefix
/// - `"s3://bucket/prefix?region=us-east-1"` - S3 with region
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GallerySystemConfig {
    /// Include prepared video playback in link previews (default: true).
    #[serde(default = "super::defaults::default_true")]
    pub allow_video_embedding: bool,
    /// Enable automatic video preparation by adding a [gallery.video] table.
    #[serde(default)]
    pub video: Option<tenrankai_video::VideoSettings>,
    pub name: String,
    pub url_prefix: String,
    /// Source directory for gallery images (filesystem path or S3 URL)
    pub source_directory: String,
    /// Cache directory for processed images (filesystem path or S3 URL)
    pub cache_directory: String,
    #[serde(default = "super::defaults::default_gallery_template")]
    pub gallery_template: String,
    #[serde(default = "super::defaults::default_image_detail_template")]
    pub image_detail_template: String,
    #[serde(default = "super::defaults::default_thumbnail_size")]
    pub thumbnail: ImageSizeConfig,
    #[serde(default = "super::defaults::default_gallery_size")]
    pub gallery_size: ImageSizeConfig,
    #[serde(default = "super::defaults::default_medium_size")]
    pub medium: ImageSizeConfig,
    #[serde(default = "super::defaults::default_large_size")]
    pub large: ImageSizeConfig,
    #[serde(default = "super::defaults::default_preview_config")]
    pub preview: PreviewConfig,
    /// Tile configuration for protected zoom feature
    #[serde(default)]
    pub tiles: Option<TileConfig>,
    pub cache_refresh_interval_minutes: Option<u64>,
    pub jpeg_quality: Option<u8>,
    pub webp_quality: Option<f32>,
    /// Pre-generation configuration (None = disabled, Some = enabled with settings)
    #[serde(default)]
    pub pregenerate: Option<PregenerateConfig>,
    /// Number of days to consider an image as "new" (based on file modification date)
    pub new_threshold_days: Option<u32>,
    /// Copyright holder name for text watermarking medium-sized images
    #[serde(default)]
    pub copyright_holder: Option<String>,
    /// Image-based watermark configuration
    #[serde(default)]
    pub image_watermark: Option<ImageWatermarkConfig>,
    /// Image indexing mode for URLs: "filename" (default), "sequence", or "unique_id"
    #[serde(default = "super::defaults::default_image_indexing")]
    pub image_indexing: ImageIndexingMode,
    /// Permission configuration for this gallery
    #[serde(default)]
    pub permissions: crate::permissions::types::PermissionConfig,
    /// LRU cache size for user metadata (picks, comments, etc.)
    /// Default: 1000 entries
    #[serde(default = "super::defaults::default_metadata_cache_size")]
    pub metadata_cache_size: usize,
    #[serde(default)]
    pub grid_mode: GridMode,
    #[serde(default)]
    pub max_columns: Option<u8>,
    /// Look for images that are in the gallery more than once (default: false)
    #[serde(default)]
    pub find_duplicates: bool,
    /// Hide faces in every image of this gallery
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_faces: Option<tenrankai_faces::HideFaces>,
    /// Let people search the images in the gallery (default: false)
    #[serde(default)]
    pub search: bool,
    /// Show RAW files that have no other image, with the preview inside them
    /// (default: false)
    #[serde(default)]
    pub show_raw: bool,
    /// Lets people see only the images that someone edited
    #[serde(default)]
    pub edited_view: bool,
    /// Link RAW files with edited images in other folders that were made
    /// from them, and show those in place of the preview inside the RAW file
    #[serde(default)]
    pub link_exports: bool,
    /// Apply the Camera Raw settings in the XMP file of a RAW file to the
    /// preview inside it. The result only comes close to what Lightroom shows.
    #[serde(default)]
    pub apply_raw_edits: bool,
    /// Let the RAW processor of the server make the pictures of edited RAW
    /// files, for these cameras or for all
    #[serde(default)]
    pub raw_processor: bool,
    #[serde(default)]
    pub raw_processor_cameras: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GridMode {
    #[default]
    Masonry,
    Square,
}

impl GridMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            GridMode::Masonry => "masonry",
            GridMode::Square => "square",
        }
    }
}

/// Image indexing mode for gallery URLs
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ImageIndexingMode {
    /// Use actual filenames in URLs (default)
    Filename,
    /// Use sequential numbers based on sorted filenames
    Sequence,
    /// Use unique base36 identifiers generated from path hash
    UniqueId,
}

/// Position for image watermarks
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkPosition {
    BottomLeft,
    #[default]
    BottomRight,
    TopLeft,
    TopRight,
    Center,
    Tiled,
}

/// Configuration for PNG image-based watermarks
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImageWatermarkConfig {
    /// Path to watermark image (relative to gallery source_directory)
    pub image: String,
    /// Position of watermark on the image
    #[serde(default)]
    pub position: WatermarkPosition,
    /// Opacity (0.0 - 1.0)
    #[serde(default = "super::defaults::default_watermark_opacity")]
    pub opacity: f32,
    /// Scale as percentage of smaller image dimension
    #[serde(default = "super::defaults::default_watermark_scale")]
    pub scale: f32,
    /// Padding from edge in pixels
    #[serde(default = "super::defaults::default_watermark_padding")]
    pub padding: u32,
    /// Auto-invert grayscale watermarks based on background luminance
    #[serde(default = "super::defaults::default_true")]
    pub adaptive: bool,
    /// Apply watermark to gallery-size images
    #[serde(default)]
    pub apply_to_gallery: bool,
    /// Apply watermark to medium-size images (default: true)
    #[serde(default = "super::defaults::default_true")]
    pub apply_to_medium: bool,
    /// Apply watermark to large-size images
    #[serde(default)]
    pub apply_to_large: bool,
}

/// Image size configuration for gallery processing
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImageSizeConfig {
    pub width: u32,
    pub height: u32,
}

/// Preview configuration for gallery previews
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewConfig {
    pub max_images: usize,
    pub max_depth: usize,
    pub max_per_folder: usize,
}

/// Tile configuration for protected zoom feature
/// Access is controlled by the `can_use_tile_zoom` role permission
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TileConfig {
    /// Size of each tile in pixels (e.g., 1024 for 1024x1024 tiles)
    #[serde(default = "super::defaults::default_tile_size")]
    pub tile_size: u32,
}

/// Pre-generation configuration for cache warming
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PregenerateConfig {
    /// Which image formats to pre-generate
    #[serde(default = "super::defaults::default_pregenerate_formats")]
    pub formats: PregenerateFormats,
    /// Which image sizes to pre-generate
    #[serde(default = "super::defaults::default_pregenerate_sizes")]
    pub sizes: PregenerateSizes,
    /// Whether to pre-generate tiles (requires tiles config)
    #[serde(default)]
    pub tiles: bool,
}

/// Which image formats to pre-generate
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PregenerateFormats {
    #[serde(default = "super::defaults::default_true")]
    pub jpeg: bool,
    #[serde(default = "super::defaults::default_true")]
    pub webp: bool,
    #[serde(default)]
    pub avif: bool,
}

/// Which image sizes to pre-generate
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PregenerateSizes {
    #[serde(default = "super::defaults::default_true")]
    pub thumbnail: bool,
    #[serde(default = "super::defaults::default_true")]
    pub gallery: bool,
    #[serde(default = "super::defaults::default_true")]
    pub medium: bool,
    #[serde(default)]
    pub large: bool,
}

/// Posts system configuration for markdown-based content
///
/// Source directory can be a filesystem path or S3 URL:
/// - `"posts/blog"` - relative filesystem path
/// - `"/var/data/posts"` - absolute filesystem path
/// - `"s3://bucket/posts"` - S3 bucket with prefix
/// - `"s3://bucket/posts?region=us-east-1"` - S3 with region
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostsSystemConfig {
    pub name: String,
    pub source_directory: String,
    pub url_prefix: String,
    #[serde(default = "super::defaults::default_posts_index_template")]
    pub index_template: String,
    #[serde(default = "super::defaults::default_posts_detail_template")]
    pub post_template: String,
    #[serde(default = "super::defaults::default_posts_per_page")]
    pub posts_per_page: usize,
    pub refresh_interval_minutes: Option<u64>,
    /// Permission configuration for this posts system (from site permissions)
    #[serde(default)]
    pub permissions: crate::permissions::types::PermissionConfig,
}
