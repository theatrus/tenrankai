use serde::{Deserialize, Serialize};

use super::types::{AppConfig, CacheQueueConfig, ServerConfig};
use crate::{email, openai};

/// Root configuration structure (config.toml)
///
/// This is the bootstrap configuration that specifies server settings and
/// points to ConfigStorage for site configuration.
///
/// ## Format
/// ```toml
/// [server]
/// host = "0.0.0.0"
/// port = 3000
///
/// [app]
/// name = "My Gallery"
/// config_storage = "config.d"  # Required: path to ConfigStorage
///
/// [email]
/// # Global email provider configuration
///
/// [openai]
/// # Global OpenAI configuration
/// ```
///
/// Site configurations (galleries, posts, static files, templates) are loaded
/// from ConfigStorage, not from this file.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RootConfig {
    /// Server configuration
    pub server: ServerConfig,

    /// Application configuration
    pub app: AppConfig,

    /// Email configuration (shared across all sites)
    #[serde(default)]
    pub email: Option<email::EmailConfig>,

    /// OpenAI configuration (shared across all sites)
    #[serde(default)]
    pub openai: Option<openai::OpenAIConfig>,

    /// Keywords from a model that runs in the server (shared across all sites)
    #[serde(default)]
    pub image_tagger: Option<crate::image_analyzer::ImageTaggerConfig>,

    /// Image analysis on a server of one's own (shared across all sites)
    #[serde(default)]
    pub image_analysis: Option<crate::image_analyzer::ImageAnalysisConfig>,

    /// Cache generation queue configuration
    #[serde(default)]
    pub cache_queue: Option<CacheQueueConfig>,

    /// A program that makes pictures of RAW files
    #[serde(default)]
    pub raw_processor: Option<tenrankai_raw::RawProcessorConfig>,

    /// Plate-solving data files (shared across all sites)
    #[serde(default)]
    pub astro: Option<super::types::AstroConfig>,
}

/// Convert RootConfig to Config
impl From<RootConfig> for super::types::Config {
    fn from(config: RootConfig) -> Self {
        Self {
            server: config.server,
            app: config.app,
            email: config.email,
            openai: config.openai,
            image_tagger: config.image_tagger,
            image_analysis: config.image_analysis,
            cache_queue: config.cache_queue,
            raw_processor: config.raw_processor,
            astro: config.astro,
        }
    }
}

// Type alias for backward compatibility during transition
pub type MultiSiteConfig = RootConfig;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_root_config_to_config() {
        let root = RootConfig {
            server: ServerConfig {
                host: "0.0.0.0".to_string(),
                port: 3000,
                memory_budget_fraction: 0.5,
            },
            app: AppConfig {
                name: "Test".to_string(),
                log_level: crate::LogLevel::Info,
                aws_log_level: crate::LogLevel::Warn,
                cookie_secret: "test".to_string(),
                base_url: None,
                user_database: None,
                config_storage: Some("config.d".to_string()),
                config_reload_interval_seconds: None,
                hosted_mode: false,
            },
            email: None,
            openai: None,
            image_tagger: None,
            image_analysis: None,
            cache_queue: None,
            raw_processor: None,
            astro: None,
        };

        let config: super::super::types::Config = root.into();
        assert_eq!(config.server.port, 3000);
        assert_eq!(config.app.config_storage, Some("config.d".to_string()));
    }
}
