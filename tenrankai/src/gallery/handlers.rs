use super::GalleryQuery;
use super::types::ImageSize;
use crate::{ApiResponse, site::ResolvedState};
use axum::{
    extract::{Path, Query},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use std::time::SystemTime;
use tracing::{debug, error};

// Named gallery handlers for multiple gallery support
#[axum::debug_handler(state = crate::AppState)]
pub async fn gallery_root_handler_for_named(
    ResolvedState(app_state): ResolvedState,
    Path(gallery_name): Path<String>,
    Query(query): Query<GalleryQuery>,
    auth: crate::login::OptionalAuth,
) -> impl IntoResponse {
    gallery_handler_for_named(
        ResolvedState(app_state),
        Path((gallery_name, "".to_string())),
        Query(query),
        auth,
    )
    .await
}

async fn unlisted_folder_response(
    gallery: &super::Gallery,
    folder_path: &str,
    missing: ApiResponse,
) -> Option<ApiResponse> {
    if gallery.folder_cache.is_empty().await {
        return Some(ApiResponse::ServiceUnavailable);
    }
    let folder = super::grouping::listed_folder(folder_path);
    (!gallery.folder_cache.contains(&folder).await).then_some(missing)
}

#[axum::debug_handler(state = crate::AppState)]
pub async fn gallery_handler_for_named(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, path)): Path<(String, String)>,
    Query(query): Query<GalleryQuery>,
    auth: crate::login::OptionalAuth,
) -> impl IntoResponse {
    let template_engine = app_state.template_engine();

    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => {
            error!("Gallery '{}' not found", gallery_name);
            return ApiResponse::GalleryNotFound.into_response();
        }
    };

    // Resolve permissions for this path
    let user_permissions = match crate::permissions::resolve_permissions_for_path(
        &app_state,
        &gallery_name,
        &path,
        auth.username(),
    )
    .await
    {
        Ok(perms) => perms,
        Err(e) => {
            error!(
                "Failed to resolve permissions for gallery '{}' path '{}': {:?}",
                gallery_name, path, e
            );
            return ApiResponse::InternalServerError.into_response();
        }
    };

    if !user_permissions.permissions.can_view {
        if let Some(response) =
            unlisted_folder_response(gallery, &path, ApiResponse::DirectoryNotFound).await
        {
            return response.into_response();
        }
        // If user is not authenticated and public role is "none", redirect to login
        if !auth.is_authenticated() {
            let return_url = if path.is_empty() {
                format!("/{}", gallery_name)
            } else {
                format!("/{}/{}", gallery_name, path)
            };

            let login_url = format!("/_login?return={}", urlencoding::encode(&return_url));
            return axum::response::Redirect::temporary(&login_url).into_response();
        } else {
            // User is authenticated but doesn't have access, return 403
            return ApiResponse::AccessDenied.into_response();
        }
    }

    let (directories, images) = match gallery
        .list_directory_with_user(&path, auth.username())
        .await
    {
        Ok(result) => {
            tracing::debug!(
                "Handler received: {} directories, {} images",
                result.0.len(),
                result.1.len()
            );
            result
        }
        Err(e) => {
            error!("Failed to list directory: {}", e);
            return ApiResponse::DirectoryNotFound.into_response();
        }
    };

    // Get the JSON data from the API endpoint - this is the single source of truth
    // The API endpoint already fetches breadcrumbs, folder metadata, and permissions
    let gallery_api_response = crate::api::gallery_api_handler_for_named(
        ResolvedState(app_state.clone()),
        axum::extract::Path((gallery_name.clone(), path.clone())),
        axum::extract::Query(query.clone()),
        auth.clone(),
    )
    .await;

    let (gallery_data_json, api_data) = match gallery_api_response {
        Ok(axum::Json(data)) => {
            let json = json_for_script(&data);
            (json, Some(data))
        }
        Err(_) => ("{}".to_string(), None),
    };

    // Extract data from API response (avoiding duplicate fetches)
    let breadcrumbs = api_data
        .as_ref()
        .map(|d| d.breadcrumbs.clone())
        .unwrap_or_default();
    let folder_title = api_data.as_ref().and_then(|d| d.folder_title.clone());
    let folder_description = api_data.as_ref().and_then(|d| d.folder_description.clone());
    let folder_description_markdown = api_data
        .as_ref()
        .and_then(|d| d.folder_description_markdown.clone());
    let user_permissions = api_data
        .as_ref()
        .map(|d| {
            crate::permissions::UserPermissions::new(
                auth.username().map(String::from),
                d.permissions.clone(),
            )
        })
        .unwrap_or_else(|| {
            crate::permissions::UserPermissions::new(None::<String>, Default::default())
        });

    // Check if this is the root path
    let is_root = path.is_empty() || path == "/";

    // Combine directories and images for the template's items array
    let mut items = directories.clone();
    items.extend(images.clone());

    let gallery_config = gallery.get_config();

    // Determine OpenGraph image - use composite if we have 2+ images, otherwise use first image
    let (og_image, og_image_width, og_image_height) = if images.len() >= 2 {
        // Use composite image for galleries with multiple images
        let composite_path = if path.is_empty() { "_root" } else { &path };
        let og_image_url = format!(
            "{}/api/gallery/{}/composite/{}",
            app_state.base_url().unwrap_or(""),
            gallery_name,
            composite_path
        );
        (Some(og_image_url), Some(1210), Some(1210))
    } else if let Some(first_image) = images.first() {
        // Use the first image if we only have one
        let og_image_url = format!(
            "{}{}",
            app_state.base_url().unwrap_or(""),
            first_image.gallery_url.as_ref().unwrap_or(&String::new())
        );
        (
            Some(og_image_url),
            first_image.dimensions.map(|d| d.0),
            first_image.dimensions.map(|d| d.1),
        )
    } else {
        (None, None, None)
    };

    let liquid_context = liquid::object!({
        "site_name": app_state.site.name.clone(),
        "gallery_name": gallery_name,
        "gallery_url": gallery_config.url_prefix,
        "gallery_path": path,
        "search_enabled": gallery_config.search,
        "search_in": escape_html(&path),
        "breadcrumbs": breadcrumbs,
        "images": images,
        "items": items,
        "gallery_data_json": gallery_data_json,
        "folder_title": folder_title,
        "folder_description": folder_description,
        "folder_description_markdown": folder_description_markdown,
        "page_title": if is_root { "Gallery".to_string() } else {
            folder_title.clone().unwrap_or_else(|| breadcrumbs.last().map(|b| b.name.clone()).unwrap_or_else(|| "Gallery".to_string()))
        },
        "meta_description": folder_description.as_ref().map(|desc_html| {
            // Strip HTML tags from the description
            let stripped = desc_html
                .replace("<p>", "")
                .replace("</p>", " ")
                .replace("<br>", " ")
                .replace("<br/>", " ")
                .replace("<br />", " ")
                .split('<')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();

            if stripped.is_empty() {
                "".to_string()
            } else {
                // Limit length for meta description
                if stripped.len() > 160 {
                    format!("{}...", &stripped[..157])
                } else {
                    stripped
                }
            }
        }).unwrap_or_else(|| "".to_string()),
        "base_url": app_state.base_url(),
        "og_title": folder_title.clone().unwrap_or_else(|| {
            if is_root {
                "Photo Gallery".to_string()
            } else {
                format!("{} - Photo Gallery", breadcrumbs.last().map(|b| &b.display_name).unwrap_or(&"Gallery".to_string()))
            }
        }),
        "og_description": folder_description.as_ref().map(|desc_html| {
            // Strip HTML tags from the description for OpenGraph
            let stripped = desc_html
                .replace("<p>", "")
                .replace("</p>", " ")
                .replace("<br>", " ")
                .replace("<br/>", " ")
                .replace("<br />", " ")
                .split('<')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();

            if stripped.is_empty() {
                "".to_string()
            } else {
                // Limit length for social media
                if stripped.len() > 160 {
                    format!("{}...", &stripped[..157])
                } else {
                    stripped
                }
            }
        }).unwrap_or_else(|| "".to_string()),
        "og_image": og_image,
        "og_image_width": og_image_width,
        "og_image_height": og_image_height,
        "twitter_card_type": "summary_large_image",
        "is_authenticated": auth.is_authenticated(),
        "current_user": auth.username().unwrap_or_default().to_string(),
        "permissions": serde_json::to_value(&user_permissions.permissions).unwrap_or_else(|_| serde_json::json!({})),
        "hidden_images_json": if user_permissions.permissions.owner_access {
            // For owners, provide the list of hidden images so they can be marked in the UI
            // Translate filenames to URL IDs so frontend can match them against image URLs
            let folder_metadata = gallery.read_folder_metadata_full(&path).await;
            let filenames: Vec<String> = folder_metadata
                .map(|m| m.config.hidden_images)
                .unwrap_or_default();
            let indexer = gallery.image_indexer.read().await;
            let hidden_images: Vec<String> = filenames
                .into_iter()
                .filter_map(|filename| {
                    let full_path = if path.is_empty() {
                        filename.clone()
                    } else {
                        format!("{}/{}", path, filename)
                    };
                    indexer.get_index(&full_path).map(|url_path| {
                        url_path.rsplit('/').next().unwrap_or(url_path).to_string()
                    })
                })
                .collect();
            serde_json::to_string(&hidden_images).unwrap_or_else(|_| "[]".to_string())
        } else {
            "[]".to_string()
        },
    });

    match template_engine
        .render_template(&gallery_config.gallery_template, liquid_context)
        .await
    {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            error!("Template rendering error: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR).into_response()
        }
    }
}

