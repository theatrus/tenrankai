use crate::error::ImageError;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, codecs::jpeg::JpegDecoder};
use roxmltree::{Document, Node};
use std::io::Cursor;
use ultrahdr_core::{GainMapMetadata, Iso21496Format};
use ultrahdr_rs::container;
use ultrahdr_rs::metadata::iso21496;
use ultrahdr_rs::metadata::mpf::create_mpf_header;
use ultrahdr_rs::metadata::xmp::{create_xmp_app1_marker, generate_primary_xmp};

const ISO_NAMESPACE: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";
const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const APPLE_HDRGM: &str = "http://ns.apple.com/HDRGainMap/1.0/";
const HDRGM: &str = "http://ns.adobe.com/hdr-gain-map/1.0/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

#[derive(Debug, Clone)]
pub struct JpegGainMap {
    metadata: GainMapMetadata,
    image: DynamicImage,
    alternate_icc_profile: Option<Vec<u8>>,
}

impl JpegGainMap {
    /// Check primary JPEG headers for an MPF image directory. Its referenced images
    /// must be checked separately to distinguish gain maps from other auxiliary images.
    pub fn has_mpf(data: &[u8]) -> bool {
        container::scan_segments(data)
            .iter()
            .any(|segment| segment.is_mpf())
    }

    pub fn has_complete_header(data: &[u8]) -> bool {
        JpegDecoder::new(Cursor::new(data)).is_ok()
    }

    /// Inspect the auxiliary image headers without decoding pixels.
    pub fn is_present(data: &[u8]) -> bool {
        find_gain_map(data).is_some()
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let (gain_jpeg, metadata) = find_gain_map(data)?;
        let mut decoder = JpegDecoder::new(Cursor::new(gain_jpeg)).ok()?;
        let alternate_icc_profile = decoder.icc_profile().ok().flatten();
        if !metadata.use_base_color_space && alternate_icc_profile.is_none() {
            return None;
        }

        // The base image's EXIF orientation applies to both images.
        let orientation = JpegDecoder::new(Cursor::new(data))
            .and_then(|mut decoder| decoder.orientation())
            .unwrap_or(Orientation::NoTransforms);
        let mut image = DynamicImage::from_decoder(decoder).ok()?;
        image.apply_orientation(orientation);
        Some(Self {
            metadata,
            image,
            alternate_icc_profile,
        })
    }

    pub fn resize(&mut self, before: (u32, u32), after: (u32, u32)) {
        self.image = self.image.resize_exact(
            map_coordinate(after.0, before.0, self.image.width()).max(1),
            map_coordinate(after.1, before.1, self.image.height()).max(1),
            image::imageops::FilterType::Lanczos3,
        );
    }

    pub fn crop(&self, base: (u32, u32), rect: (u32, u32, u32, u32)) -> Self {
        let (x, y, width, height) = rect;
        let (map_width, map_height) = self.image.dimensions();
        let left = map_coordinate(x, base.0, map_width).min(map_width - 1);
        let top = map_coordinate(y, base.1, map_height).min(map_height - 1);
        let right = map_coordinate(x + width, base.0, map_width).max(left + 1);
        let bottom = map_coordinate(y + height, base.1, map_height).max(top + 1);
        Self {
            metadata: self.metadata.clone(),
            image: self.image.crop_imm(left, top, right - left, bottom - top),
            alternate_icc_profile: self.alternate_icc_profile.clone(),
        }
    }

