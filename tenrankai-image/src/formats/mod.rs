#[cfg(feature = "avif")]
pub mod avif;
#[cfg(feature = "heif")]
pub mod heif;
pub mod jpeg;
pub mod png;
pub mod tiff;
pub mod webp;

pub use super::types::OutputFormat;

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, ImageResult};
use std::io::Cursor;

pub fn swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

pub fn decode_oriented(data: &[u8]) -> ImageResult<DynamicImage> {
    if tiff::is_tiff_format(data) {
        return tiff::decode(Cursor::new(data))
            .map(|tiff| tiff.image)
            .map_err(|e| std::io::Error::other(e).into());
    }
    let mut decoder = ImageReader::new(Cursor::new(data))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

pub fn oriented_dimensions(data: &[u8]) -> Option<((u32, u32), bool)> {
    let mut decoder = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let dimensions = if swaps_axes(orientation) {
        (height, width)
    } else {
        (width, height)
    };
    Some((dimensions, orientation != Orientation::NoTransforms))
}

fn ftyp_brands(data: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    if data.len() < 12 || &data[4..8] != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let end = size.clamp(12, data.len());
    let major = std::iter::once(&data[8..12]);
    let (compatible, _) = data.get(16..end).unwrap_or_default().as_chunks::<4>();
    Some(major.chain(compatible.iter().map(|brand| brand.as_slice())))
}

pub fn is_avif_format(data: &[u8]) -> bool {
    ftyp_brands(data).is_some_and(|mut brands| brands.any(|b| b == b"avif" || b == b"avis"))
}

pub fn is_heif_format(data: &[u8]) -> bool {
    !is_avif_format(data)
        && ftyp_brands(data).is_some_and(|mut brands| {
            brands.any(|b| {
                matches!(
                    b,
                    b"heic"
                        | b"heix"
                        | b"heim"
                        | b"heis"
                        | b"hevc"
                        | b"hevx"
                        | b"heif"
                        | b"mif1"
                        | b"msf1"
                )
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    type BrandCase = (&'static [u8; 4], &'static [&'static [u8; 4]], bool, bool);

    fn ftyp(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len();
        let mut data = (size as u32).to_be_bytes().to_vec();
        data.extend_from_slice(b"ftyp");
        data.extend_from_slice(major);
        data.extend_from_slice(&[0; 4]);
        for brand in compatible {
            data.extend_from_slice(*brand);
        }
        data.extend_from_slice(b"\0\0\0\x08meta");
        data
    }

    #[test]
    fn classifies_by_major_and_compatible_brands() {
        let cases: [BrandCase; 7] = [
            (b"avif", &[b"mif1", b"miaf"], true, false),
            (b"mif1", &[b"avif", b"miaf"], true, false),
            (b"mif1", &[b"miaf", b"MA1B"], false, true),
            (b"mif1", &[b"heic", b"miaf"], false, true),
            (b"heic", &[b"mif1"], false, true),
            (b"avis", &[b"msf1"], true, false),
            (b"isom", &[b"mp41"], false, false),
        ];
        for (major, compatible, avif, heif) in cases {
            let data = ftyp(major, compatible);
            assert_eq!(is_avif_format(&data), avif, "{:?}", major);
            assert_eq!(is_heif_format(&data), heif, "{:?}", major);
        }
    }

    fn jpeg_with_orientation(orientation: u16) -> Vec<u8> {
        let source = image::RgbImage::from_fn(64, 32, |x, y| {
            image::Rgb(match (x < 32, y < 16) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 255, 0],
                (true, false) => [0, 0, 255],
                (false, false) => [255, 255, 255],
            })
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&source)
            .unwrap();
        let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn applies_exif_orientation() {
        let red = [255u8, 0, 0];
        let cases = [
            (1u16, (64, 32), (0, 0)),
            (6, (32, 64), (31, 0)),
            (3, (64, 32), (63, 31)),
            (8, (32, 64), (0, 63)),
        ];
        for (orientation, dims, red_corner) in cases {
            let data = jpeg_with_orientation(orientation);
            assert_eq!(
                oriented_dimensions(&data),
                Some((dims, orientation != 1)),
                "orientation {orientation}"
            );
            let image = decode_oriented(&data).unwrap().to_rgb8();
            assert_eq!(image.dimensions(), dims, "orientation {orientation}");
            let pixel = image.get_pixel(red_corner.0, red_corner.1).0;
            let close = pixel.iter().zip(red).all(|(a, b)| a.abs_diff(b) < 40);
            assert!(
                close,
                "orientation {orientation}: {pixel:?} at {red_corner:?}"
            );
        }
    }

    #[test]
    fn rejects_short_and_non_ftyp_data() {
        assert!(!is_avif_format(b"\0\0\0\x18ftyp"));
        assert!(!is_heif_format(b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01"));
        assert!(!is_heif_format(&[]));
    }
}
