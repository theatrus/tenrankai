use crate::gallery::GalleryError;
use crate::storage::{DynStorage, PreloadedReader};
use image::{DynamicImage, ImageFormat};
use std::io::{BufReader, Cursor};
use std::sync::Arc;
use tokio::runtime::Handle;

pub use tenrankai_image::{ImageSize, OutputFormat};

#[cfg(all(feature = "heif", feature = "avif"))]
use crate::gallery::image_processing::formats;

/// Convert HeifImageInfo to local AvifImageInfo for encoding
#[cfg(all(feature = "heif", feature = "avif"))]
fn heif_to_avif_info(heif_info: &tenrankai_image::HeifImageInfo) -> formats::avif::AvifImageInfo {
    let has_gm_image = heif_info
        .gain_map_info
        .as_ref()
        .and_then(|gm| gm.gain_map_image.as_ref())
        .is_some();
    tracing::debug!(
        "Converting HEIF to AVIF info: is_hdr={}, has_gain_map={}, has_gm_image={}, primaries={}, transfer={}",
        heif_info.is_hdr,
        heif_info.has_gain_map,
        has_gm_image,
        heif_info.color_primaries,
        heif_info.transfer_characteristics
    );
    formats::avif::AvifImageInfo {
        bit_depth: heif_info.bit_depth,
        has_alpha: heif_info.has_alpha,
        is_hdr: heif_info.is_hdr,
        icc_profile: heif_info.icc_profile.clone(),
        color_primaries: heif_info.color_primaries,
        transfer_characteristics: heif_info.transfer_characteristics,
        matrix_coefficients: heif_info.matrix_coefficients,
        max_cll: heif_info.max_cll,
        max_pall: heif_info.max_pall,
        has_gain_map: heif_info.has_gain_map,
        gain_map_info: heif_info
            .gain_map_info
            .as_ref()
            .map(|gm| formats::avif::GainMapInfo {
                has_image: gm.has_image,
                gamma: gm.gamma,
                min: gm.min,
                max: gm.max,
                base_offset: gm.base_offset,
                alternate_offset: gm.alternate_offset,
                base_hdr_headroom: gm.base_hdr_headroom,
                alternate_hdr_headroom: gm.alternate_hdr_headroom,
                use_base_color_space: gm.use_base_color_space,
                alternate_icc_profile: gm.alternate_icc_profile.clone(),
                gain_map_image: gm.gain_map_image.clone(),
            }),
        exif_data: heif_info.exif_data.clone(),
    }
}

/// A loaded image with all its metadata preserved
/// This struct encapsulates an image and its associated metadata
/// to enable batch processing without reloading the image multiple times
#[derive(Clone)]
pub struct LoadedImage {
    /// The actual image data
    pub image: DynamicImage,
    /// ICC color profile if present
    pub icc_profile: Option<Vec<u8>>,
    /// AVIF-specific metadata including gain maps and HDR info
    #[cfg(feature = "avif")]
    pub avif_info: Option<crate::gallery::image_processing::formats::avif::AvifImageInfo>,
    /// HEIF/HEIC-specific metadata including gain maps and HDR info
    #[cfg(feature = "heif")]
    pub heif_info: Option<tenrankai_image::HeifImageInfo>,
    pub jpeg_gain_map: Option<tenrankai_image::formats::jpeg::JpegGainMap>,
    /// The file, if it is an animated GIF or WebP image. `image` is its first
    /// frame.
    pub animation: Option<Arc<[u8]>>,
    /// The original format of the loaded image
    pub format: Option<ImageFormat>,
    /// The original path of the image (for error messages)
    pub source_path: std::path::PathBuf,
}

impl LoadedImage {
    /// Create a new LoadedImage from basic components
    pub fn new(image: DynamicImage, source_path: std::path::PathBuf) -> Self {
        Self {
            image,
            icc_profile: None,
            #[cfg(feature = "avif")]
            avif_info: None,
            #[cfg(feature = "heif")]
            heif_info: None,
            jpeg_gain_map: None,
            animation: None,
            format: None,
            source_path,
        }
    }

