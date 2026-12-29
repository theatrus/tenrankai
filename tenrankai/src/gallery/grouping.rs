use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::SystemTime;

use super::types::{ImageGroup, ImageVersion, RawFileInfo};

/// Known RAW file extensions (lowercase)
pub const RAW_EXTENSIONS: &[&str] = &[
    "dng", "arw", "crw", "cr2", "cr3", "nef", "orf", "rw2", "pef", "raf", "srw", "raw",
];

/// RAW formats whose preview can stand in for a missing image
const PREVIEW_EXTENSIONS: &[&str] = &["arw", "cr2", "crw", "dng"];

/// Displayable image extensions (lowercase)
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "avif", "heic", "heif", "tif", "tiff",
];

/// Regex for version suffix pattern: _v followed by digits, case insensitive
static VERSION_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)_v(\d+)$").expect("Invalid version regex"));

/// Check if an extension is a RAW format
pub fn is_raw_extension(ext: &str) -> bool {
    RAW_EXTENSIONS.contains(&ext.to_lowercase().as_str())
}

/// Check if an extension is a displayable image format
pub fn is_image_extension(ext: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&ext.to_lowercase().as_str())
}

pub(crate) fn is_tiff_extension(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff")
}

/// macOS keeps its own data on `photo.jpg` in `._photo.jpg`
pub(crate) fn is_hidden_file(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.starts_with('.'))
}

/// Check if a folder name should be hidden (starts with __)
pub fn is_hidden_folder(name: &str) -> bool {
    name.starts_with("__")
}

/// Check if a path contains any hidden folder component (starts with __)
pub fn path_contains_hidden_folder(path: &str) -> bool {
    path.split('/').any(|component| component.starts_with("__"))
}

pub fn listed_folder(path: &str) -> String {
    path.split('/')
        .take_while(|component| !is_hidden_folder(component))
        .collect::<Vec<_>>()
        .join("/")
}

/// Extract the file extension from a filename (lowercase)
pub fn get_extension(filename: &str) -> Option<&str> {
    filename
        .rsplit('.')
        .next()
        .filter(|ext| ext.len() < filename.len())
}

/// Extract the base name without extension
pub fn get_stem(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(pos) if pos > 0 => &filename[..pos],
        _ => filename,
    }
}

/// Extract base name without version suffix
/// e.g., "IMG_0001_v2" -> "IMG_0001"
/// e.g., "IMG_0001" -> "IMG_0001"
pub fn extract_base_name(filename: &str) -> String {
    let stem = get_stem(filename);
    VERSION_REGEX.replace(stem, "").to_string()
}

/// Extract version number from filename
/// e.g., "IMG_0001_v2.jpg" -> Some(2)
/// e.g., "IMG_0001.jpg" -> None
pub fn extract_version_number(filename: &str) -> Option<u32> {
    let stem = get_stem(filename);
    VERSION_REGEX
        .captures(stem)
        .and_then(|caps: regex::Captures<'_>| {
            caps.get(1)
                .and_then(|m: regex::Match<'_>| m.as_str().parse::<u32>().ok())
        })
}

/// Check if a path is a version file (has _vN suffix)
/// e.g., "folder/IMG_0001_v2.jpg" -> true
/// e.g., "folder/IMG_0001.jpg" -> false
pub fn is_version_file(path: &str) -> bool {
    if tenrankai_video::is_video_path(path) {
        return false;
    }
    use std::path::Path;
    let filename = Path::new(path)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(path);
    extract_version_number(filename).is_some()
}

/// Get canonical path for metadata storage (strips version suffix from filename)
/// e.g., "folder/IMG_0001_v2.jpg" -> "folder/IMG_0001.jpg"
/// e.g., "folder/IMG_0001.jpg" -> "folder/IMG_0001.jpg"
/// This ensures all versions of an image share the same metadata.
pub fn canonical_metadata_path(path: &str) -> String {
    if tenrankai_video::is_video_path(path) {
        return path.to_string();
    }
    use std::path::Path;

    let p = Path::new(path);
    let Some(filename) = p.file_name().and_then(|f| f.to_str()) else {
        return path.to_string();
    };

    let ext = get_extension(filename);
    let base = extract_base_name(filename);

    let new_filename = match ext {
        Some(e) => format!("{}.{}", base, e),
        None => base,
    };

    match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            format!("{}/{}", parent.display(), new_filename)
        }
        _ => new_filename,
    }
}

