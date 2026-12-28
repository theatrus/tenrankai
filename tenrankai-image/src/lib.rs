#![allow(clippy::let_and_return)]

pub mod animation;
pub mod camera_raw;
pub mod error;
pub mod formats;
pub mod icc;
pub mod image_watermark;
pub mod luminance;
pub mod resize;
pub mod types;
pub mod watermark;
pub mod webp_encoder;

pub use animation::{animation_duration, encode_animated_webp, is_animated};
pub use error::ImageError;
pub use formats::{decode_oriented, is_avif_format, is_heif_format, oriented_dimensions};
pub use image_watermark::{ImageWatermark, WatermarkConfig, WatermarkPosition};
pub use resize::{resize_exact, resize_to_fit};
pub use types::{ImageSize, OutputFormat};
pub use watermark::{CopyrightConfig, add_copyright_notice};

#[cfg(feature = "avif")]
pub use formats::avif::{AvifImageInfo, GainMapInfo};

#[cfg(feature = "heif")]
pub use formats::heif::{HeifImageInfo, read_heif_info_from_bytes};
