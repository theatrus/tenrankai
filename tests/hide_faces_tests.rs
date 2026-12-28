use axum::http::{HeaderValue, StatusCode, header};
use axum_test::{TestResponse, TestServer};
use base64::{Engine, engine::general_purpose};
use hmac::{Hmac, KeyInit, Mac};
use image::{DynamicImage, GenericImageView, imageops::FilterType};
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::HashMap;
use tempfile::TempDir;
use tenrankai::permissions::{PermissionConfig, Role, RolePermissions, UserRole};
use tenrankai::{
    GallerySystemConfig, ImageIndexingMode, StaticConfig, TemplateConfig, create_app,
    site::SiteConfig,
};
use tenrankai_faces::HideFaces;

const SECRET: &str = "test-secret-key-for-testing-purposes";
const FACE: &[u8] = include_bytes!("../tenrankai-faces/testdata/face.jpg");
/// Where the face is, as (left, top, right, bottom) in the 512 pixel image
const FACE_AT: (u32, u32, u32, u32) = (180, 70, 265, 170);

async fn server(directory: &TempDir, hide_faces: Option<HideFaces>) -> TestServer {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let photos = directory.path().join("photos");
    std::fs::create_dir_all(photos.join("album")).unwrap();
    std::fs::write(photos.join("album/face.jpg"), FACE).unwrap();
    std::fs::write(photos.join("face.jpg"), FACE).unwrap();
    let users = directory.path().join("users.toml");
    std::fs::write(&users, "[users.owner]\nemail = \"owner@example.com\"\n").unwrap();
    let role = |name: &str, owner_access| {
        let permissions = RolePermissions {
            can_view: true,
            can_read_metadata: true,
            can_download_medium: true,
            can_download_large: true,
            can_download_original: true,
            can_download_gallery: true,
            can_download_raw: true,
            can_use_tile_zoom: true,
            owner_access,
            ..Default::default()
        };
        (name.to_string(), Role::new(name.to_string(), permissions))
    };
    let gallery = GallerySystemConfig {
        name: "main".into(),
        source_directory: photos.display().to_string(),
        cache_directory: directory.path().join("cache").display().to_string(),
        image_indexing: ImageIndexingMode::Filename,
        tiles: serde_json::from_value(json!({ "tile_size": 256 })).unwrap(),
        hide_faces,
        permissions: PermissionConfig {
            site_admins: vec![],
            public_role: Some("viewer".into()),
            default_authenticated_role: Some("viewer".into()),
            roles: HashMap::from([role("viewer", false), role("owner", true)]),
            user_roles: vec![UserRole::new("owner".into(), vec!["owner".into()])],
        },
        ..Default::default()
    };
    let app = create_app(
        SiteConfig {
            name: "test".into(),
            base_url: Some("https://example.com".into()),
            cookie_secret: SECRET.into(),
            templates: TemplateConfig {
                directories: vec![root.join("templates").display().to_string()],
            },
            static_files: StaticConfig {
                directories: vec![root.join("static").display().to_string()],
                use_redirects: false,
            },
            galleries: Some(vec![gallery]),
            posts: None,
            user_database: Some(users.display().to_string()),
            email: None,
            config_storage: None,
            site_admins: vec![],
            hosted_mode: false,
            site_title: None,
            copyright_holder: None,
        },
        None,
    )
    .await;
    TestServer::new(app)
}

fn owner_cookie() -> HeaderValue {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(b"owner");
    let signature = general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    HeaderValue::from_str(&format!("auth=owner:{signature}")).unwrap()
}

fn image_of(response: &TestResponse) -> DynamicImage {
    assert_eq!(response.status_code(), StatusCode::OK);
    image::load_from_memory(response.as_bytes()).unwrap()
}

