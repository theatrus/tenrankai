//! Pictures that a RAW processor of the server makes of edited RAW files. A
//! worker makes them one after the other, and until then a file appears with
//! the preview inside it.

use super::core::parent_folder;
use super::image_processing::{LoadedImage, OutputFormat};
use super::raw_preview::is_raw;
use super::types::{ImageMetadata, RawEdits};
use super::{Gallery, GalleryError, SharedGallery, grouping};
use crate::storage::{DynStorage, StorageError, storage_read_sync};
use bytes::Bytes;
use image::metadata::Orientation;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;
use tenrankai_raw::{CameraRawEdits, ProcessorError, RawProcessorConfig, xmp};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tracing::{info, warn};

const RECORDS: &str = "raw_renders.json";
const MAX_RAW_BYTES: u64 = 512 * 1024 * 1024;
const JPEG_QUALITY: u8 = 92;
const ATTEMPTS: u32 = 3;
const PAUSE: Duration = Duration::from_secs(15);
/// RAW processors keep several copies of the image in floating point
const BYTES_PER_PIXEL: u64 = 52;

static SHARED: OnceLock<Option<Arc<RawProcessor>>> = OnceLock::new();

pub struct RawProcessor {
    config: RawProcessorConfig,
    /// All galleries share the one place
    turn: Semaphore,
}

impl RawProcessor {
    pub(crate) fn new(config: RawProcessorConfig) -> Self {
        Self {
            config,
            turn: Semaphore::new(1),
        }
    }

    /// Call it before the galleries are opened.
    pub fn set_shared(config: Option<&RawProcessorConfig>) -> Result<(), ProcessorError> {
        let processor = match config {
            Some(config) => {
                config.validate()?;
                Some(Arc::new(Self::new(config.clone())))
            }
            None => None,
        };
        let _ = SHARED.set(processor);
        Ok(())
    }

    pub(crate) fn is_available() -> bool {
        Self::shared().is_some()
    }

    pub(crate) fn shared() -> Option<Arc<Self>> {
        SHARED.get().cloned().flatten()
    }
}

/// A picture in the cache
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RawRender {
    /// Of the files and settings that it was made from
    identity: String,
    pub dimensions: (u32, u32),
    camera: Option<String>,
}

impl RawRender {
    fn file(&self) -> String {
        format!("raw_render_{}.jpg", self.identity)
    }
}

pub(crate) type RawRenders = Arc<RwLock<HashMap<String, RawRender>>>;

/// What the gallery shows of a RAW file, other than the preview inside it
#[derive(Debug, Clone)]
pub(crate) enum RawPicture {
    Rendered(RawRender, RawRenders),
    Edited(RawEdits),
}

impl RawPicture {
    pub(crate) fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Rendered(render, _) => render.dimensions,
            Self::Edited(edits) => edits.dimensions,
        }
    }

    /// Part of the names of the files made from it
    pub(crate) fn revision(&self) -> String {
        match self {
            Self::Rendered(render, _) => format!("_render_{}", render.identity),
            Self::Edited(edits) => {
                let settings = format!("{} {:?}", tenrankai_raw::RENDER_VERSION, edits.settings);
                format!("_edits_{}", hash(&settings))
            }
        }
    }

    pub(crate) fn load(
        &self,
        source: &DynStorage,
        cache: &DynStorage,
        path: &str,
        handle: &Handle,
    ) -> Result<LoadedImage, GalleryError> {
        match self {
            Self::Edited(edits) => {
                super::raw_preview::load_edited(source, path, &edits.settings, handle)
            }
            Self::Rendered(render, renders) => {
                match storage_read_sync(cache, &render.file(), handle) {
                    Ok(data) => LoadedImage::decode(&data, path),
                    Err(e) => {
                        // Someone emptied the cache: show the preview again
                        // until there is a new one
                        if matches!(e, StorageError::NotFound(_)) {
                            let mut renders = renders.write().unwrap_or_else(|e| e.into_inner());
                            renders.retain(|_, known| known != render);
                        }
                        Err(e.into())
                    }
                }
            }
        }
    }
}

fn hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn sidecar(path: &str) -> String {
    match path.rsplit_once('.') {
        Some((name, _)) => format!("{name}.xmp"),
        None => format!("{path}.xmp"),
    }
}