    /// Load an image from storage with all metadata preserved.
    ///
    /// This method uses the storage abstraction to load images from either
    /// local filesystem or remote storage (S3). It uses the FullFetch strategy
    /// since we need the entire image for processing.
    ///
    /// # Arguments
    /// * `storage` - The storage backend to read from
    /// * `relative_path` - Path relative to the storage root
    /// * `handle` - Tokio runtime handle for async operations
    pub fn load_from_storage(
        storage: &DynStorage,
        relative_path: &str,
        handle: &Handle,
    ) -> Result<Self, GalleryError> {
        if crate::gallery::raw_preview::is_raw(relative_path) {
            return crate::gallery::raw_preview::load(storage, relative_path, handle);
        }
        if crate::gallery::tiff::is_tiff(relative_path) {
            return crate::gallery::tiff::load(storage, relative_path, handle);
        }

        // Use FullFetch strategy since we need the entire image
        let reader = PreloadedReader::open(storage, relative_path, handle)?;
        let data = reader.into_bytes();

        Self::load_from_bytes(&data, relative_path)
    }

    /// Load an image from bytes with all metadata preserved.
    ///
    /// This is useful when the image data is already in memory (e.g., from storage).
    pub fn load_from_bytes(data: &[u8], source_path_hint: &str) -> Result<Self, GalleryError> {
        if crate::gallery::raw_preview::is_raw(source_path_hint) {
            return crate::gallery::raw_preview::load_from_bytes(data, source_path_hint);
        }
        Self::decode(data, source_path_hint)
    }

    pub(crate) fn decode(data: &[u8], source_path_hint: &str) -> Result<Self, GalleryError> {
        #[cfg(feature = "avif")]
        if tenrankai_image::is_avif_format(data) {
            return Self::load_avif_from_bytes(data, source_path_hint);
        }

        #[cfg(feature = "heif")]
        if tenrankai_image::is_heif_format(data) {
            return Self::load_heif_from_bytes(data, source_path_hint);
        }

        if tenrankai_image::formats::tiff::is_tiff_format(data) {
            let tiff = tenrankai_image::formats::tiff::decode(Cursor::new(data))?;
            return Ok(crate::gallery::tiff::loaded(tiff, source_path_hint));
        }

        let cursor = Cursor::new(data);
        let buf_reader = BufReader::new(cursor);
        let decoder = image::ImageReader::new(buf_reader).with_guessed_format()?;
        let detected_format = decoder.format();

        let icc_profile = match detected_format {
            Some(ImageFormat::Jpeg) => {
                crate::gallery::image_processing::formats::jpeg::extract_icc_profile_from_bytes(
                    data,
                )
            }
            Some(ImageFormat::Png) => {
                crate::gallery::image_processing::formats::png::extract_icc_profile_from_bytes(data)
            }
            _ => None,
        };

        Ok(Self {
            image: tenrankai_image::decode_oriented(data)?,
            icc_profile,
            #[cfg(feature = "avif")]
            avif_info: None,
            #[cfg(feature = "heif")]
            heif_info: None,
            jpeg_gain_map: (detected_format == Some(ImageFormat::Jpeg))
                .then(|| tenrankai_image::formats::jpeg::JpegGainMap::decode(data))
                .flatten(),
            animation: tenrankai_image::is_animated(data).then(|| data.into()),
            format: detected_format,
            source_path: std::path::PathBuf::from(source_path_hint),
        })
    }

    #[cfg(feature = "avif")]
    fn load_avif_from_bytes(data: &[u8], source_path_hint: &str) -> Result<Self, GalleryError> {
        let (image, avif_info) =
            match crate::gallery::image_processing::formats::avif::read_avif_info_from_bytes(data) {
                Ok((image, info)) => (image, Some(info)),
                Err(e) => {
                    tracing::debug!("libavif failed to read AVIF: {}, falling back", e);
                    (image::load_from_memory(data)?, None)
                }
            };
        let icc_profile = avif_info.as_ref().and_then(|info| info.icc_profile.clone());

        Ok(Self {
            image,
            icc_profile,
            avif_info,
            #[cfg(feature = "heif")]
            heif_info: None,
            jpeg_gain_map: None,
            animation: None,
            format: Some(ImageFormat::Avif),
            source_path: std::path::PathBuf::from(source_path_hint),
        })
    }