    pub fn encode_jpeg(
        &self,
        image: &DynamicImage,
        quality: u8,
        icc_profile: Option<&[u8]>,
    ) -> Result<Vec<u8>, ImageError> {
        let mut primary = super::encode_with_profile(image, quality, icc_profile)?;
        let mut gain_jpeg = super::encode_with_profile(
            &self.image,
            quality,
            self.alternate_icc_profile.as_deref(),
        )?;
        let markers = iso21496::create_jpeg_iso_markers(&self.metadata);
        primary.splice(2..2, markers.primary);
        gain_jpeg.splice(2..2, markers.gain_map);
        // Legacy Ultra HDR readers use XMP. Its color space is always the
        // base color space, and its primary image must be SDR.
        if self.metadata.use_base_color_space
            && !self.metadata.backward_direction
            && self
                .metadata
                .base_offset
                .iter()
                .chain(&self.metadata.alternate_offset)
                .all(|v| *v >= 0.0)
        {
            gain_jpeg.splice(2..2, create_xmp_app1_marker(&write_xmp(&self.metadata)));
            primary.splice(
                2..2,
                create_xmp_app1_marker(&generate_primary_xmp(gain_jpeg.len())),
            );
        }
        // MPF lengths include the APP2 segment itself, and its offsets are
        // measured from the TIFF header inside that segment.
        let mpf_offset = 2;
        let mpf_len = create_mpf_header(0, 0, Some(mpf_offset)).len();
        let mpf = create_mpf_header(primary.len() + mpf_len, gain_jpeg.len(), Some(mpf_offset));
        primary.splice(mpf_offset..mpf_offset, mpf);
        primary.extend(gain_jpeg);
        Ok(primary)
    }

    #[cfg(feature = "avif")]
    pub fn avif_info(&self, icc_profile: Option<&[u8]>) -> crate::AvifImageInfo {
        let metadata = &self.metadata;
        crate::AvifImageInfo {
            bit_depth: 8,
            has_alpha: false,
            is_hdr: true,
            icc_profile: icc_profile.map(<[u8]>::to_vec),
            color_primaries: if icc_profile.is_some_and(crate::icc::is_display_p3) {
                12
            } else {
                1
            },
            transfer_characteristics: 13, // sRGB
            matrix_coefficients: 6,       // BT.601, used by JPEG
            max_cll: 0,
            max_pall: 0,
            has_gain_map: true,
            gain_map_info: Some(crate::GainMapInfo {
                has_image: true,
                gamma: metadata.gamma.map(|v| v as f32),
                min: metadata.gain_map_min.map(|v| v as f32),
                max: metadata.gain_map_max.map(|v| v as f32),
                base_offset: metadata.base_offset.map(|v| v as f32),
                alternate_offset: metadata.alternate_offset.map(|v| v as f32),
                base_hdr_headroom: metadata.base_hdr_headroom as f32,
                alternate_hdr_headroom: metadata.alternate_hdr_headroom as f32,
                use_base_color_space: metadata.use_base_color_space,
                alternate_icc_profile: self.alternate_icc_profile.clone(),
                gain_map_image: Some(self.image.clone()),
            }),
            exif_data: None,
        }
    }
}

fn map_coordinate(coordinate: u32, base: u32, map: u32) -> u32 {
    ((u64::from(coordinate) * u64::from(map) + u64::from(base) / 2) / u64::from(base)) as u32
}

fn find_gain_map(data: &[u8]) -> Option<(&[u8], GainMapMetadata)> {
    let primary = container::scan_segments(data);
    let mpf = primary.iter().find(|segment| segment.is_mpf())?;
    let directory = container::parse_mpf_segment(&mpf.data, mpf.offset).ok()?;

    // ISO takes precedence over legacy XMP even if it appears on a later
    // secondary image. An MPF can contain previews or depth images as well.
    let mut legacy = None;
    for jpeg in container::extract_secondary_images(data, &directory) {
        let segments = container::scan_segments(jpeg);
        for segment in &segments {
            if segment.marker_num == 2
                && let Some(payload) = segment.data.strip_prefix(ISO_NAMESPACE)
                && let Ok(metadata) = iso21496::parse_iso21496(payload, Iso21496Format::JpegApp2)
                && valid_metadata(&metadata)
            {
                return Some((jpeg, metadata));
            }
        }
        if legacy.is_none() {
            legacy = segments
                .iter()
                .filter(|segment| segment.is_xmp())
                .find_map(|segment| {
                    let xmp = std::str::from_utf8(segment.data.strip_prefix(XMP_HEADER)?).ok()?;
                    let exif = primary
                        .iter()
                        .find(|segment| segment.is_exif())
                        .and_then(|segment| segment.data.strip_prefix(b"Exif\0\0"));
                    let metadata = parse_xmp(xmp.trim_end_matches('\0'), exif)?;
                    valid_metadata(&metadata).then_some((jpeg, metadata))
                });
        }
    }
    legacy
}

