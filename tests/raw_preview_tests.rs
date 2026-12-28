use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};
use image::{DynamicImage, GenericImageView, Rgb, RgbImage, imageops::FilterType};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use tempfile::TempDir;
use tenrankai::permissions::{PermissionConfig, Role, RolePermissions};
use tenrankai::{
    GallerySystemConfig, ImageIndexingMode, StaticConfig, TemplateConfig, create_app,
    site::SiteConfig,
};
use tenrankai_faces::HideFaces;

const FACE: &[u8] = include_bytes!("../tenrankai-faces/testdata/face.jpg");

/// A TIFF file with a JPEG in it, as cameras make them, for turning by 90
/// degrees if `turned`
fn raw_file(jpeg: &[u8], turned: bool) -> Vec<u8> {
    let mut file = b"II*\0\x08\0\0\0".to_vec();
    let date_at = 8 + 2 + 5 * 12 + 4;
    let jpeg_at = 4096;
    file.extend(5u16.to_le_bytes());
    for (tag, kind, count, value) in [
        (0x0110u16, 2u16, 4u32, u32::from_le_bytes(*b"X10\0")),
        (0x0111, 4, 1, jpeg_at),
        (0x0112, 3, 1, if turned { 6 } else { 1 }),
        (0x0117, 4, 1, jpeg.len() as u32),
        (0x0132, 2, 20, date_at),
    ] {
        file.extend(tag.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend(count.to_le_bytes());
        file.extend(value.to_le_bytes());
    }
    file.extend([0; 4]);
    file.extend(b"2014:09:16 10:20:30\0");
    file.resize(jpeg_at as usize, 0);
    file.extend(jpeg);
    file.resize(file.len() + 100_000, 7);
    file
}

/// The same with the directory after the JPEG, as iPhones do
fn raw_file_with_exif_at_the_end(jpeg: &[u8]) -> Vec<u8> {
    let mut file = raw_file(jpeg, false);
    let directory = file[8..200].to_vec();
    file[8..200].fill(0);
    file.resize(3_000_000, 7);
    let start = file.len() as u32;
    file[4..8].copy_from_slice(&start.to_le_bytes());
    file.extend(directory);
    let date = 2 + 4 * 12 + 8;
    let moved = (start + 2 + 5 * 12 + 4).to_le_bytes();
    file[start as usize + date..][..4].copy_from_slice(&moved);
    file.resize(file.len() + 1000, 0);
    file
}

fn landscape() -> Vec<u8> {
    let picture = RgbImage::from_fn(320, 160, |x, _| {
        if x < 160 {
            Rgb([220, 30, 30])
        } else {
            Rgb([30, 30, 220])
        }
    });
    let mut data = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut data, image::ImageFormat::Jpeg)
        .unwrap();
    data.into_inner()
}

struct Options {
    show_raw: bool,
    can_download_raw: bool,
    hide_faces: Option<HideFaces>,
    /// For the `_folder.md` of the album
    album: &'static str,
}

