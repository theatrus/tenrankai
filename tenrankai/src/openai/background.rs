//! Background image analysis task
//!
//! Periodically scans galleries for images without AI analysis and processes them.

use super::{ImageContext, LocationContext, OpenAIClient};
use crate::gallery::Gallery;
use base64::{Engine as _, engine::general_purpose};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

/// Start background image analysis for all galleries
pub fn start_background_analysis(
    openai_client: Arc<OpenAIClient>,
    galleries: Arc<std::collections::HashMap<String, Arc<Gallery>>>,
    interval_minutes: u64,
    batch_size: usize,
    shutdown_token: CancellationToken,
) {
    info!(
        "Starting background image analysis (interval: {} minutes, batch size: {})",
        interval_minutes, batch_size
    );

    tokio::spawn(async move {
        let interval = std::time::Duration::from_secs(interval_minutes * 60);

        // Initial delay to let server fully start
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;

        loop {
            tokio::select! {
                _ = shutdown_token.cancelled() => {
                    info!("Background image analysis shutting down");
                    break;
                }
                _ = tokio::time::sleep(interval) => {
                    info!("Running background image analysis");
                    if let Err(e) = run_analysis_batch(&openai_client, &galleries, batch_size).await {
                        error!("Background analysis error: {}", e);
                    }
                }
            }
        }
    });
}

/// Run a single batch of image analysis across all galleries
async fn run_analysis_batch(
    openai_client: &OpenAIClient,
    galleries: &std::collections::HashMap<String, Arc<Gallery>>,
    batch_size: usize,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut total_analyzed = 0;

    for (gallery_name, gallery) in galleries.iter() {
        if total_analyzed >= batch_size {
            break;
        }

        let remaining = batch_size - total_analyzed;
        match analyze_gallery_images(openai_client, gallery, gallery_name, remaining).await {
            Ok(count) => {
                total_analyzed += count;
                if count > 0 {
                    info!(
                        "Background analysis: processed {} images in gallery '{}'",
                        count, gallery_name
                    );
                }
            }
            Err(e) => {
                error!(
                    "Background analysis error for gallery '{}': {}",
                    gallery_name, e
                );
            }
        }
    }

    if total_analyzed > 0 {
        info!(
            "Background analysis batch complete: {} images analyzed",
            total_analyzed
        );
    } else {
        debug!("Background analysis: no images needed analysis");
    }

    Ok(())
}

/// Analyze images in a single gallery that don't have AI metadata
async fn analyze_gallery_images(
    openai_client: &OpenAIClient,
    gallery: &Gallery,
    gallery_name: &str,
    limit: usize,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    // Collect images that need analysis
    let images_to_analyze = collect_images_needing_analysis(gallery, "", limit).await?;

    if images_to_analyze.is_empty() {
        return Ok(0);
    }

    debug!(
        "Found {} images needing analysis in gallery '{}'",
        images_to_analyze.len(),
        gallery_name
    );

    let mut analyzed_count = 0;

    for relative_path in images_to_analyze {
        // Get image data for analysis using storage abstraction
        let image_data = match get_image_for_analysis(gallery, &relative_path).await {
            Ok(data) => data,
            Err(e) => {
                warn!(
                    "Failed to read image {} for background analysis: {}",
                    relative_path, e
                );
                continue;
            }
        };

        // Encode as base64
        let base64_image = general_purpose::STANDARD.encode(&image_data);

        // Build context from available metadata
        let context = build_image_context(gallery, &relative_path).await;

        // Call OpenAI API
        let result = match openai_client
            .analyze_image_data_with_context(&base64_image, &relative_path, context)
            .await
        {
            Ok(result) => result,
            Err(e) => {
                // Check if rate limited - stop processing if so
                if matches!(e, super::OpenAIError::RateLimited { .. }) {
                    warn!("Rate limited during background analysis, stopping batch");
                    break;
                }
                warn!(
                    "Failed to analyze image {} in background: {}",
                    relative_path, e
                );
                continue;
            }
        };

        // Load existing metadata or create new. Like in the check for images
        // that need analysis, all versions share the same metadata.
        let canonical_path = crate::gallery::grouping::canonical_metadata_path(&relative_path);
        let mut metadata = gallery
            .user_metadata_storage
            .load(&canonical_path)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();

        // Update with AI analysis results
        metadata.set_ai_analysis(result.keywords.clone(), result.alt_text.clone());

        // Save metadata
        if let Err(e) = gallery
            .user_metadata_storage
            .save(&canonical_path, &metadata)
            .await
        {
            error!(
                "Failed to save AI analysis metadata for {}: {}",
                relative_path, e
            );
        } else {
            debug!(
                "Background analysis: saved {} keywords for {}",
                result.keywords.len(),
                relative_path
            );
            analyzed_count += 1;
        }
    }

    Ok(analyzed_count)
}

