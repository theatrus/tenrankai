use axum::http::{HeaderValue, StatusCode, header};
use axum_test::TestServer;
use base64::{Engine, engine::general_purpose};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tempfile::TempDir;
use tenrankai::{
    GallerySystemConfig, ImageIndexingMode, StaticConfig, TemplateConfig, create_app,
    site::SiteConfig,
};

const TEST_COOKIE_SECRET: &str = "test-secret-key-for-testing-purposes";

/// Helper to create a test configuration with admin capabilities
fn create_admin_test_config(temp_dir: &TempDir, indexing_mode: ImageIndexingMode) -> SiteConfig {
    let photos_dir = temp_dir.path().join("photos");
    let cache_dir = temp_dir.path().join("cache");

    std::fs::create_dir_all(&photos_dir).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();

    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();

    let galleries = vec![GallerySystemConfig {
        name: "main".to_string(),
        source_directory: photos_dir.to_string_lossy().to_string(),
        cache_directory: cache_dir.join("main").to_string_lossy().to_string(),
        image_indexing: indexing_mode,
        permissions: tenrankai::permissions::PermissionConfig {
            site_admins: Vec::new(),
            public_role: Some("viewer".to_string()),
            default_authenticated_role: Some("viewer".to_string()),
            roles: {
                let mut roles = std::collections::HashMap::new();
                roles.insert(
                    "viewer".to_string(),
                    tenrankai::permissions::Role::new(
                        "viewer".to_string(),
                        tenrankai::permissions::RolePermissions {
                            can_view: true,
                            can_see_hidden: false,
                            ..Default::default()
                        },
                    ),
                );
                roles.insert(
                    "admin".to_string(),
                    tenrankai::permissions::Role::new(
                        "admin".to_string(),
                        tenrankai::permissions::RolePermissions {
                            can_view: true,
                            can_see_hidden: true,
                            owner_access: true,
                            ..Default::default()
                        },
                    ),
                );
                roles
            },
            user_roles: vec![tenrankai::permissions::UserRole::new(
                "testadmin".to_string(),
                vec!["admin".to_string()],
            )],
        },
        ..Default::default()
    }];

    SiteConfig {
        name: "test".to_string(),
        base_url: Some("https://example.com".to_string()),
        cookie_secret: "test-secret-key-for-testing-purposes".to_string(),
        templates: TemplateConfig {
            directories: vec![
                workspace_root
                    .join("templates")
                    .to_string_lossy()
                    .to_string(),
            ],
        },
        static_files: StaticConfig {
            directories: vec![workspace_root.join("static").to_string_lossy().to_string()],
            use_redirects: false,
        },
        galleries: Some(galleries),
        posts: None,
        user_database: None,
        email: None,
        config_storage: None,
        site_admins: Vec::new(),
        hosted_mode: false,
        site_title: None,
        copyright_holder: None,
    }
}

/// Helper to create test images
fn create_test_images(dir: &std::path::Path, count: usize) -> Vec<String> {
    use image::{ImageBuffer, Rgb};

    let mut filenames = Vec::new();
    for i in 0..count {
        let img = ImageBuffer::from_fn(100, 100, |x, y| {
            Rgb([(x * 2) as u8, (y * 2) as u8, (i * 50) as u8])
        });

        let filename = format!("test_{:03}.jpg", i);
        let path = dir.join(&filename);
        img.save(&path).unwrap();
        filenames.push(filename);
    }
    filenames
}

/// Helper to create a folder with hidden images configuration
fn create_folder_with_hidden_images(dir: &std::path::Path, hidden_images: &[&str]) {
    std::fs::create_dir_all(dir).unwrap();

    let hidden_list: Vec<String> = hidden_images.iter().map(|s| format!("\"{}\"", s)).collect();
    let config = format!(
        r#"+++
hidden = false
hidden_images = [{}]
+++"#,
        hidden_list.join(", ")
    );

    std::fs::write(dir.join("_folder.md"), config).unwrap();
}

// ============================================================================
// Hidden Images Tests - Gallery Listing
// ============================================================================

#[tokio::test]
async fn test_hidden_images_not_visible_in_gallery_listing() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);

    // Create test images
    let filenames = create_test_images(photos_dir, 3);

    // Mark one image as hidden
    create_folder_with_hidden_images(photos_dir, &[&filenames[1]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Gallery listing should not show hidden image for unauthenticated users
    let response = server.get("/gallery").await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let html = response.text();
    assert!(html.contains(&filenames[0]), "Should show first image");
    assert!(
        !html.contains(&filenames[1]),
        "Should NOT show hidden image"
    );
    assert!(html.contains(&filenames[2]), "Should show third image");
}

#[tokio::test]
async fn test_hidden_images_in_subfolder() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let subfolder = photos_dir.join("vacation");
    std::fs::create_dir_all(&subfolder).unwrap();

    let filenames = create_test_images(&subfolder, 3);
    create_folder_with_hidden_images(&subfolder, &[&filenames[1]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Gallery listing for subfolder should not show hidden image
    let response = server.get("/gallery/vacation").await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let html = response.text();
    assert!(html.contains(&filenames[0]));
    assert!(!html.contains(&filenames[1])); // Hidden
    assert!(html.contains(&filenames[2]));
}

// ============================================================================
// Hidden Images Tests - Direct Access Blocking
// ============================================================================

#[tokio::test]
async fn test_hidden_image_direct_access_blocked() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);

    let filenames = create_test_images(photos_dir, 3);
    create_folder_with_hidden_images(photos_dir, &[&filenames[1]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Direct access to hidden image should return 404 for unauthenticated users
    let response = server
        .get(&format!("/gallery/detail/{}", filenames[1]))
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::NOT_FOUND,
        "Hidden image should not be accessible"
    );

    // Non-hidden images should still be accessible
    let response = server
        .get(&format!("/gallery/detail/{}", filenames[0]))
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::OK,
        "Non-hidden image should be accessible"
    );
}

#[tokio::test]
async fn test_hidden_image_in_subfolder_direct_access_blocked() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let subfolder = photos_dir.join("vacation");
    std::fs::create_dir_all(&subfolder).unwrap();

    let filenames = create_test_images(&subfolder, 3);
    create_folder_with_hidden_images(&subfolder, &[&filenames[1]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Direct access to hidden image in subfolder should be blocked
    let response = server
        .get(&format!("/gallery/detail/vacation/{}", filenames[1]))
        .await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

// ============================================================================
// Hidden Images Tests - Navigation Filtering
// ============================================================================

#[tokio::test]
async fn test_hidden_images_filtered_from_navigation() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);

    // Create test images: 0, 1 (hidden), 2
    let filenames = create_test_images(photos_dir, 3);
    create_folder_with_hidden_images(photos_dir, &[&filenames[1]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // View image 0, next should be image 2 (skipping hidden image 1)
    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[0]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let next_image = json.get("next_image");
    assert!(next_image.is_some(), "Should have next image");

    let next_path = next_image.unwrap().get("path").unwrap().as_str().unwrap();
    assert!(
        next_path.contains(&filenames[2]),
        "Next image should be test_002.jpg, not hidden test_001.jpg. Got: {}",
        next_path
    );
}

#[tokio::test]
async fn test_prev_navigation_skips_hidden() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);

    // Create test images: 0, 1 (hidden), 2
    let filenames = create_test_images(photos_dir, 3);
    create_folder_with_hidden_images(photos_dir, &[&filenames[1]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // View image 2, prev should be image 0 (skipping hidden image 1)
    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[2]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let prev_image = json.get("prev_image");
    assert!(prev_image.is_some(), "Should have prev image");

    let prev_path = prev_image.unwrap().get("path").unwrap().as_str().unwrap();
    assert!(
        prev_path.contains(&filenames[0]),
        "Prev image should be test_000.jpg, not hidden test_001.jpg. Got: {}",
        prev_path
    );
}

#[tokio::test]
async fn test_first_image_hidden_navigation() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);

    // Create test images: 0 (hidden), 1, 2
    let filenames = create_test_images(photos_dir, 3);
    create_folder_with_hidden_images(photos_dir, &[&filenames[0]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // View image 1, prev should be None (image 0 is hidden)
    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[1]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let prev_image = json.get("prev_image");
    assert!(
        prev_image.is_none() || prev_image.unwrap().is_null(),
        "Should have no prev image when first image is hidden"
    );
}

#[tokio::test]
async fn test_last_image_hidden_navigation() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);

    // Create test images: 0, 1, 2 (hidden)
    let filenames = create_test_images(photos_dir, 3);
    create_folder_with_hidden_images(photos_dir, &[&filenames[2]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // View image 1, next should be None (image 2 is hidden)
    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[1]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let next_image = json.get("next_image");
    assert!(
        next_image.is_none() || next_image.unwrap().is_null(),
        "Should have no next image when last image is hidden"
    );
}

// ============================================================================
// Image Detail API Tests
// ============================================================================

#[tokio::test]
async fn test_image_detail_api_basic() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 3);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[1]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();

    assert!(json.get("image").is_some());
    assert!(json.get("prev_image").is_some());
    assert!(json.get("next_image").is_some());
    assert!(json.get("permissions").is_some());

    // Check navigation
    let prev = json.get("prev_image").unwrap();
    assert!(
        prev.get("path")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("test_000")
    );

    let next = json.get("next_image").unwrap();
    assert!(
        next.get("path")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("test_002")
    );
}

#[tokio::test]
async fn test_image_detail_api_permissions() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[0]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let permissions = json.get("permissions").unwrap();

    // Public viewer role permissions
    assert!(permissions.get("can_view").unwrap().as_bool().unwrap());
    assert!(
        !permissions
            .get("can_see_hidden")
            .unwrap()
            .as_bool()
            .unwrap()
    );
    assert!(!permissions.get("owner_access").unwrap().as_bool().unwrap());
}

// ============================================================================
// Indexing Mode Tests
// ============================================================================

