pub mod admin;
pub mod api;
pub mod api_response;
pub mod astro;
pub mod cache;
pub mod commands;
pub mod composite;
pub mod config;
pub mod copyright;
pub mod email;
pub mod faces_api;
pub mod favicon;
pub mod gallery;
pub mod image_analyzer;
pub mod logging;
pub mod login;
pub mod metadata_storage;
pub mod openai;
pub mod permissions;
pub mod posts;
pub mod robots;
pub mod short_url;
pub mod site;
pub mod sitemap;
pub mod startup_checks;
pub mod static_files;
pub mod tag_server;
pub mod template_system;
pub mod templating;
pub mod theme;
pub mod upload;
pub mod webp_encoder;

// Re-export extracted crates for backward compatibility
pub use tenrankai_storage as storage;
pub use tenrankai_users as user_storage;

// Re-export core types
pub use api_response::ApiResponse;
pub use cache::{CacheType, FormatCoverage};
pub use config::{
    AppConfig, Config, GallerySystemConfig, ImageIndexingMode, ImageSizeConfig, PostsSystemConfig,
    PregenerateConfig, PregenerateFormats, PregenerateSizes, PreviewConfig, ServerConfig,
    StaticConfig, TemplateConfig, TileConfig,
};
pub use logging::LogLevel;
pub use template_system::{TemplateCategory, TemplatePath, TemplateType};

use axum::{
    Router,
    extract::{Path, Query},
    http::{HeaderMap, HeaderValue, Request, header::CACHE_CONTROL},
    middleware::{self, Next},
    response::IntoResponse,
};
use site::ResolvedState;
use std::{collections::HashMap, sync::Arc};
use tower_http::trace::TraceLayer;
use tracing::{error, info};

#[derive(Clone)]
pub struct AppState {
    // Site-specific resources (resolved per-request in multi-site mode)
    pub site: Arc<site::Site>,
    // Site manager for multi-site routing (None in single-site mode for backward compat)
    pub site_manager: Option<Arc<site::SiteManager>>,
    // Global resources (shared across all sites)
    pub email_provider: Option<email::DynEmailProvider>,
    pub image_analyzer: Option<Arc<image_analyzer::ImageAnalyzer>>,
    pub cache_queue: Option<cache::queue::DynCacheQueue>,
    pub astro: Option<Arc<astro::AstroContext>>,
}

impl AppState {
    /// Create a new AppState with a different site (used by site resolution middleware)
    pub fn with_site(&self, site: Arc<site::Site>) -> Self {
        Self {
            site,
            site_manager: self.site_manager.clone(),
            email_provider: self.email_provider.clone(),
            image_analyzer: self.image_analyzer.clone(),
            cache_queue: self.cache_queue.clone(),
            astro: self.astro.clone(),
        }
    }

    /// Get the cache generation queue (if enabled)
    pub fn cache_queue(&self) -> Option<&cache::queue::DynCacheQueue> {
        self.cache_queue.as_ref()
    }
}

// Accessor methods for site-specific resources
// These delegate to the Site for backward compatibility
impl AppState {
    pub fn template_engine(&self) -> &Arc<templating::TemplateEngine> {
        self.site.template_engine()
    }

    pub fn static_handler(&self) -> &static_files::StaticFileHandler {
        self.site.static_handler()
    }

    pub fn galleries(&self) -> &Arc<HashMap<String, gallery::SharedGallery>> {
        self.site.galleries()
    }

    pub fn favicon_renderer(&self) -> &favicon::FaviconRenderer {
        self.site.favicon_renderer()
    }

    pub fn posts_managers(&self) -> &Arc<HashMap<String, Arc<posts::PostsManager>>> {
        self.site.posts_managers()
    }

    pub fn login_state(&self) -> &Arc<tokio::sync::RwLock<login::LoginState>> {
        self.site.login_state()
    }

    pub fn user_storage(&self) -> &Option<user_storage::DynUserStorage> {
        self.site.user_storage()
    }

    pub fn email_config(&self) -> Option<&email::SiteEmailConfig> {
        self.site.email_config()
    }

    pub fn config_storage(&self) -> &Option<tenrankai_config_storage::DynConfigStorage> {
        self.site.config_storage()
    }

    pub fn config_storage_url(&self) -> Option<&str> {
        self.site.config_storage_url()
    }

    pub fn site_admins(&self) -> &[String] {
        self.site.site_admins()
    }

    pub fn is_site_admin(&self, username: &str) -> bool {
        self.site.is_site_admin(username)
    }

