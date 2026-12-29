use tracing::debug;

const HEADER_LEN: usize = 128;
const COLORANT_TOLERANCE: f64 = 0.005;

type Colorants = [[f64; 3]; 3];

const KNOWN_SPACES: [(&str, Colorants); 5] = [
    (
        "sRGB",
        [
            [0.4361, 0.2225, 0.0139],
            [0.3851, 0.7169, 0.0971],
            [0.1431, 0.0606, 0.7141],
        ],
    ),
    (
        "Display P3",
        [
            [0.5151, 0.2412, -0.0011],
            [0.2920, 0.6922, 0.0419],
            [0.1571, 0.0666, 0.7841],
        ],
    ),
    (
        "Adobe RGB (1998)",
        [
            [0.6097, 0.3111, 0.0195],
            [0.2053, 0.6257, 0.0609],
            [0.1492, 0.0632, 0.7446],
        ],
    ),
    (
        "Rec. 2020",
        [
            [0.6735, 0.2790, -0.0019],
            [0.1657, 0.6753, 0.0300],
            [0.1251, 0.0456, 0.7970],
        ],
    ),
    (
        "ProPhoto RGB",
        [
            [0.7977, 0.2880, 0.0000],
            [0.1352, 0.7119, 0.0000],
            [0.0313, 0.0001, 0.8249],
        ],
    ),
];

/// The same colours in sRGB. None if the profile can't be read.
pub fn to_srgb(image: &image::RgbImage, icc: &[u8]) -> Option<image::RgbImage> {
    use moxcms::{ColorProfile, Layout, TransformOptions};
    let transform = ColorProfile::new_from_slice(icc)
        .ok()?
        .create_transform_8bit(
            Layout::Rgb,
            &ColorProfile::new_srgb(),
            Layout::Rgb,
            TransformOptions::default(),
        )
        .ok()?;
    let mut converted = image::RgbImage::new(image.width(), image.height());
    let row = image.width() as usize * 3;
    for (from, to) in image
        .as_raw()
        .chunks_exact(row)
        .zip(converted.chunks_exact_mut(row))
    {
        transform.transform(from, to).ok()?;
    }
    Some(converted)
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn tag<'a>(icc: &'a [u8], signature: &[u8; 4]) -> Option<&'a [u8]> {
    let count = be_u32(icc, HEADER_LEN)? as usize;
    (0..count).find_map(|i| {
        let entry = HEADER_LEN + 4 + i * 12;
        if icc.get(entry..entry + 4)? != signature {
            return None;
        }
        let offset = be_u32(icc, entry + 4)? as usize;
        let size = be_u32(icc, entry + 8)? as usize;
        icc.get(offset..offset.checked_add(size)?)
    })
}