/// Information about a file for grouping
#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: String,
    pub filename: String,
    pub extension: String,
    pub modification_date: Option<SystemTime>,
    pub file_size: u64,
    pub is_raw: bool,
    pub is_image: bool,
    pub base_name: String,
    pub version_number: Option<u32>,
    pub in_versions_folder: bool,
}

impl FileEntry {
    pub fn from_path(
        path: &str,
        modification_date: Option<SystemTime>,
        file_size: u64,
    ) -> Option<Self> {
        let filename = path.rsplit('/').next().unwrap_or(path);
        let extension = get_extension(filename)?.to_lowercase();
        let is_raw = is_raw_extension(&extension);
        let is_video = tenrankai_video::is_video_path(path);
        let is_image = is_image_extension(&extension) || is_video;

        if !is_raw && !is_image {
            return None;
        }

        let base_name = if is_video {
            filename.to_string()
        } else {
            extract_base_name(filename)
        };
        let version_number = if is_video {
            None
        } else {
            extract_version_number(filename)
        };

        // Check if this file is in a __versions folder
        let in_versions_folder = path.contains("/__versions/");

        Some(FileEntry {
            path: path.to_string(),
            filename: filename.to_string(),
            extension,
            modification_date,
            file_size,
            is_raw,
            is_image,
            base_name,
            version_number,
            in_versions_folder,
        })
    }
}

/// The RAW files that have no image with the same name in their folder, nor
/// among its old versions. Only one for each name.
pub(crate) fn raws_without_image<'a>(paths: impl Iterator<Item = &'a str>) -> HashSet<String> {
    let mut with_image = HashSet::new();
    let mut raws: HashMap<(String, String), FileEntry> = HashMap::new();
    // A DNG made from another RAW file often has only a small preview
    let order = |file: &FileEntry| {
        (
            file.extension == "dng",
            std::cmp::Reverse(file.version_number),
            file.path.clone(),
        )
    };
    for path in paths {
        let Some(file) = FileEntry::from_path(path, None, 0) else {
            continue;
        };
        if file.filename.starts_with('.') {
            continue;
        }
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let name = (listed_folder(folder), file.base_name.clone());
        if file.is_image {
            with_image.insert(name);
        } else if PREVIEW_EXTENSIONS.contains(&file.extension.as_str())
            && !path_contains_hidden_folder(folder)
            && raws
                .get(&name)
                .is_none_or(|other| order(&file) < order(other))
        {
            raws.insert(name, file);
        }
    }
    raws.into_iter()
        .filter(|(name, _)| !with_image.contains(name))
        .map(|(_, file)| file.path)
        .collect()
}

/// Of these `clips` of Live Photos, the ones that have their photo next to
/// them: an image with the same name. Only one for each photo.
pub(crate) fn clips_with_photo<'a>(
    clips: Vec<&'a str>,
    paths: impl Iterator<Item = &'a str>,
) -> HashSet<String> {
    let split = |path: &'a str| path.rsplit_once('/').unwrap_or(("", path));
    let mut by_photo: HashMap<(&str, &str), &str> = HashMap::new();
    for clip in clips {
        let (folder, name) = split(clip);
        let first = by_photo.entry((folder, get_stem(name))).or_insert(clip);
        *first = clip.min(first);
    }
    if by_photo.is_empty() {
        return HashSet::new();
    }
    paths
        .filter(|path| {
            !is_hidden_file(path) && get_extension(split(path).1).is_some_and(is_image_extension)
        })
        .filter_map(|path| {
            let (folder, name) = split(path);
            let photo = extract_base_name(name);
            by_photo
                .get(&(folder, photo.as_str()))
                .map(|clip| clip.to_string())
        })
        .collect()
}

/// Comparison key for determining primary image
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PrimaryKey {
    /// Higher version numbers come first (reversed for Ord)
    version_priority: std::cmp::Reverse<Option<u32>>,
    /// The TIFF file of another image comes after it
    master: bool,
    /// Newer modification dates come first
    mod_time: std::cmp::Reverse<Option<SystemTime>>,
}