    /// Load HEIF/HEIC image from bytes
    #[cfg(feature = "heif")]
    fn load_heif_from_bytes(data: &[u8], source_path_hint: &str) -> Result<Self, GalleryError> {
        match tenrankai_image::read_heif_info_from_bytes(data) {
            Ok((image, heif_info)) => {
                let icc_profile = heif_info.icc_profile.clone();
                tracing::debug!(
                    "Loaded HEIF image: {}x{}, HDR={}, has_gain_map={}",
                    image.width(),
                    image.height(),
                    heif_info.is_hdr,
                    heif_info.has_gain_map
                );
                Ok(Self {
                    image,
                    icc_profile,
                    #[cfg(feature = "avif")]
                    avif_info: None,
                    heif_info: Some(heif_info),
                    jpeg_gain_map: None,
                    animation: None,
                    format: None, // image crate doesn't have HEIF variant
                    source_path: std::path::PathBuf::from(source_path_hint),
                })
            }
            Err(e) => {
                tracing::error!("Failed to load HEIF image {}: {}", source_path_hint, e);
                Err(GalleryError::ProcessingError(format!(
                    "Failed to load HEIF: {}",
                    e
                )))
            }
        }
    }

    /// Get image dimensions
    pub fn dimensions(&self) -> (u32, u32) {
        (self.image.width(), self.image.height())
    }

    /// Check if the image has an alpha channel
    pub fn has_alpha(&self) -> bool {
        use image::DynamicImage;
        matches!(
            self.image,
            DynamicImage::ImageRgba8(_)
                | DynamicImage::ImageRgba16(_)
                | DynamicImage::ImageRgba32F(_)
        )
    }

    /// Resize the image preserving aspect ratio
    /// This also resizes any associated gain maps proportionally
    pub fn resize(&mut self, max_width: u32, max_height: u32) -> Result<(), GalleryError> {
        let (orig_width, orig_height) = (self.image.width(), self.image.height());

        // Don't upscale - if requested dimensions are larger than original, keep original
        let final_width = max_width.min(orig_width);
        let final_height = max_height.min(orig_height);

        // Only resize if dimensions are different
        if final_width != orig_width || final_height != orig_height {
            self.image = tenrankai_image::resize_to_fit(&self.image, final_width, final_height);

            if let Some(gain_map) = &mut self.jpeg_gain_map {
                gain_map.resize(
                    (orig_width, orig_height),
                    (self.image.width(), self.image.height()),
                );
            }

            // Resize gain map if present (AVIF only)
            #[cfg(feature = "avif")]
            if let Some(ref mut avif_info) = self.avif_info
                && let Some(ref gm_info) = avif_info.gain_map_info
                && let Some(ref gm_image) = gm_info.gain_map_image
            {
                // Calculate scale factors
                let scale_x = self.image.width() as f32 / orig_width as f32;
                let scale_y = self.image.height() as f32 / orig_height as f32;

                // Apply same scale to gain map
                let (gm_width, gm_height) = (gm_image.width(), gm_image.height());
                let new_gm_width = ((gm_width as f32 * scale_x).round() as u32).max(1);
                let new_gm_height = ((gm_height as f32 * scale_y).round() as u32).max(1);

                tracing::debug!(
                    "Resizing gain map from {}x{} to {}x{}",
                    gm_width,
                    gm_height,
                    new_gm_width,
                    new_gm_height
                );

                let resized_gain_map =
                    tenrankai_image::resize_exact(gm_image, new_gm_width, new_gm_height);

                // Update the gain map info with resized image
                if let Some(ref mut gm_info_mut) = avif_info.gain_map_info {
                    gm_info_mut.gain_map_image = Some(resized_gain_map);
                }
            }

            // Resize gain map if present (HEIF source with gain map)
            #[cfg(all(feature = "heif", feature = "avif"))]
            if let Some(ref mut heif_info) = self.heif_info
                && let Some(ref gm_info) = heif_info.gain_map_info
                && let Some(ref gm_image) = gm_info.gain_map_image
            {
                // Calculate scale factors
                let scale_x = self.image.width() as f32 / orig_width as f32;
                let scale_y = self.image.height() as f32 / orig_height as f32;

                // Apply same scale to gain map
                let (gm_width, gm_height) = (gm_image.width(), gm_image.height());
                let new_gm_width = ((gm_width as f32 * scale_x).round() as u32).max(1);
                let new_gm_height = ((gm_height as f32 * scale_y).round() as u32).max(1);

                tracing::debug!(
                    "Resizing HEIF gain map from {}x{} to {}x{}",
                    gm_width,
                    gm_height,
                    new_gm_width,
                    new_gm_height
                );

                let resized_gain_map =
                    tenrankai_image::resize_exact(gm_image, new_gm_width, new_gm_height);

                // Update the gain map info with resized image
                if let Some(ref mut gm_info_mut) = heif_info.gain_map_info {
                    gm_info_mut.gain_map_image = Some(resized_gain_map);
                }
            }
        }

        Ok(())
    }

