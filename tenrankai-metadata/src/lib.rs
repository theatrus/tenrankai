pub mod error;
pub mod providers;
pub mod types;

pub use error::MetadataStorageError;
pub use providers::{SidecarMetadataStorage, StorageMetadataBackend};
pub use types::{
    AstroObject, AstroSolution, Comment, FaceBox, FaceCheck, ImageUserMetadata, PickStatus,
};

use async_trait::async_trait;
use std::collections::{HashMap, HashSet};

pub fn normalize_tag(tag: &str) -> String {
    tag.trim().to_lowercase()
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