/// The page with all images that have a tag or an AI keyword
#[axum::debug_handler(state = crate::AppState)]
pub async fn tag_handler_for_named(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, tag)): Path<(String, String)>,
    auth: crate::login::OptionalAuth,
) -> impl IntoResponse {
    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => return ApiResponse::GalleryNotFound.into_response(),
    };
    if gallery.folder_cache.is_empty().await {
        return ApiResponse::ServiceUnavailable.into_response();
    }

    let tag = crate::metadata_storage::normalize_tag(&tag);
    let images = match gallery.images_with_tag(&tag, auth.username()).await {
        Ok(images) => images,
        Err(e) => {
            error!("Failed to find the images with tag '{}': {}", tag, e);
            return ApiResponse::InternalServerError.into_response();
        }
    };
    if images.is_empty() {
        return ApiResponse::NotFound.into_response();
    }

    let found = FoundImages {
        title: tag.clone(),
        images,
        tag: Some(tag),
        ..Default::default()
    };
    render_found_images(&app_state, gallery, &gallery_name, &auth, found).await
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
    /// The folder to search
    #[serde(default, rename = "in")]
    within: String,
}

/// Longer searches are cut off here, because each word takes time.
const MAX_SEARCH_CHARS: usize = 200;

/// Visitors can search without logging in, and a short search can find every
/// image of a large gallery.
const MAX_FOUND_IMAGES: usize = 500;

