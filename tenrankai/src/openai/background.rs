//! Background image analysis task
//!
//! Periodically scans galleries for images without AI analysis and processes them.

use super::{ImageContext, LocationContext};
use crate::gallery::Gallery;
use crate::image_analyzer::ImageAnalyzer;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

/// Get the analyzer ready and, with `runs`, start background image analysis
/// for all galleries. `runs` has the minutes between runs and the images in each.
pub fn start_background_analysis(
    analyzer: Arc<ImageAnalyzer>,
    galleries: Arc<std::collections::HashMap<String, Arc<Gallery>>>,
    runs: Option<(u64, usize)>,
    shutdown_token: CancellationToken,
) {
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown_token.cancelled() => return,
            result = analyzer.prepare() => {
                if let Err(e) = result {
                    error!("The image analysis is not ready: {}", e);
                }
            }
        }
        let Some((interval_minutes, batch_size)) = runs else {
            return;
        };
        info!(
            "Starting background image analysis (interval: {} minutes, batch size: {})",
            interval_minutes, batch_size
        );
        let interval = std::time::Duration::from_secs(interval_minutes * 60);
        // OpenAI costs money, so there the batch size stays the limit.
        let is_local = matches!(*analyzer, ImageAnalyzer::Local(_));
        if is_local {
            for gallery in galleries.values() {
                gallery.new_images.listen();
            }
        }

        // Initial delay to let server fully start
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;

        let mut next_run = tokio::time::Instant::now() + interval;
        loop {
            tokio::select! {
                biased;
                _ = shutdown_token.cancelled() => {
                    info!("Background image analysis shutting down");
                    break;
                }
                _ = wait_for_new_images(&galleries), if is_local => {
                    // More of the same upload may follow.
                    tokio::time::sleep(NEW_IMAGES_DELAY).await;
                    if let Err(e) = analyze_new_images(&analyzer, &galleries).await {
                        error!("Background analysis error: {}", e);
                    }
                }
                _ = tokio::time::sleep_until(next_run) => {
                    info!("Running background image analysis");
                    let wait = run_analysis(&analyzer, &galleries, batch_size).await;
                    next_run = tokio::time::Instant::now();
                    if wait {
                        next_run += interval;
                    }
                }
            }
        }
    });
}

const NEW_IMAGES_DELAY: std::time::Duration = std::time::Duration::from_secs(10);

async fn wait_for_new_images(galleries: &std::collections::HashMap<String, Arc<Gallery>>) {
    if galleries.is_empty() {
        return std::future::pending().await;
    }
    let added = galleries.values().map(|g| Box::pin(g.new_images.added()));
    futures::future::select_all(added).await;
}

fn has_new_images(galleries: &std::collections::HashMap<String, Arc<Gallery>>) -> bool {
    galleries.values().any(|g| g.new_images.has_any())
}

/// Analyze images when a run is due. Returns whether to wait for the next one.
/// If not, it made way for new images and goes on after them.
async fn run_analysis(
    analyzer: &ImageAnalyzer,
    galleries: &std::collections::HashMap<String, Arc<Gallery>>,
    batch_size: usize,
) -> bool {
    // They still wait here if the model wasn't ready when they were added.
    let mut result = Ok(());
    if has_new_images(galleries) {
        result = analyze_new_images(analyzer, galleries).await;
    }
    if result.is_ok() {
        result = run_analysis_batch(analyzer, galleries, batch_size).await;
    }
    if let Err(e) = &result {
        error!("Background analysis error: {}", e);
    }
    result.is_err() || !has_new_images(galleries)
}

/// Analyze images that were just added, before any that still wait
async fn analyze_new_images(
    analyzer: &ImageAnalyzer,
    galleries: &std::collections::HashMap<String, Arc<Gallery>>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    analyzer.prepare().await?;
    for (gallery_name, gallery) in galleries {
        let mut images = Vec::new();
        for path in gallery.new_images.take() {
            if needs_analysis(gallery, &path).await {
                images.push(path);
            }
        }
        let count = analyze_images(analyzer, gallery, images, || false).await;
        if count > 0 {
            info!("Analyzed {count} new images in gallery '{gallery_name}'");
        }
    }
    Ok(())
}

