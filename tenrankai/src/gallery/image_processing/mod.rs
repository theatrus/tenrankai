// Image processing module - handles image resizing, format conversion, and serving
pub mod formats;
mod memory_budget;
mod permit;
mod resize;
mod serve;
mod types;

// Re-export public items
use memory_budget::Reservation;
pub use memory_budget::{DEFAULT_FRACTION, MemoryBudget};
pub use types::{LoadedImage, OutputFormat};

// Re-export format-specific ICC profile extraction functions (path-based)
#[cfg(feature = "avif")]
pub use formats::avif::extract_icc_profile as extract_icc_profile_from_avif;

pub use formats::{
    jpeg::extract_icc_profile as extract_icc_profile_from_jpeg,
    png::extract_icc_profile as extract_icc_profile_from_png,
};
pub use tenrankai_image::icc::extract_icc_profile_name;

// Re-export byte-based extraction functions for storage abstraction
pub use formats::{
    jpeg::extract_icc_profile_from_bytes as extract_icc_profile_from_jpeg_bytes,
    png::extract_icc_profile_from_bytes as extract_icc_profile_from_png_bytes,
};

#[cfg(feature = "avif")]
pub use formats::avif::{
    extract_color_description_from_bytes as extract_avif_color_description_from_bytes,
    extract_dimensions_from_bytes as extract_avif_dimensions_from_bytes,
    extract_exif_data_from_bytes as extract_avif_exif_from_bytes,
};

#[cfg(test)]
mod tests {
    #[cfg(feature = "avif")]
    mod avif_tests;
    mod cache_tests;
    mod composite_tests;
    mod icc_profile_tests;
    mod jpeg_tests;
    mod png_tests;
    mod watermark_tests;
}
