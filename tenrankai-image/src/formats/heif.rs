//! HEIF/HEIC image format support with HDR and gain map handling.

use super::is_heif_format;
use crate::error::ImageError;
use four_cc::FourCC;
use image::{DynamicImage, ImageBuffer, Rgb, Rgba};
use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
use quick_xml::Reader;
use quick_xml::events::Event;
use tracing::{debug, trace};

#[cfg(feature = "avif")]
use super::avif::GainMapInfo;

/// Parsed XMP gain map metadata from Apple HDR photos
#[derive(Debug, Clone, Default)]
struct XmpGainMapMetadata {
    gain_map_min: f32,
    gain_map_max: f32,
    gamma: f32,
    offset_sdr: f32,
    offset_hdr: f32,
    hdr_capacity_min: f32,
    hdr_capacity_max: f32,
    base_rendition_is_hdr: bool,
}

/// HEIF/HEIC specific image information
#[derive(Debug, Clone)]
pub struct HeifImageInfo {
    pub bit_depth: u8,
    pub has_alpha: bool,
    pub is_hdr: bool,
    pub icc_profile: Option<Vec<u8>>,
    pub color_primaries: u16,
    pub transfer_characteristics: u16,
    pub matrix_coefficients: u16,
    pub max_cll: u16,
    pub max_pall: u16,
    pub has_gain_map: bool,
    #[cfg(feature = "avif")]
    pub gain_map_info: Option<GainMapInfo>,
    pub exif_data: Option<Vec<u8>>,
}

impl HeifImageInfo {
    /// Convert to AvifImageInfo for encoding to AVIF output
    #[cfg(feature = "avif")]
    pub fn to_avif_info(&self) -> super::avif::AvifImageInfo {
        super::avif::AvifImageInfo {
            bit_depth: self.bit_depth,
            has_alpha: self.has_alpha,
            is_hdr: self.is_hdr,
            icc_profile: self.icc_profile.clone(),
            color_primaries: self.color_primaries,
            transfer_characteristics: self.transfer_characteristics,
            matrix_coefficients: self.matrix_coefficients,
            max_cll: self.max_cll,
            max_pall: self.max_pall,
            has_gain_map: self.has_gain_map,
            gain_map_info: self.gain_map_info.clone(),
            exif_data: self.exif_data.clone(),
        }
    }
}

/// Read HEIF/HEIC data from memory and extract all metadata
pub fn read_heif_info_from_bytes(data: &[u8]) -> Result<(DynamicImage, HeifImageInfo), ImageError> {
    if !is_heif_format(data) {
        return Err(ImageError::Processing("Not a valid HEIF/HEIC file".into()));
    }

    let ctx = HeifContext::read_from_bytes(data)
        .map_err(|e| ImageError::Processing(format!("Failed to read HEIF context: {}", e)))?;

    let handle = ctx
        .primary_image_handle()
        .map_err(|e| ImageError::Processing(format!("Failed to get primary image: {}", e)))?;

    // Get basic image properties
    let width = handle.width();
    let height = handle.height();
    let has_alpha = handle.has_alpha_channel();
    let bit_depth = handle.luma_bits_per_pixel();

    debug!(
        "HEIF image: {}x{}, bit_depth={}, has_alpha={}",
        width, height, bit_depth, has_alpha
    );

    // Extract color profile information
    let (mut color_primaries, mut transfer_characteristics, mut matrix_coefficients, icc_profile) =
        extract_color_info(&handle);

    // Extract EXIF data
    let exif_data = extract_exif_from_handle(&handle);

    // Check for gain map (auxiliary images)
    #[cfg(feature = "avif")]
    let (has_gain_map, gain_map_info) = extract_gain_map_info(&ctx, &handle);
    #[cfg(not(feature = "avif"))]
    let has_gain_map = false;

    // For Apple HDR photos with gain maps but unspecified color properties,
    // default to Display P3 with sRGB transfer (typical for iPhone photos)
    if has_gain_map && color_primaries == 2 && transfer_characteristics == 2 {
        if icc_profile
            .as_deref()
            .is_some_and(crate::icc::is_display_p3)
        {
            color_primaries = 12; // Display P3
            transfer_characteristics = 13; // sRGB
            matrix_coefficients = 1; // BT.709
            debug!(
                "Defaulting to Display P3/sRGB for Apple HDR photo (unspecified NCLX with gain map)"
            );
        } else {
            // Default to BT.709/sRGB for standard SDR base
            color_primaries = 1; // BT.709
            transfer_characteristics = 13; // sRGB
            matrix_coefficients = 1; // BT.709
            debug!(
                "Defaulting to BT.709/sRGB for Apple HDR photo (unspecified NCLX with gain map)"
            );
        }
    }

    // Detect HDR: either via transfer characteristics OR presence of gain map
    // Apple HDR photos use 8-bit SDR base layer with gain map, so we can't rely
    // solely on bit depth and transfer function
    let is_hdr = detect_hdr(bit_depth, transfer_characteristics) || has_gain_map;

    let chroma = match (bit_depth > 8, has_alpha) {
        (false, false) => RgbChroma::Rgb,
        (false, true) => RgbChroma::Rgba,
        (true, false) => RgbChroma::HdrRgbLe,
        (true, true) => RgbChroma::HdrRgbaLe,
    };
    let image = LibHeif::new()
        .decode(&handle, ColorSpace::Rgb(chroma), None)
        .map_err(|e| ImageError::Processing(format!("Failed to decode HEIF: {}", e)))?;
    let dynamic_image = convert_to_dynamic_image(&image, has_alpha)?;

    let info = HeifImageInfo {
        bit_depth,
        has_alpha,
        is_hdr,
        icc_profile,
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        max_cll: 0, // HEIF doesn't have standard CLLI like AVIF
        max_pall: 0,
        has_gain_map,
        #[cfg(feature = "avif")]
        gain_map_info,
        exif_data,
    };

    Ok((dynamic_image, info))
}

