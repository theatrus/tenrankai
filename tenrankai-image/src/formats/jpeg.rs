use image::{
    DynamicImage, ImageDecoder, ImageEncoder,
    codecs::jpeg::{JpegDecoder, JpegEncoder},
};
use std::io::{Cursor, Read};
use std::path::Path;
use tracing::debug;

use crate::error::ImageError;

mod gain_map;
pub use gain_map::JpegGainMap;

/// Extract ICC profile from JPEG file
pub fn extract_icc_profile(path: &Path) -> Option<Vec<u8>> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return None,
    };

    let mut buffer = Vec::new();
    if file.read_to_end(&mut buffer).is_err() {
        return None;
    }

    extract_icc_profile_from_bytes(&buffer)
}

/// Extract ICC profile from JPEG data in memory
pub fn extract_icc_profile_from_bytes(buffer: &[u8]) -> Option<Vec<u8>> {
    JpegDecoder::new(Cursor::new(buffer))
        .ok()?
        .icc_profile()
        .ok()
        .flatten()
}

/// Encode image as JPEG with optional ICC profile, returning bytes
pub fn encode_with_profile(
    image: &DynamicImage,
    quality: u8,
    icc_profile: Option<&[u8]>,
) -> Result<Vec<u8>, ImageError> {
    let rgb_image = image.to_rgb8();
    let mut buffer = Vec::new();

    if let Some(profile_data) = icc_profile {
        let mut encoder = JpegEncoder::new_with_quality(&mut buffer, quality);
        match encoder.set_icc_profile(profile_data.to_vec()) {
            Ok(()) => {
                encoder.write_image(
                    &rgb_image,
                    rgb_image.width(),
                    rgb_image.height(),
                    image::ExtendedColorType::Rgb8,
                )?;
                debug!(
                    "JPEG encoded with ICC profile: {} bytes",
                    profile_data.len()
                );
            }
            Err(e) => {
                debug!(
                    "Failed to set ICC profile on JPEG encoder ({}), encoding without profile",
                    e
                );
                buffer.clear();
                let encoder = JpegEncoder::new_with_quality(&mut buffer, quality);
                encoder.write_image(
                    &rgb_image,
                    rgb_image.width(),
                    rgb_image.height(),
                    image::ExtendedColorType::Rgb8,
                )?;
            }
        }
    } else {
        let encoder = JpegEncoder::new_with_quality(&mut buffer, quality);
        encoder.write_image(
            &rgb_image,
            rgb_image.width(),
            rgb_image.height(),
            image::ExtendedColorType::Rgb8,
        )?;
    }

    Ok(buffer)
}

/// Save image as JPEG with optional ICC profile
pub fn save_with_profile(
    image: &DynamicImage,
    path: &Path,
    quality: u8,
    icc_profile: Option<&[u8]>,
) -> Result<(), ImageError> {
    let data = encode_with_profile(image, quality, icc_profile)?;
    std::fs::write(path, data)?;
    Ok(())
}
