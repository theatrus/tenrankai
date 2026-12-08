use crate::config::{GallerySystemConfig, ImageIndexingMode};
use crate::gallery::Gallery;
use crate::storage::FilesystemStorage;
use image::{ImageBuffer, ImageEncoder};
use std::sync::Arc;
use tempfile::TempDir;

// Helper function to create a test gallery
async fn create_test_gallery() -> (Gallery, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let cache_dir = temp_dir.path().join("cache");
    std::fs::create_dir_all(&cache_dir).unwrap();

    let config = GallerySystemConfig {
        name: "test".to_string(),
        source_directory: temp_dir.path().to_string_lossy().to_string(),
        cache_directory: cache_dir.to_string_lossy().to_string(),
        image_indexing: ImageIndexingMode::Filename,
        tiles: Some(crate::config::TileConfig { tile_size: 128 }),
        ..Default::default()
    };

    let source_storage = Arc::new(FilesystemStorage::new(temp_dir.path()));
    let cache_storage = Arc::new(FilesystemStorage::new(cache_dir));
    let gallery = Gallery::new(config, source_storage, cache_storage);

    (gallery, temp_dir)
}

// Create a minimal but valid Display P3 ICC profile for testing
fn create_test_display_p3_profile() -> Vec<u8> {
    // This is a simplified Display P3 profile for testing
    // Real Display P3 profiles are typically 548 bytes
    vec![
        // Profile header (128 bytes)
        0x00, 0x00, 0x02, 0x24, // Profile size (548 bytes)
        b'A', b'P', b'P', b'L', // Preferred CMM type
        0x04, 0x30, 0x00, 0x00, // Profile version 4.3.0
        b'm', b'n', b't', b'r', // Monitor device class
        b'R', b'G', b'B', b' ', // RGB color space
        b'X', b'Y', b'Z', b' ', // PCS (XYZ)
        // Creation date/time (12 bytes)
        0x07, 0xe7, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, b'a', b'c', b's',
        b'p', // Profile signature
        0x00, 0x00, 0x00, 0x00, // Platform signature
        0x00, 0x00, 0x00, 0x00, // Profile flags
        b'A', b'P', b'P', b'L', // Device manufacturer
        0x00, 0x00, 0x00, 0x00, // Device model
        0x00, 0x00, 0x00, 0x00, // Device attributes
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, // Rendering intent: perceptual
        // PCS illuminant (12 bytes) - D65
        0x00, 0x00, 0xf6, 0xd6, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xd3, 0x2d, b'A', b'P', b'P',
        b'L', // Profile creator
        // MD5 fingerprint (16 bytes) - zeros for simplicity
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // Reserved (28 bytes)
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        // Tag table
        0x00, 0x00, 0x00, 0x0A, // Tag count (10 tags for a basic Display P3)
        // Tag directory entries (12 bytes each)
        // 1. 'desc' tag
        b'd', b'e', b's', b'c', 0x00, 0x00, 0x01, 0x4C, // Offset
        0x00, 0x00, 0x00, 0x6E, // Size
        // 2. 'cprt' tag
        b'c', b'p', b'r', b't', 0x00, 0x00, 0x01, 0xBA, // Offset
        0x00, 0x00, 0x00, 0x2C, // Size
        // 3. 'wtpt' tag (white point)
        b'w', b't', b'p', b't', 0x00, 0x00, 0x01, 0xE8, // Offset
        0x00, 0x00, 0x00, 0x14, // Size
        // 4. 'rXYZ' tag (red colorant)
        b'r', b'X', b'Y', b'Z', 0x00, 0x00, 0x01, 0xFC, // Offset
        0x00, 0x00, 0x00, 0x14, // Size
        // 5. 'gXYZ' tag (green colorant)
        b'g', b'X', b'Y', b'Z', 0x00, 0x00, 0x02, 0x10, // Offset
        0x00, 0x00, 0x00, 0x14, // Size
        // 6. 'bXYZ' tag (blue colorant)
        b'b', b'X', b'Y', b'Z', 0x00, 0x00, 0x02, 0x24, // Offset (end of profile)
        0x00, 0x00, 0x00, 0x14, // Size (but this extends past declared size)
        // Padding to reach minimum tag offset
        0, 0, 0, 0, 0, 0, 0, 0, // 'desc' tag data (mluc type)
        b'm', b'l', b'u', b'c', 0x00, 0x00, 0x00, 0x00, // mluc signature
        0x00, 0x00, 0x00, 0x01, // Number of records
        0x00, 0x00, 0x00, 0x0C, // Record size
        b'e', b'n', b'U', b'S', // Language code
        0x00, 0x00, 0x00, 0x1C, // String length
        0x00, 0x00, 0x00, 0x1C, // String offset
        // The actual description string
        0x00, b'D', 0x00, b'i', 0x00, b's', 0x00, b'p', 0x00, b'l', 0x00, b'a', 0x00, b'y', 0x00,
        b' ', 0x00, b'P', 0x00, b'3', 0x00, 0x00, // Padding
        0x00, 0x00,
    ]
}