/// Extract color profile information from image handle
fn extract_color_info(handle: &libheif_rs::ImageHandle) -> (u16, u16, u16, Option<Vec<u8>>) {
    let mut color_primaries: u16 = 2; // Unspecified
    let mut transfer_characteristics: u16 = 2;
    let mut matrix_coefficients: u16 = 2;
    let mut icc_profile: Option<Vec<u8>> = None;

    // Try to get NCLX color profile
    if let Some(nclx) = handle.color_profile_nclx() {
        color_primaries = nclx.color_primaries() as u16;
        transfer_characteristics = nclx.transfer_characteristics() as u16;
        matrix_coefficients = nclx.matrix_coefficients() as u16;
        debug!(
            "HEIF NCLX: primaries={}, transfer={}, matrix={}",
            color_primaries, transfer_characteristics, matrix_coefficients
        );
    }

    // Try to get raw ICC profile
    if let Some(raw_profile) = handle.color_profile_raw() {
        let profile_data = raw_profile.data.to_vec();
        debug!("HEIF ICC profile: {} bytes", profile_data.len());
        icc_profile = Some(profile_data);
    }

    (
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        icc_profile,
    )
}

/// Detect if image is HDR based on metadata
fn detect_hdr(bit_depth: u8, transfer_characteristics: u16) -> bool {
    // Must be > 8-bit and have HDR transfer function: PQ (16) or HLG (18)
    bit_depth > 8 && matches!(transfer_characteristics, 16 | 18)
}

/// Extract EXIF data from image handle
fn extract_exif_from_handle(handle: &libheif_rs::ImageHandle) -> Option<Vec<u8>> {
    // FourCC for Exif metadata type
    let exif_type = FourCC(*b"Exif");

    // Get number of metadata blocks
    let num_blocks = handle.number_of_metadata_blocks(exif_type);
    if num_blocks <= 0 {
        trace!("No EXIF metadata blocks found in HEIF");
        return None;
    }

    // Get metadata block IDs
    let mut block_ids = vec![0u32; num_blocks as usize];
    let count = handle.metadata_block_ids(&mut block_ids, exif_type);

    if count == 0 || block_ids.is_empty() {
        return None;
    }

    // Get the first EXIF block
    if let Ok(exif_data) = handle.metadata(block_ids[0]) {
        // HEIF EXIF data format:
        // - Bytes 0-3: 4-byte offset (usually 0)
        // - Bytes 4-9: "Exif\0\0" header (6 bytes)
        // - Bytes 10+: TIFF header (starts with "MM" or "II")
        // rexif expects just the TIFF data, so we need to skip both prefixes
        if exif_data.len() > 10 {
            let data = &exif_data[4..]; // Skip 4-byte offset first

            // Check for and skip "Exif\0\0" header
            let tiff_data = if data.starts_with(b"Exif\x00\x00") {
                debug!(
                    "HEIF EXIF data: {} bytes (stripping Exif header)",
                    exif_data.len()
                );
                &data[6..]
            } else {
                debug!("HEIF EXIF data: {} bytes", exif_data.len());
                data
            };

            // Verify we have a valid TIFF header (MM or II)
            if tiff_data.len() >= 4
                && (tiff_data.starts_with(b"MM") || tiff_data.starts_with(b"II"))
            {
                return Some(tiff_data.to_vec());
            }
        }
    }

    None
}

