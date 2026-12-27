//! Lets owners check which faces a gallery hides.

use crate::api_response::{ApiResponse, no_cache_headers};
use crate::gallery::{GalleryError, SharedGallery};
use crate::login::OptionalAuth;
use crate::metadata_storage::FaceBox;
use crate::{AppState, site::ResolvedState};
use axum::{
    Json,
    extract::Path,
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tracing::error;

const MAX_FACES: usize = 1000;

#[derive(Debug, Deserialize)]
pub struct SaveFacesRequest {
    /// The file these faces are for, from `get_faces`
    pub sha256: String,
    /// Null goes back to the faces that are found
    pub faces: Option<Vec<FaceBox>>,
}

async fn owned_image(
    app_state: &AppState,
    gallery_name: &str,
    image_path: String,
    auth: &OptionalAuth,
) -> Result<(SharedGallery, String), ApiResponse> {
    let gallery = app_state
        .galleries()
        .get(gallery_name)
        .filter(|gallery| gallery.hides_faces())
        .ok_or(ApiResponse::NotFound)?;
    let path = {
        let indexer = gallery.image_indexer.read().await;
        indexer.get_path(&image_path).map(str::to_string)
    }
    .ok_or(ApiResponse::NotFound)?;
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let permissions = crate::permissions::resolve_permissions_for_path(
        app_state,
        gallery_name,
        folder,
        auth.username(),
    )
    .await
    .map_err(|_| ApiResponse::InternalServerError)?
    .permissions;
    if !permissions.owner_access {
        return Err(if permissions.can_view {
            ApiResponse::Forbidden
        } else {
            ApiResponse::NotFound
        });
    }
    Ok((gallery.clone(), path))
}

fn failed(path: &str, error: GalleryError) -> Response {
    match error {
        GalleryError::ImageChanged => ApiResponse::Conflict
            .with_message("The image has changed. Load the page again to see the new one."),
        e => {
            error!("Failed to check the faces in {}: {}", path, e);
            ApiResponse::InternalServerError.into_response()
        }
    }
}

pub async fn get_faces(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, image_path)): Path<(String, String)>,
    auth: OptionalAuth,
) -> Response {
    let (gallery, path) = match owned_image(&app_state, &gallery_name, image_path, &auth).await {
        Ok(found) => found,
        Err(e) => return e.into_response(),
    };
    match gallery.image_faces(&path).await {
        Ok(faces) => (no_cache_headers(), Json(faces)).into_response(),
        Err(e) => failed(&path, e),
    }
}

pub async fn save_faces(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, image_path)): Path<(String, String)>,
    auth: OptionalAuth,
    Json(request): Json<SaveFacesRequest>,
) -> Response {
    let (gallery, path) = match owned_image(&app_state, &gallery_name, image_path, &auth).await {
        Ok(found) => found,
        Err(e) => return e.into_response(),
    };
    if request
        .faces
        .as_ref()
        .is_some_and(|faces| faces.len() > MAX_FACES)
    {
        return ApiResponse::BadRequest.with_message("Too many faces");
    }
    if let Err(e) = gallery
        .check_faces(&path, &request.sha256, request.faces)
        .await
    {
        return failed(&path, e);
    }
    match gallery.image_faces(&path).await {
        Ok(faces) => (no_cache_headers(), Json(faces)).into_response(),
        Err(e) => failed(&path, e),
    }
}

pub async fn uncovered_image(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, image_path)): Path<(String, String)>,
    auth: OptionalAuth,
) -> Response {
    let (gallery, path) = match owned_image(&app_state, &gallery_name, image_path, &auth).await {
        Ok(found) => found,
        Err(e) => return e.into_response(),
    };
    match gallery.uncovered_jpeg(&path).await {
        Ok(jpeg) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            jpeg,
        )
            .into_response(),
        Err(e) => failed(&path, e),
    }
}