/// Run a single batch of image analysis across all galleries
async fn run_analysis_batch(
    analyzer: &ImageAnalyzer,
    galleries: &std::collections::HashMap<String, Arc<Gallery>>,
    batch_size: usize,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    analyzer.prepare().await?;
    let mut total_analyzed = 0;

    for (gallery_name, gallery) in galleries.iter() {
        if total_analyzed >= batch_size || has_new_images(galleries) {
            break;
        }

        let remaining = batch_size - total_analyzed;
        match analyze_gallery_images(analyzer, gallery, gallery_name, remaining, || {
            has_new_images(galleries)
        })
        .await
        {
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
    analyzer: &ImageAnalyzer,
    gallery: &Gallery,
    gallery_name: &str,
    limit: usize,
    stop: impl Fn() -> bool,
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

    Ok(analyze_images(analyzer, gallery, images_to_analyze, stop).await)
}

/// Analyze these images until `stop`, and save the results. Returns how many
/// were saved.
async fn analyze_images(
    analyzer: &ImageAnalyzer,
    gallery: &Gallery,
    images: Vec<String>,
    stop: impl Fn() -> bool,
) -> usize {
    let mut analyzed_count = 0;

    for relative_path in images {
        if stop() {
            break;
        }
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

        // Build context from available metadata
        let context = build_image_context(gallery, &relative_path).await;

        let result = match analyzer.analyze(image_data, &relative_path, context).await {
            Ok(result) => result,
            Err(e) => {
                // Check if rate limited - stop processing if so
                if e.retry_after_ms().is_some() {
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

    analyzed_count
}

/// Whether this is an image, and not a video, without AI analysis
async fn needs_analysis(gallery: &Gallery, relative_path: &str) -> bool {
    // The model takes pictures. A video would be read whole, fail, and
    // take a place in every batch.
    if tenrankai_video::is_video_path(relative_path) {
        return false;
    }
    // All versions of an image share the metadata of the canonical path.
    let canonical_path = crate::gallery::grouping::canonical_metadata_path(relative_path);
    !matches!(
        gallery.user_metadata_storage.load(&canonical_path).await,
        Ok(Some(metadata)) if metadata.has_ai_analysis()
    )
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
            let subpath = item.path.clone();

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

            if needs_analysis(gallery, &relative_path).await {
                images.push(relative_path);
            }
        }
    }

    Ok(images)
}

/// Get image data for analysis (preferring cached medium size)
async fn get_image_for_analysis(
    gallery: &Gallery,
    relative_path: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    Ok(gallery.image_for_analysis(relative_path).await?)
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
    use crate::{
        config::ImageIndexingMode,
        openai::{OpenAIClient, OpenAIConfig},
        storage::FilesystemStorage,
    };

    /// A client for a server that finds a bridge in every image
    pub(crate) async fn test_client() -> ImageAnalyzer {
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
        let client = OpenAIClient::new(OpenAIConfig {
            api_key: "key".into(),
            api_url,
            rate_limit_ms: 0,
            ..Default::default()
        })
        .unwrap();
        ImageAnalyzer::OpenAI(Box::new(client))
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
    async fn the_tagger_in_the_server_adds_keywords_and_keeps_the_alt_text() {
        let analyzer = crate::image_analyzer::tests::test_tagger();
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]))
            .save(source.path().join("a.png"))
            .unwrap();
        std::fs::write(source.path().join("broken.jpg"), b"image").unwrap();
        let gallery = gallery(source.path(), cache.path(), ImageIndexingMode::Filename).await;
        let storage = &gallery.user_metadata_storage;
        let before = crate::metadata_storage::ImageUserMetadata {
            ai_alt_text: Some("A wall".to_string()),
            ..Default::default()
        };
        storage.save("a.png", &before).await.unwrap();

        let analyzed = analyze_gallery_images(&analyzer, &gallery, "main", 10, || false)
            .await
            .unwrap();
        assert_eq!(analyzed, 1);
        let metadata = storage.load("a.png").await.unwrap().unwrap();
        assert_eq!(metadata.ai_keywords, ["Red"]);
        assert_eq!(metadata.ai_alt_text.as_deref(), Some("A wall"));
    }

    #[tokio::test]
    async fn new_images_are_analyzed_first() {
        let analyzer = crate::image_analyzer::tests::test_tagger();
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let save = |name: &str| {
            image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]))
                .save(source.path().join(name))
                .unwrap();
        };
        save("old.png");
        let gallery =
            Arc::new(gallery(source.path(), cache.path(), ImageIndexingMode::UniqueId).await);
        let galleries = std::collections::HashMap::from([("main".to_string(), gallery.clone())]);
        let has_keywords = async |name: &str| {
            let metadata = gallery.user_metadata_storage.load(name).await.unwrap();
            metadata.is_some_and(|m| m.ai_keywords == ["Red"])
        };

        save("unheard.png");
        gallery.refresh_folder_cache().await.unwrap();
        gallery.new_images.listen();
        gallery.refresh_folder_cache().await.unwrap();
        let wait = std::time::Duration::from_millis(50);
        let nothing_new = tokio::time::timeout(wait, wait_for_new_images(&galleries)).await;
        assert!(nothing_new.is_err());

        save("new.png");
        save("hidden.png");
        std::fs::write(source.path().join("new.mp4"), b"media").unwrap();
        std::fs::write(
            source.path().join("_folder.md"),
            "+++\nhidden_images = [\"hidden.png\"]\n+++\n",
        )
        .unwrap();
        gallery.refresh_folder_cache().await.unwrap();
        wait_for_new_images(&galleries).await;
        run_analysis_batch(&analyzer, &galleries, 10).await.unwrap();
        assert!(!has_keywords("old.png").await);
        analyze_new_images(&analyzer, &galleries).await.unwrap();
        assert!(has_keywords("new.png").await);
        for name in ["old.png", "unheard.png", "hidden.png"] {
            assert!(!has_keywords(name).await, "{name}");
        }
        run_analysis_batch(&analyzer, &galleries, 10).await.unwrap();
        assert!(has_keywords("old.png").await && has_keywords("unheard.png").await);
    }

    #[tokio::test]
    async fn uploads_are_new_images() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let save = |name: &str| {
            image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]))
                .save(source.path().join(name))
                .unwrap();
        };
        save("old.png");
        let gallery =
            Arc::new(gallery(source.path(), cache.path(), ImageIndexingMode::Filename).await);
        gallery.refresh_folder_cache().await.unwrap();
        gallery.new_images.listen();
        // What the upload handler does
        for _ in 0..2 {
            save("upload.png");
            gallery
                .refresh_single_image_metadata("upload.png")
                .await
                .unwrap();
            gallery.refresh_single_folder_cache("").await.unwrap();
        }
        save("copied.png");
        gallery.refresh_folder_cache().await.unwrap();
        assert_eq!(gallery.new_images.take(), ["upload.png", "copied.png"]);

        // They wait until the model is ready, without a try after each other
        let galleries = std::collections::HashMap::from([("main".to_string(), gallery.clone())]);
        gallery.new_images.add(["upload.png".to_string()]);
        let no_model = ImageAnalyzer::Local(crate::image_analyzer::LocalTagger::new(
            crate::image_analyzer::ImageTaggerConfig {
                // Not a directory, so there can't be a model in it
                model_directory: source.path().join("old.png/model"),
                ..Default::default()
            },
        ));
        assert!(run_analysis(&no_model, &galleries, 1).await);
        assert!(has_new_images(&galleries));

        let analyzer = crate::image_analyzer::tests::test_tagger();
        assert!(run_analysis(&analyzer, &galleries, 0).await);
        assert!(!has_new_images(&galleries));
        let metadata = gallery.user_metadata_storage.load("upload.png").await;
        assert_eq!(metadata.unwrap().unwrap().ai_keywords, ["Red"]);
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
                let analyzed = analyze_gallery_images(&client, &gallery, "main", 10, || false)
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