/// The page with all images that a search finds
#[axum::debug_handler(state = crate::AppState)]
pub async fn search_handler_for_named(
    ResolvedState(app_state): ResolvedState,
    Path(gallery_name): Path<String>,
    Query(query): Query<SearchQuery>,
    auth: crate::login::OptionalAuth,
) -> impl IntoResponse {
    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => return ApiResponse::GalleryNotFound.into_response(),
    };
    if !gallery.get_config().search {
        return ApiResponse::NotFound.into_response();
    }
    if gallery.folder_cache.is_empty().await {
        return ApiResponse::ServiceUnavailable.into_response();
    }

    let search: String = query.q.trim().chars().take(MAX_SEARCH_CHARS).collect();
    let within = query.within.trim_matches('/');
    let result = match gallery
        .search_images(&search, within, auth.username())
        .await
    {
        Ok(result) => result,
        Err(e) => {
            error!("Failed to search for '{}': {}", search, e);
            return ApiResponse::InternalServerError.into_response();
        }
    };
    let mut images = result.images;
    let place = if result.within.is_empty() {
        ""
    } else {
        " in this folder"
    };
    let description = match images.len() {
        0 => None,
        1 => Some(format!("1 match{place}")),
        count if count > MAX_FOUND_IMAGES => Some(format!(
            "The first {MAX_FOUND_IMAGES} of {count} matches{place}. Add a word to find fewer."
        )),
        count => Some(format!("{count} matches{place}")),
    };
    images.truncate(MAX_FOUND_IMAGES);

    let url = format!(
        "{}/_search?q={}",
        gallery.get_config().url_prefix,
        urlencoding::encode(&search)
    );
    let mut links = Vec::new();
    if !result.within.is_empty() {
        links.push(SearchLink {
            url: url.clone(),
            title: "Whole gallery".to_string(),
            count: result.total,
        });
    }
    links.extend(result.folders.into_iter().map(|folder| SearchLink {
        url: format!("{url}&amp;in={}", urlencoding::encode(&folder.path)),
        title: escape_html(&folder.title),
        count: folder.count,
    }));
    let found = FoundImages {
        title: if search.is_empty() {
            "Search".to_string()
        } else {
            format!("Search: {search}")
        },
        description,
        images,
        tag: None,
        search: Some(search),
        within: result.within,
        links,
    };
    render_found_images(&app_state, gallery, &gallery_name, &auth, found).await
}

/// The same search in another folder
#[derive(serde::Serialize)]
struct SearchLink {
    url: String,
    title: String,
    count: usize,
}

/// Images from all over the gallery, for a page of their own
#[derive(Default)]
struct FoundImages {
    title: String,
    /// Plain text without anything that people typed
    description: Option<String>,
    images: Vec<super::GalleryItem>,
    tag: Option<String>,
    search: Option<String>,
    /// The folder that was searched after the ones above it, with titles
    within: Vec<(String, String)>,
    links: Vec<SearchLink>,
}

