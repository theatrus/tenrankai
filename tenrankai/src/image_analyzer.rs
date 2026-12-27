//! Finds keywords for images, with OpenAI or a model that runs in the server

use crate::openai::{ImageAnalysisResult, ImageContext, OpenAIClient, OpenAIError};
use base64::{Engine as _, engine::general_purpose};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tenrankai_tagger::{LABELS_FILE, MODEL_FILE, Tagger, TaggerError};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

const MODEL_URL: &str = "https://github.com/logic/photo-tagger/releases/download/model-1";
const MODEL_FILES: [ModelFile; 2] = [
    ModelFile {
        name: LABELS_FILE,
        size: 74_000,
        sha256: "2c47ec90896a05e0e8d36439848f9387524792ad8e9a1cbd2283cf567cc5a1f3",
    },
    ModelFile {
        name: MODEL_FILE,
        size: 865_498_801,
        sha256: "1291a49f9f27f5bfb9a021e463785b1ac9cc18d5d2dfb0749492b535af253698",
    },
];

/// The model needs about 1 GB of memory, so it is only kept while in use.
const UNLOAD_AFTER: Duration = Duration::from_secs(60);

struct ModelFile {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

/// The `[image_tagger]` table of `config.toml`. Images are tagged in the
/// server if it is there.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ImageTaggerConfig {
    /// Where the model is. The server downloads it if it isn't there.
    pub model_directory: PathBuf,
    /// CPU threads for one image. It tags one image at a time.
    pub threads: usize,
    /// The most keywords for one image
    pub max_tags: usize,
    /// Keywords to leave out
    pub ignore_tags: Vec<String>,
    /// Tag all images, and new ones later on
    pub enable_background_analysis: bool,
    pub background_interval_minutes: u64,
    pub background_batch_size: usize,
}