fn description(tag: &[u8]) -> Option<String> {
    let text = match tag.get(0..4)? {
        b"desc" => {
            let len = be_u32(tag, 8)? as usize;
            String::from_utf8_lossy(tag.get(12..len.checked_add(12)?)?).into_owned()
        }
        b"mluc" => {
            let len = be_u32(tag, 20)? as usize;
            let offset = be_u32(tag, 24)? as usize;
            let units: Vec<u16> = tag
                .get(offset..offset.checked_add(len)?)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => return None,
    };
    let text = text.trim_matches('\0').trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn xyz(tag: &[u8]) -> Option<[f64; 3]> {
    if tag.get(0..4)? != b"XYZ " {
        return None;
    }
    let fixed = |at| be_u32(tag, at).map(|v| v as i32 as f64 / 65536.0);
    Some([fixed(8)?, fixed(12)?, fixed(16)?])
}

fn colorants(icc: &[u8]) -> Option<Colorants> {
    Some([
        xyz(tag(icc, b"rXYZ")?)?,
        xyz(tag(icc, b"gXYZ")?)?,
        xyz(tag(icc, b"bXYZ")?)?,
    ])
}

/// Name the RGB color space an ICC profile describes, by its colorant tags.
pub fn identify_color_space(icc: &[u8]) -> Option<&'static str> {
    let found = colorants(icc)?;
    KNOWN_SPACES.iter().find_map(|(name, known)| {
        let matches = found
            .iter()
            .flatten()
            .zip(known.iter().flatten())
            .all(|(a, b)| (a - b).abs() < COLORANT_TOLERANCE);
        matches.then_some(*name)
    })
}

pub fn is_display_p3(icc: &[u8]) -> bool {
    identify_color_space(icc) == Some("Display P3")
}

/// Extract display name from ICC profile data
pub fn extract_icc_profile_name(icc: &[u8]) -> Option<String> {
    if let Some(name) = tag(icc, b"desc").and_then(description) {
        debug!("Extracted ICC profile name: {}", name);
        return Some(name);
    }
    identify_color_space(icc).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(desc: Option<&[u8]>, colorants: Option<Colorants>) -> Vec<u8> {
        let mut tags: Vec<([u8; 4], Vec<u8>)> = Vec::new();
        if let Some(desc) = desc {
            tags.push((*b"desc", desc.to_vec()));
        }
        if let Some(colorants) = colorants {
            for (sig, xyz) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().zip(colorants) {
                let mut data = b"XYZ \0\0\0\0".to_vec();
                for v in xyz {
                    data.extend_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
                }
                tags.push((*sig, data));
            }
        }
        let mut icc = vec![0u8; HEADER_LEN];
        icc.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        let mut offset = HEADER_LEN + 4 + tags.len() * 12;
        let mut body = Vec::new();
        for (sig, data) in &tags {
            icc.extend_from_slice(sig);
            icc.extend_from_slice(&(offset as u32).to_be_bytes());
            icc.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len();
            body.extend_from_slice(data);
        }
        icc.extend_from_slice(&body);
        icc
    }

    fn mluc(text: &str) -> Vec<u8> {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut data = b"mluc\0\0\0\0".to_vec();
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&12u32.to_be_bytes());
        data.extend_from_slice(b"enUS");
        data.extend_from_slice(&(utf16.len() as u32).to_be_bytes());
        data.extend_from_slice(&28u32.to_be_bytes());
        data.extend_from_slice(&utf16);
        data
    }

    fn text_desc(text: &str) -> Vec<u8> {
        let mut data = b"desc\0\0\0\0".to_vec();
        data.extend_from_slice(&(text.len() as u32 + 1).to_be_bytes());
        data.extend_from_slice(text.as_bytes());
        data.push(0);
        data
    }

    #[test]
    fn reads_v2_and_v4_descriptions() {
        let v2 = profile(Some(&text_desc("sRGB IEC61966-2.1")), None);
        assert_eq!(
            extract_icc_profile_name(&v2).as_deref(),
            Some("sRGB IEC61966-2.1")
        );
        let v4 = profile(Some(&mluc("Display P3")), None);
        assert_eq!(extract_icc_profile_name(&v4).as_deref(), Some("Display P3"));
    }

    #[test]
    fn identifies_spaces_by_colorants_not_size() {
        for (name, colorants) in KNOWN_SPACES {
            let icc = profile(None, Some(colorants));
            assert_eq!(identify_color_space(&icc), Some(name));
            assert_eq!(extract_icc_profile_name(&icc).as_deref(), Some(name));
            assert_eq!(is_display_p3(&icc), name == "Display P3");
        }
        let mut padded = profile(None, Some(KNOWN_SPACES[0].1));
        padded.resize(548, 0);
        assert!(!is_display_p3(&padded));
    }

    #[test]
    fn unknown_and_malformed_profiles() {
        let custom = profile(
            None,
            Some([[0.5, 0.25, 0.0], [0.3, 0.7, 0.05], [0.15, 0.05, 0.75]]),
        );
        assert_eq!(identify_color_space(&custom), None);
        assert_eq!(extract_icc_profile_name(&[0u8; 548]), None);
        let mut truncated = profile(Some(&mluc("Display P3")), Some(KNOWN_SPACES[1].1));
        truncated.truncate(150);
        assert_eq!(extract_icc_profile_name(&truncated), None);
        assert_eq!(extract_icc_profile_name(&[]), None);
    }
}