    pub fn theme(&self) -> Option<&tenrankai_config_storage::StoredThemeConfig> {
        self.site.theme()
    }

    pub fn hosted_mode(&self) -> bool {
        self.site.hosted_mode()
    }

    pub fn webauthn(&self) -> Option<&Arc<webauthn_rs::Webauthn>> {
        self.site.webauthn()
    }

    pub fn is_admin(&self, username: &str) -> bool {
        // Check site-level admins first
        if self.is_site_admin(username) {
            return true;
        }

        // Check gallery-level permissions
        for gallery in self.galleries().values() {
            let permissions = &gallery.get_config().permissions;

            for user_role in &permissions.user_roles {
                if user_role.username.eq_ignore_ascii_case(username) {
                    for role_name in &user_role.roles {
                        if let Some(role) = permissions.roles.get(role_name)
                            && role.permissions.owner_access
                        {
                            return true;
                        }
                        if role_name == "admin" {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

// Accessor methods for site-specific config values
// Use these instead of accessing config fields directly to prevent multi-site bugs
impl AppState {
    /// Get the cookie secret for signing authentication cookies (per-site)
    pub fn cookie_secret(&self) -> &str {
        self.site.cookie_secret()
    }

    /// Get the base URL for generating absolute URLs (per-site)
    pub fn base_url(&self) -> Option<&str> {
        self.site.base_url()
    }

    /// Get the application/site name (per-site)
    pub fn app_name(&self) -> &str {
        self.site.app_name()
    }

    pub fn display_name(&self) -> &str {
        self.site.display_name()
    }
}

// FromRef is automatically implemented for AppState since it implements Clone

async fn static_file_handler(
    ResolvedState(app_state): ResolvedState,
    Path(path): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    // Check if request has version parameter
    let has_version = params.contains_key("v");
    app_state.static_handler().serve(&path, has_version).await
}

async fn server_header_middleware(
    request: Request<axum::body::Body>,
    next: Next,
) -> impl IntoResponse {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();

    // Add server header with version
    let server_value = format!("Tenrankai/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(header_value) = HeaderValue::from_str(&server_value) {
        headers.insert("Server", header_value);
    }

    response
}

async fn signed_in_cache_middleware(
    request: Request<axum::body::Body>,
    next: Next,
) -> impl IntoResponse {
    let signed_in =
        api::get_scoped_cookie_value(request.headers(), login::AuthScope::Session).is_some();
    let mut response = next.run(request).await;
    if signed_in {
        keep_out_of_shared_caches(response.headers_mut());
    }
    response
}

fn keep_out_of_shared_caches(headers: &mut HeaderMap) {
    let allowed = headers
        .get(CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("no-cache");
    let has = |name: &str| {
        allowed
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(name))
    };
    if has("private") || has("no-store") {
        return;
    }
    let mut parts = vec!["private"];
    parts.extend(allowed.split(',').map(str::trim).filter(|part| {
        !part.is_empty()
            && !part.eq_ignore_ascii_case("public")
            && !part.to_ascii_lowercase().starts_with("s-maxage")
    }));
    if let Ok(value) = HeaderValue::from_str(&parts.join(", ")) {
        headers.insert(CACHE_CONTROL, value);
    }
}

/// Create an app for testing with a SiteConfig
/// Note: This does not initialize email, webauthn, or openai - use for testing only
pub async fn create_app(
    site_config: site::SiteConfig,
    galleries: Option<Arc<HashMap<String, gallery::SharedGallery>>>,
) -> axum::Router {
    // Build site from provided SiteConfig
    let mut site_builder = site::SiteBuilder::new(site_config);

    let galleries_provided = galleries.is_some();
    if let Some(provided_galleries) = galleries {
        site_builder = site_builder.with_galleries(provided_galleries);
    }

    let built_site = match site_builder.build().await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            error!("Failed to build site: {}", e);
            panic!("Cannot start without a valid site configuration: {}", e);
        }
    };

    if !galleries_provided {
        for gallery in built_site.galleries().values() {
            if let Err(e) = gallery.refresh_folder_cache().await {
                error!("Failed to build folder cache: {}", e);
            }
        }
    }

    // Start periodic cleanup for login if user database is configured
    if built_site.user_storage().is_some() {
        login::start_periodic_cleanup(built_site.login_state().clone());
    }

    // Create minimal AppState for testing (no email, openai, cache_queue)
    let app_state = AppState {
        site: built_site.clone(),
        site_manager: None,
        email_provider: None,
        image_analyzer: None,
        cache_queue: None,
        astro: None,
    };

    create_router(app_state, built_site)
}

/// Create an app with multi-site support using SiteManager
pub async fn create_app_with_site_manager(
    config: Config,
    site_manager: Arc<site::SiteManager>,
    cache_queue: Option<cache::queue::DynCacheQueue>,
    image_analyzer: Option<Arc<image_analyzer::ImageAnalyzer>>,
) -> axum::Router {
    // In multi-site mode, get the default site from SiteManager
    // The site_resolution_middleware will swap in the correct site per-request
    let built_site = match site_manager.get_default_site().await {
        Some(site) => {
            info!("Using default site '{}' from SiteManager", site.name);
            // Start periodic login cleanup for all sites with user databases
            for site in site_manager.sites().await {
                if site.user_storage().is_some() {
                    login::start_periodic_cleanup(site.login_state().clone());
                }
            }
            site
        }
        None => {
            panic!("SiteManager has no default site configured");
        }
    };

    // Initialize global resources (shared across all sites)

    // Initialize email provider if configured
    let email_provider = if let Some(email_config) = &config.email {
        match email::create_provider(&email_config.provider).await {
            Ok(provider) => {
                info!("Email provider initialized: {}", provider.name());
                Some(provider)
            }
            Err(e) => {
                error!("Failed to initialize email provider: {}", e);
                None
            }
        }
    } else {
        None
    };

    let astro = config.astro.as_ref().and_then(astro::AstroContext::load);

    let app_state = AppState {
        site: built_site.clone(),
        site_manager: Some(site_manager.clone()),
        email_provider,
        image_analyzer,
        cache_queue,
        astro,
    };

    create_router(app_state, built_site)
}

fn create_router(app_state: AppState, built_site: Arc<site::Site>) -> axum::Router {
    let mut router = Router::new()
        .route(
            "/",
            axum::routing::get(templating::template_with_gallery_handler),
        )
        .route(
            "/favicon.ico",
            axum::routing::get(favicon::favicon_ico_handler),
        )
        .route(
            "/favicon-16x16.png",
            axum::routing::get(favicon::favicon_png_16_handler),
        )
        .route(
            "/favicon-32x32.png",
            axum::routing::get(favicon::favicon_png_32_handler),
        )
        .route(
            "/favicon-48x48.png",
            axum::routing::get(favicon::favicon_png_48_handler),
        )
        .route(
            "/robots.txt",
            axum::routing::get(robots::robots_txt_handler),
        )
        .route(
            "/sitemap.xml",
            axum::routing::get(sitemap::sitemap_index_handler),
        )
        .route(
            "/sitemap/{file}",
            axum::routing::get(sitemap::sitemap_chunk_handler),
        )
        .route("/theme.css", axum::routing::get(theme::serve_theme_css))
        .route("/static/{*path}", axum::routing::get(static_file_handler))
        .route(
            "/s/{shortcode}",
            axum::routing::get(short_url::short_url_handler),
        );

    // Add login routes only if user database is configured
    // In multi-site mode, check the site's user_storage; in legacy mode, check config
    if built_site.user_storage().is_some() {
        router = router
            .route("/_login", axum::routing::get(login::login_page))
            .route("/_login/request", axum::routing::post(login::login_request))
            .route("/_login/verify", axum::routing::get(login::verify_login))
            .route("/_login/logout", axum::routing::get(login::logout))
            .route(
                "/_login/passkeys",
                axum::routing::get(templating::template_with_gallery_handler),
            )
            .route(
                "/_login/passkey-enrollment",
                axum::routing::get(login::passkey_enrollment_page),
            )
            .route("/_login/profile", axum::routing::get(login::profile_page))
            .route("/api/verify", axum::routing::get(login::check_auth_status))
            .route(
                "/api/refresh-static-versions",
                axum::routing::post(api::refresh_static_versions),
            );

        // WebAuthn routes are always registered; handlers guard on webauthn().is_some()
        router = router
            .route(
                "/api/webauthn/check-passkeys",
                axum::routing::post(login::webauthn::check_user_has_passkeys),
            )
            .route(
                "/api/webauthn/register/start",
                axum::routing::post(login::webauthn::start_passkey_registration),
            )
            .route(
                "/api/webauthn/register/finish/{reg_id}",
                axum::routing::post(login::webauthn::finish_passkey_registration),
            )
            .route(
                "/api/webauthn/authenticate/start",
                axum::routing::post(login::webauthn::start_passkey_authentication),
            )
            .route(
                "/api/webauthn/authenticate/finish/{auth_id}",
                axum::routing::post(login::webauthn::finish_passkey_authentication),
            )
            .route(
                "/api/webauthn/passkeys",
                axum::routing::get(login::webauthn::list_passkeys),
            )
            .route(
                "/api/webauthn/passkeys/{passkey_id}",
                axum::routing::delete(login::webauthn::delete_passkey),
            )
            .route(
                "/api/webauthn/passkeys/{passkey_id}/name",
                axum::routing::put(login::webauthn::update_passkey_name),
            );

        // Admin routes (require owner_access permission)
        router = router
            // User management
            .route("/_admin/api/users", axum::routing::get(admin::list_users))
            .route("/_admin/api/users", axum::routing::post(admin::create_user))
            .route(
                "/_admin/api/users/{username}",
                axum::routing::get(admin::get_user),
            )
            .route(
                "/_admin/api/users/{username}",
                axum::routing::put(admin::update_user),
            )
            .route(
                "/_admin/api/users/{username}",
                axum::routing::delete(admin::delete_user),
            )
            .route(
                "/_admin/api/users/{username}/invite",
                axum::routing::post(admin::send_invite),
            )
            // Gallery management
            .route(
                "/_admin/api/galleries",
                axum::routing::get(admin::list_galleries),
            )
            .route(
                "/_admin/api/galleries/{name}",
                axum::routing::get(admin::get_gallery),
            )
            .route(
                "/_admin/api/galleries/{name}/permissions",
                axum::routing::put(admin::update_gallery_permissions),
            )
            .route(
                "/_admin/api/galleries/{gallery}/users/{username}/roles",
                axum::routing::get(admin::get_user_gallery_roles).put(admin::assign_user_roles),
            )
            // Role management
            .route(
                "/_admin/api/roles",
                axum::routing::get(admin::list_roles).post(admin::create_role),
            )
            .route(
                "/_admin/api/roles/{name}",
                axum::routing::get(admin::get_role)
                    .put(admin::update_role)
                    .delete(admin::delete_role),
            )
            // Permission groups (for UI organization)
            .route(
                "/_admin/api/permission-groups",
                axum::routing::get(admin::list_permission_groups),
            )
            // Hosted mode
            .route(
                "/_admin/api/hosted-mode",
                axum::routing::get(admin::get_hosted_mode),
            )
            // Site management (ConfigStorage mode)
            .route("/_admin/api/sites", axum::routing::get(admin::list_sites))
            .route(
                "/_admin/api/sites/{name}",
                axum::routing::get(admin::get_site).put(admin::update_site),
            )
            .route(
                "/_admin/api/sites/{site}/galleries",
                axum::routing::get(admin::list_site_galleries),
            )
            .route(
                "/_admin/api/sites/{site}/galleries/{name}",
                axum::routing::get(admin::get_site_gallery)
                    .post(admin::create_site_gallery)
                    .put(admin::update_site_gallery)
                    .delete(admin::delete_site_gallery),
            )
            .route(
                "/_admin/api/sites/{site}/galleries/{gallery}/folders",
                axum::routing::get(admin::list_gallery_folders),
            )
            .route(
                "/_admin/api/sites/{site}/galleries/{gallery}/folders/{folder_path}",
                axum::routing::get(admin::get_folder_permissions)
                    .put(admin::update_folder_permissions),
            )
            .route(
                "/_admin/api/sites/{site}/galleries/{gallery}/folders/{folder_path}/share",
                axum::routing::post(admin::share_folder),
            )
            .route(
                "/_admin/api/sites/{site}/galleries/{gallery}/folders/{folder_path}/images",
                axum::routing::get(admin::list_folder_images),
            )
            // Image management (site determined from host)
            .route(
                "/_admin/api/galleries/{gallery}/images/rename",
                axum::routing::post(admin::rename_gallery_image),
            )
            .route(
                "/_admin/api/galleries/{gallery}/duplicates",
                axum::routing::get(admin::list_duplicates),
            )
            .route(
                "/_admin/api/galleries/{gallery}/duplicates/keep-all",
                axum::routing::post(admin::keep_all_duplicates),
            )
            .route(
                "/_admin/api/galleries/{gallery}/duplicates/delete",
                axum::routing::post(admin::delete_duplicates),
            )
            .route(
                "/_admin/api/galleries/{gallery}/images",
                axum::routing::delete(admin::delete_gallery_images_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/images/hide",
                axum::routing::post(admin::hide_gallery_images_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/create",
                axum::routing::post(admin::create_gallery_folder_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}",
                axum::routing::delete(admin::delete_gallery_folder_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/rename",
                axum::routing::post(admin::rename_gallery_folder_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/move",
                axum::routing::post(admin::move_gallery_folder),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/images/move",
                axum::routing::post(admin::move_gallery_images_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/images/copy",
                axum::routing::post(admin::copy_gallery_images_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/folders/{folder_path}/sort-order",
                axum::routing::put(admin::update_sort_order_resolved),
            )
            .route(
                "/_admin/api/galleries/{gallery}/watermark-folder",
                axum::routing::post(admin::ensure_watermark_folder),
            )
            .route(
                "/_admin/api/sites/{site}/permissions",
                axum::routing::get(admin::get_site_permissions).put(admin::update_site_permissions),
            )
            .route(
                "/_admin/api/sites/{site}/reload",
                axum::routing::post(admin::reload_site),
            )
            // Theme management
            .route(
                "/_admin/api/theme",
                axum::routing::get(admin::get_theme)
                    .put(admin::update_theme)
                    .delete(admin::reset_theme),
            )
            // Admin SPA catch-all (must be last)
            .route("/_admin", axum::routing::get(admin::admin_spa_handler))
            .route(
                "/_admin/{*path}",
                axum::routing::get(admin::admin_spa_handler),
            );

        // Upload routes (Tus protocol for resumable uploads)
        // Note: Folder path is passed in Upload-Metadata header (key: folderPath), not in URL
        // Need larger body limit for chunk uploads (default is 2MB, we use 5MB chunks)
        use axum::extract::DefaultBodyLimit;
        router = router
            .route("/_upload", axum::routing::options(upload::options_handler))
            .route(
                "/_upload/{gallery}",
                axum::routing::options(upload::gallery_options_handler).post(upload::create_upload),
            )
            .route(
                "/_upload/{gallery}/{upload_id}",
                axum::routing::options(upload::options_handler)
                    .head(upload::head_upload)
                    .patch(upload::patch_upload)
                    .delete(upload::delete_upload)
                    .layer(DefaultBodyLimit::max(10 * 1024 * 1024)), // 10MB to accommodate 5MB chunks with headers
            );
    }

    // Add gallery routes dynamically based on site's galleries
    // In multi-site mode, galleries come from the site; in legacy mode, from config
    for (gallery_name, gallery) in built_site.galleries().iter() {
        let gallery_config = gallery.get_config();
        let prefix = &gallery_config.url_prefix;
        let name = gallery_name.clone();

        // Root route for gallery (with and without trailing slash)
        router = router.route(
            prefix,
            axum::routing::get({
                let name = name.clone();
                move |state, query, auth| {
                    gallery::gallery_root_handler_for_named(state, Path(name), query, auth)
                }
            }),
        );
        router = router.route(
            &format!("{}/", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, query, auth| {
                    gallery::gallery_root_handler_for_named(state, Path(name), query, auth)
                }
            }),
        );

        // Gallery folder browsing
        router = router.route(
            &format!("{}/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, query, auth| {
                    let gallery_path = path.0.trim_end_matches('/').to_string();
                    gallery::gallery_handler_for_named(
                        state,
                        Path((name, gallery_path)),
                        query,
                        auth,
                    )
                }
            }),
        );

        // All images with a tag
        router = router.route(
            &format!("{}/_tag/{{*tag}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, tag: Path<String>, auth| {
                    gallery::tag_handler_for_named(state, Path((name, tag.0)), auth)
                }
            }),
        );

        // All images that a search finds
        router = router.route(
            &format!("{}/_search", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, query, auth| {
                    gallery::search_handler_for_named(state, Path(name), query, auth)
                }
            }),
        );

        // Image serving (legacy query parameter format)
        router = router.route(
            &format!("{}/image/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, query, method, headers, auth| {
                    let image_path = path.0;
                    gallery::image_handler_for_named(
                        state,
                        Path((name, image_path)),
                        query,
                        method,
                        headers,
                        auth,
                    )
                }
            }),
        );

        router = router.route(
            &format!("{}/_video/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, method, headers, auth| {
                    gallery::video_handler_for_named(
                        state,
                        Path((name, path.0)),
                        method,
                        headers,
                        auth,
                    )
                }
            }),
        );

        // Image serving (new path-based format)
        router = router.route(
            &format!("{}/_image/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, method, headers, auth| {
                    let full_path = path.0;
                    gallery::image_handler_for_named_v2(
                        state,
                        Path((name, full_path)),
                        method,
                        headers,
                        auth,
                    )
                }
            }),
        );