/// Recursively collect images that need AI analysis
async fn collect_images_needing_analysis(
    gallery: &Gallery,
    path: &str,
    limit: usize,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let mut images = Vec::new();

    // Scan the directory
    let items = match gallery.scan_directory(path).await {
        Ok(items) => items,
        Err(e) => {
            debug!("Could not scan directory '{}': {}", path, e);
            return Ok(images);
        }
    };

    for item in items {
        if images.len() >= limit {
            break;
        }

        if item.is_directory {
            // Recursively scan subdirectories
            let subpath = if path.is_empty() {
                item.name.clone()
            } else {
                format!("{}/{}", path, item.name)
            };

            let sub_images = Box::pin(collect_images_needing_analysis(
                gallery,
                &subpath,
                limit - images.len(),
            ))
            .await?;
            images.extend(sub_images);
        } else {
            // Not `name`, which is "Image 3" unless images are indexed by filename
            let Some(relative_path) = item.file_path else {
                continue;
            };

            // The model takes pictures. A video would be read whole, fail, and
            // take a place in every batch.
            if tenrankai_video::is_video_path(&relative_path) {
                continue;
            }

            // Check if already has AI analysis using canonical path
            // (so all versions share the same metadata)
            let canonical_path = crate::gallery::grouping::canonical_metadata_path(&relative_path);
            if let Ok(Some(metadata)) = gallery.user_metadata_storage.load(&canonical_path).await
                && metadata.has_ai_analysis()
            {
                continue;
            }

            images.push(relative_path);
        }
    }

    Ok(images)
}

/// Get image data for analysis (preferring cached medium size)
async fn get_image_for_analysis(
    gallery: &Gallery,
    relative_path: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    // Try to get cached medium-sized image first (more efficient for API)
    let cache_filename = gallery.generate_cache_filename(relative_path, "medium", "jpg", false);

    if gallery
        .cache_storage()
        .exists(&cache_filename)
        .await
        .unwrap_or(false)
    {
        return Ok(gallery
            .cache_storage()
            .read(&cache_filename)
            .await?
            .to_vec());
    }

    // Fall back to original image using source storage
    Ok(gallery.source_storage().read(relative_path).await?.to_vec())
}