impl PrimaryKey {
    fn from_entry(entry: &FileEntry) -> Self {
        PrimaryKey {
            version_priority: std::cmp::Reverse(entry.version_number),
            master: false,
            mod_time: std::cmp::Reverse(entry.modification_date),
        }
    }
}

/// Group files by base name and create ImageGroup structures
///
/// # Arguments
/// * `entries` - Iterator of (path, modification_date, file_size) tuples
/// * `shown_raws` - RAW files to show as images
/// * `live_clips` - Clips of Live Photos that belong to an image
/// * `url_builder` - Function to build URL identifiers from paths
/// * `thumbnail_builder` - Function to build thumbnail URLs from URL identifiers
pub(crate) fn group_files<'a, I, F, T>(
    entries: I,
    shown_raws: &HashSet<String>,
    live_clips: &HashSet<String>,
    url_builder: F,
    thumbnail_builder: T,
) -> Vec<ImageGroup>
where
    I: Iterator<Item = (&'a str, Option<SystemTime>, u64)>,
    F: Fn(&str) -> String,
    T: Fn(&str) -> String,
{
    // Parse all entries into FileEntry structs
    let file_entries: Vec<FileEntry> = entries
        .filter_map(|(path, mod_date, size)| FileEntry::from_path(path, mod_date, size))
        .map(|entry| {
            if live_clips.contains(&entry.path) {
                return FileEntry {
                    is_image: false,
                    base_name: get_stem(&entry.filename).to_string(),
                    ..entry
                };
            }
            FileEntry {
                is_image: entry.is_image || shown_raws.contains(&entry.path),
                ..entry
            }
        })
        .collect();

    // Group by base name (within the same parent folder context)
    // Files in __versions folders are grouped with their parent folder files by base name
    let mut groups: HashMap<String, Vec<FileEntry>> = HashMap::new();
    for entry in file_entries {
        groups
            .entry(entry.base_name.clone())
            .or_default()
            .push(entry);
    }

    // Build ImageGroup for each base name
    let mut result = Vec::new();
    for (base_name, entries) in groups {
        // Separate images and RAW files
        let raws: Vec<_> = entries.iter().filter(|e| e.is_raw).cloned().collect();
        let live_clip = (entries.iter())
            .find(|e| live_clips.contains(&e.path))
            .map(|e| e.path.clone());
        let images: Vec<_> = entries.into_iter().filter(|e| e.is_image).collect();

        if images.is_empty() {
            // No displayable images, skip this group
            continue;
        }

        // Determine primary image (highest version, or newest by mod time).
        // A TIFF file next to another image is mostly what that was made from.
        let mut images = images;
        let has_other = images
            .iter()
            .any(|image| !is_tiff_extension(&image.extension) && !image.in_versions_folder);
        images.sort_by_key(|image| PrimaryKey {
            master: has_other && is_tiff_extension(&image.extension),
            ..PrimaryKey::from_entry(image)
        });
        let primary = images.remove(0);

        // Build version list from remaining images (sorted oldest-first)
        images.reverse(); // Now oldest first
        let versions: Vec<ImageVersion> = images
            .iter()
            .map(|img| {
                let url_id = url_builder(&img.path);
                ImageVersion {
                    path: img.path.clone(),
                    version_number: img.version_number,
                    modification_date: img.modification_date,
                    url_id: url_id.clone(),
                    thumbnail_url: thumbnail_builder(&url_id),
                }
            })
            .collect();

        // Build RAW file list (download_url is populated at API response time)
        let raw_files: Vec<RawFileInfo> = raws
            .iter()
            .map(|raw| RawFileInfo {
                path: raw.path.clone(),
                format: raw.extension.clone(),
                file_size: raw.file_size,
                download_url: None,
            })
            .collect();

        // Collect all image paths for filtering
        let mut all_image_paths: Vec<String> = vec![primary.path.clone()];
        all_image_paths.extend(images.iter().map(|i| i.path.clone()));

        result.push(ImageGroup {
            primary_path: primary.path.clone(),
            all_image_paths,
            raw_files,
            versions,
            base_name,
            live_clip,
        });
    }

    // Sort groups by primary path for consistent ordering
    result.sort_by(|a, b| a.primary_path.cmp(&b.primary_path));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_video_stems_and_versions_separate_from_photos() {
        let video = FileEntry::from_path("clip_v2.mov", None, 100).unwrap();
        let photo = FileEntry::from_path("clip_v2.jpg", None, 100).unwrap();
        assert_eq!(video.base_name, "clip_v2.mov");
        assert_eq!(video.version_number, None);
        assert_ne!(video.base_name, photo.base_name);
        assert_eq!(canonical_metadata_path("clip_v2.mov"), "clip_v2.mov");
    }

    #[test]
    fn test_extract_base_name_simple() {
        assert_eq!(extract_base_name("IMG_0001.jpg"), "IMG_0001");
        assert_eq!(extract_base_name("photo.png"), "photo");
    }

    #[test]
    fn test_extract_base_name_with_version() {
        assert_eq!(extract_base_name("IMG_0001_v1.jpg"), "IMG_0001");
        assert_eq!(extract_base_name("IMG_0001_v2.jpg"), "IMG_0001");
        assert_eq!(extract_base_name("IMG_0001_V10.jpg"), "IMG_0001");
    }

    #[test]
    fn test_extract_version_number() {
        assert_eq!(extract_version_number("IMG_0001.jpg"), None);
        assert_eq!(extract_version_number("IMG_0001_v1.jpg"), Some(1));
        assert_eq!(extract_version_number("IMG_0001_v2.jpg"), Some(2));
        assert_eq!(extract_version_number("IMG_0001_V10.jpg"), Some(10));
        assert_eq!(extract_version_number("photo_v99.png"), Some(99));
    }

    #[test]
    fn test_canonical_metadata_path() {
        // With version suffix
        assert_eq!(
            canonical_metadata_path("folder/IMG_0001_v2.jpg"),
            "folder/IMG_0001.jpg"
        );
        assert_eq!(
            canonical_metadata_path("a/b/c/photo_v1.png"),
            "a/b/c/photo.png"
        );

        // Without version suffix (unchanged)
        assert_eq!(
            canonical_metadata_path("folder/IMG_0001.jpg"),
            "folder/IMG_0001.jpg"
        );

        // Root level files
        assert_eq!(canonical_metadata_path("IMG_0001_v3.jpg"), "IMG_0001.jpg");
        assert_eq!(canonical_metadata_path("photo.png"), "photo.png");
    }

    #[test]
    fn test_is_raw_extension() {
        assert!(is_raw_extension("dng"));
        assert!(is_raw_extension("DNG"));
        assert!(is_raw_extension("arw"));
        assert!(is_raw_extension("CR2"));
        assert!(!is_raw_extension("jpg"));
        assert!(!is_raw_extension("png"));
    }

    #[test]
    fn test_is_hidden_folder() {
        assert!(is_hidden_folder("__versions"));
        assert!(is_hidden_folder("__hidden"));
        assert!(!is_hidden_folder("_folder.md"));
        assert!(!is_hidden_folder("normal"));
    }

    #[test]
    fn test_listed_folder() {
        assert_eq!(listed_folder("photos/__versions"), "photos");
        assert_eq!(listed_folder("__versions"), "");
        assert_eq!(listed_folder("a/b/__x/c"), "a/b");
        assert_eq!(listed_folder("a/b"), "a/b");
        assert_eq!(listed_folder(""), "");
    }

    #[test]
    fn test_path_contains_hidden_folder() {
        assert!(path_contains_hidden_folder("photos/__versions/img.jpg"));
        assert!(path_contains_hidden_folder("__hidden/secret.jpg"));
        assert!(!path_contains_hidden_folder("photos/vacation/img.jpg"));
        assert!(!path_contains_hidden_folder("_folder.md"));
    }

    #[test]
    fn test_group_files_simple() {
        let entries = [
            ("photos/IMG_0001.jpg", None, 1000u64),
            ("photos/IMG_0001.dng", None, 5000u64),
        ];

        let groups = group_files(
            entries.iter().map(|(p, m, s)| (*p, *m, *s)),
            &HashSet::new(),
            &HashSet::new(),
            |p| p.to_string(),
            |u| format!("{}/thumbnail", u),
        );

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].primary_path, "photos/IMG_0001.jpg");
        assert_eq!(groups[0].raw_files.len(), 1);
        assert_eq!(groups[0].raw_files[0].format, "dng");
        assert!(groups[0].versions.is_empty());
    }

    #[test]
    fn an_image_comes_before_the_tiff_file_it_was_made_from() {
        let older = SystemTime::UNIX_EPOCH;
        let newer = SystemTime::now();
        let primary = |entries: &[(&str, Option<SystemTime>, u64)]| {
            let groups = group_files(
                entries.iter().copied(),
                &HashSet::new(),
                &HashSet::new(),
                |p| p.to_string(),
                |u| u.to_string(),
            );
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].all_image_paths.len(), entries.len());
            groups[0].primary_path.clone()
        };
        let tiff = ("a/x.TIF", Some(newer), 1);
        assert_eq!(primary(&[tiff]), "a/x.TIF");
        assert_eq!(primary(&[tiff, ("a/x.jpg", Some(older), 1)]), "a/x.jpg");
        assert_eq!(
            primary(&[("a/x_v2.tiff", None, 1), ("a/x.jpg", Some(newer), 1)]),
            "a/x_v2.tiff"
        );
        assert_eq!(
            primary(&[tiff, ("a/__versions/x.jpg", Some(older), 1)]),
            "a/x.TIF"
        );
    }

    #[test]
    fn test_group_files_with_versions() {
        let entries = [
            ("photos/IMG_0001.jpg", None, 1000u64),
            ("photos/IMG_0001_v1.jpg", None, 1100u64),
            ("photos/IMG_0001_v2.jpg", None, 1200u64),
        ];

        let groups = group_files(
            entries.iter().map(|(p, m, s)| (*p, *m, *s)),
            &HashSet::new(),
            &HashSet::new(),
            |p| p.to_string(),
            |u| format!("{}/thumbnail", u),
        );

        assert_eq!(groups.len(), 1);
        // v2 should be primary (highest version)
        assert_eq!(groups[0].primary_path, "photos/IMG_0001_v2.jpg");
        // versions should be sorted oldest-first (base, then v1)
        assert_eq!(groups[0].versions.len(), 2);
        assert_eq!(groups[0].versions[0].path, "photos/IMG_0001.jpg");
        assert_eq!(groups[0].versions[1].path, "photos/IMG_0001_v1.jpg");
    }

    #[test]
    fn test_group_files_versions_folder() {
        let now = SystemTime::now();
        let older = now - std::time::Duration::from_secs(3600);

        let entries = [
            ("photos/IMG_0001.jpg", Some(older), 1000u64),
            ("photos/__versions/IMG_0001.jpg", Some(now), 1100u64),
        ];

        let groups = group_files(
            entries.iter().map(|(p, m, s)| (*p, *m, *s)),
            &HashSet::new(),
            &HashSet::new(),
            |p| p.to_string(),
            |u| format!("{}/thumbnail", u),
        );

        assert_eq!(groups.len(), 1);
        // __versions/IMG_0001.jpg should be primary (newer mod time)
        assert_eq!(groups[0].primary_path, "photos/__versions/IMG_0001.jpg");
        assert_eq!(groups[0].versions.len(), 1);
        assert_eq!(groups[0].versions[0].path, "photos/IMG_0001.jpg");
    }

    #[test]
    fn shows_only_raws_without_an_image() {
        let paths = [
            "a/both.CR2",
            "a/both.jpg",
            "a/alone.CR2",
            "a/two.dng",
            "a/two.ARW",
            "a/edited.arw",
            "a/__versions/edited_v1.jpg",
            "a/__versions/old_v1.arw",
            "a/._alone.CR2",
            "a/unknown.nef",
            "b/both.crw",
        ];
        let mut shown: Vec<_> = raws_without_image(paths.into_iter()).into_iter().collect();
        shown.sort();
        assert_eq!(shown, ["a/alone.CR2", "a/two.ARW", "b/both.crw"]);
    }

    #[test]
    fn a_shown_raw_is_an_image_with_a_raw_file() {
        let shown = HashSet::from(["photo.arw".to_string()]);
        let groups = group_files(
            [("photo.arw", None, 5), ("photo.dng", None, 7)].into_iter(),
            &shown,
            &HashSet::new(),
            |p| p.to_string(),
            |u| u.to_string(),
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].primary_path, "photo.arw");
        assert_eq!(groups[0].raw_files.len(), 2);
    }
}
