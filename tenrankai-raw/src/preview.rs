//! Finds the JPEG that a camera or a RAW converter put inside a RAW file.

use image::metadata::Orientation;
use std::collections::{BTreeSet, HashMap};
use std::io;

const BLOCK: u64 = 64 * 1024;
const MAX_DIRECTORIES: usize = 64;
const MAX_ENTRIES: u64 = 4096;
const MAX_PREVIEW_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct RawPreview {
    pub offset: u64,
    pub length: u64,
    pub width: u32,
    pub height: u32,
    /// For a preview that doesn't say itself which way is up
    pub orientation: Orientation,
    pub adobe_rgb: bool,
    pub camera: RawCamera,
}

/// What a CRW file says about the photo. The other formats have EXIF data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawCamera {
    pub make: Option<String>,
    pub model: Option<String>,
    /// Seconds since 1970, in the time zone of the camera
    pub captured: Option<u32>,
}

impl RawPreview {
    /// How to turn the preview as it is in the file
    pub fn full_orientation(&self, jpeg: &[u8]) -> Orientation {
        own_orientation(jpeg).unwrap_or(self.orientation)
    }

    pub fn dimensions(&self, jpeg: &[u8]) -> ((u32, u32), bool) {
        let orientation = self.full_orientation(jpeg);
        let dimensions = if tenrankai_image::formats::swaps_axes(orientation) {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        (dimensions, orientation != Orientation::NoTransforms)
    }

    /// How to turn the preview after a decoder that follows its own EXIF data
    pub fn missing_orientation(&self, jpeg: &[u8]) -> Orientation {
        match own_orientation(jpeg) {
            Some(_) => Orientation::NoTransforms,
            None => self.orientation,
        }
    }
}

fn own_orientation(jpeg: &[u8]) -> Option<Orientation> {
    let mut position = 2;
    loop {
        let marker = jpeg.get(position..position + 4)?;
        if marker[0] != 0xff || !(0xe0..=0xef).contains(&marker[1]) && marker[1] != 0xfe {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([marker[2], marker[3]]));
        let segment = jpeg.get(position + 4..position + 2 + length)?;
        if marker[1] == 0xe1
            && let Some(exif) = segment.strip_prefix(b"Exif\0\0")
        {
            return Orientation::from_exif_chunk(exif);
        }
        position += 2 + length;
    }
}

/// Reads parts of a file, and keeps the last blocks so that the many small
/// reads of a directory don't each go to the storage.
struct Source<F> {
    read: F,
    size: u64,
    blocks: HashMap<u64, Vec<u8>>,
}

impl<F: FnMut(u64, u64) -> io::Result<Vec<u8>>> Source<F> {
    fn get(&mut self, offset: u64, length: u64) -> io::Result<Option<Vec<u8>>> {
        let Some(end) = offset.checked_add(length).filter(|end| *end <= self.size) else {
            return Ok(None);
        };
        let mut data = Vec::with_capacity(length as usize);
        let mut position = offset;
        while position < end {
            let index = position / BLOCK;
            let start = index * BLOCK;
            if !self.blocks.contains_key(&index) {
                let block = (self.read)(start, BLOCK.min(self.size - start))?;
                self.blocks.insert(index, block);
            }
            let from = (position - start) as usize;
            let to = (end - start).min(BLOCK) as usize;
            let Some(part) = self.blocks[&index].get(from..to) else {
                return Ok(None);
            };
            data.extend_from_slice(part);
            position = start + to as u64;
        }
        Ok(Some(data))
    }