impl Default for ImageTaggerConfig {
    fn default() -> Self {
        Self {
            model_directory: "cache/image-tagger".into(),
            threads: 2,
            max_tags: 15,
            ignore_tags: Vec::new(),
            enable_background_analysis: true,
            background_interval_minutes: 15,
            background_batch_size: 500,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    #[error(transparent)]
    OpenAI(#[from] OpenAIError),
    #[error(transparent)]
    Tagger(#[from] TaggerError),
    #[error("The image tagger is still getting its model")]
    NotReady,
    #[error("Can't read the image: {0}")]
    Image(#[from] image::ImageError),
    #[error("Can't download {0}: {1}")]
    Download(&'static str, String),
    #[error("Can't save the model: {0}")]
    Io(#[from] std::io::Error),
    #[error("The image tagger stopped: {0}")]
    Stopped(#[from] tokio::task::JoinError),
}

impl AnalysisError {
    /// How long to wait, if there were too many requests
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::OpenAI(OpenAIError::RateLimited { retry_after_ms }) => Some(*retry_after_ms),
            _ => None,
        }
    }
}

pub enum ImageAnalyzer {
    OpenAI(Box<OpenAIClient>),
    Local(LocalTagger),
}

impl ImageAnalyzer {
    /// The one that is configured. `[image_tagger]` goes before `[openai]`.
    pub fn from_config(config: &crate::Config) -> Option<Self> {
        if let Some(tagger) = config.image_tagger.clone() {
            if config.openai.is_some() {
                warn!("Using [image_tagger], so [openai] is not used");
            }
            return Some(Self::Local(LocalTagger::new(tagger)));
        }
        match OpenAIClient::new(config.openai.clone()?) {
            Ok(client) => {
                info!("OpenAI client initialized");
                Some(Self::OpenAI(Box::new(client)))
            }
            Err(e) => {
                error!("Failed to initialize OpenAI client: {}", e);
                None
            }
        }
    }

    /// Minutes between background runs and images in each, if they are on
    pub fn background_runs(config: &crate::Config) -> Option<(u64, usize)> {
        if let Some(tagger) = &config.image_tagger {
            return tagger.enable_background_analysis.then_some((
                tagger.background_interval_minutes,
                tagger.background_batch_size,
            ));
        }
        config
            .openai
            .as_ref()
            .filter(|openai| openai.enable_background_analysis)
            .map(|openai| {
                (
                    openai.background_interval_minutes,
                    openai.background_batch_size,
                )
            })
    }

    /// Get everything that `analyze` needs. This can take minutes.
    pub async fn prepare(&self) -> Result<(), AnalysisError> {
        match self {
            Self::OpenAI(_) => Ok(()),
            Self::Local(tagger) => tagger.prepare().await,
        }
    }

    pub async fn analyze(
        &self,
        image: Vec<u8>,
        name: &str,
        context: ImageContext,
    ) -> Result<ImageAnalysisResult, AnalysisError> {
        match self {
            Self::OpenAI(client) => {
                let image = general_purpose::STANDARD.encode(&image);
                Ok(client
                    .analyze_image_data_with_context(&image, name, context)
                    .await?)
            }
            Self::Local(tagger) => Ok(ImageAnalysisResult {
                keywords: tagger.tag(image).await?,
                alt_text: String::new(),
                analyzed_at: chrono::Utc::now(),
            }),
        }
    }
}

pub struct LocalTagger {
    config: ImageTaggerConfig,
    ready: AtomicBool,
    preparing: Mutex<()>,
    loaded: Arc<Mutex<Option<Tagger>>>,
    /// Counts images, to see whether there was another one since
    uses: Arc<AtomicU64>,
}

impl LocalTagger {
    pub fn new(config: ImageTaggerConfig) -> Self {
        Self {
            config,
            ready: AtomicBool::new(false),
            preparing: Mutex::new(()),
            loaded: Arc::default(),
            uses: Arc::default(),
        }
    }

    async fn prepare(&self) -> Result<(), AnalysisError> {
        let _preparing = self.preparing.lock().await;
        if self.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        get_model(&self.config.model_directory, MODEL_URL, &MODEL_FILES).await?;
        self.ready.store(true, Ordering::Release);
        info!("The image tagger is ready");
        Ok(())
    }

    async fn tag(&self, image: Vec<u8>) -> Result<Vec<String>, AnalysisError> {
        if !self.ready.load(Ordering::Acquire) {
            return Err(AnalysisError::NotReady);
        }
        let mut loaded = self.loaded.clone().lock_owned().await;
        let config = self.config.clone();
        let tags = tokio::task::spawn_blocking(move || {
            let image = tenrankai_image::decode_oriented(&image)?;
            let tagger = match loaded.take() {
                Some(tagger) => tagger,
                None => {
                    debug!("Loading the image tagger's model");
                    Tagger::load(&config.model_directory, config.threads)?
                }
            };
            let tags = tagger.tag(&image, &config.ignore_tags, config.max_tags);
            *loaded = Some(tagger);
            Ok::<_, AnalysisError>(tags?)
        })
        .await?;

        let uses = self.uses.clone();
        let loaded = self.loaded.clone();
        let use_number = uses.fetch_add(1, Ordering::Relaxed) + 1;
        tokio::spawn(async move {
            tokio::time::sleep(UNLOAD_AFTER).await;
            let mut loaded = loaded.lock().await;
            if uses.load(Ordering::Relaxed) == use_number && loaded.take().is_some() {
                debug!("Unloaded the image tagger's model");
            }
        });
        tags
    }
}

/// Make sure that the model's files are in `directory` and are the right ones.
async fn get_model(
    directory: &Path,
    url: &str,
    files: &'static [ModelFile],
) -> Result<(), AnalysisError> {
    tokio::fs::create_dir_all(directory).await?;
    for file in files {
        let path = directory.join(file.name);
        if is_right_file(path.clone(), file).await? {
            continue;
        }
        info!(
            "Downloading {} for the image tagger ({} MB)",
            file.name,
            file.size.div_ceil(1_000_000)
        );
        let part = directory.join(format!("{}.{}.part", file.name, std::process::id()));
        let result = download(&format!("{url}/{}", file.name), &part, file).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        result?;
        tokio::fs::rename(&part, &path).await?;
    }
    Ok(())
}

async fn is_right_file(path: PathBuf, file: &'static ModelFile) -> Result<bool, AnalysisError> {
    Ok(tokio::task::spawn_blocking(move || {
        let Ok(mut opened) = std::fs::File::open(&path) else {
            return Ok(false);
        };
        if opened.metadata()?.len() != file.size {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            match std::io::Read::read(&mut opened, &mut buffer)? {
                0 => break,
                count => hash.update(&buffer[..count]),
            }
        }
        Ok::<_, std::io::Error>(hex(&hash.finalize()) == file.sha256)
    })
    .await??)
}

async fn download(url: &str, path: &Path, file: &ModelFile) -> Result<(), AnalysisError> {
    let failed = |error: String| AnalysisError::Download(file.name, error);
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| failed(e.to_string()))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|e| failed(e.to_string()))?;

    let mut output = tokio::fs::File::create(path).await?;
    let mut hash = Sha256::new();
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.map_err(|e| failed(e.to_string()))? {
        size += chunk.len() as u64;
        if size > file.size {
            return Err(failed("it is too large".to_string()));
        }
        hash.update(&chunk);
        output.write_all(&chunk).await?;
    }
    output.sync_all().await?;
    if hex(&hash.finalize()) != file.sha256 {
        return Err(failed("it has the wrong checksum".to_string()));
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tagger whose model gives an image the names of its brightest colors
    pub(crate) fn test_tagger() -> ImageAnalyzer {
        let tagger = LocalTagger::new(ImageTaggerConfig {
            model_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../tenrankai-tagger/testdata"),
            ignore_tags: vec!["green".to_string()],
            ..Default::default()
        });
        tagger.ready.store(true, Ordering::Release);
        ImageAnalyzer::Local(tagger)
    }

    fn png(color: [u8; 3]) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(4, 4, image::Rgb(color))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    #[tokio::test]
    async fn tags_images_and_unloads_the_model() {
        let ImageAnalyzer::Local(tagger) = test_tagger() else {
            unreachable!()
        };
        assert!(tagger.tag(b"no image".to_vec()).await.is_err());
        tokio::time::pause();
        for (color, expected) in [([255, 0, 0], vec!["Red"]), ([0, 255, 255], vec!["blue"])] {
            assert_eq!(tagger.tag(png(color)).await.unwrap(), expected);
            assert!(tagger.loaded.lock().await.is_some());
        }
        tokio::time::sleep(UNLOAD_AFTER * 2).await;
        assert!(tagger.loaded.lock().await.is_none());
        assert_eq!(tagger.tag(png([255, 0, 0])).await.unwrap(), ["Red"]);
    }

    #[tokio::test]
    async fn needs_the_model_first() {
        let tagger = LocalTagger::new(ImageTaggerConfig::default());
        let result = tagger.tag(png([255, 0, 0])).await;
        assert!(matches!(result, Err(AnalysisError::NotReady)));
    }

    #[tokio::test]
    async fn downloads_only_the_right_files() {
        const RIGHT: ModelFile = ModelFile {
            name: "right",
            size: 5,
            sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        };
        static FILES: [ModelFile; 1] = [RIGHT];
        static WRONG: [ModelFile; 2] = [
            RIGHT,
            ModelFile {
                name: "wrong",
                ..RIGHT
            },
        ];
        static LONG: [ModelFile; 1] = [ModelFile {
            name: "long",
            ..RIGHT
        }];
        static MISSING: [ModelFile; 1] = [ModelFile {
            name: "missing",
            ..RIGHT
        }];

        let app = axum::Router::new()
            .route("/right", axum::routing::get(async || "hello"))
            .route("/wrong", axum::routing::get(async || "jello"))
            .route("/long", axum::routing::get(async || "hello hello"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let directory = tempfile::tempdir().unwrap();
        let model = directory.path().join("model");
        for files in [&WRONG[..], &LONG, &MISSING] {
            let result = get_model(&model, &url, files).await;
            assert!(matches!(result, Err(AnalysisError::Download(..))));
        }
        let names: Vec<_> = std::fs::read_dir(&model)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["right"]);

        // A broken file is replaced, and the right one needs no server.
        std::fs::write(model.join("right"), "jello").unwrap();
        get_model(&model, &url, &FILES).await.unwrap();
        assert_eq!(std::fs::read(model.join("right")).unwrap(), b"hello");
        server.abort();
        let _ = server.await;
        get_model(&model, "http://127.0.0.1:1", &FILES)
            .await
            .unwrap();
    }

    #[test]
    fn the_local_tagger_goes_before_openai() {
        let config = |text: &str| crate::Config {
            image_tagger: text
                .contains("tagger")
                .then(|| toml_edit::de::from_str("threads = 4").unwrap()),
            openai: text
                .contains("openai")
                .then(|| toml_edit::de::from_str("api_key = \"key\"").unwrap()),
            ..Default::default()
        };
        for (text, local, runs) in [
            ("tagger openai", Some(true), Some((15, 500))),
            ("tagger", Some(true), Some((15, 500))),
            ("openai", Some(false), None),
            ("", None, None),
        ] {
            let config = config(text);
            let analyzer = ImageAnalyzer::from_config(&config);
            let is_local = analyzer.map(|a| matches!(a, ImageAnalyzer::Local(_)));
            assert_eq!(is_local, local, "{text}");
            assert_eq!(ImageAnalyzer::background_runs(&config), runs, "{text}");
        }
        assert!(toml_edit::de::from_str::<ImageTaggerConfig>("thread = 4").is_err());
    }
}