// Helper function to create a test JPEG with ICC profile
fn create_test_jpeg_with_icc_profile(
    path: &std::path::Path,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    // Create a simple RGB image
    let img = ImageBuffer::from_pixel(width, height, image::Rgb([255u8, 128, 64]));

    // Create a minimal Display P3 ICC profile for testing
    let icc_profile = create_test_display_p3_profile();

    // First save as regular JPEG
    img.save(path)?;

    // Now read it back and inject the ICC profile
    let mut jpeg_data = std::fs::read(path)?;

    // Verify it's a valid JPEG
    if jpeg_data.len() < 4 || jpeg_data[0..2] != [0xFF, 0xD8] {
        return Err("Not a valid JPEG file".into());
    }

    // Find where to insert the APP2 segment (after SOI, before other segments)
    let mut insert_pos = 2; // After SOI marker (0xFF 0xD8)

    // Look for the first segment after SOI - usually APP0 (JFIF) or APP1 (EXIF)
    if jpeg_data.len() > 4 && jpeg_data[2] == 0xFF {
        // There's already a segment here, skip past it
        if jpeg_data[3] >= 0xE0 && jpeg_data[3] <= 0xEF {
            // It's an APP segment, get its length
            if jpeg_data.len() > 6 {
                let segment_length = u16::from_be_bytes([jpeg_data[4], jpeg_data[5]]) as usize;
                insert_pos = 4 + segment_length;
            }
        }
    }

    // Create APP2 segment with ICC profile
    let mut app2_segment = vec![0xFF, 0xE2]; // APP2 marker
    let icc_identifier = b"ICC_PROFILE\0\x01\x01"; // ICC profile identifier
    let segment_data_length = icc_identifier.len() + icc_profile.len();
    let segment_length = segment_data_length + 2; // +2 for length bytes
    app2_segment.extend_from_slice(&(segment_length as u16).to_be_bytes());
    app2_segment.extend_from_slice(icc_identifier);
    app2_segment.extend_from_slice(&icc_profile);

    // Insert the APP2 segment
    jpeg_data.splice(insert_pos..insert_pos, app2_segment);

    // Write back to file
    std::fs::write(path, &jpeg_data)?;

    Ok(icc_profile)
}

#[tokio::test]
async fn test_jpeg_icc_profile_preservation() {
    let (gallery, temp_dir) = create_test_gallery().await;

    // Create a simple JPEG first
    let img = ImageBuffer::from_pixel(100, 100, image::Rgb([255u8, 128, 64]));
    let source_path = temp_dir.path().join("test_source.jpg");
    img.save(&source_path).unwrap();

    // Now add ICC profile to it
    let icc_profile = create_test_display_p3_profile();

    // Use the actual JPEG encoder with ICC profile to create a proper test file
    use image::codecs::jpeg::JpegEncoder;
    let output_path = gallery.source_directory().join("test_icc.jpg");
    let output_file = std::fs::File::create(&output_path).unwrap();
    let mut encoder = JpegEncoder::new_with_quality(output_file, 90);

    // Try to set ICC profile - if it fails, skip the test
    if encoder.set_icc_profile(icc_profile.clone()).is_err() {
        eprintln!("Skipping test - JPEG encoder doesn't support ICC profiles");
        return;
    }

    img.write_with_encoder(encoder).unwrap();

    // Test thumbnail generation preserves ICC profile
    let relative_path = "test_icc.jpg";
    let result = gallery
        .get_resized_image(
            relative_path,
            "thumbnail",
            crate::gallery::image_processing::OutputFormat::Jpeg,
        )
        .await;

    assert!(result.is_ok(), "Failed to resize JPEG: {:?}", result);

    let cache_path = result.unwrap();

    // Check if ICC profile was preserved
    let preserved_icc =
        crate::gallery::image_processing::extract_icc_profile_from_jpeg(&cache_path);
    assert!(
        preserved_icc.is_some(),
        "ICC profile should be preserved in resized JPEG"
    );

    // The profile might be modified by the encoder, so just check it exists and has reasonable size
    let preserved_icc = preserved_icc.unwrap();
    assert!(
        preserved_icc.len() > 100,
        "Preserved ICC profile seems too small: {} bytes",
        preserved_icc.len()
    );
}