        // Image detail view
        router = router.route(
            &format!("{}/detail/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let detail_path = path.0;
                    gallery::image_detail_handler_for_named(state, Path((name, detail_path)), auth)
                }
            }),
        );

        // Gallery folder download (zip)
        router = router.route(
            &format!("{}/_download/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state,
                      path: Path<String>,
                      query: Query<gallery::DownloadFolderQuery>,
                      auth| {
                    let download_path = path.0;
                    gallery::download_folder_handler(
                        state,
                        Path((name, download_path)),
                        query,
                        auth,
                    )
                }
            }),
        );

        // Gallery root download (zip)
        router = router.route(
            &format!("{}/_download", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, query: Query<gallery::DownloadFolderQuery>, auth| {
                    gallery::download_folder_handler(
                        state,
                        Path((name, String::new())),
                        query,
                        auth,
                    )
                }
            }),
        );

        // RAW file download
        router = router.route(
            &format!("{}/_raw/{{*path}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, headers, auth| {
                    let raw_path = path.0;
                    gallery::raw_download_handler(state, Path((name, raw_path)), headers, auth)
                }
            }),
        );

        // API routes for gallery
        router = router.route(
            &format!("/api/gallery/{}/preview", name),
            axum::routing::get({
                let name = name.clone();
                move |state, query| api::gallery_preview_handler_for_named(state, Path(name), query)
            }),
        );

        router = router.route(
            &format!("/api/gallery/{}/composite/{{*path}}", name),
            axum::routing::get({
                let name = name.clone();
                move |state,
                      path: Path<String>,
                      headers: axum::http::HeaderMap,
                      auth: crate::login::OptionalAuth| {
                    let composite_path = path.0;
                    api::gallery_composite_preview_handler_for_named(
                        state,
                        Path((name, composite_path)),
                        headers,
                        auth,
                    )
                }
            }),
        );

        // API route for gallery data (JSON response)
        router = router.route(
            &format!("/api/gallery/{}/data/{{*path}}", name),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, query, auth| {
                    let gallery_path = path.0;
                    api::gallery_api_handler_for_named_http(
                        state,
                        Path((name, gallery_path)),
                        query,
                        auth,
                    )
                }
            }),
        );

        // Same JSON endpoint for the gallery root (the wildcard above does not
        // match an empty path).
        router = router.route(
            &format!("/api/gallery/{}/data", name),
            axum::routing::get({
                let name = name.clone();
                move |state, query, auth| {
                    api::gallery_api_handler_for_named_http(
                        state,
                        Path((name, String::new())),
                        query,
                        auth,
                    )
                }
            }),
        );

        // API route for image detail data (JSON response)
        router = router.route(
            &format!("/api/gallery/{}/image/{{*path}}", name),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let image_path = path.0;
                    api::image_detail_api_handler_for_named_http(
                        state,
                        Path((name, image_path)),
                        auth,
                    )
                }
            }),
        );

        {
            let faces = format!("/api/gallery/{}/faces/{{*path}}", name);
            let uncovered = format!("/api/gallery/{}/uncovered/{{*path}}", name);
            router = router
                .route(
                    &faces,
                    axum::routing::get({
                        let name = name.clone();
                        move |state, path: Path<String>, auth| {
                            faces_api::get_faces(state, Path((name, path.0)), auth)
                        }
                    })
                    .put({
                        let name = name.clone();
                        move |state, path: Path<String>, auth, body| {
                            faces_api::save_faces(state, Path((name, path.0)), auth, body)
                        }
                    }),
                )
                .route(
                    &uncovered,
                    axum::routing::get({
                        let name = name.clone();
                        move |state, path: Path<String>, auth| {
                            faces_api::uncovered_image(state, Path((name, path.0)), auth)
                        }
                    }),
                );
        }

        // API route for image metadata (get/update)
        router = router.route(
            &format!("/api/gallery/{}/astro/{{*path}}", name),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let image_path = path.0;
                    astro::astro_handler(state, Path((name, image_path)), auth)
                }
            }),
        );

        router = router
            .route(
                &format!("/api/gallery/{}/metadata/{{*path}}", name),
                axum::routing::get({
                    let name = name.clone();
                    move |state, path: Path<String>, auth| {
                        let image_path = path.0;
                        api::get_metadata_handler(state, Path((name, image_path)), auth)
                    }
                }),
            )
            .route(
                &format!("/api/gallery/{}/metadata/{{*path}}", name),
                axum::routing::put({
                    let name = name.clone();
                    move |state, path: Path<String>, auth, request| {
                        let image_path = path.0;
                        api::update_metadata_handler(state, Path((name, image_path)), auth, request)
                    }
                }),
            );

        // API route for adding comments
        router = router.route(
            &format!("/api/gallery/{}/comments/{{*path}}", name),
            axum::routing::post({
                let name = name.clone();
                move |state, path: Path<String>, auth, request| {
                    let image_path = path.0;
                    api::add_comment_handler(state, Path((name, image_path)), auth, request)
                }
            }),
        );

        // API route for editing comments - using separate path structure
        router = router.route(
            &format!(
                "/api/gallery/{}/comment/{{comment_id}}/edit/{{*image_path}}",
                name
            ),
            axum::routing::put({
                let name = name.clone();
                move |state, path: Path<(String, String)>, auth, request| {
                    let (comment_id, image_path) = path.0;
                    api::edit_comment_handler(
                        state,
                        Path((name, image_path, comment_id)),
                        auth,
                        request,
                    )
                }
            }),
        );

        // API route for deleting comments - using separate path structure
        router = router.route(
            &format!(
                "/api/gallery/{}/comment/{{comment_id}}/delete/{{*image_path}}",
                name
            ),
            axum::routing::delete({
                let name = name.clone();
                move |state, path: Path<(String, String)>, auth| {
                    let (comment_id, image_path) = path.0;
                    api::delete_comment_handler(state, Path((name, image_path, comment_id)), auth)
                }
            }),
        );

        // API route for AI image analysis
        router = router.route(
            &format!("/api/gallery/{}/analyze/{{*path}}", name),
            axum::routing::post({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let image_path = path.0;
                    api::analyze_image_handler(state, Path((name, image_path)), auth)
                }
            }),
        );

        // API route for AI folder analysis (batch)
        router = router.route(
            &format!("/api/gallery/{}/analyze-folder/{{*path}}", name),
            axum::routing::post({
                let name = name.clone();
                move |state, path: Path<String>, auth, request| {
                    let folder_path = path.0;
                    api::analyze_folder_handler(state, Path((name, folder_path)), auth, request)
                }
            }),
        );

        // API route for AI analysis of root folder
        router = router.route(
            &format!("/api/gallery/{}/analyze-folder", name),
            axum::routing::post({
                let name = name.clone();
                move |state, auth, request| {
                    api::analyze_folder_handler(state, Path((name, String::new())), auth, request)
                }
            }),
        );

        // API route for updating folder description (subfolder)
        // Note: catch-all path must be at end of route, so we use /folder-description/{*path}
        router = router.route(
            &format!("/api/gallery/{}/folder-description/{{*path}}", name),
            axum::routing::put({
                let name = name.clone();
                move |state, path: Path<String>, auth, request| {
                    let folder_path = path.0;
                    api::update_folder_description_handler(
                        state,
                        Path((name, folder_path)),
                        auth,
                        request,
                    )
                }
            }),
        );

        // API route for updating folder description (root folder)
        router = router.route(
            &format!("/api/gallery/{}/folder-description", name),
            axum::routing::put({
                let name = name.clone();
                move |state, auth, request| {
                    api::update_folder_description_handler(
                        state,
                        Path((name, String::new())),
                        auth,
                        request,
                    )
                }
            }),
        );

        // API route for updating image description
        // Note: catch-all path must be at end of route, so we use /image-description/{*path}
        router = router.route(
            &format!("/api/gallery/{}/image-description/{{*path}}", name),
            axum::routing::put({
                let name = name.clone();
                move |state, path: Path<String>, auth, request| {
                    let image_path = path.0;
                    api::update_image_description_handler(
                        state,
                        Path((name, image_path)),
                        auth,
                        request,
                    )
                }
            }),
        );
    }

    // Add posts routes dynamically based on site's posts managers
    // In multi-site mode, posts come from the site; in legacy mode, from config
    for (posts_name, posts_manager) in built_site.posts_managers().iter() {
        let posts_config = posts_manager.get_config();
        let prefix = &posts_config.url_prefix;
        let name = posts_name.clone();

        // Index route for posts listing
        router = router.route(
            prefix,
            axum::routing::get({
                let name = name.clone();
                move |state, auth, query| {
                    posts::handlers::posts_index_handler(state, Path(name), auth, query)
                }
            }),
        );

        // RSS feed for the whole posts system
        router = router.route(
            &format!("{}/feed.xml", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, auth| posts::handlers::posts_feed_handler(state, Path(name), auth)
            }),
        );

        // Category index and per-category feed ("category" is a reserved slug)
        router = router.route(
            &format!("{}/category/{{category}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth, query| {
                    let category = path.0;
                    posts::handlers::posts_category_index_handler(
                        state,
                        Path((name, category)),
                        auth,
                        query,
                    )
                }
            }),
        );
        router = router.route(
            &format!("{}/category/{{category}}/feed.xml", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let category = path.0;
                    posts::handlers::posts_category_feed_handler(
                        state,
                        Path((name, category)),
                        auth,
                    )
                }
            }),
        );

        // Detail route for individual posts
        router = router.route(
            &format!("{}/{{*slug}}", prefix),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let slug = path.0;
                    posts::handlers::post_detail_handler(state, Path((name, slug)), auth)
                }
            }),
        );

        // JSON preview for the embeddable posts summary block
        router = router.route(
            &format!("/api/posts/{}/preview", name),
            axum::routing::get({
                let name = name.clone();
                move |state, auth, query| {
                    posts::handlers::posts_preview_handler(state, Path(name), auth, query)
                }
            }),
        );

        // Refresh route for posts
        router = router.route(
            &format!("/api/posts/{}/refresh", name),
            axum::routing::post({
                let name = name.clone();
                move |state| posts::handlers::refresh_posts_handler(state, Path(name))
            }),
        );

        // Post creation (slug is in the request body)
        router = router.route(
            &format!("/api/posts/{}/source", name),
            axum::routing::post({
                let name = name.clone();
                move |state, auth, request| {
                    posts::handlers::create_post_handler(state, Path(name), auth, request)
                }
            }),
        );

        // Post source read/update/delete for the editor
        router = router.route(
            &format!("/api/posts/{}/source/{{*slug}}", name),
            axum::routing::get({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let slug = path.0;
                    posts::handlers::get_post_source_handler(state, Path((name, slug)), auth)
                }
            })
            .put({
                let name = name.clone();
                move |state, path: Path<String>, auth, request| {
                    let slug = path.0;
                    posts::handlers::update_post_handler(state, Path((name, slug)), auth, request)
                }
            })
            .delete({
                let name = name.clone();
                move |state, path: Path<String>, auth| {
                    let slug = path.0;
                    posts::handlers::delete_post_handler(state, Path((name, slug)), auth)
                }
            }),
        );
    }

    // Add catch-all route for templates
    router = router.route(
        "/{*path}",
        axum::routing::get(templating::template_with_gallery_handler),
    );

    // Add site resolution middleware if in multi-site mode
    let router = if app_state.site_manager.is_some() {
        router.layer(middleware::from_fn_with_state(
            app_state.clone(),
            site::site_resolution_middleware,
        ))
    } else {
        router
    };

    router
        .layer(middleware::from_fn(signed_in_cache_middleware))
        .layer(middleware::from_fn(server_header_middleware))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &axum::http::Request<_>| {
                    let method = request.method();
                    let uri = request.uri();
                    let matched_path = request
                        .extensions()
                        .get::<axum::extract::MatchedPath>()
                        .map(|matched_path| matched_path.as_str());

                    tracing::info_span!(
                        "http_request",
                        method = %method,
                        uri = %uri,
                        matched_path,
                    )
                })
                .on_request(|request: &axum::http::Request<_>, _span: &tracing::Span| {
                    let method = request.method();
                    let uri = request.uri();
                    let headers = request.headers();
                    let user_agent = headers
                        .get("user-agent")
                        .and_then(|h| h.to_str().ok())
                        .unwrap_or("-");
                    let referer = headers
                        .get("referer")
                        .and_then(|h| h.to_str().ok())
                        .unwrap_or("-");

                    tracing::info!(
                        target: "access_log",
                        method = %method,
                        path = %uri.path(),
                        query = ?uri.query(),
                        user_agent = %user_agent,
                        referer = %referer,
                        "request"
                    );
                })
                .on_response(
                    |response: &axum::http::Response<_>,
                     latency: std::time::Duration,
                     _span: &tracing::Span| {
                        let status = response.status();
                        let size = response
                            .headers()
                            .get("content-length")
                            .and_then(|h| h.to_str().ok())
                            .unwrap_or("-");

                        tracing::info!(
                            target: "access_log",
                            status = %status,
                            size = %size,
                            latency_ms = %latency.as_millis(),
                            "response"
                        );
                    },
                ),
        )
        .with_state(app_state)
}