#[tokio::test]
async fn test_filename_indexing_mode() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 3);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Access by filename
    for filename in &filenames {
        let response = server.get(&format!("/gallery/detail/{}", filename)).await;
        assert_eq!(
            response.status_code(),
            StatusCode::OK,
            "Should access image by filename: {}",
            filename
        );
    }
}

// ============================================================================
// Permissions Tests
// ============================================================================

#[tokio::test]
async fn test_folder_permissions_override() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let private_folder = photos_dir.join("private");
    std::fs::create_dir_all(&private_folder).unwrap();

    create_test_images(&private_folder, 2);

    // Set folder to require authentication (no public role)
    let config_content = r#"+++
[permissions]
public_role = "none"
+++"#;
    std::fs::write(private_folder.join("_folder.md"), config_content).unwrap();

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Unauthenticated access should be forbidden or redirect to login
    let response = server.get("/gallery/private").await;
    // Could be 403 Forbidden or 307 redirect to login
    assert!(
        response.status_code() == StatusCode::FORBIDDEN
            || response.status_code() == StatusCode::TEMPORARY_REDIRECT,
        "Private folder should require authentication, got: {}",
        response.status_code()
    );
}

// ============================================================================
// Edge Cases
// ============================================================================

#[tokio::test]
async fn test_nonexistent_image() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let response = server.get("/gallery/detail/nonexistent.jpg").await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_nonexistent_subfolder() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let response = server.get("/gallery/nonexistent-folder").await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_hidden_image_multiple_in_folder() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 5);

    // Hide images 1 and 3
    create_folder_with_hidden_images(photos_dir, &[&filenames[1], &filenames[3]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Gallery listing should only show images 0, 2, 4
    let response = server.get("/gallery").await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let html = response.text();
    assert!(html.contains(&filenames[0]), "Should show image 0");
    assert!(
        !html.contains(&filenames[1]),
        "Should NOT show hidden image 1"
    );
    assert!(html.contains(&filenames[2]), "Should show image 2");
    assert!(
        !html.contains(&filenames[3]),
        "Should NOT show hidden image 3"
    );
    assert!(html.contains(&filenames[4]), "Should show image 4");
}

#[tokio::test]
async fn test_navigation_with_multiple_hidden_images() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 5);

    // Hide images 1 and 2
    create_folder_with_hidden_images(photos_dir, &[&filenames[1], &filenames[2]]);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // View image 0, next should be image 3 (skipping hidden 1 and 2)
    let response = server
        .get(&format!("/api/gallery/main/image/{}", filenames[0]))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let next_image = json.get("next_image");
    assert!(next_image.is_some(), "Should have next image");

    let next_path = next_image.unwrap().get("path").unwrap().as_str().unwrap();
    assert!(
        next_path.contains(&filenames[3]),
        "Next image should be test_003.jpg, skipping hidden test_001.jpg and test_002.jpg. Got: {}",
        next_path
    );
}

// ============================================================================
// Admin API Tests - Helpers
// ============================================================================

/// Create a signed authentication cookie for testing
fn create_auth_cookie(username: &str, secret: &str) -> String {
    type HmacSha256 = Hmac<Sha256>;

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(username.as_bytes());
    let signature = mac.finalize().into_bytes();
    let signature_b64 = general_purpose::URL_SAFE_NO_PAD.encode(signature);
    format!("auth={}:{}", username, signature_b64)
}

/// Helper to create a test user database TOML file
fn create_user_database(temp_dir: &TempDir, users: &[(&str, &str)]) -> String {
    let path = temp_dir.path().join("users.toml");
    let mut content = String::from("[users]\n");

    for (username, email) in users {
        content.push_str(&format!(
            r#"
[users.{}]
email = "{}"
"#,
            username, email
        ));
    }

    std::fs::write(&path, content).unwrap();
    path.to_string_lossy().to_string()
}

/// Helper to create config with user database for admin tests
fn create_admin_config_with_users(temp_dir: &TempDir) -> SiteConfig {
    let mut config = create_admin_test_config(temp_dir, ImageIndexingMode::Filename);
    let user_db = create_user_database(temp_dir, &[("testadmin", "admin@example.com")]);
    config.user_database = Some(user_db);
    config
}

// ============================================================================
// Admin API Tests - Authentication
// ============================================================================

#[tokio::test]
async fn test_admin_api_requires_authentication() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Admin endpoints should require authentication
    let response = server.get("/_admin/api/galleries").await;
    assert_eq!(
        response.status_code(),
        StatusCode::UNAUTHORIZED,
        "Admin API should require authentication"
    );

    let response = server.get("/_admin/api/roles").await;
    assert_eq!(
        response.status_code(),
        StatusCode::UNAUTHORIZED,
        "Admin API should require authentication"
    );
}

#[tokio::test]
async fn test_admin_api_requires_admin_role() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_test_config(&temp_dir, ImageIndexingMode::Filename);

    // Create user database with a regular user (not admin)
    let user_db = create_user_database(&temp_dir, &[("regularuser", "user@example.com")]);
    config.user_database = Some(user_db);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Authenticated but non-admin user should be forbidden
    let cookie = create_auth_cookie("regularuser", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::FORBIDDEN,
        "Non-admin user should be forbidden"
    );
}

#[tokio::test]
async fn test_admin_api_allows_admin_user() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    // Admin user should have access
    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::OK,
        "Admin user should have access"
    );
}

// ============================================================================
// Admin API Tests - Gallery Endpoints
// ============================================================================

#[tokio::test]
async fn test_admin_list_galleries() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let galleries = json.get("galleries").unwrap().as_array().unwrap();
    assert_eq!(galleries.len(), 1);
    assert_eq!(galleries[0].get("name").unwrap().as_str().unwrap(), "main");
}

#[tokio::test]
async fn test_admin_get_gallery() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries/main")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    assert_eq!(json.get("name").unwrap().as_str().unwrap(), "main");
    assert!(json.get("permissions").is_some());
}

#[tokio::test]
async fn test_admin_get_nonexistent_gallery() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries/nonexistent")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

// ============================================================================
// Admin API Tests - Role Endpoints
// ============================================================================

#[tokio::test]
async fn test_admin_list_roles() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/roles")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let roles = json.get("roles").unwrap().as_array().unwrap();

    // Should have built-in roles
    let role_names: Vec<&str> = roles
        .iter()
        .map(|r| r.get("name").unwrap().as_str().unwrap())
        .collect();
    assert!(role_names.contains(&"viewer"));
    assert!(role_names.contains(&"contributor"));
    assert!(role_names.contains(&"admin"));
}

#[tokio::test]
async fn test_admin_get_role() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/roles/viewer")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    assert_eq!(json.get("name").unwrap().as_str().unwrap(), "viewer");
    assert!(json.get("permissions").is_some());
    assert!(json.get("is_builtin").unwrap().as_bool().unwrap());
}

#[tokio::test]
async fn test_admin_get_nonexistent_role() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/roles/nonexistent")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

// ============================================================================
// Admin API Tests - Permission Groups
// ============================================================================

#[tokio::test]
async fn test_admin_list_permission_groups() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/permission-groups")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let groups = json.get("groups").unwrap().as_array().unwrap();
    assert!(!groups.is_empty(), "Should have permission groups");

    // Check that groups have required fields
    for group in groups {
        assert!(group.get("name").is_some());
        assert!(group.get("description").is_some());
        assert!(group.get("permissions").is_some());
    }
}

// ============================================================================
// Admin API Tests - Hide/Unhide Images
// ============================================================================

#[tokio::test]
async fn test_admin_hide_images_api_accepts_json() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 3);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);

    // Test that the endpoint accepts JSON and processes it (even if it returns an error
    // due to missing config storage, it should be a different error than 401/400)
    let hide_request = serde_json::json!({
        "paths": [filenames[1].clone()],
        "hide": true
    });

    let response = server
        .post("/_admin/api/galleries/main/folders/_root/images/hide")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .json(&hide_request)
        .await;

    // The endpoint should accept the request (not 401 or 400)
    // It may return 500 if config storage is not configured, which is expected
    // in this minimal test setup
    assert!(
        response.status_code() != StatusCode::UNAUTHORIZED,
        "Admin should be authenticated"
    );
    assert!(
        response.status_code() != StatusCode::BAD_REQUEST,
        "JSON request should be valid"
    );
}

/// The preview image of a folder is cached for everyone, so it has to follow
/// the folder: whoever looks first, and whatever happens to its images.
#[tokio::test]
async fn test_folder_preview_follows_its_images() {
    const RED: usize = 0;
    const GREEN: usize = 1;
    const BLUE: usize = 2;

    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    let site_dir = temp_dir.path().join("config.d/sites/test");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("site.toml"), "").unwrap();
    config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());

    let photos_dir = temp_dir.path().join("photos");
    let folder = photos_dir.join("trip");
    create_folder_with_hidden_images(&folder, &["blue.jpg"]);
    std::fs::create_dir_all(photos_dir.join("other")).unwrap();
    for (name, channel) in [("red", RED), ("green", GREEN), ("blue", BLUE)] {
        let mut color = [0; 3];
        color[channel] = 255;
        image::RgbImage::from_pixel(100, 100, image::Rgb(color))
            .save(folder.join(format!("{name}.jpg")))
            .unwrap();
    }

    let server = TestServer::new(create_app(config, None).await);
    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let cookie = HeaderValue::from_str(&cookie).unwrap();
    // The colors that are in a preview
    let colors = |bytes: &[u8]| {
        let preview = image::load_from_memory(bytes).unwrap().to_rgb8();
        [RED, GREEN, BLUE].map(|channel| {
            preview
                .pixels()
                .any(|p| p[channel] > 200 && p.0.iter().filter(|&&value| value < 60).count() == 2)
        })
    };
    let trip = "/api/gallery/main/composite/trip";
    let images = "/_admin/api/galleries/main/folders/trip/images";

    // Made for an admin, who sees hidden images, and then shown to visitors
    let made = server
        .get(trip)
        .add_header(header::COOKIE, cookie.clone())
        .await;
    assert_eq!(colors(made.as_bytes()), [true, true, false]);
    assert_eq!(server.get(trip).await.as_bytes(), made.as_bytes());

    server
        .post(&format!("{images}/hide"))
        .add_header(header::COOKIE, cookie.clone())
        .json(&serde_json::json!({"paths": ["trip/blue.jpg"], "hide": false}))
        .await
        .assert_status_ok();
    assert_eq!(
        colors(server.get(trip).await.as_bytes()),
        [true, true, true]
    );

    server
        .delete("/_admin/api/galleries/main/images")
        .add_header(header::COOKIE, cookie.clone())
        .json(&serde_json::json!({"paths": ["trip/red.jpg"]}))
        .await
        .assert_status_ok();
    assert_eq!(
        colors(server.get(trip).await.as_bytes()),
        [false, true, true]
    );

    server
        .post(&format!("{images}/move"))
        .add_header(header::COOKIE, cookie.clone())
        .json(&serde_json::json!({"paths": ["trip/green.jpg"], "target_folder": "other"}))
        .await
        .assert_status_ok();
    assert_eq!(
        colors(server.get(trip).await.as_bytes()),
        [false, false, true]
    );
    let other = server.get("/api/gallery/main/composite/other").await;
    assert_eq!(colors(other.as_bytes()), [false, true, false]);
}