/// Build context for image analysis from available metadata
async fn build_image_context(gallery: &Gallery, relative_path: &str) -> ImageContext {
    let mut context = ImageContext::default();

    // Get image metadata (location, camera info, capture date from EXIF)
    if let Ok(cached_meta) = gallery.get_image_metadata_cached(relative_path).await {
        if let Some(loc) = cached_meta.location_info {
            context.location = Some(LocationContext {
                latitude: loc.latitude,
                longitude: loc.longitude,
            });
        }

        // Camera settings
        if let Some(ref camera_info) = cached_meta.camera_info {
            context.focal_length = camera_info.focal_length.clone();
            context.aperture = camera_info.aperture.clone();
        }

        // Capture date and time (EXIF stores local time, which is preserved here)
        if let Some(capture_date) = cached_meta.capture_date
            && let Ok(duration) = capture_date.duration_since(std::time::UNIX_EPOCH)
            && let Some(dt) =
                chrono::DateTime::<chrono::Utc>::from_timestamp(duration.as_secs() as i64, 0)
        {
            context.capture_date = Some(dt.format("%B %d, %Y at %H:%M").to_string());
        }
    }

    // Get title and description from user metadata storage
    if let Some(user_meta) = gallery
        .user_metadata_storage
        .load(&crate::gallery::grouping::canonical_metadata_path(
            relative_path,
        ))
        .await
        .ok()
        .flatten()
    {
        context.title = user_meta.title;
        if let Some(ref desc) = user_meta.description
            && !desc.is_empty()
        {
            context.description = Some(desc.clone());
        }
    }

    // Get folder metadata for additional context
    let parent_path = std::path::Path::new(relative_path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let (folder_title, _) = gallery.read_folder_metadata(&parent_path).await;
    context.folder_title = folder_title;

    context
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{config::ImageIndexingMode, openai::OpenAIConfig, storage::FilesystemStorage};

    /// A client for a server that finds a bridge in every image
    pub(crate) async fn test_client() -> OpenAIClient {
        let answer = serde_json::json!({ "id": "1", "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": r#"{"keywords": ["bridge"], "alt_text": "A bridge"}"#,
            }],
        }]});
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move || async move { axum::Json(answer) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        OpenAIClient::new(OpenAIConfig {
            api_key: "key".into(),
            api_url,
            rate_limit_ms: 0,
            ..Default::default()
        })
        .unwrap()
    }

    pub(crate) async fn gallery(
        source: &std::path::Path,
        cache: &std::path::Path,
        image_indexing: ImageIndexingMode,
    ) -> Gallery {
        let gallery = Gallery::new(
            crate::GallerySystemConfig {
                source_directory: source.display().to_string(),
                cache_directory: cache.display().to_string(),
                video: Some(tenrankai_video::VideoSettings::default()),
                image_indexing,
                ..Default::default()
            },
            Arc::new(FilesystemStorage::new(source)),
            Arc::new(FilesystemStorage::new(cache)),
        );
        gallery.refresh_folder_cache().await.unwrap();
        gallery
    }

    #[tokio::test]
    async fn videos_take_no_place_in_a_batch() {
        for indexing in [ImageIndexingMode::Filename, ImageIndexingMode::UniqueId] {
            let source = tempfile::tempdir().unwrap();
            let cache = tempfile::tempdir().unwrap();
            std::fs::create_dir(source.path().join("album")).unwrap();
            for name in ["a.mp4", "b.MOV", "photo.jpg", "z.webm"] {
                std::fs::write(source.path().join("album").join(name), b"media").unwrap();
            }
            let gallery = gallery(source.path(), cache.path(), indexing).await;

            let images = collect_images_needing_analysis(&gallery, "", 1)
                .await
                .unwrap();
            assert_eq!(images, ["album/photo.jpg"]);
        }
    }

    #[tokio::test]
    async fn analyzes_each_image_once() {
        let client = test_client().await;

        for indexing in [ImageIndexingMode::Filename, ImageIndexingMode::UniqueId] {
            let source = tempfile::tempdir().unwrap();
            let cache = tempfile::tempdir().unwrap();
            for name in ["one.jpg", "two_v2.jpg"] {
                std::fs::write(source.path().join(name), b"image").unwrap();
            }
            let gallery = gallery(source.path(), cache.path(), indexing).await;

            for expected in [2, 0] {
                let analyzed = analyze_gallery_images(&client, &gallery, "main", 10)
                    .await
                    .unwrap();
                assert_eq!(analyzed, expected);
            }
            for name in ["one.jpg", "two.jpg"] {
                let metadata = gallery.user_metadata_storage.load(name).await.unwrap();
                assert!(metadata.unwrap().has_ai_analysis());
            }
        }
    }
}