/// How much the face differs from the one in the original, from 0 to 255
fn change_in_face(image: &DynamicImage) -> f32 {
    let original = image::load_from_memory(FACE).unwrap();
    let image = image.resize_exact(512, 512, FilterType::Triangle);
    let (left, top, right, bottom) = FACE_AT;
    let mut sum = 0.0;
    for y in top..bottom {
        for x in left..right {
            let (a, b) = (original.get_pixel(x, y), image.get_pixel(x, y));
            sum += (0..3).map(|c| a[c].abs_diff(b[c]) as f32).sum::<f32>() / 3.0;
        }
    }
    sum / ((right - left) * (bottom - top)) as f32
}

fn is_hidden(image: &DynamicImage) -> bool {
    let change = change_in_face(image);
    assert!(!(8.0..12.0).contains(&change), "unclear: {change}");
    change > 10.0
}

const FACES: &str = "/api/gallery/main/faces/album/face.jpg";
const UNCOVERED: &str = "/api/gallery/main/uncovered/album/face.jpg";

#[tokio::test]
async fn no_route_shows_a_visitor_the_face() {
    let directory = TempDir::new().unwrap();
    let server = server(&directory, Some(HideFaces::default())).await;

    for size in ["thumbnail", "gallery", "medium", "large", "gallery@2x"] {
        let response = server
            .get(&format!("/gallery/image/album/face.jpg?size={size}"))
            .await;
        assert!(is_hidden(&image_of(&response)), "{size}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
    }
    let response = server
        .get("/gallery/image/album/face.jpg?size=tile_0_0")
        .await;
    let tile = image_of(&response);
    let original = image::load_from_memory(FACE).unwrap();
    let mut mixed = original.clone();
    image::imageops::replace(&mut mixed, &tile, 0, 0);
    assert!(is_hidden(&mixed));

    let response = server.get("/api/gallery/main/composite/album").await;
    let composite = image_of(&response);
    let visible = {
        let directory = TempDir::new().unwrap();
        let server = self::server(&directory, None).await;
        image_of(&server.get("/api/gallery/main/composite/album").await)
    };
    assert_eq!(composite.dimensions(), visible.dimensions());
    let differing = composite
        .to_rgb8()
        .pixels()
        .zip(visible.to_rgb8().pixels())
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 40))
        .count();
    assert!(differing > 100, "{differing}");

    for image in ["album/face.jpg", "face.jpg"] {
        let original = server.get(&format!("/gallery/image/{image}")).await;
        assert_ne!(original.as_bytes().as_ref(), FACE, "{image}");
    }
    for path in [FACES, UNCOVERED] {
        assert_eq!(server.get(path).await.status_code(), StatusCode::FORBIDDEN);
    }
    let detail: Value = server
        .get("/api/gallery/main/image/album/face.jpg")
        .await
        .json();
    assert_eq!(detail["permissions"]["can_download_original"], false);
    assert!(detail.get("hides_faces").is_none());
}

#[tokio::test]
async fn owners_decide_which_faces_are_hidden() {
    let directory = TempDir::new().unwrap();
    let server = server(&directory, Some(HideFaces::default())).await;
    let shown = "/gallery/image/album/face.jpg?size=medium";
    let cookie = owner_cookie();

    assert!(is_hidden(&image_of(&server.get(shown).await)));
    let uncovered = server
        .get(UNCOVERED)
        .add_header(header::COOKIE, cookie.clone())
        .await;
    assert!(!is_hidden(&image_of(&uncovered)));
    assert_eq!(
        uncovered.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let original = server
        .get("/gallery/image/album/face.jpg")
        .add_header(header::COOKIE, cookie.clone())
        .await;
    assert_eq!(original.as_bytes().as_ref(), FACE);
    assert_eq!(
        original.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );

    let found: Value = server
        .get(FACES)
        .add_header(header::COOKIE, cookie.clone())
        .await
        .json();
    assert_eq!(found["checked"], false);
    assert!(!found["faces"].as_array().unwrap().is_empty());

    let save = async |sha256: &Value, faces: Value| {
        server
            .put(FACES)
            .add_header(header::COOKIE, cookie.clone())
            .json(&json!({ "sha256": sha256, "faces": faces }))
            .await
    };
    let sha256 = &found["sha256"];
    assert_eq!(
        save(&json!("other"), json!([])).await.status_code(),
        StatusCode::CONFLICT
    );
    let refused = server
        .put(FACES)
        .json(&json!({ "sha256": sha256, "faces": [] }))
        .await;
    assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);

    let saved: Value = save(sha256, json!([])).await.json();
    assert_eq!(saved["checked"], true);
    assert!(!is_hidden(&image_of(&server.get(shown).await)));

    save(sha256, found["faces"].clone()).await;
    assert!(is_hidden(&image_of(&server.get(shown).await)));

    save(sha256, json!([])).await;
    let reset: Value = save(sha256, Value::Null).await.json();
    assert_eq!(reset, found);
    assert!(is_hidden(&image_of(&server.get(shown).await)));

    let detail = server.get("/api/gallery/main/image/album/face.jpg").await;
    assert!(!detail.text().contains("face_checks"));
}