fn valid_metadata(metadata: &GainMapMetadata) -> bool {
    metadata.validate().is_ok() && metadata.base_hdr_headroom != metadata.alternate_hdr_headroom
}

fn parse_xmp(xmp: &str, exif: Option<&[u8]>) -> Option<GainMapMetadata> {
    let doc = Document::parse(xmp).ok()?;
    doc.descendants()
        .filter(|node| node.has_tag_name((RDF, "Description")))
        .find_map(|node| adobe_metadata(node).or_else(|| apple_metadata(node, exif)))
}

fn adobe_metadata(node: Node<'_, '_>) -> Option<GainMapMetadata> {
    // Apple also writes this namespace with Version=1 and differently named headroom fields.
    let (min_name, max_name) = match xmp_value(node, "Version")? {
        "1.0" => ("HDRCapacityMin", "HDRCapacityMax"),
        "1" if apple_hdr_value(node, "HDRGainMapVersion").is_some() => {
            ("BaseHeadroom", "AlternateHeadroom")
        }
        _ => return None,
    };

    let mut metadata = GainMapMetadata::new();
    metadata.alternate_hdr_headroom = xmp_value(node, max_name)?.parse().ok()?;
    if let Some(value) = xmp_value(node, min_name) {
        metadata.base_hdr_headroom = value.parse().ok()?;
    }
    if metadata.alternate_hdr_headroom <= metadata.base_hdr_headroom
        || !matches!(
            xmp_value(node, "BaseRenditionIsHDR"),
            None | Some("False" | "false" | "0")
        )
    {
        return None;
    }
    metadata.gain_map_max = xmp_channels(node, "GainMapMax")??;
    metadata.gain_map_min = xmp_channels(node, "GainMapMin")?.unwrap_or(metadata.gain_map_min);
    metadata.gamma = xmp_channels(node, "Gamma")?.unwrap_or(metadata.gamma);
    metadata.base_offset = xmp_channels(node, "OffsetSDR")?.unwrap_or(metadata.base_offset);
    metadata.alternate_offset =
        xmp_channels(node, "OffsetHDR")?.unwrap_or(metadata.alternate_offset);
    Some(metadata)
}

fn apple_hdr_value<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|child| child.has_tag_name((APPLE_HDRGM, name)))?
        .text()
        .map(str::trim)
}

fn apple_metadata(node: Node<'_, '_>, exif: Option<&[u8]>) -> Option<GainMapMetadata> {
    apple_hdr_value(node, "HDRGainMapVersion")?;
    let headroom = match apple_hdr_value(node, "HDRGainMapHeadroom") {
        Some(value) => value.parse::<f64>().ok()?.log2(),
        None => apple_maker_note_headroom(exif?)?,
    };
    let mut metadata = GainMapMetadata::new();
    metadata.alternate_hdr_headroom = headroom;
    metadata.gain_map_max = [headroom; 3];
    metadata.base_offset = [0.0; 3];
    metadata.alternate_offset = [0.0; 3];
    (headroom > 0.0).then_some(metadata)
}