/// What the program left to do, for a picture that is upright as the
/// camera had it
fn frame(
    picture: &[u8],
    path: &str,
    edits: &CameraRawEdits,
    camera: Orientation,
) -> Result<LoadedImage, GalleryError> {
    let mut image = LoadedImage::decode(picture, path)?;
    super::raw_preview::convert_to_srgb(&mut image);
    super::raw_preview::apply_in_camera_frame(&mut image, edits, camera);
    Ok(image)
}

impl Gallery {
    pub(crate) fn raw_picture_of(&self, path: &str) -> Option<RawPicture> {
        // Faces are found in the preview as it is
        if !is_raw(path) || self.hides_faces(path) {
            return None;
        }
        let render = self
            .raw_renders
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned();
        if let Some(render) = render
            && self.may_render(path, render.camera.as_deref())
        {
            return Some(RawPicture::Rendered(render, self.raw_renders.clone()));
        }
        self.raw_edits_of(path).map(RawPicture::Edited)
    }

    fn may_render(&self, path: &str, camera: Option<&str>) -> bool {
        let folder = parent_folder(path);
        if self.raw_processor.is_none() || !self.raw_processor_in(folder) {
            return false;
        }
        let cameras = self.raw_processor_cameras_in(folder);
        cameras.is_empty()
            || camera.is_some_and(|camera| {
                cameras
                    .iter()
                    .any(|wanted| wanted.trim().eq_ignore_ascii_case(camera.trim()))
            })
    }

    pub(crate) async fn load_raw_renders(&self) {
        let Ok(data) = self.cache_storage.read(RECORDS).await else {
            return;
        };
        match serde_json::from_slice(&data) {
            Ok(found) => *self.raw_renders.write().unwrap_or_else(|e| e.into_inner()) = found,
            Err(e) => warn!("Failed to read {}: {}", RECORDS, e),
        }
    }

    async fn save_raw_renders(&self) -> Result<(), GalleryError> {
        let data = {
            let renders = self.raw_renders.read().unwrap_or_else(|e| e.into_inner());
            serde_json::to_vec(&*renders)?
        };
        Ok(self.cache_storage.write(RECORDS, data.into()).await?)
    }

    /// The edited RAW files without an up-to-date picture, each with the
    /// record that it would get
    async fn raws_to_render(&self, processor: &RawProcessor) -> Vec<(String, RawRender)> {
        let revision = processor.config.revision();
        let mut waiting = Vec::new();
        for (path, metadata) in self.image_cache.read_all().await.iter() {
            let camera = metadata
                .camera_info
                .as_ref()
                .and_then(|info| info.camera_model.clone());
            if !is_raw(path)
                || metadata.edited != Some(true)
                || !self.show_raw_in(parent_folder(path))
                || self.hides_faces(path)
                || !self.may_render(path, camera.as_deref())
                || self.has_export_to_show(path)
            {
                continue;
            }
            let identity = identity(path, metadata, &revision);
            let known = {
                let renders = self.raw_renders.read().unwrap_or_else(|e| e.into_inner());
                renders
                    .get(path)
                    .is_some_and(|render| render.identity == identity)
            };
            if !known {
                let render = RawRender {
                    identity,
                    dimensions: metadata.dimensions,
                    camera,
                };
                waiting.push((path.clone(), render));
            }
        }
        waiting.sort_by(|a, b| a.0.cmp(&b.0));
        waiting
    }

    pub async fn start_raw_worker(gallery: SharedGallery) {
        let Some(processor) = gallery.raw_processor.clone() else {
            return;
        };
        let mut task = gallery.raw_task.lock().await;
        if task.is_some() {
            return;
        }
        let worker = gallery.clone();
        *task = Some(tokio::spawn(async move {
            // Not saved, so that a restart tries again
            let mut failures: HashMap<String, (String, u32)> = HashMap::new();
            let mut is_missing = false;
            loop {
                let waiting = worker.raws_to_render(&processor).await;
                if waiting.is_empty() {
                    is_missing = false;
                } else if processor.config.find_program().is_none() {
                    if !std::mem::replace(&mut is_missing, true) {
                        warn!(
                            "There is no {}, so RAW files keep their previews",
                            processor.config.program
                        );
                    }
                } else {
                    is_missing = false;
                    worker.render_all(&processor, waiting, &mut failures).await;
                }
                worker.drop_unused_renders().await;
                tokio::select! {
                    _ = worker.shutdown_token.cancelled() => break,
                    _ = tokio::time::sleep(PAUSE) => {}
                }
            }
        }));
    }

