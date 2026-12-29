//! The page where an owner goes through images that look alike.

use super::handlers::finish_without_client;
use super::{AdminError, RequireAdmin};
use crate::{
    ResolvedState,
    gallery::{
        Gallery, SharedGallery, duplicate_choices::ChoiceError, duplicates::MAX_DIFFERENT_BITS,
    },
};
use axum::{
    Json,
    extract::{Path, Query},
};
use chrono::{DateTime, Utc};
use futures::{StreamExt, TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

/// Each image takes a few requests when the gallery is on S3
const PARALLEL_IMAGES: usize = 16;
const MAX_GROUPS: usize = 200;

fn default_limit() -> usize {
    20
}

#[derive(Debug, Deserialize)]
pub struct DuplicatesQuery {
    /// How many groups to return
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Serialize)]
pub struct DuplicatesResponse {
    pub enabled: bool,
    /// Still making fingerprints, so there may be more groups later
    pub looking: bool,
    pub total: usize,
    /// Two images look alike if at most this many bits differ
    pub max_different_bits: u32,
    pub groups: Vec<DuplicateGroup>,
}

#[derive(Debug, Serialize)]
pub struct DuplicateGroup {
    pub images: Vec<DuplicateImage>,
    /// For each image, the bits of its fingerprint that differ from each of
    /// the images. Above the limit, two are in one group only because both
    /// look like another one.
    pub different_bits: Vec<Vec<u32>>,
}

#[derive(Debug, Serialize)]
pub struct DuplicateImage {
    pub path: String,
    pub image_url: String,
    pub detail_url: String,
    pub width: u32,
    pub height: u32,
    pub size: u64,
    pub capture_date: Option<DateTime<Utc>>,
    pub modification_date: Option<DateTime<Utc>>,
    pub has_location: bool,
    pub caption: Option<String>,
    pub tags: Vec<String>,
    pub comments: usize,
    /// Why it can't be deleted here, if so
    pub keep_because: Option<&'static str>,
}

#[derive(Debug, Deserialize)]
pub struct KeepAllRequest {
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteDuplicatesRequest {
    pub keep: String,
    pub delete: Vec<String>,
    /// Move captions, tags and comments to the image that stays
    pub move_details: bool,
}

impl From<ChoiceError> for AdminError {
    fn from(e: ChoiceError) -> Self {
        match e {
            ChoiceError::Refused(message) => AdminError::BadRequest(message),
            e => {
                tracing::error!("Duplicates: {}", e);
                AdminError::Internal(e.to_string())
            }
        }
    }
}

fn gallery(app_state: &crate::AppState, name: &str) -> Result<SharedGallery, AdminError> {
    app_state
        .galleries()
        .get(name)
        .cloned()
        .ok_or_else(|| AdminError::NotFound(format!("Gallery not found: {}", name)))
}

async fn describe(gallery: &Gallery, path: String) -> Result<DuplicateImage, ChoiceError> {
    let url_id = gallery.build_url_identifier(&path).await;
    let image = gallery.image_cache.get(&path).await;
    let details = gallery
        .user_metadata_storage
        .load(&crate::gallery::grouping::canonical_metadata_path(&path))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let keep_because = gallery.belongs_to_other_files(&path).await?;
    let size = gallery
        .source_storage()
        .metadata(&path)
        .await
        .map_or(0, |metadata| metadata.size);
    let (width, height) = image.as_ref().map_or((0, 0), |image| image.dimensions);
    let date = |time: Option<SystemTime>| time.map(DateTime::<Utc>::from);
    Ok(DuplicateImage {
        image_url: gallery.build_gallery_url(&url_id),
        detail_url: format!("{}/detail/{}", gallery.config.url_prefix, url_id),
        width,
        height,
        size,
        capture_date: date(image.as_ref().and_then(|image| image.capture_date)),
        modification_date: date(image.as_ref().and_then(|image| image.modification_date)),
        has_location: image.is_some_and(|image| image.location_info.is_some()),
        caption: details
            .title
            .or(details.description)
            .map(|caption| caption.trim_start_matches("# ").to_string()),
        tags: details.tags,
        comments: details.comments.len(),
        keep_because,
        path,
    })
}

/// List the images that look alike, in groups
pub async fn list_duplicates(
    ResolvedState(app_state): ResolvedState,
    _admin: RequireAdmin,
    Path(name): Path<String>,
    Query(query): Query<DuplicatesQuery>,
) -> Result<Json<DuplicatesResponse>, AdminError> {
    let gallery = gallery(&app_state, &name)?;
    if !gallery.config.find_duplicates {
        return Ok(Json(DuplicatesResponse {
            enabled: false,
            looking: false,
            total: 0,
            max_different_bits: MAX_DIFFERENT_BITS,
            groups: Vec::new(),
        }));
    }
    let looking = gallery.fingerprints_running.try_lock().is_err();
    let mut groups = gallery.duplicates().await.map_err(ChoiceError::from)?;
    let total = groups.len();
    groups.truncate(query.limit.min(MAX_GROUPS));

    let mut different_bits = Vec::new();
    for group in &groups {
        different_bits.push(gallery.different_bits(group).await);
    }
    let images: Vec<DuplicateImage> = stream::iter(groups.into_iter().flatten())
        .map(|path| describe(&gallery, path))
        .buffered(PARALLEL_IMAGES)
        .try_collect()
        .await?;
    let mut images = images.into_iter();
    let groups = different_bits
        .into_iter()
        .map(|different_bits| DuplicateGroup {
            images: images.by_ref().take(different_bits.len()).collect(),
            different_bits,
        })
        .collect();
    Ok(Json(DuplicatesResponse {
        enabled: true,
        looking,
        total,
        max_different_bits: MAX_DIFFERENT_BITS,
        groups,
    }))
}

/// Keep all images of a group, and don't show it again
pub async fn keep_all_duplicates(
    ResolvedState(app_state): ResolvedState,
    _admin: RequireAdmin,
    Path(name): Path<String>,
    Json(request): Json<KeepAllRequest>,
) -> Result<Json<serde_json::Value>, AdminError> {
    gallery(&app_state, &name)?
        .keep_all_duplicates(request.paths)
        .await?;
    Ok(Json(serde_json::json!({ "success": true })))
}

/// Keep one image of a group, and delete others
pub async fn delete_duplicates(
    ResolvedState(app_state): ResolvedState,
    RequireAdmin(user): RequireAdmin,
    Path(name): Path<String>,
    Json(request): Json<DeleteDuplicatesRequest>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let gallery = gallery(&app_state, &name)?.clone();
    finish_without_client(async move {
        Ok(gallery
            .delete_duplicates(
                &request.keep,
                &request.delete,
                request.move_details,
                &user.username,
            )
            .await?)
    })
    .await?;
    Ok(Json(serde_json::json!({ "success": true })))
}