#[tokio::test]
async fn test_admin_hide_images_requires_auth() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    let filenames = create_test_images(photos_dir, 3);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let hide_request = serde_json::json!({
        "paths": [filenames[1].clone()],
        "hide": true
    });

    // Without authentication
    let response = server
        .post("/_admin/api/galleries/main/folders/_root/images/hide")
        .json(&hide_request)
        .await;

    assert_eq!(
        response.status_code(),
        StatusCode::UNAUTHORIZED,
        "Hide API should require authentication"
    );
}

// ============================================================================
// Admin API Tests - User Role Validation
// ============================================================================

#[tokio::test]
async fn test_admin_gallery_permissions_include_user_roles() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries/main")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let permissions = json.get("permissions").unwrap();
    let user_roles = permissions.get("user_roles").unwrap().as_array().unwrap();

    // Should include our testadmin user
    let has_testadmin = user_roles
        .iter()
        .any(|ur| ur.get("username").unwrap().as_str().unwrap() == "testadmin");
    assert!(has_testadmin, "Should include testadmin in user_roles");
}

#[tokio::test]
async fn test_admin_gallery_permissions_include_roles() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);

    let photos_dir = std::path::Path::new(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_test_images(photos_dir, 1);

    let app = create_app(config, None).await;
    let server = TestServer::new(app);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let response = server
        .get("/_admin/api/galleries/main")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);

    let json: serde_json::Value = response.json();
    let permissions = json.get("permissions").unwrap();
    let roles = permissions.get("roles").unwrap().as_object().unwrap();

    // Should include our configured roles
    assert!(roles.contains_key("viewer"), "Should have viewer role");
    assert!(roles.contains_key("admin"), "Should have admin role");
}

// ============================================================================
// Tag Pages
// ============================================================================

fn set_viewer_permissions(
    config: &mut SiteConfig,
    set: impl Fn(&mut tenrankai::permissions::RolePermissions),
) {
    let gallery = &mut config.galleries.as_mut().unwrap()[0];
    set(&mut gallery
        .permissions
        .roles
        .get_mut("viewer")
        .unwrap()
        .permissions);
}

fn create_tagged_images(photos_dir: &std::path::Path, folders: &[(&str, &str)]) {
    use image::{ImageBuffer, Rgb};

    for (path, tags) in folders {
        let path = photos_dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        ImageBuffer::from_pixel(20, 20, Rgb([10u8, 20, 30]))
            .save(&path)
            .unwrap();
        std::fs::write(path.with_extension("toml"), format!("tags = [{tags}]\n")).unwrap();
    }
}

#[tokio::test]
async fn test_tag_page_only_shows_images_the_visitor_may_see() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    set_viewer_permissions(&mut config, |p| p.can_see_tags = true);
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_tagged_images(
        &photos_dir,
        &[
            ("root.jpg", "\"Sea\""),
            ("other.jpg", "\"seaside\""),
            ("trip/beach.jpg", "\"sea\", \"sand\""),
            ("trip/secret.jpg", "\"sea\""),
            ("private/vault.jpg", "\"sea\", \"vaulted\""),
            ("private/deep/cellar.jpg", "\"sea\""),
            ("unlisted/attic.jpg", "\"sea\""),
        ],
    );
    create_folder_with_hidden_images(&photos_dir.join("trip"), &["secret.jpg"]);
    std::fs::write(
        photos_dir.join("private/_folder.md"),
        "+++\n[permissions]\npublic_role = \"none\"\n+++\n",
    )
    .unwrap();
    std::fs::write(
        photos_dir.join("unlisted/_folder.md"),
        "+++\nhidden = true\n+++\n",
    )
    .unwrap();

    let server = TestServer::new(create_app(config, None).await);

    let response = server.get("/gallery/_tag/SEA").await;
    assert_eq!(response.status_code(), StatusCode::OK);
    let html = response.text();
    assert!(html.contains("root.jpg"));
    assert!(html.contains("beach.jpg"));
    for name in ["other", "secret", "vault", "cellar", "attic"] {
        assert!(!html.contains(&format!("{name}.jpg")), "{name} is shown");
    }

    let response = server.get("/gallery/_tag/vaulted").await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let html = server
        .get("/gallery/_tag/sea")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await
        .text();
    assert!(html.contains("secret.jpg"));
    assert!(html.contains("root.jpg"));
}

#[tokio::test]
async fn test_visitors_need_permission_to_see_tags() {
    for (can_read_metadata, can_see_tags) in [(true, false), (false, true)] {
        let temp_dir = TempDir::new().unwrap();
        let mut config = create_admin_config_with_users(&temp_dir);
        set_viewer_permissions(&mut config, |p| {
            p.can_read_metadata = can_read_metadata;
            p.can_see_tags = can_see_tags;
        });
        let photos_dir =
            std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
        create_tagged_images(&photos_dir, &[("root.jpg", "\"sea\"")]);
        std::fs::write(
            photos_dir.join("root.toml"),
            "tags = [\"sea\"]\nhighlighted = true\n",
        )
        .unwrap();
        let server = TestServer::new(create_app(config, None).await);

        let status = server.get("/gallery/_tag/sea").await.status_code();
        assert_eq!(status == StatusCode::OK, can_see_tags);

        if can_see_tags {
            let json: serde_json::Value =
                server.get("/api/gallery/main/image/root.jpg").await.json();
            let metadata = &json["image"]["user_metadata"];
            assert_eq!(metadata["tags"], serde_json::json!(["sea"]));
            assert_eq!(metadata["highlighted"], false);
        }
    }
}

#[tokio::test]
async fn test_saved_tags_are_normalized_and_found_at_once() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    set_viewer_permissions(&mut config, |p| p.can_see_tags = true);
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_tagged_images(&photos_dir, &[("root.jpg", "\"sea\"")]);
    let server = TestServer::new(create_app(config, None).await);
    assert_eq!(
        server.get("/gallery/_tag/sea").await.status_code(),
        StatusCode::OK
    );

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let nasty = "</script><b>\"x\"";
    let json: serde_json::Value = server
        .put("/api/gallery/main/metadata/root.jpg")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .json(&serde_json::json!({ "tags": [" Black & White", "black & white", "", nasty] }))
        .await
        .json();
    assert_eq!(
        json["metadata"]["tags"],
        serde_json::json!(["black & white", nasty])
    );

    assert_eq!(
        server.get("/gallery/_tag/sea").await.status_code(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        server
            .get("/gallery/_tag/black%20%26%20white")
            .await
            .status_code(),
        StatusCode::OK
    );
    for url in [
        "/gallery/_tag/%3C%2Fscript%3E%3Cb%3E%22x%22",
        "/gallery/detail/root.jpg",
    ] {
        let response = server.get(url).await;
        assert_eq!(response.status_code(), StatusCode::OK);
        assert!(!response.text().contains("</script><b>"), "{url}");
    }
}

#[tokio::test]
async fn test_tag_page_shows_ai_keywords_only_where_the_visitor_may_see_them() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    set_viewer_permissions(&mut config, |p| p.can_see_tags = true);
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    // The root has can_see_tags alone, "analyzed" has can_see_ai_analysis alone.
    create_tagged_images(
        &photos_dir,
        &[
            ("root-tag.jpg", "\"sea\""),
            ("root-keyword.jpg", ""),
            ("root-boat.jpg", ""),
            ("analyzed/other-tag.jpg", "\"sea\""),
            ("analyzed/other-keyword.jpg", ""),
        ],
    );
    for (path, keyword) in [
        ("root-keyword.toml", "Sea"),
        ("root-boat.toml", "boat"),
        ("analyzed/other-keyword.toml", "Sea"),
    ] {
        std::fs::write(
            photos_dir.join(path),
            format!("ai_keywords = [\"{keyword}\"]\n"),
        )
        .unwrap();
    }
    std::fs::write(
        photos_dir.join("analyzed/_folder.md"),
        r#"+++
[permissions]
public_role = "analyst"

[permissions.roles.analyst]
name = "analyst"

[permissions.roles.analyst.permissions]
can_view = true
can_see_ai_analysis = true
+++
"#,
    )
    .unwrap();

    let server = TestServer::new(create_app(config, None).await);
    let response = server.get("/gallery/_tag/sea").await;
    assert_eq!(response.status_code(), StatusCode::OK);
    let html = response.text();
    for (name, shown) in [
        ("root-tag", true),
        ("root-keyword", false),
        ("other-tag", false),
        ("other-keyword", true),
    ] {
        assert_eq!(html.contains(&format!("{name}.jpg")), shown, "{name}");
    }

    // A page that isn't there must not tell that an image has the keyword.
    let response = server.get("/gallery/_tag/boat").await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);

    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let html = server
        .get("/gallery/_tag/sea")
        .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
        .await
        .text();
    for name in ["root-tag", "root-keyword", "other-tag", "other-keyword"] {
        assert!(html.contains(&format!("{name}.jpg")), "{name}");
    }
}