async fn render_found_images(
    app_state: &crate::AppState,
    gallery: &super::Gallery,
    gallery_name: &str,
    auth: &crate::login::OptionalAuth,
    found: FoundImages,
) -> axum::response::Response {
    let images = found.images;
    // Themes print titles as HTML
    let title = escape_html(&found.title);
    let search_in = found
        .within
        .last()
        .map(|(path, _)| escape_html(path))
        .unwrap_or_default();
    let crumb = |name: String, path: String, is_current| super::BreadcrumbItem {
        display_name: name.clone(),
        name,
        path,
        is_current,
    };
    let mut breadcrumbs = vec![crumb("Gallery".to_string(), String::new(), false)];
    for (path, title) in found.within {
        breadcrumbs.push(crumb(escape_html(&title), path, false));
    }
    breadcrumbs.push(crumb(title.clone(), String::new(), true));
    let config = gallery.get_config();
    let permissions = crate::permissions::RolePermissions {
        can_view: true,
        ..Default::default()
    };
    let data = crate::api::GalleryApiResponse {
        video_enabled: config.video.is_some(),
        max_video_upload_bytes: 0,
        site_name: app_state.site.name.clone(),
        gallery_name: gallery_name.to_string(),
        gallery_path: String::new(),
        is_root: false,
        breadcrumbs: breadcrumbs.clone(),
        directories: Vec::new(),
        images: images.clone(),
        folder_title: Some(found.title.clone()),
        folder_description: found.description.clone(),
        folder_description_markdown: None,
        permissions: permissions.clone(),
        hidden_images: Vec::new(),
        grid_mode: config.grid_mode.as_str().to_string(),
        max_columns: config.max_columns.unwrap_or(2),
        sort_order: super::types::SortOrder::default().to_string(),
        sort_direction: super::types::SortDirection::default().to_string(),
        edited_view: false,
        share_url: None,
        base_url: app_state.base_url().map(String::from),
        tag: found.tag,
        search: found.search.clone(),
    };

    let liquid_context = liquid::object!({
        "site_name": app_state.site.name.clone(),
        "gallery_name": gallery_name,
        "gallery_url": config.url_prefix,
        "gallery_path": "",
        "search_enabled": config.search,
        "search_in": search_in,
        "search_links": (!found.links.is_empty()).then_some(found.links),
        "breadcrumbs": breadcrumbs,
        "images": images.clone(),
        "items": images,
        "gallery_data_json": json_for_script(&data),
        "folder_title": title.clone(),
        "folder_description": found.description,
        "folder_description_markdown": liquid::model::Value::Nil,
        "page_title": title,
        "meta_description": "",
        "base_url": app_state.base_url(),
        "og_title": found.title,
        "og_description": "",
        "og_image": liquid::model::Value::Nil,
        "og_image_width": liquid::model::Value::Nil,
        "og_image_height": liquid::model::Value::Nil,
        "twitter_card_type": "summary_large_image",
        "is_authenticated": auth.is_authenticated(),
        "current_user": auth.username().unwrap_or_default().to_string(),
        "permissions": serde_json::to_value(&permissions).unwrap_or_else(|_| serde_json::json!({})),
        "hidden_images_json": "[]",
        "search": found.search.map(|search| escape_html(&search)),
    });

    match app_state
        .template_engine()
        .render_template(&config.gallery_template, liquid_context)
        .await
    {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            error!("Template rendering error: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// JSON that is safe inside a `<script>` element, whatever the text in it
fn json_for_script<T: serde::Serialize>(data: &T) -> String {
    serde_json::to_string(data)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c")
}

#[axum::debug_handler(state = crate::AppState)]
pub async fn image_detail_handler_for_named(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, path)): Path<(String, String)>,
    auth: crate::login::OptionalAuth,
) -> impl IntoResponse {
    let template_engine = app_state.template_engine();

    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => {
            error!("Gallery '{}' not found", gallery_name);
            return ApiResponse::GalleryNotFound.into_response();
        }
    };

    // Resolve the path from the indexer (path might be an index or the actual path)
    let resolved_path = {
        let indexer = gallery.image_indexer.read().await;
        if let Some(actual_path) = indexer.get_path(&path) {
            actual_path.to_string()
        } else {
            // Fall back to treating it as a direct path (for backward compatibility)
            path.clone()
        }
    };

    // Extract the parent folder path from the resolved image path
    let parent_path = if let Some(last_slash) = resolved_path.rfind('/') {
        &resolved_path[..last_slash]
    } else {
        "" // Image is in root folder
    };

    // Resolve permissions for the parent path
    let user_permissions = match crate::permissions::resolve_permissions_for_path(
        &app_state,
        &gallery_name,
        parent_path,
        auth.username(),
    )
    .await
    {
        Ok(perms) => perms,
        Err(_) => return ApiResponse::InternalServerError.into_response(),
    };

    if !user_permissions.permissions.can_view {
        if let Some(response) =
            unlisted_folder_response(gallery, parent_path, ApiResponse::ImageNotFound).await
        {
            return response.into_response();
        }
        // If user is not authenticated and public role is "none", redirect to login
        if !auth.is_authenticated() {
            let return_url = format!("/{}/detail/{}", gallery_name, path);
            let login_url = format!("/_login?return={}", urlencoding::encode(&return_url));
            return axum::response::Redirect::temporary(&login_url).into_response();
        } else {
            // User is authenticated but doesn't have access, return 403
            return ApiResponse::AccessDenied.into_response();
        }
    }

    // Check if image is hidden and user doesn't have can_see_hidden permission
    if gallery
        .hides_image(&resolved_path, &user_permissions.permissions)
        .await
    {
        return ApiResponse::NotFound.into_response(); // Hide existence
    }

    let mut image_info = match gallery
        .get_image_info_with_user(&resolved_path, auth.username())
        .await
    {
        Ok(info) => info,
        Err(e) => {
            error!("Failed to get image info: {}", e);
            return (StatusCode::NOT_FOUND, "Image not found").into_response();
        }
    };

    // Update the name to use the sorted display name
    image_info.label = gallery.get_sorted_display_name(&resolved_path).await;

    // Get permission resolver for the image path
    let parent_path_for_perms = std::path::Path::new(&resolved_path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let user = auth.user().map(|u| u.username.as_str());
    let permissions = gallery
        .resolve_folder_permissions(&parent_path_for_perms, user)
        .await
        .unwrap_or_default();

    // If user doesn't have exact date permission, modify the capture date
    if !permissions.can_see_exact_dates
        && let Some(ref capture_date_str) = image_info.capture_date
    {
        // Parse the existing date and reformat to show only month and year
        if let Ok(datetime) =
            chrono::DateTime::parse_from_str(capture_date_str, "%B %d, %Y at %H:%M:%S")
        {
            image_info.capture_date = Some(datetime.format("%B %Y").to_string());
        } else if let Ok(datetime) =
            chrono::NaiveDateTime::parse_from_str(capture_date_str, "%B %d, %Y at %H:%M:%S")
        {
            image_info.capture_date = Some(datetime.format("%B %Y").to_string());
        }
    }

    let gallery_config = gallery.get_config();

    let video_dimensions = if gallery_config.allow_video_embedding
        && image_info
            .video
            .as_ref()
            .is_some_and(|video| video.playback_url.is_some())
    {
        gallery
            .video_record(&resolved_path)
            .await
            .and_then(|record| {
                record.metadata.and_then(|metadata| {
                    gallery_config
                        .video
                        .as_ref()
                        .map(|settings| settings.output_dimensions(&metadata))
                })
            })
    } else {
        None
    };

    // Technical details are now controlled by permissions, not a separate flag

    // Get the JSON data from the API endpoint to ensure consistency
    let image_detail_response = crate::api::image_detail_api_handler_for_named(
        ResolvedState(app_state.clone()),
        axum::extract::Path((gallery_name.clone(), path.clone())), // Use original path for API consistency
        auth.clone(),
    )
    .await;

    let image_detail_json = match image_detail_response {
        Ok(axum::Json(data)) => json_for_script(&data),
        Err(_) => {
            // If API call fails, provide empty object
            "{}".to_string()
        }
    };

    let liquid_context = liquid::object!({
        "gallery_url": gallery_config.url_prefix,
        "allow_video_embedding": gallery_config.allow_video_embedding,
        "video_dimensions": video_dimensions,
        "image": image_info,
        "image_detail_json": image_detail_json,
        "base_url": app_state.base_url(),
        "is_authenticated": auth.is_authenticated(),
        "current_user": auth.username().unwrap_or_default().to_string(),
    });

    match template_engine
        .render_template(&gallery_config.image_detail_template, liquid_context)
        .await
    {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            error!("Template rendering error: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR).into_response()
        }
    }
}

pub async fn image_handler_for_named(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, path)): Path<(String, String)>,
    Query(query): Query<GalleryQuery>,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
    auth: crate::login::OptionalAuth,
) -> impl IntoResponse {
    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => {
            error!("Gallery '{}' not found", gallery_name);
            return ApiResponse::GalleryNotFound.into_response();
        }
    };

    // Resolve the path from the indexer (path might be an index or the actual path)
    let resolved_path = {
        let indexer = gallery.image_indexer.read().await;
        if let Some(actual_path) = indexer.get_path(&path) {
            debug!("Resolved path '{}' to actual path '{}'", path, actual_path);
            actual_path.to_string()
        } else {
            // Fall back to treating it as a direct path (for backward compatibility)
            debug!("Could not resolve path '{}', using as-is", path);
            path.clone()
        }
    };

    // The folder also has sidecars, `_folder.md` and RAW files
    if !super::grouping::is_image_extension(resolved_path.rsplit('.').next().unwrap_or(""))
        && !tenrankai_video::is_video_path(&resolved_path)
        && !gallery.shows_raw(&resolved_path).await
    {
        return ApiResponse::NotFound.into_response();
    }

    // Extract the parent folder path from the resolved image path
    let parent_path = if let Some(last_slash) = resolved_path.rfind('/') {
        resolved_path[..last_slash].to_string()
    } else {
        String::new() // Image is in root folder
    };

    // Resolve permissions for this path
    let user_permissions = match crate::permissions::resolve_permissions_for_path(
        &app_state,
        &gallery_name,
        &parent_path,
        auth.username(),
    )
    .await
    {
        Ok(perms) => perms,
        Err(_) => return ApiResponse::InternalServerError.into_response(),
    };

    // Check if user can view this path
    if !user_permissions.permissions.can_view {
        return ApiResponse::NotFound.into_response(); // Hide existence
    }

    // Check if image is hidden and user doesn't have can_see_hidden permission
    if gallery
        .hides_image(&resolved_path, &user_permissions.permissions)
        .await
    {
        return ApiResponse::NotFound.into_response(); // Hide existence
    }

    // Validate size parameter and check permissions
    if let Some(ref size_str) = query.size {
        match ImageSize::parse(size_str) {
            Some(size) => {
                // Map size to required permission
                // Note: thumbnail, gallery, and medium are display sizes (require can_view)
                // Large sizes are for high-res downloads (require can_download_large)
                let has_permission = match size {
                    ImageSize::Thumbnail
                    | ImageSize::ThumbnailRetina
                    | ImageSize::Gallery
                    | ImageSize::GalleryRetina
                    | ImageSize::Medium
                    | ImageSize::MediumRetina => {
                        // These sizes are for viewing, only require view permission
                        user_permissions.permissions.can_view
                    }
                    ImageSize::Large | ImageSize::LargeRetina => {
                        user_permissions.permissions.can_download_large
                    }
                    ImageSize::Tile(_, _) => {
                        // Tiles require can_use_tile_zoom permission
                        gallery.config.tiles.is_some()
                            && user_permissions.permissions.can_use_tile_zoom
                    }
                };

                if !has_permission {
                    tracing::warn!(path = %path, "Permission denied for size: {}", size.as_str());
                    return (StatusCode::FORBIDDEN, "Download permission required").into_response();
                }
            }
            None => {
                // Invalid size parameter
                tracing::warn!(path = %path, size = %size_str, "Invalid size parameter requested");
                let valid_sizes = ImageSize::base_size_names().join(", ");
                return (
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Invalid size parameter. Valid sizes: {} (with optional @2x suffix)",
                        valid_sizes
                    ),
                )
                    .into_response();
            }
        }
    } else {
        // No size parameter means full-size original image
        let permissions = &user_permissions.permissions;
        let allowed = if super::raw_preview::is_raw(&resolved_path) {
            permissions.can_download_raw
        } else {
            permissions.can_download_original
        };
        if !allowed {
            tracing::warn!(path = %path, "Full-size image request denied - no permission");
            return (
                StatusCode::FORBIDDEN,
                "Original download permission required",
            )
                .into_response();
        }
    }

    if tenrankai_video::is_video_path(&resolved_path) {
        let asset = if query.size.is_none() {
            super::video_http::VideoAsset::Original
        } else {
            super::video_http::VideoAsset::Poster
        };
        return gallery
            .serve_video_asset(&resolved_path, asset, &headers, &method)
            .await;
    }

    // Extract Accept header for format negotiation
    let accept_header = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");

    debug!(
        "Serving image with resolved_path: {}, size: {:?}",
        resolved_path, query.size
    );
    gallery
        .serve_image(&resolved_path, query.size, accept_header, &headers)
        .await
}

