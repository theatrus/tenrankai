//! A server that only tags images, for galleries that run somewhere else. It
//! speaks the part of OpenAI's Responses API that `[image_analysis]` uses.

use crate::image_analyzer::{AnalysisError, ImageTaggerConfig, LocalTagger};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{future::Future, net::SocketAddr, path::Path, sync::Arc};
use tracing::{info, warn};

/// A gallery sends the original when it has no smaller copy yet, and base64
/// adds a third.
const MAX_REQUEST_BYTES: usize = 96 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum TagServerError {
    #[error("The tag server needs an api_key in the [image_tagger] section of {0}")]
    NoKey(String),
    #[error("Can't read {0}: {1}")]
    Read(String, std::io::Error),
    #[error("Can't read {0}: {1}")]
    Config(String, toml_edit::de::Error),
    #[error("Can't listen on {0}: {1}")]
    Listen(SocketAddr, std::io::Error),
    #[error(transparent)]
    Tagger(#[from] AnalysisError),
    #[error("The tag server stopped: {0}")]
    Serve(std::io::Error),
}

/// Read `[image_tagger]` alone, since the tag server needs no other section.
pub fn read_config(path: &Path) -> Result<ImageTaggerConfig, TagServerError> {
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        image_tagger: ImageTaggerConfig,
    }
    let name = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| TagServerError::Read(name.clone(), e))?;
    let config = toml_edit::de::from_str::<File>(&text)
        .map_err(|e| TagServerError::Config(name.clone(), e))?
        .image_tagger;
    if config.api_key.trim().is_empty() {
        return Err(TagServerError::NoKey(name));
    }
    Ok(config)
}

/// Get the model, then answer requests until `shutdown`.
pub async fn serve(
    config: ImageTaggerConfig,
    address: SocketAddr,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), TagServerError> {
    let failed = |e| TagServerError::Listen(address, e);
    let key = config.api_key.clone();
    let tagger = LocalTagger::new(config);
    let mut shutdown = Box::pin(shutdown);
    tokio::select! {
        _ = &mut shutdown => return Ok(()),
        result = tagger.prepare() => result?,
    }
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(failed)?;
    info!(
        "Tag server listening on {}",
        listener.local_addr().map_err(failed)?
    );
    axum::serve(listener, router(tagger, &key))
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(TagServerError::Serve)
}

fn router(tagger: LocalTagger, key: &str) -> Router {
    Router::new()
        .route("/v1/responses", post(respond))
        .route_layer(middleware::from_fn_with_state(
            Arc::<str>::from(key),
            check_key,
        ))
        .route("/healthz", get(async || "ok"))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .with_state(Arc::new(tagger))
}

/// Turn a request without the key away before its image is read.
async fn check_key(
    State(key): State<Arc<str>>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if has_key(request.headers(), &key) {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Takes as long for a key that is nearly right as for any other of the same
/// length.
fn has_key(headers: &HeaderMap, key: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.as_bytes().strip_prefix(b"Bearer "))
        .is_some_and(|given| {
            given.len() == key.len()
                && given
                    .iter()
                    .zip(key.as_bytes())
                    .fold(0, |different, (a, b)| different | (a ^ b))
                    == 0
        })
}

async fn respond(
    State(tagger): State<Arc<LocalTagger>>,
    Json(request): Json<AnalysisRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let image = request
        .image()
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let keywords = tagger.tag(image).await.map_err(|e| {
        warn!("Can't tag an image: {e}");
        let status = match e {
            AnalysisError::Image(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, e.to_string())
    })?;
    info!("Tagged an image: {} keywords", keywords.len());
    let text = serde_json::json!({ "keywords": keywords, "alt_text": "" }).to_string();
    Ok(Json(serde_json::json!({
        "id": "tenrankai",
        "object": "response",
        "status": "completed",
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }],
        }],
    })))
}

#[derive(Deserialize)]
struct AnalysisRequest {
    input: Vec<Message>,
}