    async fn render_all(
        &self,
        processor: &RawProcessor,
        waiting: Vec<(String, RawRender)>,
        failures: &mut HashMap<String, (String, u32)>,
    ) {
        for (path, render) in waiting {
            if self.shutdown_token.is_cancelled() {
                return;
            }
            let attempts = match failures.get(&path) {
                Some((identity, attempts)) if *identity == render.identity => *attempts,
                _ => 0,
            };
            if attempts >= ATTEMPTS {
                continue;
            }
            let identity = render.identity.clone();
            let start = std::time::Instant::now();
            match self.render_raw(processor, &path, render).await {
                Ok(()) => {
                    failures.remove(&path);
                    info!(
                        "Made a picture of {} in {:.1}s",
                        path,
                        start.elapsed().as_secs_f32()
                    );
                }
                Err(_) if self.shutdown_token.is_cancelled() => return,
                Err(e) => {
                    warn!("Failed to make a picture of {}: {}", path, e);
                    failures.insert(path, (identity, attempts + 1));
                }
            }
        }
    }

    pub(crate) async fn render_raw(
        &self,
        processor: &RawProcessor,
        path: &str,
        mut render: RawRender,
    ) -> Result<(), GalleryError> {
        let failed = |e: ProcessorError| GalleryError::ProcessingError(e.to_string());
        let closed =
            |_| GalleryError::ProcessingError("The RAW processor is shutting down".to_string());
        let _turn = tokio::select! {
            _ = self.shutdown_token.cancelled() => return Err(failed(ProcessorError::Cancelled)),
            turn = processor.turn.acquire() => turn.map_err(closed)?,
        };
        let size = self.source_storage.metadata(path).await?.size;
        if size > MAX_RAW_BYTES {
            return Err(GalleryError::ProcessingError(format!(
                "{path} is too large"
            )));
        }
        // The preview can be much smaller than the photo, which takes about a
        // byte for each pixel or more
        let pixels = (u64::from(render.dimensions.0) * u64::from(render.dimensions.1)).max(size);
        let _memory = self
            .memory_budget
            .reserve(pixels.saturating_mul(BYTES_PER_PIXEL))
            .await
            .map_err(closed)?;
        let raw = self.source_storage.read(path).await?;
        let settings = match self.source_storage.read_to_string(&sidecar(path)).await {
            Ok(xmp) => xmp,
            Err(StorageError::NotFound(_)) => xmp::embedded_xmp(&raw)
                .map(|xmp| xmp.into_owned())
                .unwrap_or_default(),
            Err(e) => return Err(e.into()),
        };
        let config = &processor.config;
        let edits = config.remaining_edits(&xmp::Settings::read(&settings));
        // What the crop leaves should have the size that was asked for
        let size = match edits.crop.and_then(|crop| crop.size(10_000, 10_000)) {
            Some((width, height)) => {
                let share = width.max(height).clamp(1000, 10_000) as f32 / 10_000.0;
                (config.max_size as f32 / share) as u32
            }
            None => config.max_size,
        };
        let extension = grouping::get_extension(path).unwrap_or("raw");
        let picture = config
            .run(&raw, extension, &settings, size, &self.shutdown_token)
            .await
            .map_err(failed)?;

        let owned_path = path.to_string();
        let max_size = config.max_size;
        let (jpeg, dimensions) = tokio::task::spawn_blocking(move || -> Result<_, GalleryError> {
            let camera = super::raw_preview::camera_orientation(&raw);
            let mut image = frame(&picture, &owned_path, &edits, camera)?;
            let (width, height) = image.dimensions();
            if width.max(height) > max_size {
                image.resize(max_size, max_size)?;
            }
            let jpeg = image.encode(OutputFormat::Jpeg, JPEG_QUALITY, 85.0)?;
            Ok((jpeg, image.dimensions()))
        })
        .await??;
        render.dimensions = dimensions;
        let file = render.file();
        self.cache_storage.write(&file, Bytes::from(jpeg)).await?;
        let old = {
            let mut renders = self.raw_renders.write().unwrap_or_else(|e| e.into_inner());
            renders.insert(path.to_string(), render)
        };
        self.save_raw_renders().await?;
        if let Some(old) = old.map(|old| old.file()).filter(|old| *old != file) {
            let _ = self.cache_storage.delete(&old).await;
        }
        if self.is_pregeneration_enabled() {
            self.pregenerate_image_cache(path, &Default::default())
                .await?;
        }
        Ok(())
    }

