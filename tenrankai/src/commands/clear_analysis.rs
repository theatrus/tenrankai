use crate::Config;
use crate::config::ConfigStorageLoader;
use crate::gallery::Gallery;
use crate::storage;
use std::sync::Arc;
use tenrankai_config_storage::{ConfigStorageUrl, create_config_storage};
use tracing::debug;

/// Handle the clear-analysis CLI command
pub async fn handle_clear_analysis_command(
    config: Config,
    site_name: String,
    gallery_name: String,
    folder: Option<String>,
    dry_run: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    // Load gallery config from ConfigStorage
    let config_storage_url = config.app.config_storage.ok_or(
        "config_storage is required. Add 'config_storage = \"config.d\"' to [app] section of config.toml.",
    )?;

    let storage_url = ConfigStorageUrl::parse(&config_storage_url)?;
    let storage = create_config_storage(&storage_url).await?;
    let loader = ConfigStorageLoader::new(storage, config.app.cookie_secret.clone());

    let site_config = loader
        .load_site(&site_name)
        .await?
        .ok_or_else(|| format!("Site '{}' not found", site_name))?;

    let gallery_config = site_config
        .galleries
        .as_ref()
        .and_then(|galleries| galleries.iter().find(|g| g.name == gallery_name).cloned())
        .ok_or_else(|| {
            format!(
                "Gallery '{}' not found in site '{}'",
                gallery_name, site_name
            )
        })?;

    let source_storage = storage::create_storage_from_url(&gallery_config.source_directory).await?;
    let cache_storage = storage::create_storage_from_url(&gallery_config.cache_directory).await?;
    let gallery = Arc::new(Gallery::new(
        gallery_config.clone(),
        source_storage,
        cache_storage,
    ));

    // Get list of images with AI analysis (uses gallery's storage-backed metadata)
    let images = collect_images_with_analysis(&gallery, folder.as_deref()).await?;

    if images.is_empty() {
        println!("No images with AI analysis found.");
        return Ok(());
    }

    println!(
        "Found {} images with AI analysis{}",
        images.len(),
        if dry_run { " (dry run)" } else { "" }
    );

    if dry_run {
        println!("\nImages that would have AI analysis cleared:");
        for (i, image_path) in images.iter().enumerate() {
            println!("  {}. {}", i + 1, image_path);
        }
        return Ok(());
    }

    let mut success_count = 0;
    let mut error_count = 0;

    for (i, relative_path) in images.iter().enumerate() {
        println!("[{}/{}] Clearing: {}", i + 1, images.len(), relative_path);

        match clear_single_image_analysis(&gallery, relative_path).await {
            Ok(()) => {
                success_count += 1;
            }
            Err(e) => {
                eprintln!("  Error: {}", e);
                error_count += 1;
            }
        }
    }

    println!("\nClear complete:");
    println!("  Successful: {}", success_count);
    println!("  Errors: {}", error_count);

    Ok(())
}

/// Collect list of images that have AI analysis
async fn collect_images_with_analysis(
    gallery: &Gallery,
    folder: Option<&str>,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut images = Vec::new();

    // The server does this when it starts; a scan only reads the cache
    gallery.refresh_folder_cache().await?;

    // Scan the gallery directory
    let scan_path = folder.unwrap_or("");
    let items = gallery.scan_directory(scan_path).await?;

    // Recursively collect image files with AI analysis
    collect_analyzed_images_recursive(gallery, &items, scan_path, &mut images).await?;

    Ok(images)
}

/// Recursively collect images that have AI analysis
async fn collect_analyzed_images_recursive(
    gallery: &Gallery,
    items: &[crate::gallery::GalleryItem],
    current_path: &str,
    images: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    for item in items {
        if item.is_directory {
            // This is a folder - recursively scan it
            let folder_path = if current_path.is_empty() {
                item.name.clone()
            } else {
                format!("{}/{}", current_path, item.name)
            };

            // Recursively scan subfolder
            if let Ok(sub_items) = gallery.scan_directory(&folder_path).await {
                Box::pin(collect_analyzed_images_recursive(
                    gallery,
                    &sub_items,
                    &folder_path,
                    images,
                ))
                .await?;
            }
        } else {
            // This is an image
            // Not `name`, which is "Image 3" unless images are indexed by filename
            let Some(relative_path) = item.file_path.clone() else {
                continue;
            };

            // Check if it has AI analysis using storage-backed metadata
            // Use canonical path so all versions share metadata
            let canonical_path = crate::gallery::grouping::canonical_metadata_path(&relative_path);
            if let Ok(Some(metadata)) = gallery.user_metadata_storage.load(&canonical_path).await
                && metadata.has_ai_analysis()
            {
                debug!("Found analyzed image: {}", relative_path);
                images.push(relative_path);
            }
        }
    }

    Ok(())
}

/// Clear AI analysis from a single image
async fn clear_single_image_analysis(
    gallery: &Gallery,
    relative_path: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // Use canonical path so all versions share metadata
    let canonical_path = crate::gallery::grouping::canonical_metadata_path(relative_path);

    // Load existing metadata
    let mut metadata = gallery
        .user_metadata_storage
        .load(&canonical_path)
        .await?
        .ok_or("No metadata found for image")?;

    // Clear AI analysis
    metadata.clear_ai_analysis();

    // Save metadata (or delete if empty) using canonical path
    if metadata.is_empty() {
        gallery
            .user_metadata_storage
            .delete(&canonical_path)
            .await?;
    } else {
        gallery
            .user_metadata_storage
            .save(&canonical_path, &metadata)
            .await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::analyze::collect_images_to_analyze, config::ImageIndexingMode,
        storage::FilesystemStorage,
    };

    #[tokio::test]
    async fn commands_find_images_below_the_top_folder() {
        for image_indexing in [ImageIndexingMode::Filename, ImageIndexingMode::UniqueId] {
            let source = tempfile::tempdir().unwrap();
            let cache = tempfile::tempdir().unwrap();
            std::fs::create_dir(source.path().join("album")).unwrap();
            for name in ["clip.mp4", "done.jpg", "new.jpg"] {
                std::fs::write(source.path().join("album").join(name), b"media").unwrap();
            }
            let gallery = Gallery::new(
                crate::GallerySystemConfig {
                    source_directory: source.path().display().to_string(),
                    cache_directory: cache.path().display().to_string(),
                    video: Some(tenrankai_video::VideoSettings::default()),
                    image_indexing,
                    ..Default::default()
                },
                Arc::new(FilesystemStorage::new(source.path())),
                Arc::new(FilesystemStorage::new(cache.path())),
            );
            let mut metadata = crate::metadata_storage::ImageUserMetadata::default();
            metadata.set_ai_analysis(vec!["bridge".into()], "A bridge".into());
            gallery
                .user_metadata_storage
                .save("album/done.jpg", &metadata)
                .await
                .unwrap();

            let new = collect_images_to_analyze(&gallery, None, None, false)
                .await
                .unwrap();
            assert_eq!(new, ["album/new.jpg"]);
            let done = collect_images_with_analysis(&gallery, None).await.unwrap();
            assert_eq!(done, ["album/done.jpg"]);

            clear_single_image_analysis(&gallery, "album/done.jpg")
                .await
                .unwrap();
            let done = collect_images_with_analysis(&gallery, None).await.unwrap();
            assert!(done.is_empty());
        }
    }
}
