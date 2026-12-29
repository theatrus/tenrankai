//! Renaming an image.

use super::handlers::finish_without_client;
use super::{AdminError, RequireAdmin};
use crate::{
    ResolvedState,
    cache::queue::CacheGenerationRequest,
    gallery::{grouping::is_raw_extension, rename::RenameError},
};
use axum::{Json, extract::Path};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct RenameImageRequest {
    /// The image, as the gallery data names it
    pub path: String,
    /// Without the extension, which can't be changed
    pub new_name: String,
}

#[derive(Debug, Serialize)]
pub struct RenameImageResponse {
    pub success: bool,
    /// The image under its new name, as the gallery data names it
    pub path: String,
}

impl From<RenameError> for AdminError {
    fn from(e: RenameError) -> Self {
        match e {
            RenameError::Refused(message) => AdminError::BadRequest(message),
            RenameError::Gallery(e) => {
                tracing::error!("Failed to rename an image: {}", e);
                e.into()
            }
        }
    }
}

/// Give an image another file name, together with its versions, its RAW file
/// and its sidecars
pub async fn rename_gallery_image(
    ResolvedState(app_state): ResolvedState,
    _admin: RequireAdmin,
    Path(name): Path<String>,
    Json(request): Json<RenameImageRequest>,
) -> Result<Json<RenameImageResponse>, AdminError> {
    let gallery = app_state
        .galleries()
        .get(&name)
        .cloned()
        .ok_or_else(|| AdminError::NotFound(format!("Gallery not found: {}", name)))?;
    let path = gallery
        .image_indexer
        .read()
        .await
        .get_path(&request.path)
        .map_or(request.path.clone(), str::to_string);

    let renamed = {
        let gallery = gallery.clone();
        finish_without_client(
            async move { Ok(gallery.rename_image(&path, &request.new_name).await?) },
        )
        .await?
    };
    if let Some(queue) = app_state.cache_queue() {
        for (_, new) in &renamed.files {
            let extension = new.rsplit('.').next().unwrap_or_default();
            if !is_raw_extension(extension) || gallery.shows_raw(new).await {
                let _ = queue
                    .submit(CacheGenerationRequest::new(
                        &app_state.site.name,
                        &name,
                        new,
                    ))
                    .await;
            }
        }
    }
    Ok(Json(RenameImageResponse {
        success: true,
        path: gallery.build_url_identifier(&renamed.path).await,
    }))
}
