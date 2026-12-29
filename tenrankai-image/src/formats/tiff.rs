//! TIFF images, read one strip or tile at a time, so that a large image with
//! 16 or 32 bits per channel needs little more memory than its 8-bit copy.

use crate::error::ImageError;
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, RgbImage, RgbaImage};
use std::io::{Read, Seek, SeekFrom};
use std::sync::LazyLock;
use tiff::ColorType;
use tiff::decoder::{ChunkType, Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

/// For the 8-bit copy, and for one strip
const MAX_BYTES: usize = 2 * 1024 * 1024 * 1024;
const MAX_TAG_BYTES: usize = 64 * 1024 * 1024;
/// For all that `read_tags` copies
const MAX_COPIED_BYTES: usize = 16 * 1024 * 1024;

pub struct TiffImage {
    pub image: DynamicImage,
    pub icc_profile: Option<Vec<u8>>,
}

pub struct TiffHeader {
    /// The size of the image when it is upright
    pub dimensions: (u32, u32),
    pub transformed: bool,
    pub icc_profile: Option<Vec<u8>>,
}

pub fn is_tiff_format(data: &[u8]) -> bool {
    matches!(
        data.first_chunk(),
        Some(b"II\x2a\0" | b"MM\0\x2a" | b"II\x2b\0" | b"MM\0\x2b")
    )
}

fn error(error: tiff::TiffError) -> ImageError {
    ImageError::Processing(format!("TIFF: {error}"))
}

fn open<R: Read + Seek>(reader: R) -> Result<Decoder<R>, ImageError> {
    let mut limits = Limits::default();
    limits.decoding_buffer_size = MAX_BYTES;
    limits.intermediate_buffer_size = MAX_BYTES;
    limits.ifd_value_size = MAX_TAG_BYTES;
    Ok(Decoder::new(reader).map_err(error)?.with_limits(limits))
}

fn orientation<R: Read + Seek>(decoder: &mut Decoder<R>) -> Orientation {
    decoder
        .find_tag_unsigned::<u8>(Tag::Orientation)
        .ok()
        .flatten()
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms)
}

/// Only for RGB: the 8-bit copy of a gray or CMYK image doesn't have the
/// colours that its profile describes.
fn icc_profile<R: Read + Seek>(decoder: &mut Decoder<R>) -> Option<Vec<u8>> {
    decoder
        .get_tag_u8_vec(Tag::IccProfile)
        .ok()
        .filter(|icc| icc.get(16..20) == Some(b"RGB "))
}

pub fn read_header<R: Read + Seek>(reader: R) -> Result<TiffHeader, ImageError> {
    let mut decoder = open(reader)?;
    let (width, height) = decoder.dimensions().map_err(error)?;
    let orientation = orientation(&mut decoder);
    Ok(TiffHeader {
        dimensions: if super::swaps_axes(orientation) {
            (height, width)
        } else {
            (width, height)
        },
        transformed: orientation != Orientation::NoTransforms,
        icc_profile: icc_profile(&mut decoder),
    })
}

/// A small TIFF file with the tags of a large one: its EXIF, GPS and XMP data,
/// which can lie anywhere in the file, but no pictures.
pub fn read_tags<R: Read + Seek>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut header = [0; 8];
    reader.seek(SeekFrom::Start(0))?;
    reader.read_exact(&mut header)?;
    let bytes = match &header[..4] {
        b"II\x2a\0" => ByteOrder::LittleEndian,
        b"MM\0\x2a" => ByteOrder::BigEndian,
        _ => return Ok(Vec::new()),
    };
    let first = bytes.long(&header[4..]);
    let mut copy = header.to_vec();
    copy[4..].copy_from_slice(&bytes.long_bytes(8));
    copy_directory(&mut reader, bytes, first, &mut copy, true)?;
    Ok(copy)
}

#[derive(Clone, Copy)]
enum ByteOrder {
    LittleEndian,
    BigEndian,
}