    /// The size of a JPEG that decoders can read, so not a lossless one
    fn jpeg_size(&mut self, offset: u64, length: u64) -> io::Result<Option<(u32, u32)>> {
        if length < 4 || self.get(offset, 2)?.as_deref() != Some(&[0xff, 0xd8]) {
            return Ok(None);
        }
        let end = offset.saturating_add(length);
        let mut position = offset + 2;
        while position + 9 <= end {
            let Some(marker) = self.get(position, 9)? else {
                return Ok(None);
            };
            if marker[0] != 0xff {
                return Ok(None);
            }
            match marker[1] {
                0xff => position += 1,
                0xc0..=0xc2 => {
                    let height = u32::from(u16::from_be_bytes([marker[5], marker[6]]));
                    let width = u32::from(u16::from_be_bytes([marker[7], marker[8]]));
                    return Ok((width > 0 && height > 0).then_some((width, height)));
                }
                0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf | 0xd9 | 0xda => return Ok(None),
                _ => position += 2 + u64::from(u16::from_be_bytes([marker[2], marker[3]])),
            }
        }
        Ok(None)
    }
}

/// Finds the largest JPEG preview in a RAW file. `read` returns the bytes at
/// an offset with a length, both within `size`.
pub fn find_preview(
    size: u64,
    read: impl FnMut(u64, u64) -> io::Result<Vec<u8>>,
) -> io::Result<Option<RawPreview>> {
    let mut source = Source {
        read,
        size,
        blocks: HashMap::new(),
    };
    let Some(header) = source.get(0, 14)? else {
        return Ok(None);
    };
    match &header[..] {
        [
            b'I',
            b'I',
            _,
            _,
            _,
            _,
            b'H',
            b'E',
            b'A',
            b'P',
            b'C',
            b'C',
            b'D',
            b'R',
        ] => find_in_ciff(&mut source, &header),
        [b'I', b'I', 42, 0, ..] => find_in_tiff(&mut source, &header, false),
        [b'M', b'M', 0, 42, ..] => find_in_tiff(&mut source, &header, true),
        _ => Ok(None),
    }
}

/// Where the EXIF data of a TIFF file starts. iPhones put it at the end.
pub fn exif_offset(header: &[u8]) -> Option<u64> {
    let tiff = match header.first_chunk::<4>()? {
        [b'I', b'I', 42, 0] => Tiff { big_endian: false },
        [b'M', b'M', 0, 42] => Tiff { big_endian: true },
        _ => return None,
    };
    Some(tiff.long(*header.get(4..8)?.first_chunk()?).into())
}

pub fn find_preview_in(data: &[u8]) -> Option<RawPreview> {
    find_preview(data.len() as u64, |offset, length| {
        Ok(data[offset as usize..(offset + length) as usize].to_vec())
    })
    .ok()
    .flatten()
}

struct TiffDirectory {
    /// Type, count and the four bytes with the value or its offset
    entries: HashMap<u16, (u16, u32, [u8; 4])>,
    next: u64,
}

struct Tiff {
    big_endian: bool,
}

impl Tiff {
    fn short(&self, bytes: [u8; 2]) -> u16 {
        if self.big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        }
    }

    fn long(&self, bytes: [u8; 4]) -> u32 {
        if self.big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        }
    }

    fn directory<F: FnMut(u64, u64) -> io::Result<Vec<u8>>>(
        &self,
        source: &mut Source<F>,
        offset: u64,
    ) -> io::Result<Option<TiffDirectory>> {
        let Some(count) = source.get(offset, 2)? else {
            return Ok(None);
        };
        let count = u64::from(self.short([count[0], count[1]]));
        if count > MAX_ENTRIES {
            return Ok(None);
        }
        let Some(data) = source.get(offset + 2, count * 12)? else {
            return Ok(None);
        };
        let entries = data
            .as_chunks::<12>()
            .0
            .iter()
            .map(|entry| {
                let [a, b, c, d, e, f, g, h, value @ ..] = *entry;
                (
                    self.short([a, b]),
                    (self.short([c, d]), self.long([e, f, g, h]), value),
                )
            })
            .collect();
        let next = source
            .get(offset + 2 + count * 12, 4)?
            .map_or(0, |next| self.long([next[0], next[1], next[2], next[3]]));
        Ok(Some(TiffDirectory {
            entries,
            next: next.into(),
        }))
    }

    fn number(&self, directory: &TiffDirectory, tag: u16) -> Option<u32> {
        let (kind, count, value) = directory.entries.get(&tag)?;
        if *count != 1 {
            return None;
        }
        match kind {
            3 => Some(self.short([value[0], value[1]]).into()),
            4 | 13 => Some(self.long(*value)),
            _ => None,
        }
    }

    fn sub_directories<F: FnMut(u64, u64) -> io::Result<Vec<u8>>>(
        &self,
        source: &mut Source<F>,
        directory: &TiffDirectory,
    ) -> io::Result<Vec<u64>> {
        let Some((4 | 13, count, value)) = directory.entries.get(&0x014a) else {
            return Ok(Vec::new());
        };
        let count = u64::from(*count).min(MAX_DIRECTORIES as u64);
        if count <= 1 {
            return Ok(vec![self.long(*value).into()]);
        }
        let list = source.get(self.long(*value).into(), count * 4)?;
        Ok(list
            .unwrap_or_default()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|offset| self.long(*offset).into())
            .collect())
    }

    /// Cameras set to Adobe RGB say so with "R03" instead of a colour profile.
    fn is_adobe_rgb<F: FnMut(u64, u64) -> io::Result<Vec<u8>>>(
        &self,
        source: &mut Source<F>,
        first: &TiffDirectory,
    ) -> io::Result<bool> {
        let mut directory = None;
        for tag in [0x8769, 0xa005] {
            let from = directory.as_ref().unwrap_or(first);
            let Some(offset) = self.number(from, tag) else {
                return Ok(false);
            };
            directory = self.directory(source, offset.into())?;
            if directory.is_none() {
                return Ok(false);
            }
        }
        Ok(directory
            .and_then(|directory| directory.entries.get(&1).map(|(_, _, value)| *value))
            .is_some_and(|value| value.starts_with(b"R03")))
    }
}