    /// Cover faces, and drop everything else in the file that can show them:
    /// the gain map has their outline, the EXIF data a small preview, and an
    /// animation more frames, where nobody has looked for faces.
    pub fn hide_faces(
        &mut self,
        faces: &[tenrankai_faces::Region],
        style: tenrankai_faces::CoverStyle,
    ) -> Result<(), GalleryError> {
        self.animation = None;
        #[cfg(feature = "avif")]
        if let Some(info) = &mut self.avif_info {
            info.exif_data = None;
        }
        #[cfg(feature = "heif")]
        if let Some(info) = &mut self.heif_info {
            info.exif_data = None;
        }
        if faces.is_empty() {
            return Ok(());
        }
        self.jpeg_gain_map = None;
        #[cfg(feature = "avif")]
        if let Some(info) = &mut self.avif_info {
            info.has_gain_map = false;
            info.gain_map_info = None;
        }
        #[cfg(feature = "heif")]
        if let Some(info) = &mut self.heif_info {
            info.has_gain_map = false;
            info.gain_map_info = None;
        }
        tenrankai_faces::cover(&mut self.image, faces, style)
            .map_err(|e| GalleryError::ProcessingError(e.to_string()))
    }

    /// Apply text watermark to the image
    pub fn apply_watermark(&mut self, copyright_holder: &str) -> Result<(), GalleryError> {
        use crate::copyright::{CopyrightConfig, add_copyright_notice};

        let copyright_config = CopyrightConfig {
            copyright_holder: copyright_holder.to_string(),
            font_size: 20.0,
            padding: 10,
        };

        match add_copyright_notice(&self.image, &copyright_config) {
            Ok(watermarked) => {
                self.image = watermarked;
                Ok(())
            }
            Err(e) => {
                tracing::error!("Failed to add copyright watermark: {}", e);
                Ok(()) // Don't fail, just log the error
            }
        }
    }

    /// Apply image watermark to the image
    pub fn apply_image_watermark(
        &mut self,
        watermark: &tenrankai_image::ImageWatermark,
        config: &crate::config::ImageWatermarkConfig,
    ) -> Result<(), GalleryError> {
        let wm_config = tenrankai_image::WatermarkConfig {
            position: match config.position {
                crate::config::WatermarkPosition::BottomLeft => {
                    tenrankai_image::WatermarkPosition::BottomLeft
                }
                crate::config::WatermarkPosition::BottomRight => {
                    tenrankai_image::WatermarkPosition::BottomRight
                }
                crate::config::WatermarkPosition::TopLeft => {
                    tenrankai_image::WatermarkPosition::TopLeft
                }
                crate::config::WatermarkPosition::TopRight => {
                    tenrankai_image::WatermarkPosition::TopRight
                }
                crate::config::WatermarkPosition::Center => {
                    tenrankai_image::WatermarkPosition::Center
                }
                crate::config::WatermarkPosition::Tiled => {
                    tenrankai_image::WatermarkPosition::Tiled
                }
            },
            opacity: config.opacity,
            scale: config.scale,
            padding: config.padding,
            adaptive: config.adaptive,
        };

        match watermark.apply(&mut self.image, &wm_config) {
            Ok(()) => Ok(()),
            Err(e) => {
                tracing::error!("Failed to apply image watermark: {}", e);
                Ok(()) // Don't fail, just log the error
            }
        }
    }

    /// Encode the image to bytes in the specified format
    pub fn encode(
        &self,
        format: OutputFormat,
        jpeg_quality: u8,
        webp_quality: f32,
    ) -> Result<Vec<u8>, GalleryError> {
        Ok(self.encode_as(format, jpeg_quality, webp_quality)?)
    }