impl ByteOrder {
    fn short(self, data: &[u8]) -> u16 {
        let data = [data[0], data[1]];
        match self {
            Self::LittleEndian => u16::from_le_bytes(data),
            Self::BigEndian => u16::from_be_bytes(data),
        }
    }

    fn long(self, data: &[u8]) -> u32 {
        let data = [data[0], data[1], data[2], data[3]];
        match self {
            Self::LittleEndian => u32::from_le_bytes(data),
            Self::BigEndian => u32::from_be_bytes(data),
        }
    }

    fn long_bytes(self, value: u32) -> [u8; 4] {
        match self {
            Self::LittleEndian => value.to_le_bytes(),
            Self::BigEndian => value.to_be_bytes(),
        }
    }
}

fn copy_directory<R: Read + Seek>(
    reader: &mut R,
    bytes: ByteOrder,
    offset: u32,
    copy: &mut Vec<u8>,
    is_first: bool,
) -> std::io::Result<()> {
    const ENTRY: usize = 12;
    /// Where the pictures are, with offsets that the copy doesn't have, and
    /// Photoshop's and the camera's own data
    const LEFT_OUT: &[u16] = &[
        273, 279, 288, 289, 324, 325, 330, 34675, 37500, 37724, 40965,
    ];
    const DIRECTORIES: &[u16] = &[34665, 34853];

    let mut count = [0; 2];
    reader.seek(SeekFrom::Start(offset.into()))?;
    reader.read_exact(&mut count)?;
    let mut entries = vec![0; usize::from(bytes.short(&count)) * ENTRY];
    reader.read_exact(&mut entries)?;
    let kept: Vec<&[u8; ENTRY]> = entries
        .as_chunks()
        .0
        .iter()
        .filter(|entry| {
            let tag = bytes.short(&entry[..]);
            !LEFT_OUT.contains(&tag) && (is_first || !DIRECTORIES.contains(&tag))
        })
        .collect();

    let kept_count = (kept.len() as u32).to_le_bytes();
    copy.extend(match bytes {
        ByteOrder::LittleEndian => [kept_count[0], kept_count[1]],
        ByteOrder::BigEndian => [kept_count[1], kept_count[0]],
    });
    let start = copy.len();
    copy.extend(kept.iter().copied().flatten());
    copy.extend([0; 4]);
    for (i, entry) in kept.into_iter().enumerate() {
        let value = start + i * ENTRY + 8;
        let position = bytes.long_bytes(copy.len() as u32);
        let from = bytes.long(&entry[8..]);
        if DIRECTORIES.contains(&bytes.short(entry)) {
            copy[value..value + 4].copy_from_slice(&position);
            let end = copy.len();
            if copy_directory(reader, bytes, from, copy, false).is_err() {
                copy.truncate(end);
                copy.extend([0; 6]);
            }
            continue;
        }
        let size = match bytes.short(&entry[2..]) {
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => 1,
        };
        let size = (bytes.long(&entry[4..]) as usize).saturating_mul(size);
        if size <= 4 {
            continue;
        }
        let mut data = Vec::new();
        if size <= MAX_COPIED_BYTES.saturating_sub(copy.len()) {
            reader.seek(SeekFrom::Start(from.into()))?;
            reader.by_ref().take(size as u64).read_to_end(&mut data)?;
        }
        if data.len() == size {
            copy[value..value + 4].copy_from_slice(&position);
            copy.extend(data);
        } else {
            copy[value - 4..value + 4].fill(0);
        }
    }
    Ok(())
}

/// How the channels of an image become those of its copy
#[derive(Clone, Copy, PartialEq)]
enum Pixels {
    /// The first channels as they are
    Plain,
    Cmyk,
    Ycbcr,
}