fn find_in_tiff<F: FnMut(u64, u64) -> io::Result<Vec<u8>>>(
    source: &mut Source<F>,
    header: &[u8],
    big_endian: bool,
) -> io::Result<Option<RawPreview>> {
    let tiff = Tiff { big_endian };
    let start = u64::from(tiff.long([header[4], header[5], header[6], header[7]]));
    let mut found: Option<RawPreview> = None;
    let mut orientation = Orientation::NoTransforms;
    let mut adobe_rgb = false;
    let mut waiting = vec![start];
    let mut seen = BTreeSet::new();

    while let Some(offset) = waiting.pop() {
        if offset == 0 || seen.len() >= MAX_DIRECTORIES || !seen.insert(offset) {
            continue;
        }
        let Some(directory) = tiff.directory(source, offset)? else {
            continue;
        };
        if offset == start {
            orientation = tiff
                .number(&directory, 0x0112)
                .and_then(|value| Orientation::from_exif(value.try_into().ok()?))
                .unwrap_or(Orientation::NoTransforms);
            adobe_rgb = tiff.is_adobe_rgb(source, &directory)?;
        }
        waiting.push(directory.next);
        waiting.extend(tiff.sub_directories(source, &directory)?);

        // Not masks, depth maps, or the sensor's own data saved as a JPEG
        let is_picture = tiff.number(&directory, 0x00fe).is_none_or(|kind| kind <= 1)
            && !matches!(tiff.number(&directory, 0x0106), Some(32803 | 34892));
        if !is_picture {
            continue;
        }
        for (offset, length) in [(0x0201, 0x0202), (0x0111, 0x0117)] {
            let (Some(offset), Some(length)) = (
                tiff.number(&directory, offset),
                tiff.number(&directory, length),
            ) else {
                continue;
            };
            let (offset, length) = (u64::from(offset), u64::from(length));
            if length > MAX_PREVIEW_BYTES || offset + length > source.size {
                continue;
            }
            if let Some((width, height)) = source.jpeg_size(offset, length)?
                && found.as_ref().is_none_or(|found| {
                    u64::from(width) * u64::from(height)
                        > u64::from(found.width) * u64::from(found.height)
                })
            {
                found = Some(RawPreview {
                    offset,
                    length,
                    width,
                    height,
                    orientation: Orientation::NoTransforms,
                    adobe_rgb: false,
                    camera: RawCamera::default(),
                });
            }
        }
    }
    Ok(found.map(|preview| RawPreview {
        orientation,
        adobe_rgb,
        ..preview
    }))
}

