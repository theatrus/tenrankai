use crate::error::ImageError;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageBuffer};
use libavif::is_avif;
use libavif_sys as sys;
use std::path::Path;
use tracing::debug;

// Helper functions for fraction conversion
fn signed_fraction_to_float(frac: &sys::avifSignedFraction) -> f32 {
    if frac.d == 0 {
        0.0
    } else {
        frac.n as f32 / frac.d as f32
    }
}

fn unsigned_fraction_to_float(frac: &sys::avifUnsignedFraction) -> f32 {
    if frac.d == 0 {
        0.0
    } else {
        frac.n as f32 / frac.d as f32
    }
}

fn float_to_signed_fraction(val: f32) -> sys::avifSignedFraction {
    if val == 0.0 {
        sys::avifSignedFraction { n: 0, d: 1 }
    } else {
        let d = (1_000_000.0 / val.abs().max(1.0)).max(1.0) as u32;
        let n = (val * d as f32).round() as i32;
        sys::avifSignedFraction { n, d }
    }
}

fn float_to_unsigned_fraction(val: f32) -> sys::avifUnsignedFraction {
    if val == 0.0 {
        sys::avifUnsignedFraction { n: 0, d: 1 }
    } else {
        let d = (1_000_000.0 / val.abs().max(1.0)).max(1.0) as u32;
        let n = (val * d as f32).round() as u32;
        sys::avifUnsignedFraction { n, d }
    }
}

// Common color space constants
const DISPLAY_P3_PRIMARIES: u16 = 12; // AVIF_COLOR_PRIMARIES_SMPTE432

impl AvifImageInfo {
    /// Check if this is a Display P3 image
    pub fn is_display_p3(&self) -> bool {
        self.color_primaries == DISPLAY_P3_PRIMARIES ||
        // Also check for unspecified with P3 ICC profile
        (self.color_primaries == 2 && self.has_p3_icc_profile()) // AVIF_COLOR_PRIMARIES_UNSPECIFIED = 2
    }

    fn has_p3_icc_profile(&self) -> bool {
        self.icc_profile
            .as_deref()
            .is_some_and(crate::icc::is_display_p3)
    }
}

/// AVIF specific image information
#[derive(Debug, Clone)]
pub struct AvifImageInfo {
    pub bit_depth: u8,
    pub has_alpha: bool,
    pub is_hdr: bool,
    pub icc_profile: Option<Vec<u8>>,
    pub color_primaries: u16,
    pub transfer_characteristics: u16,
    pub matrix_coefficients: u16,
    pub max_cll: u16,                       // Maximum Content Light Level (cd/m²)
    pub max_pall: u16,                      // Maximum Picture Average Light Level (cd/m²)
    pub has_gain_map: bool,                 // Whether this AVIF contains a gain map
    pub gain_map_info: Option<GainMapInfo>, // Gain map metadata if available
    pub exif_data: Option<Vec<u8>>,         // Raw EXIF data if present
}

/// Gain map metadata information
#[derive(Debug, Clone)]
pub struct GainMapInfo {
    pub has_image: bool,             // Whether gain map image data is present
    pub gamma: [f32; 3],             // Gamma values for R,G,B channels
    pub min: [f32; 3],               // Minimum values for R,G,B channels
    pub max: [f32; 3],               // Maximum values for R,G,B channels
    pub base_offset: [f32; 3],       // Base offset for tone mapping
    pub alternate_offset: [f32; 3],  // Alternate offset for tone mapping
    pub base_hdr_headroom: f32,      // Base HDR headroom
    pub alternate_hdr_headroom: f32, // Alternate HDR headroom
    pub use_base_color_space: bool,  // Whether to use base color space
    pub alternate_icc_profile: Option<Vec<u8>>,
    pub gain_map_image: Option<DynamicImage>, // The actual gain map image data
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Transform {
    crop: Option<Crop>,
    orientation: Orientation,
}

fn orientation_from(ccw_quarter_turns: u8, mirror_axis: Option<u8>) -> Orientation {
    let clockwise = (4 - ccw_quarter_turns % 4) % 4;
    let (clockwise, flip_h) = match mirror_axis {
        None => (clockwise, false),
        Some(0) => (clockwise, true),
        Some(_) => ((clockwise + 2) % 4, true),
    };
    match (clockwise, flip_h) {
        (0, false) => Orientation::NoTransforms,
        (1, false) => Orientation::Rotate90,
        (2, false) => Orientation::Rotate180,
        (_, false) => Orientation::Rotate270,
        (0, true) => Orientation::FlipHorizontal,
        (1, true) => Orientation::Rotate90FlipH,
        (2, true) => Orientation::FlipVertical,
        (_, true) => Orientation::Rotate270FlipH,
    }
}

impl Transform {
    unsafe fn of(image: &sys::avifImage) -> Self {
        let flags = image.transformFlags;
        let crop = if flags & sys::AVIF_TRANSFORM_CLAP != 0 {
            let mut rect = sys::avifCropRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
            let mut diag = sys::avifDiagnostics::default();
            let valid = unsafe {
                sys::avifCropRectFromCleanApertureBox(
                    &mut rect,
                    &image.clap,
                    image.width,
                    image.height,
                    &mut diag,
                )
            } != 0;
            let crop = Crop {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            };
            let full = Crop {
                x: 0,
                y: 0,
                width: image.width,
                height: image.height,
            };
            (valid && crop.width > 0 && crop.height > 0 && crop != full).then_some(crop)
        } else {
            None
        };
        let rotation = if flags & sys::AVIF_TRANSFORM_IROT != 0 {
            image.irot.angle
        } else {
            0
        };
        let mirror = (flags & sys::AVIF_TRANSFORM_IMIR != 0).then_some(image.imir.axis);
        Self {
            crop,
            orientation: orientation_from(rotation, mirror),
        }
    }

    fn is_identity(&self) -> bool {
        self.crop.is_none() && self.orientation == Orientation::NoTransforms
    }

    fn output_dimensions(&self, width: u32, height: u32) -> (u32, u32) {
        let (w, h) = self.crop.map_or((width, height), |c| (c.width, c.height));
        if super::swaps_axes(self.orientation) {
            (h, w)
        } else {
            (w, h)
        }
    }