#[tokio::test]
async fn test_changing_a_folder_keeps_its_other_settings() {
    const FOLDER: &str = r#"+++
hidden = false
astro = true
hide_faces = { style = "mosaic", check_first = false }
hidden_images = ["test_001.jpg", "test_002.jpg"]
sort_order = "filename"

[permissions]
public_role = "PUBLIC_ROLE"

[permissions.roles.guest]
name = "guest"
permissions = { can_view = true, can_see_technical_details = true }

[[permissions.user_roles]]
username = "friend"
roles = ["guest"]
+++
# Trip
"#;
    let mut lost = Vec::new();
    for (action, public_role) in ["nothing", "share", "save", "hide", "move"]
        .into_iter()
        .flat_map(|action| [(action, "viewer"), (action, "none")])
    {
        let temp_dir = TempDir::new().unwrap();
        let mut config = create_admin_config_with_users(&temp_dir);
        let storage = temp_dir.path().join("config.d");
        let site_dir = storage.join("sites/test");
        std::fs::create_dir_all(site_dir.join("galleries")).unwrap();
        std::fs::write(site_dir.join("site.toml"), "").unwrap();
        std::fs::write(
            site_dir.join("galleries/main.toml"),
            "name = \"main\"\nurl_prefix = \"/gallery\"\nsource_directory = \"photos\"\ncache_directory = \"cache\"\n",
        )
        .unwrap();
        config.config_storage = Some(storage.display().to_string());

        let photos_dir = temp_dir.path().join("photos");
        for folder in ["trip", "other"] {
            std::fs::create_dir_all(photos_dir.join(folder)).unwrap();
        }
        create_test_images(&photos_dir.join("trip"), 4);
        let file = photos_dir.join("trip/_folder.md");
        std::fs::write(&file, FOLDER.replace("PUBLIC_ROLE", public_role)).unwrap();

        let server = TestServer::new(create_app(config, None).await);
        let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
        let cookie = HeaderValue::from_str(&cookie).unwrap();
        let folder = "/_admin/api/sites/test/galleries/main/folders/trip";
        let images = "/_admin/api/galleries/main/folders/trip/images";
        let request = match action {
            "share" => server
                .post(&format!("{folder}/share"))
                .json(&serde_json::json!({"email": "new@example.com", "role": "viewer"})),
            "save" => {
                let mut form: serde_json::Value = server
                    .get(folder)
                    .add_header(header::COOKIE, cookie.clone())
                    .await
                    .json();
                // The admin page doesn't send these back
                form.as_object_mut().unwrap().remove("hidden_images");
                server.put(folder).json(&form)
            }
            "hide" => server
                .post(&format!("{images}/hide"))
                .json(&serde_json::json!({"paths": ["trip/test_000.jpg"], "hide": true})),
            "nothing" => server.get(folder),
            _ => server.post(&format!("{images}/move")).json(
                &serde_json::json!({"paths": ["trip/test_002.jpg"], "target_folder": "other"}),
            ),
        };
        let response = request.add_header(header::COOKIE, cookie).await;
        assert_eq!(
            response.status_code(),
            StatusCode::OK,
            "{action}: {}",
            response.text()
        );

        let saved = std::fs::read_to_string(&file).unwrap();
        for setting in [
            "astro = true",
            "hide_faces",
            "mosaic",
            "test_001.jpg",
            "sort_order = \"filename\"",
            "roles.guest]",
            "can_see_technical_details = true",
            "friend",
            "# Trip",
        ] {
            if !saved.contains(setting) {
                lost.push(format!("{action} loses {setting}"));
            }
        }
        for (image, expected) in [
            ("test_001.jpg", StatusCode::NOT_FOUND),
            (
                "test_003.jpg",
                if public_role == "none" {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::OK
                },
            ),
        ] {
            let status = server
                .get(&format!("/gallery/image/trip/{image}?size=thumbnail"))
                .await
                .status_code();
            if status != expected {
                lost.push(format!(
                    "{action} with public_role {public_role}: visitors get {status} for {image}"
                ));
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

/// Such a file may be there to keep the folder private.
#[tokio::test]
async fn test_folder_with_broken_settings_is_closed_to_visitors() {
    const PRIVATE: &str = "+++\n[permissions]\npublic_role = \"none\"\n";
    for (settings, admin_can_change) in [
        (format!("{PRIVATE}max_columns = \n+++\n"), false),
        (format!("{PRIVATE}unknown = 1\n+++\n"), false),
        (PRIVATE.to_string(), false),
        // Older versions of the admin area wrote roles without a name
        (
            format!(
                "{PRIVATE}[permissions.roles.guest]\npermissions = {{ can_view = true }}\n+++\n"
            ),
            true,
        ),
    ] {
        let temp_dir = TempDir::new().unwrap();
        let mut config = create_admin_config_with_users(&temp_dir);
        let site_dir = temp_dir.path().join("config.d/sites/test");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(site_dir.join("site.toml"), "").unwrap();
        config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());
        let trip = temp_dir.path().join("photos/trip");
        std::fs::create_dir_all(trip.join("day")).unwrap();
        create_test_images(&trip, 1);
        create_test_images(&trip.join("day"), 1);
        std::fs::write(trip.join("_folder.md"), &settings).unwrap();
        let server = TestServer::new(create_app(config, None).await);
        let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
        let cookie = HeaderValue::from_str(&cookie).unwrap();

        for image in ["trip/test_000.jpg", "trip/day/test_000.jpg"] {
            let image = format!("/gallery/image/{image}?size=thumbnail");
            let visitor = server.get(&image).await.status_code();
            assert_eq!(visitor, StatusCode::NOT_FOUND, "{image} {settings}");
            let admin = server
                .get(&image)
                .add_header(header::COOKIE, cookie.clone());
            assert_eq!(admin.await.status_code(), StatusCode::OK, "{settings}");
        }
        let hide = server
            .post("/_admin/api/galleries/main/folders/trip/images/hide")
            .add_header(header::COOKIE, cookie)
            .json(&serde_json::json!({"paths": ["trip/test_000.jpg"], "hide": true}))
            .await;
        assert_eq!(hide.status_code() == StatusCode::OK, admin_can_change);
        let saved = std::fs::read_to_string(trip.join("_folder.md")).unwrap();
        assert_eq!(saved != settings, admin_can_change);
    }
}

#[tokio::test]
async fn test_top_folder_follows_its_own_permissions() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos = temp_dir.path().join("photos");
    std::fs::create_dir_all(photos.join("open")).unwrap();
    create_test_images(&photos, 1);
    create_test_images(&photos.join("open"), 1);
    std::fs::write(
        photos.join("_folder.md"),
        "+++\n[permissions]\npublic_role = \"none\"\n+++\n",
    )
    .unwrap();
    std::fs::write(
        photos.join("open/_folder.md"),
        "+++\n[permissions]\npublic_role = \"viewer\"\n+++\n",
    )
    .unwrap();
    let server = TestServer::new(create_app(config, None).await);

    for url in [
        "/gallery",
        "/gallery/image/test_000.jpg?size=thumbnail",
        "/gallery/detail/test_000.jpg",
        "/api/gallery/main/data",
        "/api/gallery/main/image/test_000.jpg",
    ] {
        let status = server.get(url).await.status_code();
        assert!(!status.is_success(), "{url}: {status}");
    }
    server
        .get("/gallery/image/open/test_000.jpg?size=thumbnail")
        .await
        .assert_status_ok();
    server
        .get("/api/gallery/main/data")
        .add_header(header::COOKIE, admin_cookie())
        .await
        .assert_status_ok();
}

fn admin_cookie() -> HeaderValue {
    HeaderValue::from_str(&create_auth_cookie("testadmin", TEST_COOKIE_SECRET)).unwrap()
}

#[tokio::test]
async fn test_all_files_of_a_hidden_image_are_hidden() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    set_viewer_permissions(&mut config, |p| {
        p.can_read_metadata = true;
        p.can_see_versions = true;
        p.can_download_raw = true;
        p.can_download_gallery = true;
        p.can_add_comments = true;
    });
    let site_dir = temp_dir.path().join("config.d/sites/test");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("site.toml"), "").unwrap();
    config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());

    let photos = temp_dir.path().join("photos");
    for folder in ["trip/__versions", "other"] {
        std::fs::create_dir_all(photos.join(folder)).unwrap();
    }
    let trip = photos.join("trip");
    create_test_images(&trip, 2);
    for copy in ["test_000_v2.jpg", "__versions/test_000_v3.jpg"] {
        std::fs::copy(trip.join("test_000.jpg"), trip.join(copy)).unwrap();
    }
    for raw in ["test_000.cr2", "test_001.cr2"] {
        std::fs::write(trip.join(raw), b"raw").unwrap();
    }
    std::fs::write(
        trip.join("_folder.md"),
        "+++\nhidden_images = [\"test_000.jpg\"]\n+++\n",
    )
    .unwrap();
    let server = TestServer::new(create_app(config, None).await);

    let image_urls = |image: &str| {
        [
            format!("/gallery/image/trip/{image}?size=thumbnail"),
            format!("/gallery/detail/trip/{image}"),
            format!("/api/gallery/main/image/trip/{image}"),
            format!("/api/gallery/main/metadata/trip/{image}"),
        ]
    };
    let raw_url = |image: &str| format!("/gallery/_raw/trip/{image}");
    for image in [
        "test_000.jpg",
        "test_000_v2.jpg",
        "__versions/test_000_v3.jpg",
    ] {
        for url in image_urls(image) {
            let status = server.get(&url).await.status_code();
            assert_eq!(status, StatusCode::NOT_FOUND, "{url}");
            let shown = server
                .get(&url)
                .add_header(header::COOKIE, admin_cookie())
                .await;
            assert_eq!(shown.status_code(), StatusCode::OK, "{url} for an admin");
        }
    }
    server
        .get(&raw_url("test_000.cr2"))
        .await
        .assert_status_not_found();
    for url in image_urls("test_001.jpg") {
        server.get(&url).await.assert_status_ok();
    }
    server
        .get(&raw_url("test_001.cr2"))
        .await
        .assert_status_ok();

    for url in [
        "/api/gallery/main/data",
        "/api/gallery/main/data/trip",
        "/api/gallery/main/preview",
        "/gallery",
        "/gallery/trip",
        "/sitemap.xml",
    ] {
        let response = server.get(url).await;
        response.assert_status_ok();
        let text = response.text();
        assert!(!text.contains("test_000"), "{url}: {text}");
    }
    let zip = server
        .get("/gallery/_download/trip?include_versions=true")
        .await;
    zip.assert_status_ok();
    let zip = String::from_utf8_lossy(zip.as_bytes()).to_string();
    assert!(zip.contains("test_001") && !zip.contains("test_000"));

    // A copy stays hidden, and the images that were there stay as they were
    let response = server
        .post("/_admin/api/galleries/main/folders/trip/images/copy")
        .add_header(header::COOKIE, admin_cookie())
        .json(&serde_json::json!({
            "paths": ["trip/test_000_v2.jpg", "trip/test_001.jpg"],
            "target_folder": "other"
        }))
        .await;
    response.assert_status_ok();
    assert_eq!(response.json::<serde_json::Value>()["copied_count"], 2);
    for (image, expected) in [
        ("test_000_v2.jpg", StatusCode::NOT_FOUND),
        ("test_001.jpg", StatusCode::OK),
    ] {
        let url = format!("/gallery/image/other/{image}?size=thumbnail");
        assert_eq!(server.get(&url).await.status_code(), expected, "{url}");
    }
}