async fn server(directory: &TempDir, options: Options) -> TestServer {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let photos = directory.path().join("photos");
    std::fs::create_dir_all(photos.join("album")).unwrap();
    let write = |name: &str, data: &[u8]| {
        std::fs::write(photos.join("album").join(name), data).unwrap();
    };
    write("alone.CR2", &raw_file(&landscape(), true));
    write("both.CR2", &raw_file(&landscape(), false));
    write("both.jpg", &landscape());
    write("broken.ARW", b"not a photo");
    write("phone.dng", &raw_file_with_exif_at_the_end(&landscape()));
    write("face.ARW", &raw_file(FACE, false));
    write(
        "alone.xmp",
        br#"<x:xmpmeta><rdf:RDF><rdf:Description crs:Exposure2012="+0.50"/></rdf:RDF></x:xmpmeta>"#,
    );
    write(
        "both.xmp",
        br#"<x:xmpmeta><rdf:RDF><rdf:Description crs:Exposure2012="0.00"/></rdf:RDF></x:xmpmeta>"#,
    );
    std::fs::create_dir_all(photos.join("album/below")).unwrap();
    write("below/deep.CR2", &raw_file(&landscape(), false));
    write("_folder.md", options.album.as_bytes());
    let permissions = RolePermissions {
        can_view: true,
        can_read_metadata: true,
        can_see_technical_details: true,
        can_see_exact_dates: true,
        can_download_original: true,
        can_download_gallery: true,
        can_download_raw: options.can_download_raw,
        ..Default::default()
    };
    let gallery = GallerySystemConfig {
        name: "main".into(),
        source_directory: photos.display().to_string(),
        cache_directory: directory.path().join("cache").display().to_string(),
        image_indexing: ImageIndexingMode::Filename,
        show_raw: options.show_raw,
        hide_faces: options.hide_faces,
        permissions: PermissionConfig {
            site_admins: vec![],
            public_role: Some("viewer".into()),
            default_authenticated_role: Some("viewer".into()),
            roles: HashMap::from([(
                "viewer".to_string(),
                Role::new("viewer".to_string(), permissions),
            )]),
            user_roles: vec![],
        },
        ..Default::default()
    };
    let app = create_app(
        SiteConfig {
            name: "test".into(),
            base_url: Some("https://example.com".into()),
            cookie_secret: "test-secret-key-for-testing-purposes".into(),
            templates: TemplateConfig {
                directories: vec![root.join("templates").display().to_string()],
            },
            static_files: StaticConfig {
                directories: vec![root.join("static").display().to_string()],
                use_redirects: false,
            },
            galleries: Some(vec![gallery]),
            posts: None,
            user_database: None,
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

fn options() -> Options {
    Options {
        show_raw: true,
        can_download_raw: false,
        hide_faces: None,
        album: "",
    }
}

fn image_of(response: &TestResponse) -> DynamicImage {
    assert_eq!(response.status_code(), StatusCode::OK);
    image::load_from_memory(response.as_bytes()).unwrap()
}

fn names(folder: &Value) -> Vec<String> {
    let mut names: Vec<_> = folder["images"]
        .as_array()
        .unwrap()
        .iter()
        .map(|image| image["path"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

const FOLDER: &str = "/api/gallery/main/data/album";

#[tokio::test]
async fn shows_a_raw_file_that_has_no_image() {
    let directory = TempDir::new().unwrap();
    let server = server(&directory, options()).await;

    let folder: Value = server.get(FOLDER).await.json();
    assert_eq!(
        names(&folder),
        [
            "album/alone.CR2",
            "album/both.jpg",
            "album/broken.ARW",
            "album/face.ARW",
            "album/phone.dng"
        ],
        "{folder}"
    );

    let image = image_of(
        &server
            .get("/gallery/image/album/alone.CR2?size=medium")
            .await,
    );
    assert_eq!(image.dimensions(), (160, 320));
    let (top, bottom) = (image.get_pixel(80, 40), image.get_pixel(80, 280));
    assert!(top[0] > 150 && top[2] < 100, "{top:?}");
    assert!(bottom[2] > 150 && bottom[0] < 100, "{bottom:?}");

    for (name, dimensions) in [("alone.CR2", [160, 320]), ("phone.dng", [320, 160])] {
        let detail: Value = server
            .get(&format!("/api/gallery/main/image/album/{name}"))
            .await
            .json();
        let detail = detail["image"].as_object().unwrap();
        assert_eq!(detail["dimensions"], json!(dimensions));
        assert_eq!(detail["camera_info"]["camera_model"], "X10");
        assert!(
            detail["capture_date"]
                .as_str()
                .is_some_and(|date| date.contains("2014")),
            "{detail:?}"
        );
    }

    let broken = server
        .get("/gallery/image/album/broken.ARW?size=medium")
        .await;
    assert_eq!(broken.status_code(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn the_raw_file_itself_needs_its_own_permission() {
    for allowed in [false, true] {
        let directory = TempDir::new().unwrap();
        let server = server(
            &directory,
            Options {
                can_download_raw: allowed,
                ..options()
            },
        )
        .await;
        let status = if allowed {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        for path in [
            "image/album/alone.CR2",
            "_image/album/alone.CR2",
            "_raw/album/alone.CR2",
        ] {
            let response = server.get(&format!("/gallery/{path}")).await;
            assert_eq!(response.status_code(), status, "{path}");
        }
        let zip = server.get("/gallery/_download/album").await;
        assert_eq!(zip.status_code(), StatusCode::OK);
        let zip = zip::ZipArchive::new(std::io::Cursor::new(zip.as_bytes().to_vec())).unwrap();
        let names: Vec<_> = zip.file_names().map(Result::unwrap).collect();
        assert!(names.iter().any(|name| name.ends_with(".jpg")), "{names:?}");
        assert_eq!(
            names.iter().any(|name| name.ends_with(".CR2")),
            allowed,
            "{names:?}"
        );
    }
}

#[tokio::test]
async fn the_raw_file_of_an_image_is_not_an_image() {
    let directory = TempDir::new().unwrap();
    let server = server(&directory, options()).await;
    let response = server
        .get("/gallery/image/album/both.CR2?size=medium")
        .await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn raw_files_stay_out_unless_the_gallery_shows_them() {
    let directory = TempDir::new().unwrap();
    let server = server(
        &directory,
        Options {
            show_raw: false,
            ..options()
        },
    )
    .await;
    let folder: Value = server.get(FOLDER).await.json();
    assert_eq!(names(&folder), ["album/both.jpg"]);
    let response = server
        .get("/gallery/image/album/alone.CR2?size=medium")
        .await;
    assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn hides_faces_in_raw_files() {
    let face = |image: DynamicImage| {
        image
            .resize_exact(512, 512, FilterType::Triangle)
            .crop_imm(180, 70, 85, 100)
            .to_luma8()
    };
    let original = face(image::load_from_memory(FACE).unwrap());
    let mut changes = Vec::new();
    for hide_faces in [None, Some(HideFaces::default())] {
        let directory = TempDir::new().unwrap();
        let server = server(
            &directory,
            Options {
                hide_faces,
                ..options()
            },
        )
        .await;
        let shown = face(image_of(
            &server
                .get("/gallery/image/album/face.ARW?size=medium")
                .await,
        ));
        let sum: u32 = original
            .pixels()
            .zip(shown.pixels())
            .map(|(a, b)| u32::from(a[0].abs_diff(b[0])))
            .sum();
        changes.push(sum as f32 / original.pixels().len() as f32);
    }
    assert!(changes[0] < 8.0 && changes[1] > 12.0, "{changes:?}");
}

#[tokio::test]
async fn a_folder_can_have_its_own_raw_setting() {
    let below = format!("{FOLDER}/below");
    for (gallery, album) in [
        (false, "+++\nshow_raw = true\n+++\n"),
        (true, "+++\nshow_raw = false\n+++\n"),
    ] {
        let directory = TempDir::new().unwrap();
        let server = server(
            &directory,
            Options {
                show_raw: gallery,
                album,
                ..options()
            },
        )
        .await;
        let folder: Value = server.get(FOLDER).await.json();
        let shown = names(&folder).contains(&"album/alone.CR2".to_string());
        assert_eq!(shown, !gallery, "{folder}");
        let folder: Value = server.get(&below).await.json();
        assert_eq!(names(&folder).len(), usize::from(!gallery), "{folder}");
        let image = server
            .get("/gallery/image/album/below/deep.CR2?size=medium")
            .await;
        let status = if gallery {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::OK
        };
        assert_eq!(image.status_code(), status);
    }
}

#[tokio::test]
async fn tells_which_images_are_edited_where_the_folder_asks_for_it() {
    for (album, asked) in [("", false), ("+++\nedited_view = true\n+++\n", true)] {
        let directory = TempDir::new().unwrap();
        let server = server(&directory, Options { album, ..options() }).await;
        // The rescan that reads the images doesn't run here, but their pages do.
        for name in ["alone.CR2", "both.jpg"] {
            let page = server
                .get(&format!("/api/gallery/main/image/album/{name}"))
                .await;
            assert_eq!(page.status_code(), StatusCode::OK);
        }
        let folder: Value = server.get(FOLDER).await.json();
        assert_eq!(folder["edited_view"], asked);
        let edited = |name: &str| {
            folder["images"]
                .as_array()
                .unwrap()
                .iter()
                .find(|image| image["path"] == name)
                .unwrap()["edited"]
                .clone()
        };
        let expected = |edited: bool| if asked { json!(edited) } else { Value::Null };
        assert_eq!(edited("album/alone.CR2"), expected(true));
        assert_eq!(edited("album/both.jpg"), expected(false));
        let below: Value = server.get(&format!("{FOLDER}/below")).await.json();
        assert_eq!(below["edited_view"], asked);
    }
}

#[tokio::test]
async fn applies_the_edits_from_lightroom_where_asked() {
    const EDITS: &str = r#"<x:xmpmeta><rdf:RDF><rdf:Description crs:ProcessVersion="11.0" crs:Exposure2012="-1.50" crs:HasCrop="True" crs:CropRight="0.5" crs:CropBottom="0.75"/></rdf:RDF></x:xmpmeta>"#;
    let brightness = |image: DynamicImage| u32::from(image.to_luma8().get_pixel(40, 40)[0]);
    let mut shown = Vec::new();
    for (album, hide_faces, applied) in [
        ("+++\napply_raw_edits = true\n+++\n", None, true),
        ("", None, false),
        (
            "+++\napply_raw_edits = true\n+++\n",
            Some(HideFaces::default()),
            false,
        ),
    ] {
        let directory = TempDir::new().unwrap();
        let options = Options {
            album,
            hide_faces,
            ..options()
        };
        let server = server(&directory, options).await;
        std::fs::write(directory.path().join("photos/album/alone.xmp"), EDITS).unwrap();
        let folder: Value = server.get(FOLDER).await.json();
        assert!(names(&folder).contains(&"album/alone.CR2".to_string()));

        let page: Value = server
            .get("/api/gallery/main/image/album/alone.CR2")
            .await
            .json();
        // The crop goes by the image before it is turned upright
        let (width, height) = if applied { (120, 160) } else { (160, 320) };
        assert_eq!(page["image"]["dimensions"], json!([width, height]));
        let approximate = &page["image"]["approximate_edits"];
        assert_eq!(approximate.as_bool().unwrap_or(false), applied);

        let image = image_of(
            &server
                .get("/gallery/image/album/alone.CR2?size=medium")
                .await,
        );
        assert_eq!(image.dimensions(), (width, height));
        let bottom = image.get_pixel(width / 2, height - 20);
        assert_eq!(bottom[0] > bottom[2], applied, "{bottom:?}");
        shown.push(brightness(image));
    }
    assert!(shown[0] + 20 < shown[1], "{shown:?}");
    assert_eq!(shown[1], shown[2]);
}