fn apple_maker_note_headroom(tiff: &[u8]) -> Option<f64> {
    let big_endian = match tiff.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let read_offset = |bytes: &[u8]| {
        let bytes: [u8; 4] = bytes.try_into().ok()?;
        Some(if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        } as usize)
    };
    let ifd0 = read_offset(tiff.get(4..8)?)?;
    let exif_ifd = read_offset(tiff_field(tiff, ifd0, 0x8769, big_endian)?.get(8..12)?)?;
    let maker_field = tiff_field(tiff, exif_ifd, 0x927c, big_endian)?;
    let maker_size = read_offset(maker_field.get(4..8)?)?;
    let maker_offset = read_offset(maker_field.get(8..12)?)?;
    let notes = tiff.get(maker_offset..maker_offset.checked_add(maker_size)?)?;
    const APPLE_HEADER: &[u8] = b"Apple iOS\0\0\x01MM";
    notes.strip_prefix(APPLE_HEADER)?;
    let rational = |tag| {
        let field = tiff_field(notes, APPLE_HEADER.len(), tag, true)?;
        if field.get(2..8)? != [0, 10, 0, 0, 0, 1] {
            return None;
        }
        let offset = u32::from_be_bytes(field.get(8..12)?.try_into().ok()?) as usize;
        let data = notes.get(offset..)?.get(..8)?;
        let numerator = i32::from_be_bytes(data[..4].try_into().ok()?);
        let denominator = i32::from_be_bytes(data[4..].try_into().ok()?);
        (denominator != 0).then(|| f64::from(numerator) / f64::from(denominator))
    };
    let (maker_33, maker_48) = (rational(33), rational(48));
    if maker_33.is_none() && maker_48.is_none() {
        return None;
    }

    // Apple's documented mapping from maker note fields to exposure stops.
    let maker_48 = maker_48.unwrap_or_default();
    Some(
        match (maker_33.unwrap_or_default() < 1.0, maker_48 <= 0.01) {
            (true, true) => -20.0 * maker_48 + 1.8,
            (true, false) => -0.101 * maker_48 + 1.601,
            (false, true) => -70.0 * maker_48 + 3.0,
            (false, false) => -0.303 * maker_48 + 2.303,
        },
    )
}

fn tiff_field(data: &[u8], ifd: usize, tag: u16, big_endian: bool) -> Option<&[u8]> {
    let read_u16 = |bytes: [u8; 2]| {
        if big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        }
    };
    let (count, fields) = data.get(ifd..)?.split_first_chunk::<2>()?;
    fields
        .as_chunks::<12>()
        .0
        .iter()
        .take(usize::from(read_u16(*count)))
        .find(|field| read_u16([field[0], field[1]]) == tag)
        .map(|field| field.as_slice())
}

fn write_xmp(metadata: &GainMapMetadata) -> String {
    use std::fmt::Write;

    let mut xmp = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{RDF}"><rdf:Description xmlns:hdrgm="{HDRGM}" hdrgm:Version="1.0" hdrgm:HDRCapacityMin="{}" hdrgm:HDRCapacityMax="{}">"#,
        metadata.base_hdr_headroom, metadata.alternate_hdr_headroom,
    );
    for (name, [red, green, blue]) in [
        ("GainMapMin", metadata.gain_map_min),
        ("GainMapMax", metadata.gain_map_max),
        ("Gamma", metadata.gamma),
        ("OffsetSDR", metadata.base_offset),
        ("OffsetHDR", metadata.alternate_offset),
    ] {
        if red == green && red == blue {
            write!(xmp, "<hdrgm:{name}>{red}</hdrgm:{name}>").unwrap();
        } else {
            write!(xmp, "<hdrgm:{name}><rdf:Seq><rdf:li>{red}</rdf:li><rdf:li>{green}</rdf:li><rdf:li>{blue}</rdf:li></rdf:Seq></hdrgm:{name}>").unwrap();
        }
    }
    xmp.push_str("</rdf:Description></rdf:RDF></x:xmpmeta>");
    xmp
}

fn xmp_value<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attribute((HDRGM, name))
        .or_else(|| {
            node.children()
                .find(|child| child.has_tag_name((HDRGM, name)))?
                .text()
        })
        .map(str::trim)
}

fn xmp_channels(node: Node<'_, '_>, name: &str) -> Option<Option<[f64; 3]>> {
    if let Some(value) = node.attribute((HDRGM, name)) {
        return value
            .trim()
            .parse::<f64>()
            .ok()
            .map(|value| Some([value; 3]));
    }
    let Some(property) = node
        .children()
        .find(|child| child.has_tag_name((HDRGM, name)))
    else {
        return Some(None);
    };
    let Some(sequence) = property
        .children()
        .find(|child| child.has_tag_name((RDF, "Seq")))
    else {
        return property
            .text()?
            .trim()
            .parse::<f64>()
            .ok()
            .map(|value| Some([value; 3]));
    };

    let values = sequence
        .children()
        .filter(|child| child.has_tag_name((RDF, "li")))
        .map(|child| child.text()?.trim().parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    match values.as_slice() {
        [value] => Some(Some([*value; 3])),
        [red, green, blue] => Some(Some([*red, *green, *blue])),
        _ => None,
    }
}
