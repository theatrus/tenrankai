pub mod error;
pub mod providers;
pub mod types;

pub use error::MetadataStorageError;
pub use providers::StorageMetadataBackend;
pub use types::{
    AstroObject, AstroSolution, Comment, FaceBox, FaceCheck, ImageUserMetadata, PickStatus,
};

use async_trait::async_trait;
use std::collections::{HashMap, HashSet};

/// Text in lower case, with each accented letter as one character (NFC).
/// macOS often stores "ü" in filenames as "u" and a separate mark.
pub fn normalize_text(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;

    text.to_lowercase().nfc().collect()
}

pub fn normalize_tag(tag: &str) -> String {
    normalize_text(tag.trim())
}

pub fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    tags.iter()
        .map(|tag| normalize_tag(tag))
        .filter(|tag| !tag.is_empty() && seen.insert(tag.clone()))
        .collect()
}

/// Where an image has a word: in its tags, in its AI keywords, or in both.
/// They are kept apart because they need different permissions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TagMatch {
    pub tag: bool,
    pub keyword: bool,
}

impl TagMatch {
    pub fn any(self) -> bool {
        self.tag || self.keyword
    }
}

/// The words in a text, as in [`normalize_text`]
pub fn words(text: &str) -> Vec<String> {
    normalize_text(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(String::from)
        .collect()
}

/// Whether a text has a word that starts with `start`. Both must come from
/// [`normalize_text`].
pub fn has_word(normalized: &str, start: &str) -> bool {
    normalized
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(start))
}

/// Where the metadata of an image has a word. The places are kept apart
/// because they need different permissions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WordMatch {
    pub tag: bool,
    pub keyword: bool,
    /// In the title or the description
    pub caption: bool,
}

impl WordMatch {
    pub fn any(self) -> bool {
        self.tag || self.keyword || self.caption
    }
}

/// Title and description, for [`has_word`]
fn caption_text(title: Option<&str>, description: Option<&str>) -> String {
    normalize_text(&format!(
        "{}\n{}",
        title.unwrap_or_default(),
        description.unwrap_or_default()
    ))
}

fn match_words(
    starts: &[String],
    tags: &[String],
    keywords: &[String],
    caption: &str,
) -> Vec<WordMatch> {
    starts
        .iter()
        .map(|start| WordMatch {
            tag: tags.iter().any(|tag| has_word(tag, start)),
            keyword: keywords.iter().any(|keyword| has_word(keyword, start)),
            caption: has_word(caption, start),
        })
        .collect()
}

/// Trait for pluggable metadata storage backends
///
/// Uses relative paths (strings) instead of filesystem paths to support
/// storage abstraction (filesystem, S3, etc.)
#[async_trait]
pub trait MetadataStorage: Send + Sync {
    /// Load metadata for a specific image by relative path
    async fn load(
        &self,
        relative_path: &str,
    ) -> Result<Option<ImageUserMetadata>, MetadataStorageError>;

    /// Save metadata for a specific image by relative path
    async fn save(
        &self,
        relative_path: &str,
        metadata: &ImageUserMetadata,
    ) -> Result<(), MetadataStorageError>;

    /// Persist a plate solution into the app-managed sidecar without
    /// rewriting the human-authored .md file. `None` clears it.
    async fn save_astro(
        &self,
        relative_path: &str,
        astro: Option<&types::AstroSolution>,
    ) -> Result<(), MetadataStorageError> {
        // Default: read-modify-write through the full metadata round trip
        let mut metadata = self.load(relative_path).await?.unwrap_or_default();
        metadata.astro = astro.cloned();
        self.save(relative_path, &metadata).await
    }

    /// The face checks of an image, straight from storage. Unlike `load`, a
    /// sidecar that can't be read is an error: without it, a face that an owner
    /// marked would show.
    async fn load_face_checks(
        &self,
        relative_path: &str,
    ) -> Result<Vec<FaceCheck>, MetadataStorageError> {
        Ok(self
            .load(relative_path)
            .await?
            .unwrap_or_default()
            .face_checks)
    }

    /// Save the face checks without touching anything else. Fails if the
    /// sidecar is there but can't be read.
    async fn save_face_checks(
        &self,
        relative_path: &str,
        face_checks: Vec<FaceCheck>,
    ) -> Result<(), MetadataStorageError> {
        let mut metadata = self.load(relative_path).await?.unwrap_or_default();
        metadata.face_checks = face_checks;
        self.save(relative_path, &metadata).await
    }

    /// Delete metadata for a specific image by relative path
    async fn delete(&self, relative_path: &str) -> Result<(), MetadataStorageError>;

    /// List all images that have metadata
    async fn list_all(&self) -> Result<Vec<String>, MetadataStorageError>;

    /// Which of these images have a tag or an AI keyword, whatever its case.
    /// Images with neither are left out.
    async fn find_tag(
        &self,
        tag: &str,
        relative_paths: Vec<String>,
    ) -> Result<HashMap<String, TagMatch>, MetadataStorageError> {
        let tag = normalize_tag(tag);
        let has = |words: &[String]| words.iter().any(|word| normalize_tag(word) == tag);
        let mut found = HashMap::new();
        for path in relative_paths {
            if let Some(metadata) = self.load(&path).await? {
                let tag_match = TagMatch {
                    tag: has(&metadata.tags),
                    keyword: has(&metadata.ai_keywords),
                };
                if tag_match.any() {
                    found.insert(path, tag_match);
                }
            }
        }
        Ok(found)
    }

    /// Read ahead what [`Self::find_words`] and [`Self::find_tag`] need, so
    /// that the first search doesn't have to wait for it.
    async fn prepare_search(&self) -> Result<(), MetadataStorageError> {
        Ok(())
    }

    /// Where these images have words that start with one of `starts`, which
    /// come from [`words`]. An image has one match for each of them, in the
    /// same order. Images without any are left out.
    async fn find_words(
        &self,
        starts: &[String],
        relative_paths: Vec<String>,
    ) -> Result<HashMap<String, Vec<WordMatch>>, MetadataStorageError> {
        let mut found = HashMap::new();
        for path in relative_paths {
            let Some(metadata) = self.load(&path).await? else {
                continue;
            };
            let caption = caption_text(metadata.title.as_deref(), metadata.description.as_deref());
            let matches = match_words(
                starts,
                &normalize_tags(metadata.tags),
                &normalize_tags(metadata.ai_keywords),
                &caption,
            );
            if matches.iter().any(|m| m.any()) {
                found.insert(path, matches);
            }
        }
        Ok(found)
    }

    /// Batch load metadata for multiple images
    async fn load_batch(
        &self,
        relative_paths: &[&str],
    ) -> Result<Vec<(String, ImageUserMetadata)>, MetadataStorageError> {
        let mut results = Vec::new();
        for path in relative_paths {
            if let Some(metadata) = self.load(path).await? {
                results.push((path.to_string(), metadata));
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_words_from_their_start() {
        assert_eq!(
            words(" Black & White, Zürich-2004 "),
            ["black", "white", "zürich", "2004"]
        );
        assert!(words("?!").is_empty());
        assert!(has_word("two boats", "boat"));
        assert!(!has_word("a steamboat", "boat"));
        assert_eq!(words("Zu\u{308}rich"), ["zürich"]);
        assert!(has_word(&caption_text(Some("ZU\u{308}RICH"), None), "zür"));
        assert_eq!(normalize_tag(" Zu\u{308}rich "), "zürich");
    }
}