/// New image handler that uses path-based URLs instead of query parameters
/// URL format: /gallery/_image/{path}/{size}
/// Example: /gallery/_image/vacation/photo.jpg/medium
pub async fn image_handler_for_named_v2(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, full_path)): Path<(String, String)>,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
    auth: crate::login::OptionalAuth,
) -> Response {
    // Parse the path to extract identifier and size
    // The full_path is like "vacation/photo.jpg/medium" or "vacation/abc123/thumbnail"
    let parts: Vec<&str> = full_path.split('/').collect();

    if parts.is_empty() {
        return (StatusCode::BAD_REQUEST, "Invalid image path").into_response();
    }

    // The last part is the size, everything before is the identifier
    let size = parts.last().copied();
    let identifier = if parts.len() > 1 {
        parts[..parts.len() - 1].join("/")
    } else {
        // No size specified, treat entire path as identifier
        full_path.clone()
    };

    // If size is actually part of the filename (e.g., "photo.jpg"), then there's no size
    let (actual_identifier, size_param) = if let Some(s) = size {
        if s.contains('.') || ImageSize::parse(s).is_none() {
            // The "size" is actually part of the filename
            (full_path.clone(), None)
        } else {
            (identifier, size)
        }
    } else {
        (identifier, None)
    };

    // Create a query struct with the size parameter
    let query = GalleryQuery {
        size: size_param.map(String::from),
    };

    // Call the original handler with the parsed parameters
    image_handler_for_named(
        ResolvedState(app_state),
        Path((gallery_name, actual_identifier)),
        Query(query),
        method,
        headers,
        auth,
    )
    .await
    .into_response()
}

/// Convert SystemTime to zip::DateTime for file timestamps in zip archives
fn systemtime_to_zip_datetime(time: SystemTime) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let datetime: chrono::DateTime<chrono::Utc> = time.into();
    zip::DateTime::from_date_and_time(
        datetime.year() as u16,
        datetime.month() as u8,
        datetime.day() as u8,
        datetime.hour() as u8,
        datetime.minute() as u8,
        datetime.second() as u8,
    )
    .ok()
}