#[tokio::test]
async fn test_deleted_images_leave_nothing_behind() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    let site_dir = temp_dir.path().join("config.d/sites/test");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("site.toml"), "").unwrap();
    config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());
    let photos = temp_dir.path().join("photos");
    for image in ["a.jpg", "b.jpg", "b_v2.jpg", "c.jpg", "e.jpg"] {
        create_tagged_images(&photos, &[(&format!("trip/{image}"), "")]);
    }
    let sidecars = ["a.jpg.md", "a.xmp", "b.jpg.md", "c.xmp", "e.md"];
    for file in sidecars
        .iter()
        .chain(&["c.cr2", "clip.mp4", "clip.mp4.toml"])
    {
        std::fs::write(photos.join("trip").join(file), "").unwrap();
    }
    // From an image that was deleted before
    std::fs::write(photos.join("trip/old.toml"), "").unwrap();
    std::fs::remove_file(photos.join("trip/b_v2.toml")).unwrap();
    let server = TestServer::new(create_app(config, None).await);
    let delete = async |files: &[&str]| {
        let paths: Vec<_> = files.iter().map(|file| format!("trip/{file}")).collect();
        let response = server
            .delete("/_admin/api/galleries/main/images")
            .add_header(header::COOKIE, admin_cookie())
            .json(&serde_json::json!({"paths": paths}))
            .await;
        assert_eq!(response.json::<serde_json::Value>()["success"], true);
        files_in(&photos.join("trip"))
    };
    let delete_folder = async || {
        let response = server
            .delete("/_admin/api/galleries/main/folders/trip")
            .add_header(header::COOKIE, admin_cookie())
            .await;
        (response.status_code().as_u16(), response.text())
    };

    // The other version of b and the RAW file of c still need the details
    let left = delete(&["a.jpg", "b_v2.jpg", "c.jpg", "clip.mp4"]).await;
    let expected = [
        "b.jpg", "b.jpg.md", "b.toml", "c.cr2", "c.toml", "c.xmp", "e.jpg", "e.md", "e.toml",
        "old.toml",
    ];
    assert_eq!(left, expected);
    let (status, message) = delete_folder().await;
    assert_eq!(status, 400);
    assert!(message.contains("b.jpg") && message.contains("c.cr2"));
    assert!(!message.contains(".toml") && photos.join("trip/old.toml").exists());

    std::fs::remove_file(photos.join("trip/c.cr2")).unwrap();
    let left = delete(&["b.jpg", "e.jpg"]).await;
    assert_eq!(left, ["c.toml", "c.xmp", "old.toml"]);
    let (status, message) = delete_folder().await;
    assert_eq!(status, 200, "{message}");
    assert!(!photos.join("trip").exists());
}

fn files_in(folder: &std::path::Path) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    files
}

#[tokio::test]
async fn test_versions_go_along_when_an_image_is_moved_or_copied() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    let site_dir = temp_dir.path().join("config.d/sites/test");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("site.toml"), "").unwrap();
    config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());

    let photos = temp_dir.path().join("photos");
    let trip = photos.join("trip");
    for folder in ["trip/__versions", "taken/__versions", "moved", "copied"] {
        std::fs::create_dir_all(photos.join(folder)).unwrap();
    }
    create_test_images(&trip, 2);
    for (file, content) in [
        ("trip/__versions/test_000_v1.jpg", "old"),
        ("trip/__versions/test_000_v1.toml", "tags = [\"a\"]"),
        ("trip/__versions/test_000_v1.jpg.md", "caption"),
        ("trip/__versions/test_001_v1.jpg", "not moved"),
        ("taken/__versions/test_000_v1.jpg", "of another image"),
    ] {
        std::fs::write(photos.join(file), content).unwrap();
    }
    let server = TestServer::new(create_app(config, None).await);
    let transfer = async |what: &str, from: &str, to: &str| -> serde_json::Value {
        let path = match from {
            "_root" => "test_000.jpg".to_string(),
            folder => format!("{folder}/test_000.jpg"),
        };
        server
            .post(&format!(
                "/_admin/api/galleries/main/folders/{from}/images/{what}"
            ))
            .add_header(header::COOKIE, admin_cookie())
            .json(&serde_json::json!({"paths": [path], "target_folder": to}))
            .await
            .json()
    };
    let content = |file: &str| std::fs::read_to_string(photos.join(file)).ok();
    let version = |folder: &str| content(&format!("{folder}/__versions/test_000_v1.jpg"));
    let old = Some("old".to_string());

    let response = transfer("copy", "trip", "copied").await;
    assert_eq!(response["errors"], serde_json::json!([]));
    assert_eq!(
        (version("trip"), version("copied")),
        (old.clone(), old.clone())
    );

    // Neither the image nor its versions replace anything
    for what in ["copy", "move"] {
        let response = transfer(what, "trip", "taken").await;
        assert_eq!(response["success"], false, "{what}");
        assert_eq!(version("taken").as_deref(), Some("of another image"));
        assert!(!photos.join("taken/test_000.jpg").exists());
        assert!(trip.join("test_000.jpg").exists() && version("trip") == old);
    }

    for (from, to) in [("trip", "moved"), ("moved", "_root"), ("_root", "moved")] {
        let response = transfer("move", from, to).await;
        assert_eq!(response["errors"], serde_json::json!([]), "{from} to {to}");
    }
    assert_eq!((version("trip"), version("moved")), (None, old));
    for sidecar in ["test_000_v1.toml", "test_000_v1.jpg.md"] {
        let sidecar = format!("__versions/{sidecar}");
        assert!(!trip.join(&sidecar).exists() && !photos.join(&sidecar).exists());
        assert!(photos.join("moved").join(&sidecar).exists());
        assert!(photos.join("copied").join(&sidecar).exists());
    }
    assert!(content("trip/__versions/test_001_v1.jpg").is_some());
}

#[tokio::test]
async fn test_new_image_title_is_not_hidden_by_the_browser_cache() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    create_test_images(&temp_dir.path().join("photos"), 1);
    let server = TestServer::new(create_app(config, None).await);
    let url = "/api/gallery/main/image/test_000.jpg";
    let as_admin = || server.get(url).add_header(header::COOKIE, admin_cookie());

    let before = as_admin().await;
    assert!(before.json::<serde_json::Value>()["image"]["title"].is_null());
    let cache_control = before.header(header::CACHE_CONTROL);
    assert!(cache_control.to_str().unwrap().contains("no-store"));

    server
        .put("/api/gallery/main/image-description/test_000.jpg")
        .add_header(header::COOKIE, admin_cookie())
        .json(&serde_json::json!({"title": "New title", "description": ""}))
        .await
        .assert_status_ok();
    let after = as_admin().await.json::<serde_json::Value>();
    assert_eq!(after["image"]["title"], "New title");

    let visitor = server.get(url).await;
    assert_eq!(visitor.header(header::CACHE_CONTROL), "private, max-age=60");
}

#[tokio::test]
async fn test_a_renamed_folder_takes_only_its_own_files_along() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    let site_dir = temp_dir.path().join("config.d/sites/test");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("site.toml"), "").unwrap();
    config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());

    let photos = temp_dir.path().join("photos");
    let write = |file: &str, content: &str| {
        let path = photos.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    let files = [
        "_folder.md",
        "a.jpg",
        "a.toml",
        "trip.jpg",
        "__versions/a_v1.jpg",
        "day 1/b.jpg",
    ];
    for file in files {
        write(&format!("trip/{file}"), &format!("+++\n+++\n{file}"));
    }
    write("a.jpg", "in the top folder");
    write("taken/c.jpg", "in another folder");
    let server = TestServer::new(create_app(config, None).await);
    let rename = async |from: &str, to: &str| {
        server
            .post(&format!("/_admin/api/galleries/main/folders/{from}/rename"))
            .add_header(header::COOKIE, admin_cookie())
            .json(&serde_json::json!({"new_name": to}))
            .await
            .status_code()
    };
    let content = |file: &str| std::fs::read_to_string(photos.join(file)).unwrap_or_default();

    assert_eq!(rename("trip", "taken").await, 400);
    assert_eq!(rename("missing", "found").await, 404);
    assert_eq!(rename("trip", "holiday").await, 200);
    for file in files {
        let moved = content(&format!("holiday/{file}"));
        assert_eq!(moved, format!("+++\n+++\n{file}"), "{file}");
    }
    assert!(!photos.join("trip").exists());
    assert_eq!(content("a.jpg"), "in the top folder");
    assert_eq!(content("taken/c.jpg"), "in another folder");
}