fn find_in_ciff<F: FnMut(u64, u64) -> io::Result<Vec<u8>>>(
    source: &mut Source<F>,
    header: &[u8],
) -> io::Result<Option<RawPreview>> {
    let long = |bytes: &[u8]| {
        bytes
            .first_chunk::<4>()
            .map_or(0, |bytes| u32::from_le_bytes(*bytes))
    };
    let mut found: Option<RawPreview> = None;
    let mut orientation = Orientation::NoTransforms;
    let mut camera = RawCamera::default();
    let mut waiting = vec![(u64::from(long(&header[2..])), source.size)];
    let mut seen = 0;

    while let Some((start, end)) = waiting.pop() {
        seen += 1;
        if seen > MAX_DIRECTORIES || end > source.size || end < start.saturating_add(6) {
            continue;
        }
        let Some(table) = source.get(end - 4, 4)? else {
            continue;
        };
        let table = start + u64::from(long(&table));
        let Some(count) = source.get(table, 2)? else {
            continue;
        };
        let count = u64::from(u16::from_le_bytes([count[0], count[1]]));
        if count > MAX_ENTRIES {
            continue;
        }
        let Some(entries) = source.get(table + 2, count * 10)? else {
            continue;
        };
        for entry in entries.as_chunks::<10>().0 {
            let tag = u16::from_le_bytes([entry[0], entry[1]]);
            // The value is in the entry itself
            if tag & 0xc000 != 0 {
                continue;
            }
            let length = u64::from(long(&entry[2..]));
            let offset = start + u64::from(long(&entry[6..]));
            if offset + length > end {
                continue;
            }
            match tag {
                0x2007 => {
                    if let Some((width, height)) = source.jpeg_size(offset, length)? {
                        found = Some(RawPreview {
                            offset,
                            length,
                            width,
                            height,
                            orientation,
                            adobe_rgb: false,
                            camera: RawCamera::default(),
                        });
                    }
                }
                0x080a if length <= 256 => {
                    let names = source.get(offset, length)?.unwrap_or_default();
                    let mut names = names
                        .split(|byte| *byte == 0)
                        .map(|name| String::from_utf8_lossy(name).trim().to_string())
                        .filter(|name| !name.is_empty());
                    camera.make = names.next();
                    camera.model = names.next();
                }
                0x180e => {
                    camera.captured = source
                        .get(offset, 4)?
                        .map(|time| long(&time))
                        .filter(|time| *time > 0);
                }
                0x1810 => {
                    orientation = match source.get(offset + 12, 4)?.map(|turn| long(&turn)) {
                        Some(90) => Orientation::Rotate90,
                        Some(180) => Orientation::Rotate180,
                        Some(270) => Orientation::Rotate270,
                        _ => Orientation::NoTransforms,
                    };
                }
                _ if matches!(tag & 0x3800, 0x2800 | 0x3000) => {
                    waiting.push((offset, offset + length));
                }
                _ => {}
            }
        }
    }
    Ok(found.map(|preview| RawPreview {
        orientation,
        camera,
        ..preview
    }))
}