#[derive(Deserialize)]
struct Message {
    content: Vec<Content>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Content {
    #[serde(rename = "input_image")]
    Image { image_url: String },
    #[serde(other)]
    Other,
}

impl AnalysisRequest {
    /// The first image, which must be in the request. The server never
    /// fetches one from somewhere else.
    fn image(self) -> Result<Vec<u8>, &'static str> {
        let url = self
            .input
            .into_iter()
            .flat_map(|message| message.content)
            .find_map(|content| match content {
                Content::Image { image_url } => Some(image_url),
                Content::Other => None,
            })
            .ok_or("The request has no image")?;
        let (_, data) = url
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .ok_or("The image is not a base64 data: address")?;
        STANDARD
            .decode(data)
            .map_err(|_| "The image is not valid base64")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        image_analyzer::{
            ImageAnalyzer,
            tests::{png, test_tagger},
        },
        openai::{ImageContext, OpenAIClient, OpenAIConfig, OpenAIError},
    };

    async fn start() -> String {
        let ImageAnalyzer::Local(tagger) = test_tagger() else {
            unreachable!()
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router(tagger, "secret")).await });
        url
    }

    #[tokio::test]
    async fn answers_a_gallery_with_the_right_key() {
        let url = start().await;
        let analyze = async |key: &str, image: Vec<u8>| {
            let client = OpenAIClient::new(OpenAIConfig {
                api_key: key.to_string(),
                api_url: format!("{url}/v1/responses"),
                rate_limit_ms: 0,
                ..Default::default()
            });
            ImageAnalyzer::OpenAI(Box::new(client.unwrap()))
                .analyze(image, "test.png", ImageContext::default())
                .await
        };
        let result = analyze("secret", png([255, 0, 0])).await.unwrap();
        assert_eq!(result.keywords, ["Red"]);
        assert_eq!(result.alt_text, "");

        for key in ["secreT", "secret2", "secre"] {
            let result = analyze(key, png([255, 0, 0])).await;
            assert!(matches!(
                result,
                Err(AnalysisError::OpenAI(OpenAIError::InvalidApiKey))
            ));
        }
        let error = analyze("secret", b"no image".to_vec()).await.unwrap_err();
        assert!(error.to_string().contains("400"), "{error}");
    }

    #[tokio::test]
    async fn only_the_health_check_needs_no_key() {
        let url = start().await;
        let client = reqwest::Client::new();
        let health = client.get(format!("{url}/healthz")).send().await.unwrap();
        assert_eq!(health.status(), 200);
        let post = || client.post(format!("{url}/v1/responses"));
        for request in [
            post(),
            post().header("Authorization", "secret"),
            post().bearer_auth(""),
        ] {
            assert_eq!(request.send().await.unwrap().status(), 401);
        }
        for image_url in ["https://example.com/a.jpg", "data:image/png;base64,?"] {
            let body = serde_json::json!({ "input": [{ "content": [
                { "type": "input_text", "text": "Analyze this" },
                { "type": "input_image", "image_url": image_url },
            ]}]});
            let response = post().bearer_auth("secret").json(&body).send().await;
            assert_eq!(response.unwrap().status(), 400, "{image_url}");
        }
    }

    #[test]
    fn needs_only_a_key_in_its_config() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let read = |text: &str| {
            std::fs::write(&path, text).unwrap();
            read_config(&path)
        };
        let config = read("[image_tagger]\napi_key = \"secret\"\nthreads = 4").unwrap();
        assert_eq!((config.api_key.as_str(), config.threads), ("secret", 4));
        for text in ["", "[image_tagger]", "[image_tagger]\napi_key = \" \""] {
            assert!(matches!(read(text), Err(TagServerError::NoKey(_))));
        }
        let typo = read("[image_tagger]\napi_key = \"secret\"\nthread = 4");
        assert!(matches!(typo, Err(TagServerError::Config(..))));
    }
}