/// Whatever a rename leaves behind must stay as private as it was
#[cfg(unix)]
#[tokio::test]
async fn test_a_failed_folder_rename_keeps_the_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    let site_dir = temp_dir.path().join("config.d/sites/test");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("site.toml"), "").unwrap();
    config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());

    let photos = temp_dir.path().join("photos");
    let private = "+++\n[permissions]\npublic_role = \"none\"\n+++\n";
    for file in ["trip/_folder.md", "trip/a.jpg", "trip/day/b.jpg"] {
        let path = photos.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, private).unwrap();
    }
    let mode = |file: &str, mode: u32| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(photos.join(file), mode).unwrap();
    };
    mode("trip/a.jpg", 0o000);
    if std::fs::read(photos.join("trip/a.jpg")).is_ok() {
        return; // as root, nothing fails
    }
    let server = TestServer::new(create_app(config, None).await);
    let rename = async || {
        server
            .post("/_admin/api/galleries/main/folders/trip/rename")
            .add_header(header::COOKIE, admin_cookie())
            .json(&serde_json::json!({"new_name": "holiday"}))
            .await
            .status_code()
    };
    let exists = |file: &str| photos.join(file).exists();

    assert_eq!(rename().await, 500);
    assert!(exists("trip/_folder.md") && exists("trip/a.jpg") && exists("trip/day/b.jpg"));
    assert!(!exists("holiday"));

    mode("trip/a.jpg", 0o644);
    mode("trip/day", 0o555);
    assert_eq!(rename().await, 500);
    mode("trip/day", 0o755);
    assert!(exists("trip/day/b.jpg") && exists("trip/_folder.md"));
    assert!(!exists("trip/a.jpg"));
    assert!(exists("holiday/_folder.md") && exists("holiday/a.jpg"));
}

#[tokio::test]
async fn test_renamed_images_have_a_new_address_and_stay_hidden() {
    for indexing in [ImageIndexingMode::Filename, ImageIndexingMode::UniqueId] {
        let temp_dir = TempDir::new().unwrap();
        let mut config = create_admin_config_with_users(&temp_dir);
        config.galleries.as_mut().unwrap()[0].image_indexing = indexing;
        let site_dir = temp_dir.path().join("config.d/sites/test");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(site_dir.join("site.toml"), "").unwrap();
        config.config_storage = Some(temp_dir.path().join("config.d").display().to_string());

        let trip = temp_dir.path().join("photos/trip");
        std::fs::create_dir_all(&trip).unwrap();
        create_test_images(&trip, 2);
        std::fs::write(
            trip.join("_folder.md"),
            "+++\nhidden_images = [\"test_001.jpg\"]\n+++\n",
        )
        .unwrap();
        let server = TestServer::new(create_app(config, None).await);
        // The images as an admin sees them, by path: what the page sends
        let images = async || -> Vec<String> {
            let folder = server
                .get("/api/gallery/main/data/trip")
                .add_header(header::COOKIE, admin_cookie())
                .await;
            folder.json::<serde_json::Value>()["images"]
                .as_array()
                .unwrap()
                .iter()
                .map(|image| image["path"].as_str().unwrap().to_string())
                .collect()
        };
        let status = async |path: &str, admin: bool| {
            let path = path.replace(' ', "%20");
            let mut request = server.get(&format!("/gallery/_image/{path}/thumbnail"));
            if admin {
                request = request.add_header(header::COOKIE, admin_cookie());
            }
            request.await.status_code()
        };

        let rename = "/_admin/api/galleries/main/images/rename";
        for path in images().await {
            let hidden = status(&path, false).await == StatusCode::NOT_FOUND;
            let new_name = if hidden { "Quiet bay" } else { "Pier" };
            let request = serde_json::json!({"path": path, "new_name": new_name});
            server
                .post(rename)
                .json(&request)
                .await
                .assert_status_unauthorized();
            let response = server
                .post(rename)
                .add_header(header::COOKIE, admin_cookie())
                .json(&request)
                .await;
            response.assert_status_ok();
            let response = response.json::<serde_json::Value>();
            let new_path = response["path"].as_str().unwrap();
            assert_ne!(new_path, path);
            assert!(images().await.contains(&new_path.to_string()));
            assert_eq!(status(&path, true).await, StatusCode::NOT_FOUND);
            assert_eq!(status(new_path, true).await, StatusCode::OK);
            let expected = if hidden {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            };
            assert_eq!(status(new_path, false).await, expected);

            let again = server
                .post(rename)
                .add_header(header::COOKIE, admin_cookie())
                .json(&serde_json::json!({"path": new_path, "new_name": "a/b"}))
                .await;
            again.assert_status_bad_request();
        }
        assert!(trip.join("Pier.jpg").exists() && trip.join("Quiet bay.jpg").exists());
        assert_eq!(images().await.len(), 2);
    }
}

// ============================================================================
// Search
// ============================================================================

#[tokio::test]
async fn test_search_only_counts_what_the_visitor_may_see() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    // Visitors see neither tags nor AI keywords in the root, and tags in "tagged".
    config.galleries.as_mut().unwrap()[0].search = true;
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_tagged_images(
        &photos_dir,
        &[
            ("plain.jpg", "\"anna\""),
            ("tagged/pier.jpg", "\"anna\", \"boats\""),
            ("tagged/hidden.jpg", "\"boats\""),
            ("tagged/deep/sail.jpg", ""),
            ("private/vault.jpg", "\"boats\""),
            ("private/open/shelf.jpg", ""),
        ],
    );
    std::fs::write(photos_dir.join("plain.md"), "# A Boat\n\nIn the harbor").unwrap();
    let folder = |hidden: &str, title: &str| {
        format!(
            r#"+++
{hidden}
[permissions]
public_role = "tags"

[permissions.roles.tags]
name = "tags"

[permissions.roles.tags.permissions]
can_view = true
can_see_tags = true
+++
{title}
"#
        )
    };
    for (path, text) in [
        ("_folder.md", "# Everything".to_string()),
        (
            "tagged/_folder.md",
            folder("hidden_images = [\"hidden.jpg\"]", "# Summer Trip"),
        ),
        ("private/open/_folder.md", folder("", "# Shelves")),
        (
            "private/_folder.md",
            "+++\n[permissions]\npublic_role = \"none\"\n+++\n# Secret".to_string(),
        ),
    ] {
        std::fs::write(photos_dir.join(path), text).unwrap();
    }
    std::fs::write(
        photos_dir.join("tagged/deep/sail.toml"),
        "ai_keywords = [\"boat\"]\n",
    )
    .unwrap();

    let server = TestServer::new(create_app(config, None).await);
    let names = ["plain", "pier", "hidden", "sail", "vault", "shelf"];
    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let search = async |query: &str, admin: bool| {
        let mut request = server.get("/gallery/_search").add_query_param("q", query);
        if admin {
            request = request.add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        }
        let response = request.await;
        assert_eq!(response.status_code(), StatusCode::OK, "{query}");
        let html = response.text();
        let found: Vec<_> = names
            .into_iter()
            .filter(|name| html.contains(&format!("{name}.jpg")))
            .collect();
        found
    };

    for (query, visitor, admin) in [
        (
            "boat",
            vec!["plain", "pier"],
            vec!["plain", "pier", "hidden", "sail", "vault"],
        ),
        // The tag that a visitor can't see doesn't count beside the caption.
        ("boat anna", vec!["pier"], vec!["plain", "pier"]),
        ("HARB", vec!["plain"], vec!["plain"]),
        ("arbor", vec![], vec![]),
        // Folder titles, also of the folders above
        (
            "summer",
            vec!["pier", "sail"],
            vec!["pier", "hidden", "sail"],
        ),
        ("trip pier", vec!["pier"], vec!["pier"]),
        ("secret", vec![], vec!["vault", "shelf"]),
        ("shelves", vec!["shelf"], vec!["shelf"]),
        ("everything", vec![], vec![]),
        ("jpg", vec![], vec![]),
        ("  ,", vec![], vec![]),
    ] {
        assert_eq!(search(query, false).await, visitor, "{query}, visitor");
        assert_eq!(search(query, true).await, admin, "{query}, admin");
    }

    let nasty = "</script><b>\"x\"";
    let response = server
        .get("/gallery/_search")
        .add_query_param("q", nasty)
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);
    let html = response.text();
    assert!(!html.contains("</script><b>"));
    assert!(html.contains(r#"value="&lt;/script&gt;&lt;b&gt;&quot;x&quot;""#));
    for url in ["/gallery", "/gallery/tagged", "/gallery/_tag/boats"] {
        let html = server.get(url).await.text();
        assert!(html.contains("gallery-search"), "{url}");
    }
}

#[tokio::test]
async fn test_search_by_type() {
    use image::{Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};

    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    let gallery = &mut config.galleries.as_mut().unwrap()[0];
    gallery.search = true;
    gallery.video = Some(Default::default());
    let photos_dir = std::path::PathBuf::from(&gallery.source_directory);
    create_tagged_images(
        &photos_dir,
        &[
            ("boat.jpg", ""),
            ("pier.JPEG", ""),
            ("still.gif", ""),
            ("type.png", ""),
        ],
    );
    let file = std::fs::File::create(photos_dir.join("moving-boat.gif")).unwrap();
    let frame = |color| Frame::new(RgbaImage::from_pixel(20, 20, Rgba(color)));
    GifEncoder::new(file)
        .encode_frames([frame([255, 0, 0, 255]), frame([0, 0, 255, 255])])
        .unwrap();
    std::fs::write(photos_dir.join("boat.dng"), "raw").unwrap();
    std::fs::write(photos_dir.join("clip.mp4"), "video").unwrap();

    let server = TestServer::new(create_app(config, None).await);
    let names = [
        "boat.jpg",
        "clip.mp4",
        "moving-boat.gif",
        "pier.JPEG",
        "still.gif",
        "type.png",
    ];
    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    let search = async |query: &str, admin: bool| {
        let mut request = server.get("/gallery/_search").add_query_param("q", query);
        if admin {
            request = request.add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        }
        let html = request.await.text();
        let found = names.into_iter().filter(|name| html.contains(name));
        found.collect::<Vec<_>>()
    };

    // The rescan that reads the images doesn't run here, but their pages do.
    for name in ["moving-boat.gif", "still.gif"] {
        let page = server.get(&format!("/gallery/detail/{name}")).await;
        assert_eq!(page.status_code(), StatusCode::OK, "{name}");
    }

    let gifs = vec!["moving-boat.gif", "still.gif"];
    for (query, expected) in [
        ("type:gif", gifs.clone()),
        ("TYPE:GIF", gifs),
        ("type:gif type:animated", vec!["moving-boat.gif"]),
        ("type:animated", vec!["moving-boat.gif"]),
        ("boat type:jpg", vec!["boat.jpg"]),
        ("type:jpeg", vec!["boat.jpg", "pier.JPEG"]),
        ("type:video", vec!["clip.mp4"]),
        ("type:image type:mp4", vec![]),
        ("type:nothing", vec![]),
        ("type:", vec!["type.png"]),
        ("type", vec!["type.png"]),
    ] {
        assert_eq!(search(query, false).await, expected, "{query}");
    }
    // Only people who may download RAW files know which images have one.
    for query in ["type:raw", "type:dng"] {
        assert_eq!(search(query, true).await, ["boat.jpg"], "{query}");
        assert!(search(query, false).await.is_empty(), "{query}");
    }
}

#[tokio::test]
async fn test_edit_button_only_where_there_is_something_to_edit() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_tagged_images(&photos_dir, &[("trips/2024/beach.jpg", "")]);
    std::fs::create_dir_all(photos_dir.join("empty")).unwrap();
    std::fs::write(photos_dir.join("empty/_folder.md"), "").unwrap();
    let server = TestServer::new(create_app(config, None).await);
    let cookie = create_auth_cookie("testadmin", TEST_COOKIE_SECRET);
    for (folder, shown) in [("empty", false), ("trips", true), ("trips/2024", true)] {
        let html = server
            .get(&format!("/gallery/{folder}"))
            .add_header(header::COOKIE, HeaderValue::from_str(&cookie).unwrap())
            .await
            .text();
        assert!(html.contains("new-dropdown-mount"), "{folder}");
        assert_eq!(html.contains("manage-images-btn"), shown, "{folder}");
    }
}