    /// Forget the pictures of files that are gone. Those of a gallery that has
    /// just started stay until it has read its files.
    async fn drop_unused_renders(&self) {
        let gone: Vec<(String, RawRender)> = {
            let images = self.image_cache.read_all().await;
            if images.is_empty() {
                return;
            }
            let renders = self.raw_renders.read().unwrap_or_else(|e| e.into_inner());
            renders
                .iter()
                .filter(|(path, _)| !images.contains_key(*path))
                .map(|(path, render)| (path.clone(), render.clone()))
                .collect()
        };
        let mut dropped = false;
        for (path, render) in gone {
            // A rescan can miss a file for a moment
            if !matches!(self.source_storage.exists(&path).await, Ok(false)) {
                continue;
            }
            self.raw_renders
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&path);
            let _ = self.cache_storage.delete(&render.file()).await;
            dropped = true;
        }
        if dropped && let Err(e) = self.save_raw_renders().await {
            warn!("Failed to save {}: {}", RECORDS, e);
        }
    }
}

fn identity(path: &str, metadata: &ImageMetadata, revision: &str) -> String {
    // The RAW file and its XMP file, not the captions
    let times = metadata.source_times.map(|[raw, xmp, ..]| [raw, xmp]);
    hash(&format!(
        "{path} {:?} {revision}",
        times.unwrap_or([metadata.modification_date, None])
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::storage::FilesystemStorage;
    use image::{Rgb, RgbImage};
    use std::io::Cursor;
    use tempfile::TempDir;

    const EDITS: &str = r#"<x:xmpmeta><rdf:RDF><rdf:Description crs:ProcessVersion="11.0" crs:Exposure2012="+0.50" crs:HasCrop="True" crs:CropRight="0.5"/></rdf:RDF></x:xmpmeta>"#;

    fn jpeg(color: [u8; 3]) -> Vec<u8> {
        let mut data = Cursor::new(Vec::new());
        RgbImage::from_pixel(80, 40, Rgb(color))
            .write_to(&mut data, image::ImageFormat::Jpeg)
            .unwrap();
        data.into_inner()
    }

    /// A TIFF file with nothing but a preview
    fn raw_file(jpeg: &[u8]) -> Vec<u8> {
        let mut file = b"II*\0\x08\0\0\0\x02\0".to_vec();
        for (tag, value) in [(0x0111u16, 1024u32), (0x0117, jpeg.len() as u32)] {
            file.extend(tag.to_le_bytes());
            file.extend(4u16.to_le_bytes());
            file.extend(1u32.to_le_bytes());
            file.extend(value.to_le_bytes());
        }
        file.resize(1024, 0);
        file.extend(jpeg);
        file
    }

    /// The program copies a green picture, and counts how often it runs.
    async fn gallery(directory: &TempDir, config: crate::GallerySystemConfig) -> Gallery {
        let photos = directory.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::write(photos.join("edited.CR2"), raw_file(&jpeg([200, 0, 0]))).unwrap();
        std::fs::write(photos.join("edited.xmp"), EDITS).unwrap();
        std::fs::write(photos.join("plain.CR2"), raw_file(&jpeg([200, 0, 0]))).unwrap();
        let green = directory.path().join("green.jpg");
        std::fs::write(&green, jpeg([0, 200, 0])).unwrap();
        let runs = directory.path().join("runs");
        let script = format!(
            "echo x >> '{}'; cp '{}' \"$1\"",
            runs.display(),
            green.display()
        );
        let mut gallery = Gallery::new(
            crate::GallerySystemConfig {
                name: "main".to_string(),
                url_prefix: "/gallery".to_string(),
                show_raw: true,
                ..config
            },
            Arc::new(FilesystemStorage::new(photos)),
            Arc::new(FilesystemStorage::new(directory.path().join("cache"))),
        );
        let arguments = ["-c", &script, "sh", "{output}", "{input}"];
        gallery.raw_processor = Some(Arc::new(RawProcessor::new(RawProcessorConfig {
            program: "/bin/sh".to_string(),
            arguments: arguments.map(str::to_string).to_vec(),
            ..Default::default()
        })));
        gallery.cache_storage.create_dir("").await.unwrap();
        gallery.refresh_all_metadata().await.unwrap();
        gallery
    }

    fn on() -> crate::GallerySystemConfig {
        crate::GallerySystemConfig {
            raw_processor: true,
            ..Default::default()
        }
    }

    async fn render_all(gallery: &Gallery) {
        let processor = gallery.raw_processor.clone().unwrap();
        let waiting = gallery.raws_to_render(&processor).await;
        gallery
            .render_all(&processor, waiting, &mut HashMap::new())
            .await;
    }

    async fn color(gallery: &Gallery, path: &str) -> ([u8; 3], (u32, u32)) {
        let loader = gallery.image_loader(path);
        let path = path.to_string();
        let load = move || loader.load(&path, &Handle::current()).map(|found| found.0);
        let image = tokio::task::spawn_blocking(load).await.unwrap().unwrap();
        let rgb = image.image.to_rgb8();
        (rgb.get_pixel(5, 5).0, rgb.dimensions())
    }

    #[tokio::test]
    async fn an_edited_raw_file_gets_its_picture_once() {
        let directory = TempDir::new().unwrap();
        let gallery = gallery(&directory, on()).await;
        let before = gallery.image_revision_of("edited.CR2");
        let (first, _) = color(&gallery, "edited.CR2").await;
        assert!(first[0] > 150, "the preview: {first:?}");

        render_all(&gallery).await;
        render_all(&gallery).await;
        let runs = std::fs::read_to_string(directory.path().join("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1);
        let (second, dimensions) = color(&gallery, "edited.CR2").await;
        assert!(second[1] > 150 && second[0] < 50, "{second:?}");
        assert_eq!(dimensions, (40, 40), "cropped");
        assert_ne!(gallery.image_revision_of("edited.CR2"), before);
        assert!(color(&gallery, "plain.CR2").await.0[0] > 150);

        let info = gallery.get_image_info("edited.CR2").await.unwrap();
        assert_eq!(info.dimensions, (40, 40));
        assert!(info.approximate_edits);

        gallery.raw_renders.write().unwrap().clear();
        gallery.load_raw_renders().await;
        assert!(color(&gallery, "edited.CR2").await.0[1] > 150, "loaded");
    }

    #[tokio::test]
    async fn an_emptied_cache_brings_the_preview_back() {
        let directory = TempDir::new().unwrap();
        let gallery = gallery(&directory, on()).await;
        render_all(&gallery).await;
        for entry in std::fs::read_dir(directory.path().join("cache")).unwrap() {
            let path = entry.unwrap().path();
            if path.to_string_lossy().contains("raw_render_") {
                std::fs::remove_file(path).unwrap();
            }
        }
        let loader = gallery.image_loader("edited.CR2");
        let load = move || loader.load("edited.CR2", &Handle::current()).is_err();
        assert!(tokio::task::spawn_blocking(load).await.unwrap());
        assert!(color(&gallery, "edited.CR2").await.0[0] > 150);
        render_all(&gallery).await;
        assert!(color(&gallery, "edited.CR2").await.0[1] > 150);
    }

    #[tokio::test]
    async fn leaves_out_what_it_should_not_touch() {
        let mut other_camera = on();
        other_camera.raw_processor_cameras = vec!["X10".to_string()];
        let mut hides_faces = on();
        hides_faces.hide_faces = Some(Default::default());
        let off = crate::GallerySystemConfig::default();
        for config in [off, other_camera, hides_faces] {
            let directory = TempDir::new().unwrap();
            let gallery = gallery(&directory, config).await;
            render_all(&gallery).await;
            assert!(!directory.path().join("runs").exists());
        }
    }
}