    fn encode_as(
        &self,
        format: OutputFormat,
        jpeg_quality: u8,
        webp_quality: f32,
    ) -> Result<Vec<u8>, tenrankai_image::ImageError> {
        use crate::gallery::image_processing::formats;

        if let Some(gain_map) = &self.jpeg_gain_map {
            match format {
                OutputFormat::Jpeg => {
                    return gain_map.encode_jpeg(
                        &self.image,
                        jpeg_quality,
                        self.icc_profile.as_deref(),
                    );
                }
                OutputFormat::WebP => {
                    return Err(tenrankai_image::ImageError::Processing(
                        "WebP does not support JPEG HDR gain maps".into(),
                    ));
                }
                #[cfg(feature = "avif")]
                OutputFormat::Avif => {
                    let info = gain_map.avif_info(self.icc_profile.as_deref());
                    return formats::avif::encode_with_info(&self.image, 85, 6, Some(&info));
                }
                OutputFormat::Png => {}
            }
        }

        match format {
            OutputFormat::Jpeg => formats::jpeg::encode_with_profile(
                &self.image,
                jpeg_quality,
                self.icc_profile.as_deref(),
            ),
            OutputFormat::WebP => formats::webp::encode_with_profile(
                &self.image,
                webp_quality,
                self.icc_profile.as_deref(),
            ),
            OutputFormat::Png => formats::png::encode(&self.image),
            #[cfg(feature = "avif")]
            OutputFormat::Avif => {
                // Log what info we have
                tracing::debug!(
                    "AVIF encode: avif_info={}, heif_info={}",
                    self.avif_info.is_some(),
                    {
                        #[cfg(feature = "heif")]
                        {
                            self.heif_info.is_some()
                        }
                        #[cfg(not(feature = "heif"))]
                        {
                            false
                        }
                    }
                );

                // Use AVIF info if available
                if let Some(ref info) = self.avif_info {
                    tracing::debug!(
                        "Using AVIF info for encoding: has_gain_map={}",
                        info.has_gain_map
                    );
                    return formats::avif::encode_with_info(&self.image, 85, 6, Some(info));
                }

                // Use HEIF info (converted to local AVIF info) if available
                #[cfg(feature = "heif")]
                if let Some(ref heif_info) = self.heif_info {
                    tracing::debug!(
                        "Using HEIF info for encoding: has_gain_map={}, has_gm_image={}",
                        heif_info.has_gain_map,
                        heif_info
                            .gain_map_info
                            .as_ref()
                            .and_then(|g| g.gain_map_image.as_ref())
                            .is_some()
                    );
                    let avif_info = heif_to_avif_info(heif_info);
                    return formats::avif::encode_with_info(&self.image, 85, 6, Some(&avif_info));
                }

                // Fall back to basic encoding
                let preserve_hdr = matches!(
                    self.image,
                    DynamicImage::ImageLuma16(_)
                        | DynamicImage::ImageLumaA16(_)
                        | DynamicImage::ImageRgb16(_)
                        | DynamicImage::ImageRgba16(_)
                );
                formats::avif::encode_with_profile(
                    &self.image,
                    85,
                    6,
                    self.icc_profile.as_deref(),
                    preserve_hdr,
                )
            }
        }
    }

    /// Save the image to a file in the specified format
    pub fn save_as(
        &self,
        path: &std::path::Path,
        format: OutputFormat,
        jpeg_quality: u8,
        webp_quality: f32,
    ) -> Result<(), GalleryError> {
        let data = self.encode(format, jpeg_quality, webp_quality)?;
        std::fs::write(path, data)?;
        Ok(())
    }

    /// Extract a tile from the image
    pub fn extract_tile(&self, x: u32, y: u32, size: u32) -> Result<DynamicImage, GalleryError> {
        let (width, height) = self.dimensions();

        // Ensure tile doesn't go out of bounds
        let tile_width = size.min(width.saturating_sub(x));
        let tile_height = size.min(height.saturating_sub(y));

        if tile_width == 0 || tile_height == 0 {
            return Err(GalleryError::InvalidPath);
        }

        Ok(self.image.crop_imm(x, y, tile_width, tile_height))
    }
}