#[tokio::test]
async fn test_search_leaves_out_filenames_that_are_not_shown() {
    use tenrankai::config::ImageIndexingMode;

    for (mode, shown) in [
        (ImageIndexingMode::Filename, true),
        (ImageIndexingMode::UniqueId, false),
        (ImageIndexingMode::Sequence, false),
    ] {
        let temp_dir = TempDir::new().unwrap();
        let mut config = create_admin_config_with_users(&temp_dir);
        let gallery = &mut config.galleries.as_mut().unwrap()[0];
        gallery.search = true;
        gallery.image_indexing = mode;
        let photos_dir = std::path::PathBuf::from(&gallery.source_directory);
        create_tagged_images(&photos_dir, &[("birthday.jpg", "")]);
        let server = TestServer::new(create_app(config, None).await);
        let html = server.get("/gallery/_search?q=birth").await.text();
        assert_eq!(!html.contains("Nothing found"), shown, "{mode:?}");
    }
}

#[tokio::test]
async fn test_search_finds_accents_and_stops_at_500_images() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    config.galleries.as_mut().unwrap()[0].search = true;
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    // Accents the way macOS stores them, as separate characters
    create_tagged_images(
        &photos_dir,
        &[
            ("Zu\u{308}rich.jpg", ""),
            ("Cafe\u{301}/cup.jpg", ""),
            ("many.jpg", ""),
            ("many boats/0.jpg", ""),
        ],
    );
    let boats = photos_dir.join("many boats");
    for i in 1..500 {
        std::fs::copy(boats.join("0.jpg"), boats.join(format!("{i}.jpg"))).unwrap();
    }
    let server = TestServer::new(create_app(config, None).await);
    let search = async |query: &str| {
        let request = server.get("/gallery/_search").add_query_param("q", query);
        request.await.text()
    };

    for query in ["zürich", "ZU\u{308}R"] {
        assert!(search(query).await.contains("rich.jpg"), "{query}");
    }
    assert!(search("café").await.contains("cup.jpg"));

    for (query, note) in [("boats", false), ("many", true)] {
        let html = search(query).await;
        let shown = html.matches(r#""media_kind":"image""#).count();
        assert_eq!(shown, 500, "{query}");
        assert_eq!(
            html.contains("The first 500 of 501 matches."),
            note,
            "{query}"
        );
    }
}