/// The colour profile to give a preview that a camera made in Adobe RGB
pub fn adobe_rgb_profile() -> Option<Vec<u8>> {
    moxcms::ColorProfile::new_adobe_rgb().encode().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut data = io::Cursor::new(Vec::new());
        RgbImage::from_pixel(width, height, Rgb([200, 80, 40]))
            .write_to(&mut data, image::ImageFormat::Jpeg)
            .unwrap();
        data.into_inner()
    }

    fn directory(entries: &[(u16, u16, u32)], next: u32) -> Vec<u8> {
        let mut data = (entries.len() as u16).to_le_bytes().to_vec();
        for (tag, kind, value) in entries {
            data.extend(tag.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(1u32.to_le_bytes());
            data.extend(value.to_le_bytes());
        }
        data.extend(next.to_le_bytes());
        data
    }

    fn put(file: &mut Vec<u8>, offset: usize, data: &[u8]) {
        if file.len() < offset + data.len() {
            file.resize(offset + data.len(), 0);
        }
        file[offset..offset + data.len()].copy_from_slice(data);
    }

    fn tiff(kind: u32) -> (Vec<u8>, Vec<u8>) {
        let (small, large) = (jpeg(16, 8), jpeg(64, 32));
        let mut file = b"II*\0\x08\0\0\0".to_vec();
        let large_at = 300_000;
        put(
            &mut file,
            8,
            &directory(
                &[
                    (0x0112, 3, 6),
                    (0x014a, 4, 400),
                    (0x0201, 4, 1000),
                    (0x0202, 4, small.len() as u32),
                    (0x8769, 4, 600),
                ],
                0,
            ),
        );
        put(
            &mut file,
            400,
            &directory(
                &[
                    (0x00fe, 4, kind),
                    (0x0111, 4, large_at),
                    (0x0117, 4, large.len() as u32),
                ],
                0,
            ),
        );
        put(&mut file, 600, &directory(&[(0xa005, 4, 700)], 0));
        put(
            &mut file,
            700,
            &directory(&[(1, 2, u32::from_le_bytes(*b"R03\0"))], 0),
        );
        put(&mut file, 1000, &small);
        put(&mut file, large_at as usize, &large);
        file.resize(2_000_000, 0);
        (file, large)
    }

    #[test]
    fn finds_the_largest_preview_without_reading_the_whole_file() {
        let (file, large) = tiff(1);
        let mut bytes_read = 0;
        let preview = find_preview(file.len() as u64, |offset, length| {
            bytes_read += length;
            Ok(file[offset as usize..(offset + length) as usize].to_vec())
        })
        .unwrap()
        .unwrap();
        assert_eq!((preview.width, preview.height), (64, 32));
        assert_eq!(
            (preview.offset, preview.length),
            (300_000, large.len() as u64)
        );
        assert!(preview.adobe_rgb);
        assert_eq!(preview.orientation, Orientation::Rotate90);
        assert_eq!(preview.dimensions(&large), ((32, 64), true));
        assert!(bytes_read <= 3 * BLOCK, "{bytes_read}");
    }

    #[test]
    fn leaves_out_masks_and_depth_maps() {
        for kind in [4, 8, 65_540] {
            let preview = find_preview_in(&tiff(kind).0).unwrap();
            assert_eq!((preview.width, preview.height), (16, 8));
        }
    }

    #[test]
    fn finds_the_preview_in_a_crw() {
        let picture = jpeg(48, 32);
        let mut heap = Vec::new();
        heap.extend(b"Canon\0Canon EOS 10D\0");
        let names = heap.len() as u32;
        heap.extend(1_100_000_000u32.to_le_bytes());
        let info = heap.len() as u32;
        for value in [48, 32, 0, 270u32] {
            heap.extend(value.to_le_bytes());
        }
        let nested = heap.len() as u32;
        let entry = |tag: u16, length: u32, offset: u32| {
            [
                &tag.to_le_bytes()[..],
                &length.to_le_bytes(),
                &offset.to_le_bytes(),
            ]
            .concat()
        };
        let mut inner = 3u16.to_le_bytes().to_vec();
        inner.extend(entry(0x080a, names, 0));
        inner.extend(entry(0x180e, 4, names));
        inner.extend(entry(0x1810, 16, info));
        let table = heap.len() as u32;
        heap.extend(inner);
        heap.extend(table.to_le_bytes());
        let nested_end = heap.len() as u32;
        assert_eq!(nested, table);

        let picture_at = heap.len() as u32;
        heap.extend(&picture);
        let table = heap.len() as u32;
        heap.extend(2u16.to_le_bytes());
        heap.extend(entry(0x2007, picture.len() as u32, picture_at));
        heap.extend(entry(0x300a, nested_end, 0));
        heap.extend(table.to_le_bytes());
        let mut file = b"II\x1a\0\0\0HEAPCCDR".to_vec();
        file.resize(26, 0);
        file.extend(heap);

        let preview = find_preview_in(&file).unwrap();
        assert_eq!((preview.width, preview.height), (48, 32));
        assert_eq!(preview.orientation, Orientation::Rotate270);
        assert_eq!(preview.camera.make.as_deref(), Some("Canon"));
        assert_eq!(preview.camera.model.as_deref(), Some("Canon EOS 10D"));
        assert_eq!(preview.camera.captured, Some(1_100_000_000));
    }

    #[test]
    fn survives_damaged_files() {
        let (file, _) = tiff(1);
        for length in (0..1200).step_by(7) {
            find_preview_in(&file[..length]);
        }
        for position in 0..800 {
            let mut damaged = file[..20_000].to_vec();
            damaged[position] ^= 0xff;
            find_preview_in(&damaged);
        }
        assert!(find_preview_in(b"not a RAW file at all").is_none());
    }

    #[test]
    fn has_a_profile_for_adobe_rgb() {
        assert!(adobe_rgb_profile().unwrap().len() > 128);
    }
}