/// Query parameters for download folder handler
#[derive(Debug, Deserialize)]
pub struct DownloadFolderQuery {
    /// Include all versions of images (default: false, only primary images)
    #[serde(default)]
    pub include_versions: bool,
}

struct ZipChannelWriter {
    sender: tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
}

impl std::io::Write for ZipChannelWriter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        for chunk in buffer.chunks(64 * 1024) {
            self.sender.blocking_send(Ok(chunk.to_vec())).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::BrokenPipe, "download disconnected")
            })?;
        }
        Ok(buffer.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub async fn download_folder_handler(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, path)): Path<(String, String)>,
    Query(query): Query<DownloadFolderQuery>,
    auth: crate::login::OptionalAuth,
) -> Response {
    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => {
            error!("Gallery '{}' not found", gallery_name);
            return ApiResponse::GalleryNotFound.into_response();
        }
    };

    // Resolve permissions for this path
    let user_permissions = match crate::permissions::resolve_permissions_for_path(
        &app_state,
        &gallery_name,
        &path,
        auth.username(),
    )
    .await
    {
        Ok(perms) => perms,
        Err(_) => return ApiResponse::InternalServerError.into_response(),
    };

    // Check if user can view and download gallery
    if !user_permissions.permissions.can_view {
        if !auth.is_authenticated() {
            let return_url = format!("/{}/_download/{}", gallery_name, path);
            let login_url = format!("/_login?return={}", urlencoding::encode(&return_url));
            return axum::response::Redirect::temporary(&login_url).into_response();
        }
        return ApiResponse::AccessDenied.into_response();
    }

    if !user_permissions.permissions.can_download_gallery {
        return (
            StatusCode::FORBIDDEN,
            "Gallery download permission required",
        )
            .into_response();
    }

    // Recursively collect images in the directory and subdirectories
    // Tuple: (file_path, display_name, capture_date)
    let mut all_images: Vec<(String, String, Option<SystemTime>)> = Vec::new();
    let include_versions = query.include_versions;

    // Helper to recursively collect images with their capture dates,
    // using the gallery's sorted listing for consistent display names.
    async fn collect_images_recursive(
        app_state: &crate::AppState,
        gallery_name: &str,
        gallery: &super::SharedGallery,
        folder_path: &str,
        images: &mut Vec<(String, String, Option<SystemTime>)>,
        include_versions: bool,
        username: Option<&str>,
    ) {
        let Ok(permissions) = crate::permissions::resolve_permissions_for_path(
            app_state,
            gallery_name,
            folder_path,
            username,
        )
        .await
        else {
            return;
        };
        if !permissions.permissions.can_view || !permissions.permissions.can_download_gallery {
            return;
        }
        let can_see_hidden = permissions.permissions.can_see_hidden;
        let can_download_raw = permissions.permissions.can_download_raw;
        let first_new = images.len();
        if let Some(cached) = gallery.get_cached_folder_data(folder_path).await {
            // Use the gallery's sorted listing for display names
            let sorted_items = gallery
                .scan_directory_with_user(folder_path, username)
                .await
                .unwrap_or_default();

            // Build a map from file_path to sorted display name
            let sorted_names: std::collections::HashMap<&str, &str> = sorted_items
                .iter()
                .filter_map(|item| {
                    item.file_path
                        .as_deref()
                        .map(|fp| (fp, item.label.as_str()))
                })
                .collect();

            let metadata_cache = gallery.image_cache.read_all().await;

            let is_hidden = |image_path: &str| {
                cached
                    .metadata
                    .as_ref()
                    .is_some_and(|m| m.config.hides(image_path))
            };

            // Helper to get display name from sorted listing, falling back to indexer
            let get_display_name = |image_path: &str| -> String {
                if let Some(name) = sorted_names.get(image_path) {
                    name.to_string()
                } else {
                    // Fallback for version files or unlisted images
                    image_path
                        .rsplit('/')
                        .next()
                        .unwrap_or(image_path)
                        .to_string()
                }
            };

            if include_versions {
                for image_path in &cached.images {
                    if !can_see_hidden && is_hidden(image_path) {
                        continue;
                    }

                    let display_name = {
                        let base_name = get_display_name(image_path);
                        let filename = image_path.rsplit('/').next().unwrap_or(image_path);
                        if !tenrankai_video::is_video_path(image_path)
                            && let Some(version_num) =
                                super::grouping::extract_version_number(filename)
                        {
                            format!("{}_v{}", base_name, version_num)
                        } else {
                            base_name
                        }
                    };
                    let capture_date = metadata_cache.get(image_path).and_then(|m| m.capture_date);
                    images.push((image_path.clone(), display_name, capture_date));
                }
            } else if !cached.image_groups.is_empty() {
                for group in &cached.image_groups {
                    if !can_see_hidden && is_hidden(&group.primary_path) {
                        continue;
                    }

                    let display_name = get_display_name(&group.primary_path);
                    let capture_date = metadata_cache
                        .get(&group.primary_path)
                        .and_then(|m| m.capture_date);
                    images.push((group.primary_path.clone(), display_name, capture_date));
                }
            } else {
                for image_path in &cached.images {
                    if !can_see_hidden && is_hidden(image_path) {
                        continue;
                    }

                    if !super::grouping::is_version_file(image_path) {
                        let display_name = get_display_name(image_path);
                        let capture_date =
                            metadata_cache.get(image_path).and_then(|m| m.capture_date);
                        images.push((image_path.clone(), display_name, capture_date));
                    }
                }
            }

            if !can_download_raw {
                let mut position = 0;
                images.retain(|(path, _, _)| {
                    position += 1;
                    position <= first_new || !super::raw_preview::is_raw(path)
                });
            }

            // Do not retain a parent cache read lock across recursive reads:
            // a pending worker update would block children behind the writer.
            drop(metadata_cache);
            // Recursively process subdirectories
            for subdir in &cached.subdirectories {
                let subdir_path = if folder_path.is_empty() {
                    subdir.clone()
                } else {
                    format!("{}/{}", folder_path, subdir)
                };
                Box::pin(collect_images_recursive(
                    app_state,
                    gallery_name,
                    gallery,
                    &subdir_path,
                    images,
                    include_versions,
                    username,
                ))
                .await;
            }
        }
    }

    collect_images_recursive(
        &app_state,
        &gallery_name,
        gallery,
        &path,
        &mut all_images,
        include_versions,
        auth.username(),
    )
    .await;

    if all_images.is_empty() {
        return (StatusCode::NOT_FOUND, "No images in this folder").into_response();
    }

    // Generate filename for the zip
    let folder_name = if path.is_empty() {
        gallery_name.clone()
    } else {
        path.rsplit('/').next().unwrap_or(&gallery_name).to_string()
    };
    let zip_filename = format!("{}.zip", folder_name);

    // Streaming ZIPs can keep a blocking thread occupied for the duration of
    // a download. Use the existing pool before spawning, rather than allowing
    // arbitrary requests to exhaust Tokio's blocking threads.
    let permit = tokio::select! {
        biased;
        _ = gallery.shutdown_token.cancelled() => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        permit = gallery.image_processing_semaphore.clone().acquire_owned() => match permit {
            Ok(permit) => permit,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
    };

    // Create a channel for streaming the zip
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);

    // ZipWriter's streaming mode emits data descriptors, so neither a whole
    // archive nor a whole video needs to be buffered. The bounded channel applies
    // backpressure and stops work when the client disconnects.
    let storage = gallery.source_storage().clone();
    let download_root = path.clone();
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let sender = tx.clone();
        let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let mut zip = zip::ZipWriter::new_stream(ZipChannelWriter { sender });
            let base_options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (image_path, display_name, capture_date) in &all_images {
                // Create options with the file's capture date if available
                let options = if let Some(date) = capture_date {
                    if let Some(zip_datetime) = systemtime_to_zip_datetime(*date) {
                        base_options.last_modified_time(zip_datetime)
                    } else {
                        base_options
                    }
                } else {
                    base_options
                };
                // Calculate relative path from download root for folder structure in zip
                let relative_path = if download_root.is_empty() {
                    image_path.clone()
                } else if let Some(stripped) = image_path.strip_prefix(&download_root) {
                    stripped.trim_start_matches('/').to_string()
                } else {
                    image_path.clone()
                };

                // Get folder prefix (if image is in a subfolder)
                let folder_prefix = relative_path
                    .rfind('/')
                    .map(|pos| &relative_path[..pos + 1])
                    .unwrap_or("");

                // Use display name but preserve the original file extension
                let original_filename = image_path.rsplit('/').next().unwrap_or(image_path);
                let extension = original_filename
                    .rfind('.')
                    .map(|pos| &original_filename[pos..])
                    .unwrap_or("");
                let filename = if display_name
                    .to_ascii_lowercase()
                    .ends_with(&extension.to_ascii_lowercase())
                {
                    format!("{folder_prefix}{display_name}")
                } else {
                    format!("{folder_prefix}{display_name}{extension}")
                };

                let mut source = runtime.block_on(storage.read_stream(image_path))?;
                zip.start_file(&filename, options)?;
                while let Some(chunk) = runtime.block_on(futures::StreamExt::next(&mut source)) {
                    std::io::Write::write_all(&mut zip, &chunk?)?;
                }
            }
            zip.finish()?;
            Ok(())
        })();
        if let Err(error) = result {
            tracing::warn!(%error, "Folder archive interrupted");
            let _ = tx.blocking_send(Err(std::io::Error::other(error.to_string())));
        }
    });

    // Convert channel receiver to a stream
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let body = axum::body::Body::from_stream(stream);

    (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, "application/zip"),
            (
                axum::http::header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{}\"", zip_filename),
            ),
        ],
        body,
    )
        .into_response()
}