/// The first image of the file, upright and in 8 bits
pub fn decode<R: Read + Seek>(reader: R) -> Result<TiffImage, ImageError> {
    let mut decoder = open(reader)?;
    let (width, height) = decoder.dimensions().map_err(error)?;
    let color = decoder.colortype().map_err(error)?;
    let bits = color.bit_depth();
    let (channels, pixels) = match color {
        ColorType::Gray(_) | ColorType::GrayA(_) | ColorType::Multiband { .. } => {
            (1, Pixels::Plain)
        }
        ColorType::RGB(_) => (3, Pixels::Plain),
        ColorType::RGBA(_) => (4, Pixels::Plain),
        ColorType::CMYK(_) | ColorType::CMYKA(_) => (3, Pixels::Cmyk),
        ColorType::YCbCr(_) => (3, Pixels::Ycbcr),
        other => {
            return Err(ImageError::Processing(format!(
                "TIFF: can't show the colours {other:?}"
            )));
        }
    };
    let orientation = orientation(&mut decoder);
    let icc_profile = icc_profile(&mut decoder);
    // Without a profile, floating point numbers are linear light
    let linear = icc_profile.is_none();

    let row_bytes = width as usize * channels;
    let size = row_bytes
        .checked_mul(height as usize)
        .filter(|size| *size <= MAX_BYTES && *size > 0)
        .ok_or_else(|| ImageError::Processing("TIFF: the image is too large".into()))?;
    let mut output = vec![0u8; size];

    let (chunk_width, chunk_height) = decoder.chunk_dimensions();
    if chunk_width == 0 || chunk_height == 0 {
        return Err(ImageError::InvalidFormat);
    }
    let across = width.div_ceil(chunk_width);
    let per_plane = across * height.div_ceil(chunk_height);
    let chunks = match decoder.get_chunk_type() {
        ChunkType::Strip => decoder.strip_count(),
        ChunkType::Tile => decoder.tile_count(),
    }
    .map_err(error)?;
    // Each channel can also have strips of its own
    let planar = decoder
        .find_tag_unsigned::<u16>(Tag::PlanarConfiguration)
        .map_err(error)?
        == Some(2);
    let planes = if planar { channels as u32 } else { 1 };
    if chunks < per_plane * planes || (planar && pixels != Pixels::Plain) {
        return Err(ImageError::Unsupported);
    }

    for chunk in 0..per_plane * planes {
        let (data_width, data_height) = decoder.chunk_data_dimensions(chunk);
        let data = decoder.read_chunk(chunk).map_err(error)?;
        let samples = to_8_bits(data, bits, data_width as usize, linear)?;
        let per_pixel = samples.len() / (data_width as usize * data_height as usize).max(1);
        let needed = match pixels {
            _ if planar => 1,
            Pixels::Plain => channels,
            Pixels::Cmyk => 4,
            Pixels::Ycbcr => 3,
        };
        if per_pixel < needed {
            return Err(ImageError::InvalidFormat);
        }
        let plane = (chunk / per_plane) as usize;
        let position = chunk % per_plane;
        let left = (position % across * chunk_width) as usize * channels;
        let top = (position / across * chunk_height) as usize;
        let rows = samples.chunks_exact(data_width as usize * per_pixel);
        for (y, row) in rows.take(height as usize - top).enumerate() {
            let start = (top + y) * row_bytes + left;
            let target =
                output[start..][..data_width as usize * channels].chunks_exact_mut(channels);
            for (to, from) in target.zip(row.chunks_exact(per_pixel)) {
                match pixels {
                    _ if planar => to[plane] = from[0],
                    Pixels::Plain => to.copy_from_slice(&from[..channels]),
                    Pixels::Cmyk => to.copy_from_slice(&cmyk_to_rgb(from)),
                    Pixels::Ycbcr => to.copy_from_slice(&ycbcr_to_rgb(from)),
                }
            }
        }
    }

    let mut image: DynamicImage = match channels {
        1 => GrayImage::from_raw(width, height, output).map(Into::into),
        3 => RgbImage::from_raw(width, height, output).map(Into::into),
        _ => RgbaImage::from_raw(width, height, output).map(Into::into),
    }
    .ok_or(ImageError::InvalidFormat)?;
    image.apply_orientation(orientation);
    Ok(TiffImage { image, icc_profile })
}