#[tokio::test]
async fn test_jpeg_icc_profile_preservation_with_watermark() {
    let (mut gallery, _temp_dir) = create_test_gallery().await;

    // Enable watermarking
    gallery.config.copyright_holder = Some("Test Copyright".to_string());

    // Create a test image
    let img = ImageBuffer::from_pixel(200, 200, image::Rgb([255u8, 128, 64]));
    let icc_profile = create_test_display_p3_profile();

    // Save with ICC profile
    use image::codecs::jpeg::JpegEncoder;
    let output_path = gallery.source_directory().join("test_watermark.jpg");
    let output_file = std::fs::File::create(&output_path).unwrap();
    let mut encoder = JpegEncoder::new_with_quality(output_file, 90);

    // Try to set ICC profile - if it fails, skip the test
    if encoder.set_icc_profile(icc_profile.clone()).is_err() {
        eprintln!("Skipping test - JPEG encoder doesn't support ICC profiles");
        return;
    }

    img.write_with_encoder(encoder).unwrap();

    // Test medium size with watermark
    let relative_path = "test_watermark.jpg";
    let result = gallery
        .get_resized_image(
            relative_path,
            "medium",
            crate::gallery::image_processing::OutputFormat::Jpeg,
        )
        .await;

    assert!(
        result.is_ok(),
        "Failed to resize JPEG with watermark: {:?}",
        result
    );

    let cache_path = result.unwrap();

    // Check if ICC profile was preserved despite watermarking
    let preserved_icc =
        crate::gallery::image_processing::extract_icc_profile_from_jpeg(&cache_path);
    assert!(
        preserved_icc.is_some(),
        "ICC profile should be preserved even with watermark"
    );
}

#[tokio::test]
async fn test_icc_profile_extraction_from_jpeg() {
    let temp_dir = TempDir::new().unwrap();
    let jpeg_path = temp_dir.path().join("test_extract.jpg");

    // Create JPEG with ICC profile
    let original_icc =
        create_test_jpeg_with_icc_profile(&jpeg_path, 50, 50).expect("Failed to create test JPEG");

    // Test extraction
    let extracted_icc = crate::gallery::image_processing::extract_icc_profile_from_jpeg(&jpeg_path);

    assert!(extracted_icc.is_some(), "Failed to extract ICC profile");
    let extracted_icc = extracted_icc.unwrap();

    assert_eq!(
        extracted_icc.len(),
        original_icc.len(),
        "Extracted ICC profile size doesn't match: {} vs {}",
        extracted_icc.len(),
        original_icc.len()
    );

    // Also test profile name extraction
    let profile_name = crate::gallery::image_processing::extract_icc_profile_name(&extracted_icc);
    // Our test profile might not have a proper desc tag, so just verify extraction doesn't crash
    // Real profiles would have names
    if profile_name.is_some() {
        println!("Extracted profile name: {:?}", profile_name);
    }
}

#[tokio::test]
async fn test_hdr_jpeg_serves_gain_maps_in_previews_and_tiles() {
    use axum::body::to_bytes;
    use axum::http::{
        HeaderMap, StatusCode,
        header::{CONTENT_TYPE, VARY},
    };
    use tenrankai_image::formats::jpeg::JpegGainMap;

    let (mut gallery, temp_dir) = create_test_gallery().await;
    let original = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/jpeg-gain-map/paris_exif_xmp_gainmap_bigendian.jpg"
    ));
    gallery.config.pregenerate = Some(crate::config::PregenerateConfig {
        formats: crate::config::PregenerateFormats {
            jpeg: false,
            webp: true,
            avif: false,
        },
        sizes: crate::config::PregenerateSizes {
            thumbnail: true,
            gallery: false,
            medium: false,
            large: false,
        },
        tiles: false,
    });
    let path = "hdr.JPG";
    std::fs::write(temp_dir.path().join(path), original).unwrap();

    // A cached WebP from before HDR support must not be served.
    gallery
        .pregenerate_image_cache(path, &Default::default())
        .await
        .unwrap();
    let cache_files = gallery.load_cache_file_set().await;
    assert!(cache_files.contains(&gallery.generate_cache_filename(
        path,
        "thumbnail",
        "jpg",
        false
    )));
    assert!(
        !cache_files
            .iter()
            .any(|filename| filename.ends_with(".webp"))
    );
    assert!(gallery.update_preview_readiness(path, &cache_files).await);

    let webp_key = gallery.generate_cache_filename(path, "thumbnail", "webp", false);
    std::fs::write(temp_dir.path().join("cache").join(webp_key), b"stale WebP").unwrap();

    for size in ["thumbnail", "tile_0_0@2x"] {
        let response = gallery
            .serve_image(path, Some(size.into()), "image/webp", &HeaderMap::new())
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE], "image/jpeg");
        assert_eq!(response.headers()[VARY], "Accept");
        let jpeg = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(JpegGainMap::decode(&jpeg).is_some());
        let image = image::load_from_memory(&jpeg).unwrap();
        assert!(image.width() < image::load_from_memory(original).unwrap().width());
    }

    #[cfg(feature = "avif")]
    {
        let response = gallery
            .serve_image(
                path,
                Some("thumbnail".into()),
                "image/avif,image/webp",
                &HeaderMap::new(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE], "image/avif");
        let avif = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let (_, info) = tenrankai_image::formats::avif::read_avif_info_from_bytes(&avif).unwrap();
        let gain_map = info.gain_map_info.unwrap();
        assert!(gain_map.gain_map_image.is_some());
        for (actual, expected) in gain_map.max.into_iter().zip([3.5, 3.6, 3.7]) {
            assert!((actual - expected).abs() < 1e-4);
        }
    }

    let response = gallery
        .serve_image(path, None, "image/webp", &HeaderMap::new())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
        original
    );
}