#[tokio::test]
async fn check_first_shows_nothing_until_an_owner_has_looked() {
    let directory = TempDir::new().unwrap();
    let settings = HideFaces {
        check_first: true,
        ..Default::default()
    };
    let server = server(&directory, Some(settings)).await;
    let shown = "/gallery/image/album/face.jpg?size=medium";
    let cookie = owner_cookie();

    let response = server.get(shown).await;
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );

    let found: Value = server
        .get(FACES)
        .add_header(header::COOKIE, cookie.clone())
        .await
        .json();
    server
        .put(FACES)
        .add_header(header::COOKIE, cookie)
        .json(&json!({ "sha256": found["sha256"], "faces": found["faces"] }))
        .await;
    assert!(is_hidden(&image_of(&server.get(shown).await)));

    std::fs::write(
        directory.path().join("photos/album/face.toml"),
        "broken = [",
    )
    .unwrap();
    let restarted = self::server(
        &directory,
        Some(HideFaces {
            check_first: true,
            ..Default::default()
        }),
    )
    .await;
    let response = restarted.get(shown).await;
    assert_eq!(response.status_code(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn files_made_before_faces_were_hidden_are_not_served() {
    let directory = TempDir::new().unwrap();
    let shown = "/gallery/image/album/face.jpg?size=medium";
    let before = server(&directory, None).await;
    assert!(!is_hidden(&image_of(&before.get(shown).await)));
    assert_eq!(before.get(FACES).await.status_code(), StatusCode::NOT_FOUND);
    let after = server(&directory, Some(HideFaces::default())).await;
    assert!(is_hidden(&image_of(&after.get(shown).await)));
}

#[tokio::test]
async fn a_folder_can_have_its_own_setting() {
    let hidden = Some(HideFaces::default());
    // The setting of the gallery, of the folder and of the folder below it,
    // and whether the lowest one hides faces
    for (gallery, album, day, hides) in [
        (None, Some("hide_faces = true"), None, true),
        (None, Some("[hide_faces]\nstyle = \"mosaic\""), None, true),
        (
            None,
            Some("hide_faces = false"),
            Some("hide_faces = true"),
            true,
        ),
        (None, None, Some("hide_faces = true"), true),
        (
            None,
            Some("hide_faces = true"),
            Some("hide_faces = false"),
            false,
        ),
        (hidden.clone(), None, Some("hide_faces = false"), false),
        (
            hidden.clone(),
            Some("hide_faces = false"),
            Some("hidden = false"),
            false,
        ),
        (hidden, Some("hidden = false"), None, true),
    ] {
        let directory = TempDir::new().unwrap();
        let photos = directory.path().join("photos");
        std::fs::create_dir_all(photos.join("album/day")).unwrap();
        std::fs::write(photos.join("album/day/face.jpg"), FACE).unwrap();
        std::fs::write(photos.join("face.jpg"), FACE).unwrap();
        for (folder, setting) in [("album", album), ("album/day", day)] {
            if let Some(setting) = setting {
                let content = format!("+++\n{setting}\n+++\n");
                std::fs::write(photos.join(folder).join("_folder.md"), content).unwrap();
            }
        }
        let case = format!("{gallery:?} {album:?} {day:?}");
        let top = gallery.is_some();
        let server = server(&directory, gallery).await;

        for (image, hides) in [("album/day/face.jpg", hides), ("face.jpg", top)] {
            let url = format!("/gallery/image/{image}");
            for size in ["thumbnail", "large"] {
                let response = server.get(&format!("{url}?size={size}")).await;
                assert_eq!(is_hidden(&image_of(&response)), hides, "{case} {image}");
            }
            let original = server.get(&url).await;
            assert_eq!(original.as_bytes().as_ref() == FACE, !hides, "{case}");
            let detail: Value = server
                .get(&format!("/api/gallery/main/image/{image}"))
                .add_header(header::COOKIE, owner_cookie())
                .await
                .json();
            assert_eq!(detail.get("hides_faces").is_some(), hides, "{case}");
            let faces = server
                .get(&format!("/api/gallery/main/faces/{image}"))
                .add_header(header::COOKIE, owner_cookie())
                .await;
            assert_eq!(faces.status_code() == StatusCode::OK, hides, "{case}");
        }
    }
}

#[tokio::test]
async fn hiding_faces_in_a_folder_later_covers_files_made_before() {
    let directory = TempDir::new().unwrap();
    let urls = [
        "/gallery/image/album/face.jpg?size=medium",
        "/gallery/image/album/face.jpg?size=thumbnail",
    ];
    let before = server(&directory, None).await;
    for url in urls {
        assert!(!is_hidden(&image_of(&before.get(url).await)));
    }
    let folder_file = directory.path().join("photos/album/_folder.md");
    // With an error in the settings, a folder that mentions the faces hides
    // them, also for people with a role in the gallery
    for settings in [
        "hide_faces = true",
        "hide_faces = true\nmistake = ",
        "hide_faces = \"yes\"",
    ] {
        std::fs::write(&folder_file, format!("+++\n{settings}\n+++\n")).unwrap();
        let after = server(&directory, None).await;
        for url in urls {
            let response = after
                .get(url)
                .add_header(header::COOKIE, owner_cookie())
                .await;
            assert!(is_hidden(&image_of(&response)), "{settings}: {url}");
        }
    }
    std::fs::write(&folder_file, "+++\nhide_faces = false\n+++\n").unwrap();
    let shown_again = server(&directory, None).await;
    for url in urls {
        assert!(!is_hidden(&image_of(&shown_again.get(url).await)));
    }
}

#[tokio::test]
async fn animated_images_move_only_where_faces_are_shown() {
    use image::codecs::webp::WebPDecoder;
    use image::{Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};

    for (hide_faces, animated) in [(None, true), (Some(HideFaces::default()), false)] {
        let directory = TempDir::new().unwrap();
        let photos = directory.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        let file = std::fs::File::create(photos.join("moving.gif")).unwrap();
        let frame = |color| Frame::new(RgbaImage::from_pixel(80, 60, Rgba(color)));
        GifEncoder::new(file)
            .encode_frames([frame([255, 0, 0, 255]), frame([0, 0, 255, 255])])
            .unwrap();
        let server = server(&directory, hide_faces).await;

        for (size, moves) in [
            ("thumbnail", false),
            ("gallery@2x", false),
            ("medium", animated),
            ("medium@2x", animated),
            ("large", animated),
        ] {
            let response = server
                .get(&format!("/gallery/image/moving.gif?size={size}"))
                .add_header(header::ACCEPT, HeaderValue::from_static("image/webp,*/*"))
                .await;
            assert_eq!(response.status_code(), StatusCode::OK, "{size}");
            let data = std::io::Cursor::new(response.as_bytes());
            let decoder = WebPDecoder::new(data).unwrap();
            assert_eq!(decoder.has_animation(), moves, "{size}, {animated}");
        }
        let jpeg = server.get("/gallery/image/moving.gif?size=medium").await;
        assert_eq!(image_of(&jpeg).dimensions(), (80, 60));
    }
}