    fn apply(&self, mut image: DynamicImage, base_width: u32, base_height: u32) -> DynamicImage {
        if let Some(crop) = self.crop {
            let (w, h) = image.dimensions();
            let scale =
                |v: u32, size: u32, base: u32| (v as u64 * size as u64 / base as u64) as u32;
            let x = scale(crop.x, w, base_width).min(w.saturating_sub(1));
            let y = scale(crop.y, h, base_height).min(h.saturating_sub(1));
            let cw = scale(crop.width, w, base_width).clamp(1, w - x);
            let ch = scale(crop.height, h, base_height).clamp(1, h - y);
            image = image.crop_imm(x, y, cw, ch);
        }
        image.apply_orientation(self.orientation);
        image
    }
}

/// Read an AVIF file using libavif with HDR support
pub fn read_avif_info(path: &Path) -> Result<(DynamicImage, AvifImageInfo), ImageError> {
    // Read the file
    let data = std::fs::read(path)?;
    read_avif_info_from_bytes(&data)
}

/// Read AVIF data from memory with HDR support
pub fn read_avif_info_from_bytes(data: &[u8]) -> Result<(DynamicImage, AvifImageInfo), ImageError> {
    // Check if it's a valid AVIF file
    if !is_avif(data) {
        return Err(ImageError::Processing("Not a valid AVIF file".to_string()));
    }

    // Use low-level API for HDR support
    unsafe {
        let decoder = sys::avifDecoderCreate();
        if decoder.is_null() {
            return Err(ImageError::Processing(
                "Failed to create AVIF decoder".to_string(),
            ));
        }

        // Set codec choice to ensure we use AOM
        (*decoder).codecChoice = sys::AVIF_CODEC_CHOICE_AOM;

        // Enable gain map decoding - requires libavif 1.1.0+
        // Set to decode all content (color, alpha, and gain maps)
        (*decoder).imageContentToDecode = sys::AVIF_IMAGE_CONTENT_ALL;

        // Create an empty image to decode into
        let image = sys::avifImageCreateEmpty();
        if image.is_null() {
            sys::avifDecoderDestroy(decoder);
            return Err(ImageError::Processing(
                "Failed to create AVIF image".to_string(),
            ));
        }

        // Decode the image
        let result = sys::avifDecoderReadMemory(decoder, image, data.as_ptr(), data.len());

        if result != sys::AVIF_RESULT_OK {
            sys::avifImageDestroy(image);
            sys::avifDecoderDestroy(decoder);
            return Err(ImageError::Processing(format!(
                "Failed to decode AVIF: {}",
                result_to_string(result)
            )));
        }

        let width = (*image).width;
        let height = (*image).height;
        let transform = Transform::of(&*image);
        let bit_depth = (*image).depth;
        let has_alpha = !(*image).alphaPlane.is_null();

        // Check if it's HDR - use more flexible logic
        // HDR can be indicated by:
        // 1. Traditional HDR: BT.2020 + PQ/HLG
        // 2. Wide gamut HDR: Display P3 + high bit depth (common in camera output)
        // 3. Any high bit depth with HDR transfer function
        let has_hdr_transfer = (*image).transferCharacteristics
            == sys::AVIF_TRANSFER_CHARACTERISTICS_SMPTE2084 as u16
            || (*image).transferCharacteristics == sys::AVIF_TRANSFER_CHARACTERISTICS_HLG as u16;

        let _has_wide_gamut = (*image).colorPrimaries == sys::AVIF_COLOR_PRIMARIES_BT2020 as u16
            || (*image).colorPrimaries == 12; // Display P3

        // Extract CLLI (Content Light Level Information) - HDR metadata
        let clli = (*image).clli;
        let has_clli = clli.maxCLL > 0 || clli.maxPALL > 0;

        // More accurate HDR detection logic
        // Wide gamut alone doesn't make an image HDR - it needs HDR signaling
        let is_hdr = if bit_depth <= 8 {
            false
        } else {
            // High bit depth (>8) AND any of:
            // 1. HDR transfer function (PQ/HLG)
            // 2. BT.2020 with HDR transfer
            // 3. CLLI metadata present (indicates HDR mastering)
            // 4. Display P3 with PQ/HLG transfer
            // Note: Display P3 + sRGB transfer is wide gamut SDR, not HDR
            has_hdr_transfer || has_clli
        };

        // Extract ICC profile if present
        let icc_profile = if (*image).icc.size > 0 && !(*image).icc.data.is_null() {
            let icc_slice = std::slice::from_raw_parts((*image).icc.data, (*image).icc.size);
            Some(icc_slice.to_vec())
        } else {
            None
        };

        // Extract EXIF data if present
        let exif_data = if (*image).exif.size > 0 && !(*image).exif.data.is_null() {
            let exif_slice = std::slice::from_raw_parts((*image).exif.data, (*image).exif.size);
            debug!("Found EXIF data in AVIF: {} bytes", exif_slice.len());
            Some(exif_slice.to_vec())
        } else {
            None
        };

        // Check for gain map presence using libavif 1.2.1 API
        let libavif_has_gain_map = !(*image).gainMap.is_null();
        debug!(
            "Libavif gain map detection: has_gain_map={}",
            libavif_has_gain_map
        );

        let has_gain_map = libavif_has_gain_map;

        let gain_map_info = if libavif_has_gain_map {
            // Use libavif's gain map data if available
            let gain_map = (*image).gainMap;
            let gm = &*gain_map;

            // Extract gain map image if available
            let gain_map_image = if !gm.image.is_null() {
                let gm_img = &*gm.image;
                debug!(
                    "Gain map image found: {}x{}, depth={}",
                    gm_img.width, gm_img.height, gm_img.depth
                );
                if gm_img.width > 0 && gm_img.height > 0 {
                    // Convert gain map image to DynamicImage
                    let mut gm_rgb = sys::avifRGBImage::default();
                    sys::avifRGBImageSetDefaults(&mut gm_rgb, gm.image);

                    // Gain maps are typically single channel (grayscale)
                    gm_rgb.format = sys::AVIF_RGB_FORMAT_RGB;
                    gm_rgb.depth = gm_img.depth;

                    if sys::avifRGBImageAllocatePixels(&mut gm_rgb) == sys::AVIF_RESULT_OK {
                        if sys::avifImageYUVToRGB(gm.image, &mut gm_rgb) == sys::AVIF_RESULT_OK {
                            // Convert to DynamicImage based on bit depth
                            let gain_img = if gm_img.depth > 8 {
                                // 16-bit gain map
                                let mut img = ImageBuffer::new(gm_img.width, gm_img.height);
                                let bytes_per_pixel = 6; // RGB16

                                for y in 0..gm_img.height {
                                    for x in 0..gm_img.width {
                                        let pixel_offset = y as usize * gm_rgb.rowBytes as usize
                                            + x as usize * bytes_per_pixel;
                                        let pixel_ptr =
                                            gm_rgb.pixels.add(pixel_offset) as *const u16;

                                        let shift = 16 - gm_img.depth;
                                        let pixel = image::Rgb([
                                            *pixel_ptr << shift,
                                            *pixel_ptr.add(1) << shift,
                                            *pixel_ptr.add(2) << shift,
                                        ]);
                                        img.put_pixel(x, y, pixel);
                                    }
                                }
                                Some(DynamicImage::ImageRgb16(img))
                            } else {
                                // 8-bit gain map
                                let mut img = ImageBuffer::new(gm_img.width, gm_img.height);
                                let bytes_per_pixel = 3; // RGB8

                                for y in 0..gm_img.height {
                                    for x in 0..gm_img.width {
                                        let pixel_offset = y as usize * gm_rgb.rowBytes as usize
                                            + x as usize * bytes_per_pixel;
                                        let pixel_ptr = gm_rgb.pixels.add(pixel_offset);

                                        let pixel = image::Rgb([
                                            *pixel_ptr,
                                            *pixel_ptr.add(1),
                                            *pixel_ptr.add(2),
                                        ]);
                                        img.put_pixel(x, y, pixel);
                                    }
                                }
                                Some(DynamicImage::ImageRgb8(img))
                            };

                            sys::avifRGBImageFreePixels(&mut gm_rgb);
                            gain_img.map(|img| transform.apply(img, width, height))
                        } else {
                            sys::avifRGBImageFreePixels(&mut gm_rgb);
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    debug!("Gain map image has zero dimensions");
                    None
                }
            } else {
                debug!("Gain map image pointer is null");
                None
            };

            Some(GainMapInfo {
                has_image: !gm.image.is_null(),
                gamma: [
                    unsigned_fraction_to_float(&gm.gainMapGamma[0]),
                    unsigned_fraction_to_float(&gm.gainMapGamma[1]),
                    unsigned_fraction_to_float(&gm.gainMapGamma[2]),
                ],
                min: [
                    signed_fraction_to_float(&gm.gainMapMin[0]),
                    signed_fraction_to_float(&gm.gainMapMin[1]),
                    signed_fraction_to_float(&gm.gainMapMin[2]),
                ],
                max: [
                    signed_fraction_to_float(&gm.gainMapMax[0]),
                    signed_fraction_to_float(&gm.gainMapMax[1]),
                    signed_fraction_to_float(&gm.gainMapMax[2]),
                ],
                base_offset: [
                    signed_fraction_to_float(&gm.baseOffset[0]),
                    signed_fraction_to_float(&gm.baseOffset[1]),
                    signed_fraction_to_float(&gm.baseOffset[2]),
                ],
                alternate_offset: [
                    signed_fraction_to_float(&gm.alternateOffset[0]),
                    signed_fraction_to_float(&gm.alternateOffset[1]),
                    signed_fraction_to_float(&gm.alternateOffset[2]),
                ],
                base_hdr_headroom: unsigned_fraction_to_float(&gm.baseHdrHeadroom),
                alternate_hdr_headroom: unsigned_fraction_to_float(&gm.alternateHdrHeadroom),
                use_base_color_space: gm.useBaseColorSpace != 0,
                alternate_icc_profile: (!gm.altICC.data.is_null() && gm.altICC.size > 0)
                    .then(|| std::slice::from_raw_parts(gm.altICC.data, gm.altICC.size).to_vec()),
                gain_map_image,
            })
        } else {
            None
        };

        // Update HDR detection to account for gain maps
        // Images with gain maps should be considered HDR even if they appear as SDR base images
        let is_hdr_with_gainmap = is_hdr || has_gain_map;

        let info = AvifImageInfo {
            bit_depth: bit_depth as u8,
            has_alpha,
            is_hdr: is_hdr_with_gainmap, // Include gain map in HDR detection
            icc_profile: icc_profile.clone(),
            color_primaries: (*image).colorPrimaries,
            transfer_characteristics: (*image).transferCharacteristics,
            matrix_coefficients: (*image).matrixCoefficients,
            max_cll: clli.maxCLL,
            max_pall: clli.maxPALL,
            has_gain_map,
            gain_map_info,
            exif_data: exif_data.clone(),
        };

        // Identify color space name for debugging
        let color_space_name = match (*image).colorPrimaries {
            1 => "BT.709",
            9 => "BT.2020",
            12 => "Display P3",
            2 => "Unspecified",
            _ => "Unknown",
        };

        let transfer_name = match (*image).transferCharacteristics {
            1 => "BT.709",
            13 => "sRGB",
            16 => "PQ (SMPTE 2084)",
            18 => "HLG",
            2 => "Unspecified",
            _ => "Unknown",
        };

        debug!(
            "AVIF properties: {}x{}, depth={}, has_alpha={}, is_hdr={}, colorSpace={} ({}), transfer={} ({})",
            width,
            height,
            bit_depth,
            has_alpha,
            is_hdr,
            color_space_name,
            (*image).colorPrimaries,
            transfer_name,
            (*image).transferCharacteristics
        );

        // Convert to RGB
        let mut rgb = sys::avifRGBImage::default();
        sys::avifRGBImageSetDefaults(&mut rgb, image);

        // Set format explicitly
        rgb.format = if has_alpha {
            sys::AVIF_RGB_FORMAT_RGBA
        } else {
            sys::AVIF_RGB_FORMAT_RGB
        };

        // For HDR images, preserve bit depth
        if bit_depth > 8 {
            rgb.depth = bit_depth;
        }

        debug!(
            "RGB conversion settings: format={}, depth={}, rowBytes will be calculated by libavif",
            rgb.format, rgb.depth
        );

        // Allocate RGB pixels
        if sys::avifRGBImageAllocatePixels(&mut rgb) != sys::AVIF_RESULT_OK {
            sys::avifImageDestroy(image);
            sys::avifDecoderDestroy(decoder);
            return Err(ImageError::Processing(
                "Failed to allocate RGB pixels".to_string(),
            ));
        }

        debug!(
            "RGB allocated: rowBytes={}, expected bytes per pixel={}",
            rgb.rowBytes,
            if has_alpha { 4 } else { 3 } * if bit_depth > 8 { 2 } else { 1 }
        );

        // Convert YUV to RGB
        if sys::avifImageYUVToRGB(image, &mut rgb) != sys::AVIF_RESULT_OK {
            sys::avifRGBImageFreePixels(&mut rgb);
            sys::avifImageDestroy(image);
            sys::avifDecoderDestroy(decoder);
            return Err(ImageError::Processing(
                "Failed to convert YUV to RGB".to_string(),
            ));
        }

        // Create DynamicImage based on bit depth
        let dynamic_img = if bit_depth > 8 {
            // HDR image - convert to 16-bit
            if has_alpha {
                let mut img = ImageBuffer::new(width, height);
                let bytes_per_pixel = 8; // 4 channels * 2 bytes

                for y in 0..height {
                    for x in 0..width {
                        let pixel_offset =
                            y as usize * rgb.rowBytes as usize + x as usize * bytes_per_pixel;
                        let pixel_ptr = rgb.pixels.add(pixel_offset) as *const u16;

                        // Scale from bit_depth to 16-bit if needed
                        let shift = 16 - bit_depth;
                        let pixel = image::Rgba([
                            *pixel_ptr << shift,
                            *pixel_ptr.add(1) << shift,
                            *pixel_ptr.add(2) << shift,
                            *pixel_ptr.add(3) << shift,
                        ]);
                        img.put_pixel(x, y, pixel);
                    }
                }
                DynamicImage::ImageRgba16(img)
            } else {
                let mut img = ImageBuffer::new(width, height);
                let bytes_per_pixel = 6; // 3 channels * 2 bytes

                for y in 0..height {
                    for x in 0..width {
                        let pixel_offset =
                            y as usize * rgb.rowBytes as usize + x as usize * bytes_per_pixel;
                        let pixel_ptr = rgb.pixels.add(pixel_offset) as *const u16;

                        // Scale from bit_depth to 16-bit if needed
                        let shift = 16 - bit_depth;
                        let pixel = image::Rgb([
                            *pixel_ptr << shift,
                            *pixel_ptr.add(1) << shift,
                            *pixel_ptr.add(2) << shift,
                        ]);
                        img.put_pixel(x, y, pixel);
                    }
                }
                DynamicImage::ImageRgb16(img)
            }
        } else {
            // 8-bit image
            if has_alpha {
                let mut img = ImageBuffer::new(width, height);
                let bytes_per_pixel = 4; // RGBA

                for y in 0..height {
                    for x in 0..width {
                        let pixel_offset =
                            y as usize * rgb.rowBytes as usize + x as usize * bytes_per_pixel;
                        let pixel_ptr = rgb.pixels.add(pixel_offset);

                        let pixel = image::Rgba([
                            *pixel_ptr,
                            *pixel_ptr.add(1),
                            *pixel_ptr.add(2),
                            *pixel_ptr.add(3),
                        ]);
                        img.put_pixel(x, y, pixel);
                    }
                }
                DynamicImage::ImageRgba8(img)
            } else {
                let mut img = ImageBuffer::new(width, height);
                let bytes_per_pixel = 3; // RGB

                for y in 0..height {
                    for x in 0..width {
                        let pixel_offset =
                            y as usize * rgb.rowBytes as usize + x as usize * bytes_per_pixel;
                        let pixel_ptr = rgb.pixels.add(pixel_offset);

                        let pixel = image::Rgb([*pixel_ptr, *pixel_ptr.add(1), *pixel_ptr.add(2)]);
                        img.put_pixel(x, y, pixel);
                    }
                }
                DynamicImage::ImageRgb8(img)
            }
        };

        sys::avifRGBImageFreePixels(&mut rgb);
        sys::avifImageDestroy(image);
        sys::avifDecoderDestroy(decoder);

        Ok((transform.apply(dynamic_img, width, height), info))
    }
}

/// Encode a DynamicImage as AVIF preserving color properties, returning bytes
pub fn encode_with_info(
    image: &DynamicImage,
    quality: u8,
    speed: u8,
    info: Option<&AvifImageInfo>,
) -> Result<Vec<u8>, ImageError> {
    let icc_profile = info.and_then(|i| i.icc_profile.as_deref());
    let preserve_hdr = info.map(|i| i.is_hdr).unwrap_or(false);
    encode_with_profile_and_color(image, quality, speed, icc_profile, preserve_hdr, info)
}

/// Encode a DynamicImage as AVIF with HDR support, returning bytes
pub fn encode_with_profile(
    image: &DynamicImage,
    quality: u8,
    speed: u8,
    icc_profile: Option<&[u8]>,
    preserve_hdr: bool,
) -> Result<Vec<u8>, ImageError> {
    encode_with_profile_and_color(image, quality, speed, icc_profile, preserve_hdr, None)
}

/// Save a DynamicImage as AVIF preserving color properties
pub fn save_with_info(
    image: &DynamicImage,
    path: &Path,
    quality: u8,
    speed: u8,
    info: Option<&AvifImageInfo>,
) -> Result<(), ImageError> {
    let data = encode_with_info(image, quality, speed, info)?;
    std::fs::write(path, data)?;
    Ok(())
}

/// Save a DynamicImage as AVIF with HDR support
pub fn save_with_profile(
    image: &DynamicImage,
    path: &Path,
    quality: u8,
    speed: u8,
    icc_profile: Option<&[u8]>,
    preserve_hdr: bool,
) -> Result<(), ImageError> {
    let data = encode_with_profile(image, quality, speed, icc_profile, preserve_hdr)?;
    std::fs::write(path, data)?;
    Ok(())
}

/// Internal encode function with full color property support
fn encode_with_profile_and_color(
    image: &DynamicImage,
    quality: u8,
    speed: u8,
    icc_profile: Option<&[u8]>,
    preserve_hdr: bool,
    color_info: Option<&AvifImageInfo>,
) -> Result<Vec<u8>, ImageError> {
    let (width, height) = image.dimensions();

    // Check if we have an HDR image
    let is_16bit = matches!(
        image,
        DynamicImage::ImageLuma16(_)
            | DynamicImage::ImageLumaA16(_)
            | DynamicImage::ImageRgb16(_)
            | DynamicImage::ImageRgba16(_)
    );

    let has_alpha = matches!(
        image,
        DynamicImage::ImageLumaA8(_)
            | DynamicImage::ImageLumaA16(_)
            | DynamicImage::ImageRgba8(_)
            | DynamicImage::ImageRgba16(_)
    );

    // Decide bit depth based on input and preserve_hdr flag
    let bit_depth = if is_16bit && preserve_hdr { 10 } else { 8 };

    debug!(
        "Encoding AVIF: {}x{}, quality={}, speed={}, bit_depth={}, has_alpha={}, preserve_hdr={}",
        width, height, quality, speed, bit_depth, has_alpha, preserve_hdr
    );

    unsafe {
        // Create AVIF image with appropriate bit depth
        let avif_image = sys::avifImageCreate(
            width,
            height,
            bit_depth,
            if has_alpha {
                sys::AVIF_PIXEL_FORMAT_YUV444
            } else {
                sys::AVIF_PIXEL_FORMAT_YUV420
            },
        );

        if avif_image.is_null() {
            return Err(ImageError::Processing(
                "Failed to create AVIF image".to_string(),
            ));
        }

        // Set color properties - preserve original exactly
        if let Some(info) = color_info {
            // Preserve the original color properties exactly as they were
            (*avif_image).colorPrimaries = info.color_primaries;
            (*avif_image).transferCharacteristics = info.transfer_characteristics;
            (*avif_image).matrixCoefficients = info.matrix_coefficients;
            (*avif_image).yuvRange = sys::AVIF_RANGE_FULL;

            debug!(
                "Preserving original color properties: primaries={}, transfer={}, matrix={}",
                info.color_primaries, info.transfer_characteristics, info.matrix_coefficients
            );
        } else {
            // Fallback to defaults based on whether we're preserving HDR
            if is_16bit && preserve_hdr {
                (*avif_image).colorPrimaries = sys::AVIF_COLOR_PRIMARIES_BT2020 as u16;
                (*avif_image).transferCharacteristics =
                    sys::AVIF_TRANSFER_CHARACTERISTICS_SMPTE2084 as u16; // PQ
                (*avif_image).matrixCoefficients = sys::AVIF_MATRIX_COEFFICIENTS_BT2020_NCL as u16;
                (*avif_image).yuvRange = sys::AVIF_RANGE_FULL;
            } else {
                (*avif_image).colorPrimaries = sys::AVIF_COLOR_PRIMARIES_BT709 as u16;
                (*avif_image).transferCharacteristics =
                    sys::AVIF_TRANSFER_CHARACTERISTICS_SRGB as u16;
                (*avif_image).matrixCoefficients = sys::AVIF_MATRIX_COEFFICIENTS_BT709 as u16;
                (*avif_image).yuvRange = sys::AVIF_RANGE_FULL;
            }
        }

        // Set ICC profile if provided
        if let Some(icc) = icc_profile {
            sys::avifImageSetProfileICC(avif_image, icc.as_ptr(), icc.len());
        }

        // Set CLLI data if provided in color_info
        if let Some(info) = color_info
            && (info.max_cll > 0 || info.max_pall > 0)
        {
            (*avif_image).clli.maxCLL = info.max_cll;
            (*avif_image).clli.maxPALL = info.max_pall;
            debug!(
                "Set CLLI: maxCLL={} cd/m², maxPALL={} cd/m²",
                info.max_cll, info.max_pall
            );
        }

        // Allocate planes
        sys::avifImageAllocatePlanes(avif_image, sys::AVIF_PLANES_YUV);
        if has_alpha {
            sys::avifImageAllocatePlanes(avif_image, sys::AVIF_PLANES_A);
        }

        // Create RGB image for conversion
        let mut rgb = sys::avifRGBImage::default();
        sys::avifRGBImageSetDefaults(&mut rgb, avif_image);
        rgb.depth = bit_depth;
        rgb.format = if has_alpha {
            sys::AVIF_RGB_FORMAT_RGBA
        } else {
            sys::AVIF_RGB_FORMAT_RGB
        };

        // Allocate RGB pixels
        if sys::avifRGBImageAllocatePixels(&mut rgb) != sys::AVIF_RESULT_OK {
            sys::avifImageDestroy(avif_image);
            return Err(ImageError::Processing(
                "Failed to allocate RGB pixels".to_string(),
            ));
        }

        // Copy image data to RGB buffer
        if bit_depth > 8 && is_16bit {
            // HDR path - copy 16-bit data
            let pixels = rgb.pixels as *mut u16;
            let row_bytes = rgb.rowBytes as usize;

            match image {
                DynamicImage::ImageRgb16(img) => {
                    for y in 0..height {
                        for x in 0..width {
                            let src_pixel = img.get_pixel(x, y);
                            let dst_idx = y as usize * row_bytes / 2 + x as usize * 3;
                            // Scale from 16-bit to target bit depth
                            let shift = 16 - bit_depth;
                            *pixels.add(dst_idx) = src_pixel[0] >> shift;
                            *pixels.add(dst_idx + 1) = src_pixel[1] >> shift;
                            *pixels.add(dst_idx + 2) = src_pixel[2] >> shift;
                        }
                    }
                }
                DynamicImage::ImageRgba16(img) => {
                    for y in 0..height {
                        for x in 0..width {
                            let src_pixel = img.get_pixel(x, y);
                            let dst_idx = y as usize * row_bytes / 2 + x as usize * 4;
                            // Scale from 16-bit to target bit depth
                            let shift = 16 - bit_depth;
                            *pixels.add(dst_idx) = src_pixel[0] >> shift;
                            *pixels.add(dst_idx + 1) = src_pixel[1] >> shift;
                            *pixels.add(dst_idx + 2) = src_pixel[2] >> shift;
                            *pixels.add(dst_idx + 3) = src_pixel[3] >> shift;
                        }
                    }
                }
                _ => {
                    // Convert to 16-bit first
                    if has_alpha {
                        let rgba16 = image.to_rgba16();
                        for y in 0..height {
                            for x in 0..width {
                                let src_pixel = rgba16.get_pixel(x, y);
                                let dst_idx = y as usize * row_bytes / 2 + x as usize * 4;
                                let shift = 16 - bit_depth;
                                *pixels.add(dst_idx) = src_pixel[0] >> shift;
                                *pixels.add(dst_idx + 1) = src_pixel[1] >> shift;
                                *pixels.add(dst_idx + 2) = src_pixel[2] >> shift;
                                *pixels.add(dst_idx + 3) = src_pixel[3] >> shift;
                            }
                        }
                    } else {
                        let rgb16 = image.to_rgb16();
                        for y in 0..height {
                            for x in 0..width {
                                let src_pixel = rgb16.get_pixel(x, y);
                                let dst_idx = y as usize * row_bytes / 2 + x as usize * 3;
                                let shift = 16 - bit_depth;
                                *pixels.add(dst_idx) = src_pixel[0] >> shift;
                                *pixels.add(dst_idx + 1) = src_pixel[1] >> shift;
                                *pixels.add(dst_idx + 2) = src_pixel[2] >> shift;
                            }
                        }
                    }
                }
            }
        } else {
            // 8-bit path
            let pixels = rgb.pixels;
            let row_bytes = rgb.rowBytes as usize;

            if has_alpha {
                let rgba = image.to_rgba8();
                for y in 0..height {
                    for x in 0..width {
                        let src_pixel = rgba.get_pixel(x, y);
                        let dst_idx = y as usize * row_bytes + x as usize * 4;
                        *pixels.add(dst_idx) = src_pixel[0];
                        *pixels.add(dst_idx + 1) = src_pixel[1];
                        *pixels.add(dst_idx + 2) = src_pixel[2];
                        *pixels.add(dst_idx + 3) = src_pixel[3];
                    }
                }
            } else {
                let rgb_img = image.to_rgb8();
                for y in 0..height {
                    for x in 0..width {
                        let src_pixel = rgb_img.get_pixel(x, y);
                        let dst_idx = y as usize * row_bytes + x as usize * 3;
                        *pixels.add(dst_idx) = src_pixel[0];
                        *pixels.add(dst_idx + 1) = src_pixel[1];
                        *pixels.add(dst_idx + 2) = src_pixel[2];
                    }
                }
            }
        }

        // Convert RGB to YUV
        if sys::avifImageRGBToYUV(avif_image, &rgb) != sys::AVIF_RESULT_OK {
            sys::avifRGBImageFreePixels(&mut rgb);
            sys::avifImageDestroy(avif_image);
            return Err(ImageError::Processing(
                "Failed to convert RGB to YUV".to_string(),
            ));
        }

        sys::avifRGBImageFreePixels(&mut rgb);

        // If we have gain map info, attach it to the image
        if let Some(info) = color_info
            && info.has_gain_map
            && let Some(ref gm_info) = info.gain_map_info
            && let Some(ref gm_image) = gm_info.gain_map_image
        {
            debug!("Attaching gain map to output AVIF");

            // Create gain map structure
            let gain_map = sys::avifGainMapCreate();
            if !gain_map.is_null() {
                let gm = &mut *gain_map;

                // Set gain map metadata

                // Set metadata
                for i in 0..3 {
                    gm.gainMapGamma[i] = float_to_unsigned_fraction(gm_info.gamma[i]);
                    gm.gainMapMin[i] = float_to_signed_fraction(gm_info.min[i]);
                    gm.gainMapMax[i] = float_to_signed_fraction(gm_info.max[i]);
                    gm.baseOffset[i] = float_to_signed_fraction(gm_info.base_offset[i]);
                    gm.alternateOffset[i] = float_to_signed_fraction(gm_info.alternate_offset[i]);
                }
                gm.baseHdrHeadroom = float_to_unsigned_fraction(gm_info.base_hdr_headroom);
                gm.alternateHdrHeadroom =
                    float_to_unsigned_fraction(gm_info.alternate_hdr_headroom);
                gm.useBaseColorSpace = if gm_info.use_base_color_space { 1 } else { 0 };

                if let Some(icc) = &gm_info.alternate_icc_profile {
                    let result = sys::avifRWDataSet(&mut gm.altICC, icc.as_ptr(), icc.len());
                    if result != sys::AVIF_RESULT_OK {
                        sys::avifGainMapDestroy(gain_map);
                        sys::avifImageDestroy(avif_image);
                        return Err(ImageError::Processing(
                            "Failed to set alternate ICC profile".into(),
                        ));
                    }
                }

                // Create gain map image
                let (gm_width, gm_height) = gm_image.dimensions();
                let gm_bit_depth = if matches!(
                    gm_image,
                    DynamicImage::ImageRgb16(_)
                        | DynamicImage::ImageRgba16(_)
                        | DynamicImage::ImageLuma16(_)
                        | DynamicImage::ImageLumaA16(_)
                ) {
                    10
                } else {
                    8
                };

                gm.image = sys::avifImageCreate(
                    gm_width,
                    gm_height,
                    gm_bit_depth,
                    if gm_image.color().channel_count() == 1 {
                        sys::AVIF_PIXEL_FORMAT_YUV400
                    } else {
                        sys::AVIF_PIXEL_FORMAT_YUV444
                    },
                );

                if !gm.image.is_null() {
                    // Allocate planes for gain map
                    sys::avifImageAllocatePlanes(gm.image, sys::AVIF_PLANES_YUV);

                    // Convert gain map image to YUV
                    let mut gm_rgb = sys::avifRGBImage::default();
                    sys::avifRGBImageSetDefaults(&mut gm_rgb, gm.image);
                    gm_rgb.depth = gm_bit_depth;
                    gm_rgb.format = sys::AVIF_RGB_FORMAT_RGB;

                    if sys::avifRGBImageAllocatePixels(&mut gm_rgb) == sys::AVIF_RESULT_OK {
                        // Copy gain map image data
                        let gm_pixels = gm_rgb.pixels;
                        let gm_row_bytes = gm_rgb.rowBytes as usize;

                        if gm_bit_depth > 8 {
                            // 16-bit gain map
                            let rgb16 = gm_image.to_rgb16();
                            let pixels_u16 = gm_pixels as *mut u16;
                            for y in 0..gm_height {
                                for x in 0..gm_width {
                                    let src_pixel = rgb16.get_pixel(x, y);
                                    let dst_idx = y as usize * gm_row_bytes / 2 + x as usize * 3;
                                    let shift = 16 - gm_bit_depth;
                                    *pixels_u16.add(dst_idx) = src_pixel[0] >> shift;
                                    *pixels_u16.add(dst_idx + 1) = src_pixel[1] >> shift;
                                    *pixels_u16.add(dst_idx + 2) = src_pixel[2] >> shift;
                                }
                            }
                        } else {
                            // 8-bit gain map
                            let rgb8 = gm_image.to_rgb8();
                            for y in 0..gm_height {
                                for x in 0..gm_width {
                                    let src_pixel = rgb8.get_pixel(x, y);
                                    let dst_idx = y as usize * gm_row_bytes + x as usize * 3;
                                    *gm_pixels.add(dst_idx) = src_pixel[0];
                                    *gm_pixels.add(dst_idx + 1) = src_pixel[1];
                                    *gm_pixels.add(dst_idx + 2) = src_pixel[2];
                                }
                            }
                        }

                        // Convert RGB to YUV for gain map
                        if sys::avifImageRGBToYUV(gm.image, &gm_rgb) == sys::AVIF_RESULT_OK {
                            // Attach gain map to main image
                            (*avif_image).gainMap = gain_map;
                            debug!("Successfully attached gain map to AVIF image");
                        } else {
                            debug!("Failed to convert gain map RGB to YUV");
                            sys::avifGainMapDestroy(gain_map);
                        }

                        sys::avifRGBImageFreePixels(&mut gm_rgb);
                    } else {
                        debug!("Failed to allocate gain map RGB pixels");
                        sys::avifGainMapDestroy(gain_map);
                    }
                } else {
                    debug!("Failed to create gain map image");
                    sys::avifGainMapDestroy(gain_map);
                }
            }
        }

        // Create encoder
        let encoder = sys::avifEncoderCreate();
        if encoder.is_null() {
            sys::avifImageDestroy(avif_image);
            return Err(ImageError::Processing(
                "Failed to create encoder".to_string(),
            ));
        }

        // Set encoder options
        (*encoder).quality = quality as i32;
        (*encoder).qualityAlpha = quality as i32;
        (*encoder).speed = speed as i32;
        (*encoder).maxThreads = 1;

        // Set gain map quality if we have a gain map attached
        // This is crucial - without this, libavif won't encode the gain map
        if let Some(info) = color_info
            && info.has_gain_map
            && info.gain_map_info.is_some()
        {
            (*encoder).qualityGainMap = quality as i32;
            debug!("Set gain map encoder quality to {}", quality);
        }

        // For HDR, ensure we use appropriate settings
        if bit_depth > 8 {
            (*encoder).minQuantizer = 0;
            (*encoder).maxQuantizer = 63; // Allow full quality range for HDR
        }

        // Encode the image
        let mut output = sys::avifRWData::default();
        let result = sys::avifEncoderWrite(encoder, avif_image, &mut output);

        if result != sys::AVIF_RESULT_OK {
            sys::avifEncoderDestroy(encoder);
            sys::avifImageDestroy(avif_image);
            return Err(ImageError::Processing(format!(
                "Failed to encode AVIF: error {}",
                result
            )));
        }

        // Copy encoded data
        let data = std::slice::from_raw_parts(output.data, output.size);
        let result_data = data.to_vec();

        // Clean up
        sys::avifRWDataFree(&mut output);
        sys::avifEncoderDestroy(encoder);
        sys::avifImageDestroy(avif_image);

        debug!(
            "Successfully encoded {} AVIF ({} bytes)",
            if bit_depth > 8 { "HDR" } else { "SDR" },
            result_data.len()
        );
        Ok(result_data)
    }
}

fn result_to_string(result: sys::avifResult) -> String {
    unsafe { std::ffi::CStr::from_ptr(sys::avifResultToString(result)) }
        .to_string_lossy()
        .into_owned()
}

/// Container fields libavif reads from the header, without decoding pixels.
#[derive(Debug, Clone)]
pub struct AvifHeader {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub color_primaries: u16,
    pub transfer_characteristics: u16,
    pub has_clli: bool,
    pub has_gain_map: bool,
    pub transformed: bool,
    pub icc_profile: Option<Vec<u8>>,
    pub exif_data: Option<Vec<u8>>,
}

impl AvifHeader {
    pub fn is_hdr(&self) -> bool {
        let hdr_transfer = self.transfer_characteristics
            == sys::AVIF_TRANSFER_CHARACTERISTICS_SMPTE2084 as u16
            || self.transfer_characteristics == sys::AVIF_TRANSFER_CHARACTERISTICS_HLG as u16;
        self.has_gain_map || (self.bit_depth > 8 && (hdr_transfer || self.has_clli))
    }

    pub fn color_description(&self) -> String {
        get_color_space_description(&AvifImageInfo {
            bit_depth: self.bit_depth,
            has_alpha: false,
            is_hdr: self.is_hdr(),
            icc_profile: None,
            color_primaries: self.color_primaries,
            transfer_characteristics: self.transfer_characteristics,
            matrix_coefficients: 0,
            max_cll: 0,
            max_pall: 0,
            has_gain_map: self.has_gain_map,
            gain_map_info: None,
            exif_data: None,
        })
    }
}

unsafe fn rw_data_to_vec(data: &sys::avifRWData) -> Option<Vec<u8>> {
    (data.size > 0 && !data.data.is_null())
        .then(|| unsafe { std::slice::from_raw_parts(data.data, data.size) }.to_vec())
}

/// Parse the AVIF header with libavif, without decoding any image data.
pub fn parse_header(data: &[u8]) -> Option<AvifHeader> {
    if !is_avif(data) {
        return None;
    }
    unsafe {
        let decoder = sys::avifDecoderCreate();
        if decoder.is_null() {
            return None;
        }
        (*decoder).imageContentToDecode = sys::AVIF_IMAGE_CONTENT_ALL;
        let mut header = None;
        if sys::avifDecoderSetIOMemory(decoder, data.as_ptr(), data.len()) == sys::AVIF_RESULT_OK {
            let result = sys::avifDecoderParse(decoder);
            if result == sys::AVIF_RESULT_OK && !(*decoder).image.is_null() {
                let image = &*(*decoder).image;
                let transform = Transform::of(image);
                let (width, height) = transform.output_dimensions(image.width, image.height);
                header = Some(AvifHeader {
                    width,
                    height,
                    bit_depth: image.depth as u8,
                    color_primaries: image.colorPrimaries,
                    transfer_characteristics: image.transferCharacteristics,
                    has_clli: image.clli.maxCLL > 0 || image.clli.maxPALL > 0,
                    has_gain_map: !image.gainMap.is_null(),
                    transformed: !transform.is_identity(),
                    icc_profile: rw_data_to_vec(&image.icc),
                    exif_data: rw_data_to_vec(&image.exif),
                });
            } else {
                debug!("AVIF header parse failed: {}", result_to_string(result));
            }
        }
        sys::avifDecoderDestroy(decoder);
        header
    }
}

/// Extract ICC profile from an AVIF file
pub fn extract_icc_profile(path: &Path) -> Option<Vec<u8>> {
    extract_icc_profile_from_bytes(&std::fs::read(path).ok()?)
}

/// Extract ICC profile from AVIF data in memory
pub fn extract_icc_profile_from_bytes(data: &[u8]) -> Option<Vec<u8>> {
    parse_header(data)?.icc_profile
}

/// Generate a descriptive color space string for an AVIF file
pub fn get_color_space_description(info: &AvifImageInfo) -> String {
    let primaries = match info.color_primaries {
        1 => "BT.709",
        9 => "BT.2020",
        12 => "Display P3",
        2 => "Unspecified",
        _ => "Unknown",
    };

    let transfer = match info.transfer_characteristics {
        1 => "BT.709",
        13 => "sRGB",
        16 => "PQ",
        18 => "HLG",
        2 => "Unspecified",
        _ => "Unknown",
    };

    let mut description = primaries.to_string();

    // Add transfer function if it's notable (HDR transfers or if needed for clarity)
    if info.transfer_characteristics == 16 || info.transfer_characteristics == 18 {
        description.push_str(&format!(" {}", transfer));
    } else if info.color_primaries == 12
        && info.transfer_characteristics == 13
        && info.bit_depth > 8
    {
        // For Display P3 with sRGB transfer, explicitly note it's wide gamut
        description.push_str(" sRGB");
    }

    // Add bit depth if high
    if info.bit_depth > 8 {
        description.push_str(&format!(" {}-bit", info.bit_depth));
    }

    // Add gain map indicator
    if info.has_gain_map {
        description.push_str(" Gain Map");
    }

    // Add HDR indicator only if truly HDR
    if info.is_hdr {
        description.push_str(" HDR");
    } else if info.color_primaries == 12 && info.bit_depth > 8 {
        // Explicitly note wide gamut for clarity
        description.push_str(" Wide Gamut");
    }

    description
}

/// Extract color space description from an AVIF file
pub fn extract_color_description(path: &Path) -> Option<String> {
    extract_color_description_from_bytes(&std::fs::read(path).ok()?)
}

/// Extract color space description from AVIF data in memory
pub fn extract_color_description_from_bytes(data: &[u8]) -> Option<String> {
    Some(parse_header(data)?.color_description())
}

/// Extract EXIF data from an AVIF file
pub fn extract_exif_data(path: &Path) -> Option<Vec<u8>> {
    extract_exif_data_from_bytes(&std::fs::read(path).ok()?)
}

/// Extract EXIF data from AVIF data in memory
pub fn extract_exif_data_from_bytes(data: &[u8]) -> Option<Vec<u8>> {
    parse_header(data)?.exif_data
}

/// Extract dimensions from an AVIF file without decoding it
pub fn extract_dimensions(path: &Path) -> Option<(u32, u32)> {
    extract_dimensions_from_bytes(&std::fs::read(path).ok()?)
}

/// Extract dimensions from AVIF data in memory without decoding it
pub fn extract_dimensions_from_bytes(data: &[u8]) -> Option<(u32, u32)> {
    let header = parse_header(data)?;
    Some((header.width, header.height))
}

/// Check if a browser supports AVIF based on Accept header
pub fn browser_supports_avif(accept_header: &str) -> bool {
    accept_header.contains("image/avif")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const WHITE: [u8; 3] = [255, 255, 255];

    type TransformCase = (Option<u8>, Option<u8>, (u32, u32), [[u8; 3]; 4]);

    fn quadrants() -> RgbImage {
        RgbImage::from_fn(64, 32, |x, y| {
            Rgb(match (x < 32, y < 16) {
                (true, true) => RED,
                (false, true) => GREEN,
                (true, false) => BLUE,
                (false, false) => WHITE,
            })
        })
    }

    fn encode_with_transform(source: &RgbImage, irot: Option<u8>, imir: Option<u8>) -> Vec<u8> {
        unsafe {
            let image = sys::avifImageCreate(
                source.width(),
                source.height(),
                8,
                sys::AVIF_PIXEL_FORMAT_YUV444,
            );
            sys::avifImageAllocatePlanes(image, sys::AVIF_PLANES_YUV);
            let mut rgb = sys::avifRGBImage::default();
            sys::avifRGBImageSetDefaults(&mut rgb, image);
            rgb.format = sys::AVIF_RGB_FORMAT_RGB;
            rgb.depth = 8;
            rgb.pixels = source.as_ptr() as *mut u8;
            rgb.rowBytes = source.width() * 3;
            assert_eq!(sys::avifImageRGBToYUV(image, &rgb), sys::AVIF_RESULT_OK);
            if let Some(angle) = irot {
                (*image).transformFlags |= sys::AVIF_TRANSFORM_IROT;
                (*image).irot.angle = angle;
            }
            if let Some(axis) = imir {
                (*image).transformFlags |= sys::AVIF_TRANSFORM_IMIR;
                (*image).imir.axis = axis;
            }
            let encoder = sys::avifEncoderCreate();
            (*encoder).quality = 90;
            (*encoder).speed = 10;
            let mut output = sys::avifRWData::default();
            assert_eq!(
                sys::avifEncoderWrite(encoder, image, &mut output),
                sys::AVIF_RESULT_OK
            );
            let data = std::slice::from_raw_parts(output.data, output.size).to_vec();
            sys::avifRWDataFree(&mut output);
            sys::avifEncoderDestroy(encoder);
            sys::avifImageDestroy(image);
            data
        }
    }

    fn assert_quadrants(data: &[u8], expected: [[u8; 3]; 4], label: &str) {
        let (decoded, _) = read_avif_info_from_bytes(data).unwrap();
        let decoded = decoded.to_rgb8();
        let (w, h) = decoded.dimensions();
        let header = parse_header(data).unwrap();
        assert_eq!((header.width, header.height), (w, h), "{label}");
        let points = [
            (w / 4, h / 4),
            (3 * w / 4, h / 4),
            (w / 4, 3 * h / 4),
            (3 * w / 4, 3 * h / 4),
        ];
        for ((x, y), want) in points.into_iter().zip(expected) {
            let got = decoded.get_pixel(x, y).0;
            let close = got.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 40);
            assert!(close, "{label}: pixel ({x},{y}) is {got:?}, want {want:?}");
        }
    }

    #[test]
    fn applies_rotation_and_mirror_in_order() {
        let source = quadrants();
        let cases: [TransformCase; 7] = [
            (None, None, (64, 32), [RED, GREEN, BLUE, WHITE]),
            (Some(1), None, (32, 64), [GREEN, WHITE, RED, BLUE]),
            (Some(2), None, (64, 32), [WHITE, BLUE, GREEN, RED]),
            (Some(3), None, (32, 64), [BLUE, RED, WHITE, GREEN]),
            (None, Some(0), (64, 32), [GREEN, RED, WHITE, BLUE]),
            (None, Some(1), (64, 32), [BLUE, WHITE, RED, GREEN]),
            (Some(1), Some(0), (32, 64), [WHITE, GREEN, BLUE, RED]),
        ];
        for (irot, imir, dims, expected) in cases {
            let label = format!("irot={irot:?} imir={imir:?}");
            let data = encode_with_transform(&source, irot, imir);
            assert_eq!(extract_dimensions_from_bytes(&data), Some(dims), "{label}");
            let transformed = irot.is_some() || imir.is_some();
            assert_eq!(
                parse_header(&data).unwrap().transformed,
                transformed,
                "{label}"
            );
            assert_quadrants(&data, expected, &label);
        }
    }

    #[test]
    fn reads_avif_with_mif1_major_brand() {
        let mut data = encode_with_transform(&quadrants(), None, None);
        assert_eq!(&data[4..12], b"ftypavif");
        data[8..12].copy_from_slice(b"mif1");
        assert!(crate::is_avif_format(&data));
        assert!(!crate::is_heif_format(&data));
        assert_quadrants(&data, [RED, GREEN, BLUE, WHITE], "mif1");
    }
}