/// Parse XMP data for Apple HDR gain map metadata
fn parse_xmp_gain_map_metadata(xmp_data: &[u8]) -> Option<XmpGainMapMetadata> {
    let text = std::str::from_utf8(xmp_data).ok()?;

    // Check if this contains Apple HDR gain map data
    if !text.contains("HDRGainMap") && !text.contains("hdrgm") {
        return None;
    }

    let mut metadata = XmpGainMapMetadata {
        gamma: 1.0, // Default values
        ..Default::default()
    };

    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut buf = Vec::new();
    let mut current_element: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let name_bytes = e.name();
                let name: &str = name_bytes.as_ref();

                // Check for rdf:Description with hdrgm attributes (ISO 21496-1 format)
                if name == "rdf:Description" {
                    for attr in e.attributes().flatten() {
                        let key: &str = attr.key.as_ref();
                        let value: &str = &attr.value;

                        match key {
                            "hdrgm:GainMapMin" => {
                                metadata.gain_map_min = value.parse().unwrap_or(0.0);
                            }
                            "hdrgm:GainMapMax" => {
                                metadata.gain_map_max = value.parse().unwrap_or(1.0);
                            }
                            "hdrgm:Gamma" => {
                                metadata.gamma = value.parse().unwrap_or(1.0);
                            }
                            "hdrgm:OffsetSDR" => {
                                metadata.offset_sdr = value.parse().unwrap_or(0.0);
                            }
                            "hdrgm:OffsetHDR" => {
                                metadata.offset_hdr = value.parse().unwrap_or(0.0);
                            }
                            "hdrgm:HDRCapacityMin" => {
                                metadata.hdr_capacity_min = value.parse().unwrap_or(0.0);
                            }
                            "hdrgm:HDRCapacityMax" => {
                                metadata.hdr_capacity_max = value.parse().unwrap_or(1.0);
                            }
                            "hdrgm:BaseRenditionIsHDR" => {
                                metadata.base_rendition_is_hdr =
                                    value.eq_ignore_ascii_case("true") || value == "1";
                            }
                            _ => {}
                        }
                    }
                }

                // Track element name for Apple's nested element format
                current_element = Some(name.to_string());
            }
            Ok(Event::Text(e)) => {
                // Handle Apple's HDRGainMap format where values are element content
                if let Some(ref elem) = current_element {
                    {
                        let value_str: &str = &e;
                        let value = value_str.trim();
                        match elem.as_str() {
                            "HDRGainMap:HDRGainMapHeadroom" => {
                                // Apple uses a single headroom value for both min and max
                                let headroom: f32 = value.parse().unwrap_or(1.0);
                                metadata.hdr_capacity_max = headroom;
                                debug!("Found Apple HDRGainMapHeadroom: {}", headroom);
                            }
                            "HDRGainMap:HDRGainMapVersion" => {
                                trace!("Apple HDRGainMap version: {}", value);
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::End(_)) => {
                current_element = None;
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                trace!("XMP parsing error: {}", e);
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    // Only return if we found meaningful gain map data
    if metadata.gain_map_max > 0.0 || metadata.hdr_capacity_max > 0.0 {
        debug!(
            "Parsed XMP gain map: min={}, max={}, gamma={}, headroom={}",
            metadata.gain_map_min, metadata.gain_map_max, metadata.gamma, metadata.hdr_capacity_max
        );
        Some(metadata)
    } else {
        None
    }
}

/// Extract XMP metadata from an auxiliary image handle
fn extract_xmp_from_aux_handle(aux_handle: &libheif_rs::ImageHandle) -> Option<Vec<u8>> {
    let mime_type = FourCC(*b"mime");

    let num_blocks = aux_handle.number_of_metadata_blocks(mime_type);
    if num_blocks <= 0 {
        return None;
    }

    let mut block_ids = vec![0u32; num_blocks as usize];
    let count = aux_handle.metadata_block_ids(&mut block_ids, mime_type);

    if count == 0 || block_ids.is_empty() {
        return None;
    }

    for block_id in block_ids {
        if let Ok(data) = aux_handle.metadata(block_id)
            && let Ok(text) = std::str::from_utf8(&data)
            && (text.contains("xmpmeta") || text.contains("rdf:RDF"))
        {
            debug!(
                "Found XMP metadata on auxiliary image: {} bytes",
                data.len()
            );
            return Some(data);
        }
    }

    None
}

/// Extract gain map information from auxiliary images
#[cfg(feature = "avif")]
fn extract_gain_map_info(
    _ctx: &HeifContext,
    handle: &libheif_rs::ImageHandle,
) -> (bool, Option<GainMapInfo>) {
    // Get auxiliary images (None filter = get all auxiliary images)
    let aux_handles = handle.auxiliary_images(None);

    if aux_handles.is_empty() {
        return (false, None);
    }

    let lib_heif = LibHeif::new();

    for aux_handle in aux_handles {
        // Check auxiliary type for gain map indicators
        if let Ok(aux_type) = aux_handle.auxiliary_type() {
            let type_str = aux_type.to_lowercase();
            if type_str.contains("gainmap")
                || type_str.contains("hdrgainmap")
                || type_str.contains("urn:com:apple:photo:2020:aux:hdrgainmap")
            {
                debug!("Found HEIF gain map auxiliary image: {}", aux_type);

                // Extract XMP metadata from the AUXILIARY image (not primary)
                // Apple stores HDRGainMapHeadroom on the gain map image itself
                let xmp_metadata = extract_xmp_from_aux_handle(&aux_handle)
                    .and_then(|xmp| parse_xmp_gain_map_metadata(&xmp));

                // Try to decode the gain map image
                let raw_gain_map = decode_auxiliary_image(&lib_heif, &aux_handle);

                // Check if this is Apple's simple format
                let is_apple_format = xmp_metadata.as_ref().is_some_and(|xmp| {
                    xmp.gamma == 1.0 && xmp.gain_map_min == 0.0 && xmp.gain_map_max == 0.0
                });

                // Transform Apple's gain map to produce equivalent results with ISO 21496-1
                // Apple uses pixel 0 = no boost, 255 = max boost (NOT 128 as neutral!)
                // The curves differ so we pre-transform pixels using a LUT
                let gain_map_image = if is_apple_format {
                    let headroom = xmp_metadata
                        .as_ref()
                        .map(|x| x.hdr_capacity_max)
                        .filter(|&h| h > 1.0) // Guard against invalid headroom
                        .unwrap_or(2.0); // Default to modest HDR if missing
                    raw_gain_map.map(|img| {
                        debug!("Transforming Apple gain map with headroom={} for ISO 21496-1 compatibility", headroom);
                        transform_apple_gain_map(&img, headroom)
                    })
                } else {
                    raw_gain_map
                };

                if let Some(ref gm_img) = gain_map_image {
                    debug!(
                        "Successfully decoded HEIF gain map image: {}x{}",
                        gm_img.width(),
                        gm_img.height()
                    );
                }

                // Compute gain map parameters for ISO 21496-1 AVIF format
                let (
                    gamma,
                    min,
                    max,
                    base_offset,
                    alternate_offset,
                    base_headroom,
                    alt_headroom,
                    use_base,
                ) = if let Some(ref xmp) = xmp_metadata {
                    // Check if this is Apple's simple format (only headroom, no explicit min/max/gamma)
                    let is_apple_simple_format = xmp.gamma == 1.0
                        && xmp.gain_map_min == 0.0
                        && xmp.gain_map_max == 0.0
                        && xmp.hdr_capacity_max > 0.0;

                    if is_apple_simple_format {
                        // Apple HDR format conversion to ISO 21496-1
                        //
                        // Apple's actual formula (from apple-hdr-heic library):
                        //   gainmap_linear = sRGB_EOTF(gainmap)  // gamma ~2.4
                        //   scale = 1.0 + (headroom - 1.0) * gainmap_linear
                        //   HDR_linear = SDR_linear * scale
                        //
                        // ISO 21496-1 formula:
                        //   recovery = pow(gainmap, gamma)
                        //   log_boost = min + (max - min) * recovery
                        //   HDR = SDR * exp2(log_boost)
                        //
                        // To approximate Apple's formula:
                        // - gamma = 2.4 (matches sRGB EOTF applied to gain map)
                        // - min = 0 (scale = 1 when gainmap = 0)
                        // - max = log2(headroom) (scale = headroom when gainmap = 1)
                        //
                        // After our pixel transform (128-255 → 0-255), the gain map
                        // now has 0 = SDR and 255 = full HDR, matching ISO expectations.

                        let headroom = xmp.hdr_capacity_max;
                        // ISO 21496-1 uses: recovery = pow(gainmap, 1/gamma)
                        // Apple uses sRGB EOTF which is approximately pow(value, 2.4)
                        // So we need: 1/gamma = 2.4, therefore gamma = 1/2.4 ≈ 0.417
                        // The good reference file uses gamma ≈ 0.4, confirming this
                        let gamma_val = 1.0 / 2.4; // ≈ 0.417, close to good file's 0.4
                        let offset = 1.0 / 64.0;
                        let min_val = 0.0; // log2(1) = 0, no boost
                        let max_val = headroom.log2(); // log2(headroom) for exp2 to give headroom

                        debug!(
                            "Apple HDR format: headroom={}, log2(headroom)={}, gamma={}, min={}, max={}",
                            headroom, max_val, gamma_val, min_val, max_val
                        );

                        (
                            [gamma_val, gamma_val, gamma_val],
                            [min_val, min_val, min_val],
                            [max_val, max_val, max_val],
                            [offset, offset, offset],
                            [offset, offset, offset],
                            0.0,     // Base is SDR (headroom 0)
                            max_val, // Use log2(headroom) as the headroom value
                            true,    // Use base (SDR) color space
                        )
                    } else {
                        // Full ISO 21496-1 format with explicit parameters
                        (
                            [xmp.gamma, xmp.gamma, xmp.gamma],
                            [xmp.gain_map_min, xmp.gain_map_min, xmp.gain_map_min],
                            [xmp.gain_map_max, xmp.gain_map_max, xmp.gain_map_max],
                            [xmp.offset_sdr, xmp.offset_sdr, xmp.offset_sdr],
                            [xmp.offset_hdr, xmp.offset_hdr, xmp.offset_hdr],
                            xmp.hdr_capacity_min,
                            xmp.hdr_capacity_max,
                            !xmp.base_rendition_is_hdr,
                        )
                    }
                } else {
                    // No XMP metadata - use sensible defaults
                    (
                        [1.0, 1.0, 1.0],
                        [0.0, 0.0, 0.0],
                        [1.0, 1.0, 1.0],
                        [0.0, 0.0, 0.0],
                        [0.0, 0.0, 0.0],
                        0.0,
                        1.0,
                        true,
                    )
                };

                return (
                    true,
                    Some(GainMapInfo {
                        has_image: gain_map_image.is_some(),
                        gamma,
                        min,
                        max,
                        base_offset,
                        alternate_offset,
                        base_hdr_headroom: base_headroom,
                        alternate_hdr_headroom: alt_headroom,
                        use_base_color_space: use_base,
                        alternate_icc_profile: None,
                        gain_map_image,
                    }),
                );
            }
        }
    }

    (false, None)
}

/// Decode an auxiliary image handle to DynamicImage
#[cfg(feature = "avif")]
fn decode_auxiliary_image(
    lib_heif: &LibHeif,
    aux_handle: &libheif_rs::ImageHandle,
) -> Option<DynamicImage> {
    let has_alpha = aux_handle.has_alpha_channel();

    // Decode the auxiliary image (gain maps are typically grayscale or RGB)
    let image = if has_alpha {
        lib_heif
            .decode(aux_handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
            .ok()?
    } else {
        lib_heif
            .decode(aux_handle, ColorSpace::Rgb(RgbChroma::Rgb), None)
            .ok()?
    };

    // Convert to DynamicImage
    match convert_to_dynamic_image(&image, has_alpha) {
        Ok(img) => Some(img),
        Err(e) => {
            trace!("Failed to convert auxiliary image: {}", e);
            None
        }
    }
}

/// Transform Apple's gain map to produce equivalent results with ISO 21496-1 formula
///
/// Apple's HDR formula:
///   linear = sRGB_EOTF(pixel/255)
///   scale = 1 + (headroom - 1) * linear
///
/// This means pixel 0 = no boost (scale 1.0), pixel 255 = max boost (scale = headroom).
/// Pixel 128 gives scale ≈ 2.27 (NOT neutral as sometimes documented).
///
/// ISO 21496-1 formula:
///   recovery = pow(pixel/255, 1/gamma)
///   scale = exp2(max * recovery)    // with min=0
///
/// We pre-transform pixels using a LUT so ISO's formula produces Apple's scales.
#[cfg(feature = "avif")]
fn transform_apple_gain_map(image: &DynamicImage, headroom: f32) -> DynamicImage {
    use image::{GenericImageView, Pixel};

    // Pre-compute lookup table for efficiency (256 entries)
    let lut = build_apple_to_iso_lut(headroom);

    let (width, height) = image.dimensions();

    match image {
        DynamicImage::ImageRgb8(img) => {
            let mut out = ImageBuffer::new(width, height);
            for (x, y, pixel) in img.enumerate_pixels() {
                let channels = pixel.channels();
                let new_pixel = Rgb([
                    lut[channels[0] as usize],
                    lut[channels[1] as usize],
                    lut[channels[2] as usize],
                ]);
                out.put_pixel(x, y, new_pixel);
            }
            DynamicImage::ImageRgb8(out)
        }
        DynamicImage::ImageRgba8(img) => {
            let mut out: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(width, height);
            for (x, y, pixel) in img.enumerate_pixels() {
                let channels = pixel.channels();
                let new_pixel = Rgba([
                    lut[channels[0] as usize],
                    lut[channels[1] as usize],
                    lut[channels[2] as usize],
                    channels[3], // Keep alpha unchanged
                ]);
                out.put_pixel(x, y, new_pixel);
            }
            DynamicImage::ImageRgba8(out)
        }
        _ => {
            // For other formats, convert to RGB8 first
            let rgb8 = image.to_rgb8();
            let mut out = ImageBuffer::new(width, height);
            for (x, y, pixel) in rgb8.enumerate_pixels() {
                let channels = pixel.channels();
                let new_pixel = Rgb([
                    lut[channels[0] as usize],
                    lut[channels[1] as usize],
                    lut[channels[2] as usize],
                ]);
                out.put_pixel(x, y, new_pixel);
            }
            DynamicImage::ImageRgb8(out)
        }
    }
}

/// Build lookup table to convert Apple gain map values to ISO-equivalent values
///
/// Apple's gain map formula:
///   linear = sRGB_EOTF(pixel/255)
///   scale = 1.0 + (headroom - 1.0) * linear
///
/// This means:
///   - Pixel 0 → scale = 1.0 (no boost)
///   - Pixel 255 → scale = headroom (max boost)
///   - Pixel 128 → scale ≈ 2.27 for headroom=6.91 (NOT neutral!)
///
/// We transform each pixel so ISO's formula produces the same scale.
#[cfg(feature = "avif")]
fn build_apple_to_iso_lut(headroom: f32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let gamma = 1.0 / 2.4; // ISO gamma parameter (≈0.417)
    let log_headroom = headroom.log2();

    for (i, lut_entry) in lut.iter_mut().enumerate() {
        // Normalize pixel to 0-1 range (no shift - Apple uses full range)
        let normalized = i as f32 / 255.0;

        // Apply sRGB EOTF to get linear value (Apple's formula)
        let linear = srgb_eotf(normalized);

        // Compute target scale using Apple's formula
        let target_scale = 1.0 + (headroom - 1.0) * linear;

        // Find the ISO gain map value that produces this scale
        // ISO formula: scale = exp2(max * pow(gainmap, 1/gamma))
        // where max = log2(headroom) and min = 0
        //
        // Solving: log2(target_scale) = max * gainmap^(1/gamma)
        //          gainmap = (log2(target_scale) / max)^gamma

        let new_value = if target_scale <= 1.0 {
            0.0
        } else {
            let log_target = target_scale.log2();
            let recovery_needed = (log_target / log_headroom).clamp(0.0, 1.0);
            recovery_needed.powf(gamma)
        };

        // Convert to 8-bit
        *lut_entry = (new_value * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    lut
}

/// sRGB Electro-Optical Transfer Function (EOTF)
/// Converts sRGB-encoded value to linear light
#[cfg(feature = "avif")]
#[inline]
fn srgb_eotf(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn convert_to_dynamic_image(
    image: &libheif_rs::Image,
    has_alpha: bool,
) -> Result<DynamicImage, ImageError> {
    let planes = image.planes();
    let plane = planes
        .interleaved
        .ok_or_else(|| ImageError::Processing("No interleaved plane data".into()))?;
    let (width, height) = (plane.width, plane.height);
    let channels = if has_alpha { 4 } else { 3 };
    let bytes_per_sample = if plane.storage_bits_per_pixel as usize > channels * 8 {
        2
    } else {
        1
    };
    let row_len = width as usize * channels * bytes_per_sample;
    if width == 0
        || height == 0
        || plane.stride < row_len
        || plane.data.len() < plane.stride * (height as usize - 1) + row_len
    {
        return Err(ImageError::Processing(
            "HEIF plane is smaller than expected".into(),
        ));
    }
    let rows = || {
        plane
            .data
            .chunks(plane.stride)
            .take(height as usize)
            .map(|row| &row[..row_len])
    };
    let too_small = || ImageError::Processing("HEIF plane size mismatch".into());

    if bytes_per_sample == 1 {
        let pixels: Vec<u8> = rows().flatten().copied().collect();
        return if has_alpha {
            ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageRgba8)
        } else {
            ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageRgb8)
        }
        .ok_or_else(too_small);
    }

    let shift = 16u32.saturating_sub(u32::from(plane.bits_per_pixel.clamp(1, 16)));
    let pixels: Vec<u16> = rows()
        .flat_map(|row| row.chunks_exact(2))
        .map(|b| u16::from_le_bytes([b[0], b[1]]) << shift)
        .collect();
    if has_alpha {
        ImageBuffer::<Rgba<u16>, _>::from_raw(width, height, pixels).map(DynamicImage::ImageRgba16)
    } else {
        ImageBuffer::<Rgb<u16>, _>::from_raw(width, height, pixels).map(DynamicImage::ImageRgb16)
    }
    .ok_or_else(too_small)
}

/// Extract raw EXIF bytes from HEIF data (standalone function for metadata extraction)
pub fn extract_exif_data_from_bytes(data: &[u8]) -> Option<Vec<u8>> {
    if !is_heif_format(data) {
        return None;
    }

    let ctx = HeifContext::read_from_bytes(data).ok()?;
    let handle = ctx.primary_image_handle().ok()?;

    extract_exif_from_handle(&handle)
}

/// Extract ICC profile from HEIF data
pub fn extract_icc_profile_from_bytes(data: &[u8]) -> Option<Vec<u8>> {
    if !is_heif_format(data) {
        return None;
    }

    let ctx = HeifContext::read_from_bytes(data).ok()?;
    let handle = ctx.primary_image_handle().ok()?;

    handle.color_profile_raw().map(|p| p.data.to_vec())
}

/// Extract image dimensions from HEIF data without full decode
pub fn extract_dimensions_from_bytes(data: &[u8]) -> Option<(u32, u32)> {
    if !is_heif_format(data) {
        return None;
    }

    let ctx = HeifContext::read_from_bytes(data).ok()?;
    let handle = ctx.primary_image_handle().ok()?;

    Some((handle.width(), handle.height()))
}

/// Extract color description from HEIF data
/// Returns a human-readable string describing the color space
pub fn extract_color_description_from_bytes(data: &[u8]) -> Option<String> {
    if !is_heif_format(data) {
        return None;
    }

    let ctx = HeifContext::read_from_bytes(data).ok()?;
    let handle = ctx.primary_image_handle().ok()?;

    // Try to get ICC profile name first
    if let Some(raw_profile) = handle.color_profile_raw() {
        let profile_data = raw_profile.data.to_vec();
        // Extract ICC profile name (description tag)
        if let Some(name) = crate::icc::extract_icc_profile_name(&profile_data) {
            return Some(name);
        }
    }

    // Fall back to NCLX color info
    if let Some(nclx) = handle.color_profile_nclx() {
        let primaries = nclx.color_primaries() as u16;
        let transfer = nclx.transfer_characteristics() as u16;

        let primaries_str = match primaries {
            1 => "BT.709",
            9 => "BT.2020",
            12 => "Display P3",
            _ => return None,
        };

        let transfer_str = match transfer {
            1 | 6 => "SDR",
            13 => "sRGB",
            16 => "PQ (HDR)",
            18 => "HLG (HDR)",
            _ => "SDR",
        };

        // Check for gain map (indicates HDR capability)
        let aux_handles = handle.auxiliary_images(None);
        let has_gain_map = aux_handles.iter().any(|aux| {
            aux.auxiliary_type()
                .map(|t| t.to_lowercase().contains("gainmap"))
                .unwrap_or(false)
        });

        if has_gain_map {
            return Some(format!("{} + Gain Map (HDR)", primaries_str));
        }

        return Some(format!("{} / {}", primaries_str, transfer_str));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_heic(width: u32, height: u32, bits: u8, value: impl Fn(u32, u32) -> u16) -> Vec<u8> {
        use libheif_rs::{Channel, CompressionFormat, EncoderQuality, Image};
        let mut image = Image::new(width, height, ColorSpace::Rgb(RgbChroma::HdrRgbLe)).unwrap();
        image
            .create_plane(Channel::Interleaved, width, height, bits)
            .unwrap();
        let plane = image.planes_mut().interleaved.unwrap();
        for y in 0..height {
            for x in 0..width {
                let v = value(x, y).to_le_bytes();
                let at = y as usize * plane.stride + x as usize * 6;
                for c in 0..3 {
                    plane.data[at + c * 2..at + c * 2 + 2].copy_from_slice(&v);
                }
            }
        }
        let lib = LibHeif::new();
        let mut encoder = lib.encoder_for_format(CompressionFormat::Hevc).unwrap();
        encoder.set_quality(EncoderQuality::Lossy(95)).unwrap();
        let mut ctx = HeifContext::new().unwrap();
        ctx.encode_image(&image, &mut encoder, None).unwrap();
        ctx.write_to_bytes().unwrap()
    }

    #[test]
    fn decodes_ten_bit_heic_to_sixteen_bit() {
        let data = encode_heic(64, 64, 10, |x, _| (x * 1023 / 63) as u16);
        let (image, info) = read_heif_info_from_bytes(&data).unwrap();
        assert_eq!(info.bit_depth, 10);
        let DynamicImage::ImageRgb16(buf) = image else {
            panic!("expected Rgb16, got {:?}", image.color());
        };
        let left = buf.get_pixel(2, 32)[1];
        let right = buf.get_pixel(61, 32)[1];
        let mid = buf.get_pixel(32, 32)[1];
        assert!(left < 4096, "left {left}");
        assert!(right > 61000, "right {right}");
        let expected_mid = (32 * 1023 / 63) << 6;
        assert!(
            mid.abs_diff(expected_mid) < 2048,
            "mid {mid} vs {expected_mid}"
        );
        let distinct: std::collections::HashSet<u16> =
            (0..64).map(|x| buf.get_pixel(x, 32)[1] >> 6).collect();
        assert!(distinct.len() > 40, "only {} levels", distinct.len());
    }

    #[test]
    fn test_hdr_detection() {
        // 10-bit with PQ transfer = HDR
        assert!(detect_hdr(10, 16));

        // 10-bit with HLG transfer = HDR
        assert!(detect_hdr(10, 18));

        // 8-bit is never HDR (via transfer function alone)
        assert!(!detect_hdr(8, 16));

        // 10-bit with sRGB transfer = not HDR
        assert!(!detect_hdr(10, 13));
    }
}