/// Handler for downloading RAW files associated with images.
/// URL format: /gallery/_raw/{path}
/// The path is the actual path to the RAW file (e.g., "photos/IMG_0001.dng")
#[axum::debug_handler(state = crate::AppState)]
pub async fn raw_download_handler(
    ResolvedState(app_state): ResolvedState,
    Path((gallery_name, path)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    auth: crate::login::OptionalAuth,
) -> Response {
    let gallery = match app_state.galleries().get(&gallery_name) {
        Some(g) => g,
        None => {
            error!("Gallery '{}' not found", gallery_name);
            return ApiResponse::GalleryNotFound.into_response();
        }
    };

    // Security check - prevent path traversal
    if path.contains("..") || path.starts_with('/') {
        return ApiResponse::Forbidden.into_response();
    }

    // Verify this is a RAW file extension
    let ext = super::grouping::get_extension(&path).map(|e| e.to_lowercase());
    if !ext
        .as_ref()
        .map(|e| super::grouping::is_raw_extension(e))
        .unwrap_or(false)
    {
        return (StatusCode::BAD_REQUEST, "Not a RAW file format").into_response();
    }

    // Extract the parent folder path from the file path
    let parent_path = if let Some(last_slash) = path.rfind('/') {
        path[..last_slash].to_string()
    } else {
        String::new() // File is in root folder
    };

    // Resolve permissions for this path
    let user_permissions = match crate::permissions::resolve_permissions_for_path(
        &app_state,
        &gallery_name,
        &parent_path,
        auth.username(),
    )
    .await
    {
        Ok(perms) => perms,
        Err(_) => return ApiResponse::InternalServerError.into_response(),
    };

    // Check if user can view this path
    if !user_permissions.permissions.can_view {
        if !auth.is_authenticated() {
            let return_url = format!("/{}/_raw/{}", gallery_name, path);
            let login_url = format!("/_login?return={}", urlencoding::encode(&return_url));
            return axum::response::Redirect::temporary(&login_url).into_response();
        }
        return ApiResponse::AccessDenied.into_response();
    }

    // Check if user can download RAW files
    if !user_permissions.permissions.can_download_raw {
        return (StatusCode::FORBIDDEN, "RAW download permission required").into_response();
    }

    // Check if the associated image is hidden
    if gallery
        .hides_image(&path, &user_permissions.permissions)
        .await
    {
        return ApiResponse::NotFound.into_response(); // Hide existence
    }

    // Verify the file exists before serving
    if !gallery
        .source_storage()
        .exists(&path)
        .await
        .unwrap_or(false)
    {
        return ApiResponse::NotFound.into_response();
    }

    // Get the filename for Content-Disposition header
    let filename = path.rsplit('/').next().unwrap_or(&path);

    // Serve the RAW file from source storage with download disposition
    let response = gallery.serve_from_source_storage(&path, &headers).await;

    // Add Content-Disposition header to prompt download
    if response.status().is_success() {
        let (parts, body) = response.into_parts();
        let mut response = Response::from_parts(parts, body);
        response.headers_mut().insert(
            axum::http::header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", filename)
                .parse()
                .unwrap(),
        );
        response
    } else {
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn streaming_zip_is_readable_and_stops_on_disconnect() {
        use std::io::{Read, Write};
        let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
        let writer = tokio::task::spawn_blocking(move || {
            let mut zip = zip::ZipWriter::new_stream(ZipChannelWriter { sender });
            zip.start_file(
                "clip.mov",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            for _ in 0..20 {
                zip.write_all(&[42; 64 * 1024]).unwrap();
            }
            zip.finish().unwrap();
        });
        let mut bytes = Vec::new();
        while let Some(chunk) = receiver.recv().await {
            bytes.extend(chunk.unwrap());
        }
        writer.await.unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut clip = zip.by_name("clip.mov").unwrap();
        let mut original = Vec::new();
        clip.read_to_end(&mut original).unwrap();
        assert_eq!(original, vec![42; 20 * 64 * 1024]);

        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        drop(receiver);
        let error = tokio::task::spawn_blocking(move || {
            ZipChannelWriter { sender }.write_all(b"data").unwrap_err()
        })
        .await
        .unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn test_systemtime_to_zip_datetime_converts_correctly() {
        // Create a known date: 2024-06-15 14:30:44 UTC
        // Note: ZIP datetime has 2-second resolution, so we use even seconds
        let datetime = chrono::NaiveDate::from_ymd_opt(2024, 6, 15)
            .unwrap()
            .and_hms_opt(14, 30, 44)
            .unwrap();
        let system_time: SystemTime =
            chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(datetime, chrono::Utc)
                .into();

        let zip_dt = systemtime_to_zip_datetime(system_time).expect("Should convert successfully");

        assert_eq!(zip_dt.year(), 2024);
        assert_eq!(zip_dt.month(), 6);
        assert_eq!(zip_dt.day(), 15);
        assert_eq!(zip_dt.hour(), 14);
        assert_eq!(zip_dt.minute(), 30);
        assert_eq!(zip_dt.second(), 44);
    }

    #[test]
    fn test_systemtime_to_zip_datetime_rejects_pre_1980() {
        // Unix epoch is 1970-01-01 00:00:00, which is before ZIP's 1980 minimum
        let epoch = SystemTime::UNIX_EPOCH;
        let result = systemtime_to_zip_datetime(epoch);

        // The zip crate rejects dates before 1980
        assert!(result.is_none(), "Dates before 1980 should return None");
    }

    #[test]
    fn test_systemtime_to_zip_datetime_handles_recent_date() {
        // Test with current time
        let now = SystemTime::now();
        let zip_dt = systemtime_to_zip_datetime(now).expect("Should convert current time");

        // Should be a reasonable recent year
        assert!(zip_dt.year() >= 2020, "Year should be recent");
        assert!(
            zip_dt.year() <= 2100,
            "Year should not be too far in future"
        );
    }

    #[test]
    fn test_systemtime_to_zip_datetime_preserves_date_components() {
        // Test boundary values (using even seconds due to ZIP's 2-second resolution)
        let test_cases = [
            (2000, 1, 1, 0, 0, 0),      // Y2K
            (2023, 12, 31, 23, 59, 58), // End of year (58 not 59 due to 2-sec resolution)
            (2024, 2, 29, 12, 0, 0),    // Leap day
            (1980, 1, 1, 0, 0, 0),      // ZIP minimum date
        ];

        for (year, month, day, hour, minute, second) in test_cases {
            let datetime = chrono::NaiveDate::from_ymd_opt(year, month, day)
                .unwrap()
                .and_hms_opt(hour, minute, second)
                .unwrap();
            let system_time: SystemTime =
                chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(datetime, chrono::Utc)
                    .into();

            let zip_dt =
                systemtime_to_zip_datetime(system_time).expect("Should convert successfully");

            assert_eq!(
                zip_dt.year(),
                year as u16,
                "Year mismatch for {:?}",
                datetime
            );
            assert_eq!(
                zip_dt.month(),
                month as u8,
                "Month mismatch for {:?}",
                datetime
            );
            assert_eq!(zip_dt.day(), day as u8, "Day mismatch for {:?}", datetime);
            assert_eq!(
                zip_dt.hour(),
                hour as u8,
                "Hour mismatch for {:?}",
                datetime
            );
            assert_eq!(
                zip_dt.minute(),
                minute as u8,
                "Minute mismatch for {:?}",
                datetime
            );
            assert_eq!(
                zip_dt.second(),
                second as u8,
                "Second mismatch for {:?}",
                datetime
            );
        }
    }
}