/// Linear light to sRGB
static SRGB: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|value| {
            let light = f32::from(value) / f32::from(u16::MAX);
            let encoded = if light <= 0.003_130_8 {
                light * 12.92
            } else {
                1.055 * light.powf(1.0 / 2.4) - 0.055
            };
            (encoded * 255.0).round() as u8
        })
        .collect()
});

fn from_float(value: f32, linear: bool) -> u8 {
    if linear {
        SRGB[(value.clamp(0.0, 1.0) * 65535.0).round() as usize]
    } else {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

fn to_8_bits(
    data: DecodingResult,
    bits: u8,
    width: usize,
    linear: bool,
) -> Result<Vec<u8>, ImageError> {
    Ok(match data {
        DecodingResult::U8(values) if bits == 8 => values,
        DecodingResult::U8(values) if matches!(bits, 1 | 2 | 4) => {
            unpack(&values, usize::from(bits), width)
        }
        DecodingResult::U16(values) if bits == 16 => values
            .iter()
            .map(|value| ((u32::from(*value) * 255 + 32_895) >> 16) as u8)
            .collect(),
        DecodingResult::U32(values) if bits == 32 => {
            values.iter().map(|value| (value >> 24) as u8).collect()
        }
        DecodingResult::F16(values) => values
            .iter()
            .map(|value| from_float(value.to_f32(), linear))
            .collect(),
        DecodingResult::F32(values) => values
            .iter()
            .map(|value| from_float(*value, linear))
            .collect(),
        DecodingResult::F64(values) => values
            .iter()
            .map(|value| from_float(*value as f32, linear))
            .collect(),
        _ => return Err(ImageError::Unsupported),
    })
}

/// Several gray pixels in each byte, where each row starts with a new byte
fn unpack(packed: &[u8], bits: usize, width: usize) -> Vec<u8> {
    let highest = (1u16 << bits) - 1;
    packed
        .chunks_exact((width * bits).div_ceil(8).max(1))
        .flat_map(|row| {
            (0..width).map(move |x| {
                let shift = 8 - bits - x * bits % 8;
                let value = (u16::from(row[x * bits / 8]) >> shift) & highest;
                (value * 255 / highest) as u8
            })
        })
        .collect()
}

fn cmyk_to_rgb(cmyk: &[u8]) -> [u8; 3] {
    let light = 255 - u16::from(cmyk[3]);
    [0, 1, 2].map(|i| ((255 - u16::from(cmyk[i])) * light / 255) as u8)
}

fn ycbcr_to_rgb(ycbcr: &[u8]) -> [u8; 3] {
    let [y, cb, cr] = [0, 1, 2].map(|i| f32::from(ycbcr[i]));
    let (cb, cr) = (cb - 128.0, cr - 128.0);
    [
        y + 1.402 * cr,
        y - 0.344_14 * cb - 0.714_14 * cr,
        y + 1.772 * cb,
    ]
    .map(|value| value.round().clamp(0.0, 255.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tiff::encoder::{TiffEncoder, colortype};

    fn encode<C: colortype::ColorType>(pixels: &[C::Inner], tags: &[(Tag, u16)]) -> Vec<u8>
    where
        [C::Inner]: tiff::encoder::TiffValue,
    {
        let mut file = Cursor::new(Vec::new());
        let mut encoder = TiffEncoder::new(&mut file).unwrap();
        let mut image = encoder.new_image::<C>(3, 2).unwrap();
        image.rows_per_strip(1).unwrap();
        for (tag, value) in tags {
            image.encoder().write_tag(*tag, *value).unwrap();
        }
        image.write_data(pixels).unwrap();
        file.into_inner()
    }

    #[test]
    fn shows_16_bits_in_8_and_upright() {
        let mut pixels = [0u16; 18];
        pixels[..3].copy_from_slice(&[65_535, 32_768, 257]);
        let file = encode::<colortype::RGB16>(&pixels, &[(Tag::Orientation, 6)]);

        let header = read_header(Cursor::new(&file)).unwrap();
        assert_eq!(header.dimensions, (2, 3));
        assert!(header.transformed);

        let image = decode(Cursor::new(&file)).unwrap().image;
        let DynamicImage::ImageRgb8(image) = image else {
            panic!("{:?}", image.color());
        };
        assert_eq!(image.dimensions(), (2, 3));
        assert_eq!(image.get_pixel(1, 0).0, [255, 128, 1]);
        assert_eq!(image.get_pixel(0, 0).0, [0, 0, 0]);
    }

    #[test]
    fn shows_floating_point_numbers_as_linear_light() {
        let mut pixels = [0f32; 18];
        pixels[..6].copy_from_slice(&[0.214, 1.0, 7.5, -1.0, f32::NAN, 0.001]);
        let file = encode::<colortype::RGB32Float>(&pixels, &[]);
        let image = decode(Cursor::new(&file)).unwrap().image.to_rgb8();
        assert_eq!(image.get_pixel(0, 0).0, [127, 255, 255]);
        assert_eq!(image.get_pixel(1, 0).0, [0, 0, 3]);
    }

    #[test]
    fn unpacks_gray_pixels() {
        assert_eq!(
            unpack(&[0b1010_0000, 0xff], 1, 3),
            [255, 0, 255, 255, 255, 255]
        );
        assert_eq!(
            unpack(&[0b0001_1011, 0b1100_0000], 2, 5),
            [0, 85, 170, 255, 255]
        );
    }

    #[test]
    fn damaged_files_are_errors() {
        let file = encode::<colortype::RGB16>(&[9; 18], &[]);
        for length in 0..file.len() {
            let _ = decode(Cursor::new(&file[..length]));
            let _ = read_header(Cursor::new(&file[..length]));
            let _ = read_tags(Cursor::new(&file[..length]));
        }
        for position in 0..file.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut file = file.clone();
                file[position] = value;
                let _ = decode(Cursor::new(&file));
                let _ = read_header(Cursor::new(&file));
                let _ = read_tags(Cursor::new(&file));
            }
        }
    }

    /// The camera's name at the end of a file with a gap in it, and the date
    /// in a directory of its own
    #[test]
    fn copies_tags_from_all_over_a_file() {
        const FAR: u32 = 3_000_000;
        for big_endian in [false, true] {
            let short = |v: u16| {
                if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };
            let long = |v: u32| {
                if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };
            let directory = |entries: &[(u16, u16, u32, u32)]| {
                let mut data = short(entries.len() as u16).to_vec();
                for (tag, kind, count, value) in entries {
                    data.extend(short(*tag));
                    data.extend(short(*kind));
                    data.extend(long(*count));
                    data.extend(long(*value));
                }
                data.extend([0; 4]);
                data
            };
            let mut file = if big_endian { b"MM\0\x2a" } else { b"II\x2a\0" }.to_vec();
            file.extend(long(8));
            file.extend(directory(&[
                (272, 2, 10, FAR),
                (273, 4, 1, 1000),
                (34665, 4, 1, FAR + 100),
            ]));
            file.resize(FAR as usize, 1);
            file.extend(b"My Camera\0");
            file.resize(FAR as usize + 100, 1);
            file.extend(directory(&[(36867, 2, 20, 200)]));
            file[200..220].copy_from_slice(b"2020:07:17 21:30:00\0");

            let tags = read_tags(Cursor::new(&file)).unwrap();
            assert!(tags.len() < 200, "{}", tags.len());
            let has = |text: &[u8]| tags.windows(text.len()).any(|part| part == text);
            assert!(has(b"My Camera\0") && has(b"2020:07:17 21:30:00\0"));
        }
    }
}