#[tokio::test]
async fn test_search_in_a_folder() {
    let temp_dir = TempDir::new().unwrap();
    let mut config = create_admin_config_with_users(&temp_dir);
    config.galleries.as_mut().unwrap()[0].search = true;
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_tagged_images(
        &photos_dir,
        &[
            ("boat.jpg", ""),
            ("a & b/boat 1.jpg", ""),
            ("a & b/deep/boat 2.jpg", ""),
            ("a & b/deep/er/boat 3.jpg", ""),
            ("a & b/deep/er/lone.jpg", ""),
            ("a & bc/boat 4.jpg", ""),
            ("private/boat 5.jpg", ""),
            ("private/open/boat 6.jpg", ""),
        ],
    );
    for (path, text) in [
        ("a & b/_folder.md", "# Sea <b>".to_string()),
        (
            "private/_folder.md",
            "+++\n[permissions]\npublic_role = \"none\"\n+++\n# Secret".to_string(),
        ),
        (
            "private/open/_folder.md",
            r#"+++
[permissions]
public_role = "viewer"

[permissions.roles.viewer]
name = "viewer"
permissions = { can_view = true }
+++
# Shelves
"#
            .to_string(),
        ),
    ] {
        std::fs::write(photos_dir.join(path), text).unwrap();
    }

    let server = TestServer::new(create_app(config, None).await);
    let search = async |query: &str, within: &str| {
        let response = server
            .get("/gallery/_search")
            .add_query_param("q", query)
            .add_query_param("in", within)
            .await;
        assert_eq!(response.status_code(), StatusCode::OK);
        // Windows checks out the templates with other line ends.
        response.text().replace("\r\n", "\n")
    };
    let links = |html: &str| -> Vec<(String, String)> {
        html.split(r#"<a href="/gallery/_search?q="#)
            .skip(1)
            .map(|link| {
                let (url, rest) = link.split_once(r#"" class="filter-btn">"#).unwrap();
                let (text, _) = rest.split_once("</span>").unwrap();
                let text = text.replace(r#"<span class="filter-count">"#, "");
                (url.to_string(), text)
            })
            .collect()
    };
    let link = |url: &str, text: &str| (url.to_string(), text.to_string());

    let html = search("boat", "").await;
    assert!(html.contains("6 matches\n") && !html.contains("in this folder"));
    assert!(!html.contains(r#"name="in""#));
    assert_eq!(
        links(&html),
        [
            link("boat&amp;in=a%20%26%20b", "Sea &lt;b&gt; 3"),
            link("boat&amp;in=a%20%26%20bc", "a &amp; bc 1"),
            link("boat&amp;in=private%2Fopen", "Shelves 1"),
        ]
    );

    let html = search("boat", "a & b").await;
    assert!(html.contains("3 matches in this folder"));
    assert!(html.contains(r#"name="in" value="a &amp; b""#));
    assert!(html.contains(r#"<a href="/gallery/a & b" class="nav-link">Sea &lt;b&gt;</a>"#));
    assert!(!html.contains("boat 4") && !html.contains("Sea <b>"));
    assert_eq!(
        links(&html),
        [
            link("boat", "Whole gallery 6"),
            link("boat&amp;in=a%20%26%20b%2Fdeep", "deep 2"),
        ]
    );

    // All in one folder, where there is nothing more to choose
    let html = search("lone", "").await;
    assert!(html.contains("1 match\n"));
    assert_eq!(links(&html), []);

    let html = search("lone", "a & bc").await;
    assert!(html.contains("Nothing found."));
    assert_eq!(links(&html), [link("lone", "Whole gallery 1")]);

    // A folder that the visitor can't view is like one that doesn't exist.
    for within in ["private", "nowhere"] {
        let html = search("boat", within).await;
        assert!(html.contains("6 matches\n"), "{within}");
        assert!(!html.contains(r#"name="in""#), "{within}");
        assert!(!html.contains("Secret"), "{within}");
    }

    let html = server.get("/gallery/a%20%26%20b").await.text();
    assert!(html.contains(r#"name="in" value="a &amp; b""#));
    let html = server.get("/gallery").await.text();
    assert!(!html.contains(r#"name="in""#));
}

#[tokio::test]
async fn test_search_is_off_by_default() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos_dir =
        std::path::PathBuf::from(&config.galleries.as_ref().unwrap()[0].source_directory);
    create_tagged_images(&photos_dir, &[("boat.jpg", "")]);
    let server = TestServer::new(create_app(config, None).await);
    let response = server.get("/gallery/_search?q=boat").await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
    let html = server.get("/gallery").await.text();
    assert!(html.contains("boat.jpg") && !html.contains("gallery-search"));
}

#[tokio::test]
async fn test_move_a_folder_and_ask_before_more_people_can_see_it() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos = temp_dir.path().join("photos");
    let write = |file: &str, content: &str| {
        let path = photos.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    let role = |role: &str| format!("+++\n[permissions]\npublic_role = \"{role}\"\n+++\n");
    write("private/_folder.md", &role("none"));
    write("secret/_folder.md", &role("none"));
    write("hidden/_folder.md", "+++\nhidden = true\n+++\n");
    write("faces/_folder.md", "+++\nhide_faces = true\n+++\n");
    let check_first = "+++\n[hide_faces]\ncheck_first = true\n+++\n";
    write("checked/_folder.md", check_first);
    write("checked too/_folder.md", check_first);
    write("private/open/_folder.md", &role("viewer"));
    write("private/closed/_folder.md", &role("none"));
    let folders = [
        "open/trip",
        "private/trip a/day 1",
        "private/open/sub",
        "private/closed/sub",
        "hidden/x",
        "faces/y",
        "checked/z",
    ];
    for folder in folders {
        create_tagged_images(&photos, &[(&format!("{folder}/a.jpg"), "")]);
    }
    let server = TestServer::new(create_app(config, None).await);
    let move_folder = async |from: &str, to: &str, confirmed: bool| {
        let from = urlencoding::encode(from);
        let response = server
            .post(&format!("/_admin/api/galleries/main/folders/{from}/move"))
            .add_header(header::COOKIE, admin_cookie())
            .json(&serde_json::json!({"target_folder": to, "confirmed": confirmed}))
            .await;
        (response.status_code().as_u16(), response.text())
    };
    let visitor_sees = async |folder: &str| {
        let page = server.get(&format!("/gallery/{}", folder.replace(' ', "%20")));
        page.await.status_code() == 200
    };
    let exists = |file: &str| photos.join(file).exists();

    assert_eq!(move_folder("_root", "open", false).await.0, 400);
    assert_eq!(move_folder("open", "open", false).await.0, 400);
    assert_eq!(move_folder("open", "open/trip", false).await.0, 400);
    assert_eq!(move_folder("open/trip", "open", false).await.0, 400);
    assert_eq!(move_folder("open/trip", "missing", false).await.0, 404);
    assert_eq!(move_folder("missing", "open", false).await.0, 404);
    let visitor = server
        .post("/_admin/api/galleries/main/folders/open%2Ftrip/move")
        .json(&serde_json::json!({"target_folder": "_root"}))
        .await;
    assert!(visitor.status_code().is_client_error() || visitor.status_code().is_redirection());
    assert!(exists("open/trip/a.jpg"));

    // More people could see these
    assert!(!visitor_sees("private/trip a/day 1").await);
    for (folder, reason) in [
        ("private/trip a", "More people"),
        ("hidden/x", "listed"),
        ("faces/y", "faces"),
    ] {
        let (status, message) = move_folder(folder, "open", false).await;
        assert_eq!(status, 428, "{folder}: {message}");
        assert!(message.contains(reason), "{folder}: {message}");
        assert!(exists(folder), "{folder}");
    }

    // Images that wait for an owner's check, with and without covered faces
    let unchecked = "Images that no owner has checked";
    let (status, message) = move_folder("checked/z", "faces", false).await;
    assert_eq!(status, 428, "{message}");
    assert!(message.contains(unchecked) && !message.contains("covered"));
    let (status, message) = move_folder("checked/z", "open", false).await;
    assert_eq!(status, 428, "{message}");
    assert!(message.contains(unchecked) && message.contains("covered"));
    assert_eq!(move_folder("checked/z", "checked too", false).await.0, 200);
    assert_eq!(move_folder("faces/y", "checked too", false).await.0, 200);

    // These stay as they are: into another private folder, and with
    // permissions of their own
    assert_eq!(move_folder("private/trip a", "secret", false).await.0, 200);
    assert!(!visitor_sees("secret/trip a/day 1").await);
    assert_eq!(move_folder("private/closed", "_root", false).await.0, 200);
    assert!(!visitor_sees("closed/sub").await);
    assert_eq!(move_folder("private/open", "open", false).await.0, 200);
    assert!(visitor_sees("open/open/sub").await);

    assert_eq!(move_folder("secret/trip a", "open", true).await.0, 200);
    assert!(visitor_sees("open/trip a/day 1").await);
    assert!(exists("open/trip a/day 1/a.jpg") && !exists("secret/trip a"));

    // A public folder that goes into a private one is private at once
    assert_eq!(move_folder("open/trip", "private", false).await.0, 200);
    assert!(!visitor_sees("private/trip").await && !visitor_sees("open/trip").await);

    write("secret/trip/b.jpg", "");
    let (status, message) = move_folder("private/trip", "secret", false).await;
    assert_eq!(status, 400, "{message}");
    assert!(message.contains("already exists") && exists("private/trip/a.jpg"));
}

#[tokio::test]
async fn test_an_upload_that_is_complete_gets_its_place_after_a_restart() {
    use tenrankai::storage::{ChunkedUpload, FilesystemStorage};
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos = temp_dir.path().join("photos");
    create_tagged_images(&photos, &[("trip/a.jpg", "")]);
    let image = std::fs::read(photos.join("trip/a.jpg")).unwrap();
    // The server stopped after the last part
    let storage = FilesystemStorage::new(&photos);
    let id = storage
        .create_upload("trip/b.jpg", image.len() as u64, None)
        .await
        .unwrap();
    storage
        .append_chunk(&id, 0, image.clone().into())
        .await
        .unwrap();

    let server = TestServer::new(create_app(config, None).await);
    let ask = async || {
        server
            .method(axum::http::Method::HEAD, &format!("/_upload/main/{id}"))
            .add_header(header::COOKIE, admin_cookie())
            .add_header("Tus-Resumable", "1.0.0")
            .await
    };
    let response = ask().await;
    response.assert_status_ok();
    assert_eq!(
        response.header("Upload-Offset"),
        image.len().to_string().as_str()
    );
    assert_eq!(std::fs::read(photos.join("trip/b.jpg")).unwrap(), image);
    assert!(ask().await.status_code().is_client_error());
}

#[tokio::test]
async fn test_a_copy_that_is_not_complete_cannot_be_seen() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos = temp_dir.path().join("photos");
    create_tagged_images(&photos, &[("trip/a.jpg", "")]);
    let part = "trip/.tenrankai-new-CM5TwB";
    std::fs::copy(photos.join("trip/a.jpg"), photos.join(part)).unwrap();

    let server = TestServer::new(create_app(config, None).await);
    let ask = async |address: String| {
        (server.get(&address))
            .add_header(header::COOKIE, admin_cookie())
            .await
    };
    let folder = ask("/api/gallery/main/data/trip".into()).await.text();
    assert!(folder.contains("a.jpg"), "{folder}");
    assert!(!folder.contains("tenrankai-new"), "{folder}");

    ask("/gallery/image/trip/a.jpg".into())
        .await
        .assert_status_ok();
    ask("/gallery/detail/trip/a.jpg".into())
        .await
        .assert_status_ok();

    let missing = "trip/.tenrankai-new-nobody";
    for (before, after) in [
        ("/gallery/image/", ""),
        ("/gallery/image/", "?size=thumbnail"),
        ("/gallery/image/", "?size=large"),
        ("/gallery/_image/", ""),
        ("/gallery/_download/", ""),
        ("/gallery/_raw/", ""),
        ("/gallery/detail/", ""),
        ("/api/gallery/main/image/", ""),
        ("/api/gallery/main/metadata/", ""),
    ] {
        let response = ask(format!("{before}{part}{after}")).await;
        let nothing = ask(format!("{before}{missing}{after}")).await;
        assert_eq!(response.status_code(), nothing.status_code(), "{before}");
        assert_eq!(
            response.text().replace(part, missing),
            nothing.text(),
            "{before}"
        );
    }
}

#[tokio::test]
async fn shared_caches_keep_nothing_that_a_signed_in_person_gets() {
    let temp_dir = TempDir::new().unwrap();
    let config = create_admin_config_with_users(&temp_dir);
    let photos = temp_dir.path().join("photos");
    create_test_images(&photos, 1);
    let private = photos.join("private");
    std::fs::create_dir_all(&private).unwrap();
    create_test_images(&private, 1);
    std::fs::write(
        private.join("_folder.md"),
        "+++\n[permissions]\npublic_role = \"none\"\n+++\n",
    )
    .unwrap();
    let server = TestServer::new(create_app(config, None).await);
    let cookie =
        HeaderValue::from_str(&create_auth_cookie("testadmin", TEST_COOKIE_SECRET)).unwrap();
    let picture = "/gallery/_image/private/test_000.jpg/thumbnail";

    for path in [
        picture,
        "/gallery/_image/test_000.jpg/thumbnail",
        "/api/gallery/main/data/private",
        "/api/gallery/main/data",
        "/api/gallery/main/composite/private",
        "/gallery/private",
        "/gallery",
    ] {
        let response = server
            .get(path)
            .add_header(header::COOKIE, cookie.clone())
            .await;
        assert_eq!(response.status_code(), StatusCode::OK, "{path}");
        let caching = response.header(header::CACHE_CONTROL);
        let caching = caching.to_str().unwrap();
        assert!(
            !caching.contains("public")
                && (caching.contains("private") || caching.contains("no-store")),
            "{path}: {caching}"
        );
    }

    let response = server
        .get(picture)
        .add_header(header::COOKIE, cookie.clone())
        .await;
    let etag = response.header(header::ETAG);
    let response = server
        .get(picture)
        .add_header(header::COOKIE, cookie)
        .add_header(header::IF_NONE_MATCH, etag)
        .await;
    assert_eq!(response.status_code(), StatusCode::NOT_MODIFIED);
    let caching = response.header(header::CACHE_CONTROL);
    assert!(caching.to_str().unwrap().starts_with("private"));

    let response = server.get("/gallery/_image/test_000.jpg/thumbnail").await;
    let caching = response.header(header::CACHE_CONTROL);
    assert!(caching.to_str().unwrap().starts_with("public"));
    let response = server.get(picture).await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}
