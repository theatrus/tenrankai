use super::types::*;
use crate::LogLevel;

/// Default posts index template path
pub fn default_posts_index_template() -> String {
    "modules/posts_index.html.liquid".to_string()
}

/// Default posts detail template path
pub fn default_posts_detail_template() -> String {
    "modules/post_detail.html.liquid".to_string()
}

/// Default number of posts per page
pub fn default_posts_per_page() -> usize {
    20
}

/// Default false value for boolean configuration options
pub fn default_false() -> bool {
    false
}

/// Default true value for boolean configuration options
pub fn default_true() -> bool {
    true
}

/// Default image indexing mode (filename)
pub fn default_image_indexing() -> ImageIndexingMode {
    ImageIndexingMode::Filename
}

/// Default LRU cache size for user metadata storage
pub fn default_metadata_cache_size() -> usize {
    1000
}

/// Default part of the free memory for processing images
pub fn default_memory_budget_fraction() -> f64 {
    crate::gallery::image_processing::DEFAULT_FRACTION
}

/// Default AWS SDK log level (warn to reduce noise)
pub fn default_aws_log_level() -> LogLevel {
    LogLevel::Warn
}

/// Default gallery template path
pub fn default_gallery_template() -> String {
    "modules/gallery.html.liquid".to_string()
}

/// Default image detail template path
pub fn default_image_detail_template() -> String {
    "modules/image_detail.html.liquid".to_string()
}

/// Default thumbnail size configuration
pub fn default_thumbnail_size() -> ImageSizeConfig {
    ImageSizeConfig {
        width: 300,
        height: 300,
    }
}

/// Default gallery image size configuration
pub fn default_gallery_size() -> ImageSizeConfig {
    ImageSizeConfig {
        width: 800,
        height: 800,
    }
}

/// Default medium image size configuration
pub fn default_medium_size() -> ImageSizeConfig {
    ImageSizeConfig {
        width: 1200,
        height: 1200,
    }
}

/// Default large image size configuration
pub fn default_large_size() -> ImageSizeConfig {
    ImageSizeConfig {
        width: 1600,
        height: 1600,
    }
}

/// Default preview configuration for gallery previews
pub fn default_preview_config() -> PreviewConfig {
    PreviewConfig {
        max_images: 4,
        max_depth: 3,
        max_per_folder: 3,
    }
}

/// Default tile size in pixels (1024x1024)
pub fn default_tile_size() -> u32 {
    1024
}

/// Default pregenerate formats (jpeg + webp, not avif)
pub fn default_pregenerate_formats() -> super::types::PregenerateFormats {
    super::types::PregenerateFormats {
        jpeg: true,
        webp: true,
        avif: false,
    }
}

/// Default pregenerate sizes (thumbnail, gallery, medium - not large)
pub fn default_pregenerate_sizes() -> super::types::PregenerateSizes {
    super::types::PregenerateSizes {
        thumbnail: true,
        gallery: true,
        medium: true,
        large: false,
    }
}

/// Default watermark opacity
pub fn default_watermark_opacity() -> f32 {
    0.5
}

/// Default watermark scale (percentage of smaller image dimension)
pub fn default_watermark_scale() -> f32 {
    15.0
}

/// Default watermark padding from edge in pixels
pub fn default_watermark_padding() -> u32 {
    10
}

impl Default for GallerySystemConfig {
    fn default() -> Self {
        Self {
            allow_video_embedding: true,
            video: None,
            name: "default".to_string(),
            url_prefix: "/gallery".to_string(),
            source_directory: "photos".to_string(),
            cache_directory: "cache".to_string(),
            gallery_template: default_gallery_template(),
            image_detail_template: default_image_detail_template(),
            thumbnail: default_thumbnail_size(),
            gallery_size: default_gallery_size(),
            medium: default_medium_size(),
            large: default_large_size(),
            preview: default_preview_config(),
            cache_refresh_interval_minutes: Some(60),
            jpeg_quality: Some(85),
            webp_quality: Some(85.0),
            pregenerate: None,
            new_threshold_days: None,
            copyright_holder: None,
            image_watermark: None,
            image_indexing: default_image_indexing(),
            permissions: Default::default(),
            tiles: None,
            metadata_cache_size: default_metadata_cache_size(),
            grid_mode: Default::default(),
            max_columns: Some(2),
            find_duplicates: false,
            hide_faces: None,
            search: false,
            show_raw: false,
            edited_view: false,
            link_exports: false,
            apply_raw_edits: false,
            raw_processor: false,
            raw_processor_cameras: Vec::new(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig {
                host: "127.0.0.1".to_string(),
                port: 3000,
                memory_budget_fraction: default_memory_budget_fraction(),
            },
            app: AppConfig {
                name: "Tenrankai".to_string(),
                log_level: LogLevel::Info,
                aws_log_level: default_aws_log_level(),
                cookie_secret: "change-me-in-production-use-a-long-random-string".to_string(),
                base_url: None,
                user_database: None,
                config_storage: None,
                config_reload_interval_seconds: None,
                hosted_mode: false,
            },
            email: None,
            openai: None,
            image_tagger: None,
            image_analysis: None,
            cache_queue: None,
            raw_processor: None,
            astro: None,
        }
    }
}
