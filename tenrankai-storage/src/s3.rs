//! Amazon S3 storage backend implementation.

use super::{
    ByteStream, ChunkedUpload, ObjectMetadata, Storage, StorageEntry, StorageError, UploadInfo,
};
use async_trait::async_trait;
use aws_config::BehaviorVersion;
use aws_sdk_s3::{
    Client,
    config::Region,
    presigning::PresigningConfig,
    primitives::{ByteStream as AwsByteStream, DateTime as AwsDateTime},
    types::CompletedMultipartUpload,
    types::CompletedPart,
};
use bytes::Bytes;
use futures::StreamExt;
use std::time::{Duration, SystemTime};
use tokio_util::io::ReaderStream;
use tracing::debug;

/// Convert AWS DateTime to std::time::SystemTime
fn aws_datetime_to_system_time(dt: &AwsDateTime) -> Option<SystemTime> {
    let secs = dt.secs();
    if secs >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
    } else {
        None
    }
}

/// Amazon S3 (or S3-compatible) storage backend.
///
/// This implementation supports:
/// - Standard AWS S3
/// - S3-compatible services (MinIO, LocalStack, etc.) via custom endpoint
/// - Presigned URLs for redirect-based serving
#[derive(Clone)]
pub struct S3Storage {
    client: Client,
    bucket: String,
    prefix: String,
}

impl S3Storage {
    /// Create a new S3 storage backend.
    ///
    /// # Arguments
    /// * `bucket` - S3 bucket name
    /// * `prefix` - Key prefix for all objects (can be empty)
    /// * `region` - AWS region (uses SDK default if None)
    /// * `endpoint` - Custom endpoint URL for S3-compatible services (e.g., MinIO)
    pub async fn new(
        bucket: String,
        prefix: String,
        region: Option<String>,
        endpoint: Option<String>,
    ) -> Result<Self, StorageError> {
        let mut config_builder = aws_config::defaults(BehaviorVersion::latest());

        // Set region if provided
        if let Some(region_str) = &region {
            config_builder = config_builder.region(Region::new(region_str.clone()));
        }

        let aws_config = config_builder.load().await;

        // Build S3 client config
        let mut s3_config_builder = aws_sdk_s3::config::Builder::from(&aws_config);

        // Set custom endpoint if provided (for MinIO, LocalStack, etc.)
        if let Some(endpoint_url) = endpoint {
            s3_config_builder = s3_config_builder
                .endpoint_url(endpoint_url)
                .force_path_style(true); // Required for most S3-compatible services
        }

        let client = Client::from_conf(s3_config_builder.build());

        // Normalize prefix - remove leading/trailing slashes
        let prefix = prefix.trim_matches('/').to_string();

        Ok(Self {
            client,
            bucket,
            prefix,
        })
    }

    /// Validate a path for security.
    ///
    /// Rejects paths containing directory traversal sequences or null bytes.
    fn validate_path(path: &str) -> Result<(), StorageError> {
        if path.contains("..") {
            return Err(StorageError::PermissionDenied(format!(
                "Path contains directory traversal: {}",
                path
            )));
        }
        if path.contains('\0') {
            return Err(StorageError::PermissionDenied(format!(
                "Path contains null byte: {}",
                path
            )));
        }
        Ok(())
    }

    /// Build the full S3 key from a relative path.
    fn build_key(&self, path: &str) -> Result<String, StorageError> {
        Self::validate_path(path)?;
        let path = path.trim_matches('/');
        if self.prefix.is_empty() {
            Ok(path.to_string())
        } else if path.is_empty() {
            Ok(self.prefix.clone())
        } else {
            Ok(format!("{}/{}", self.prefix, path))
        }
    }

    /// Extract the relative path from an S3 key.
    fn strip_prefix(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_string()
        } else {
            key.strip_prefix(&self.prefix)
                .unwrap_or(key)
                .trim_start_matches('/')
                .to_string()
        }
    }
}

#[async_trait]
impl Storage for S3Storage {
    async fn copy(&self, source: &str, destination: &str) -> Result<(), StorageError> {
        let copy_source = format!(
            "{}/{}",
            self.bucket,
            urlencoding::encode(&self.build_key(source)?)
        );
        self.client
            .copy_object()
            .bucket(&self.bucket)
            .key(self.build_key(destination)?)
            .copy_source(copy_source)
            .send()
            .await
            .map_err(|error| StorageError::Other(format!("S3 object copy failed: {error}")))?;
        Ok(())
    }
    async fn read(&self, path: &str) -> Result<Bytes, StorageError> {
        let key = self.build_key(path)?;
        debug!("S3 read: bucket={}, key={}", self.bucket, key);

        let result = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;

        match result {
            Ok(output) => {
                let data =
                    output.body.collect().await.map_err(|e| {
                        StorageError::Other(format!("Failed to read S3 body: {}", e))
                    })?;
                Ok(data.into_bytes())
            }
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_no_such_key() {
                    Err(StorageError::NotFound(path.to_string()))
                } else {
                    Err(StorageError::Other(format!(
                        "S3 GetObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    async fn write(&self, path: &str, data: Bytes) -> Result<(), StorageError> {
        let key = self.build_key(path)?;
        debug!(
            "S3 write: bucket={}, key={}, size={}",
            self.bucket,
            key,
            data.len()
        );

        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(&key)
            .body(AwsByteStream::from(data))
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 PutObject error: {}", e)))?;

        Ok(())
    }

    async fn exists(&self, path: &str) -> Result<bool, StorageError> {
        let key = self.build_key(path)?;
        debug!("S3 exists: bucket={}, key={}", self.bucket, key);

        let result = self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;

        match result {
            Ok(_) => Ok(true),
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_not_found() {
                    Ok(false)
                } else {
                    Err(StorageError::Other(format!(
                        "S3 HeadObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    async fn metadata(&self, path: &str) -> Result<ObjectMetadata, StorageError> {
        let key = self.build_key(path)?;
        debug!("S3 metadata: bucket={}, key={}", self.bucket, key);

        let result = self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;

        match result {
            Ok(output) => Ok(ObjectMetadata {
                size: output.content_length().unwrap_or(0) as u64,
                last_modified: output.last_modified().and_then(aws_datetime_to_system_time),
                content_type: output.content_type().map(|s| s.to_string()),
                etag: output.e_tag().map(|s| s.to_string()),
            }),
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_not_found() {
                    Err(StorageError::NotFound(path.to_string()))
                } else {
                    Err(StorageError::Other(format!(
                        "S3 HeadObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    async fn delete(&self, path: &str) -> Result<(), StorageError> {
        let key = self.build_key(path)?;
        debug!("S3 delete: bucket={}, key={}", self.bucket, key);

        // Note: S3 DeleteObject doesn't return an error if the object doesn't exist
        // We could add a head_object check first if we want strict NotFound behavior
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 DeleteObject error: {}", e)))?;

        Ok(())
    }

    async fn list(&self, prefix: &str) -> Result<Vec<StorageEntry>, StorageError> {
        let full_prefix = self.build_key(prefix)?;
        let full_prefix = if full_prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", full_prefix.trim_end_matches('/'))
        };

        debug!("S3 list: bucket={}, prefix={}", self.bucket, full_prefix);

        let mut entries = Vec::new();
        let mut continuation_token: Option<String> = None;

        loop {
            let mut request = self
                .client
                .list_objects_v2()
                .bucket(&self.bucket)
                .delimiter("/");

            if !full_prefix.is_empty() {
                request = request.prefix(&full_prefix);
            }

            if let Some(token) = continuation_token {
                request = request.continuation_token(token);
            }

            let result = request
                .send()
                .await
                .map_err(|e| StorageError::Other(format!("S3 ListObjectsV2 error: {}", e)))?;

            // Process objects (files)
            for obj in result.contents() {
                if let Some(key) = obj.key() {
                    let rel_path = self.strip_prefix(key);
                    // Remove the prefix directory from the path for immediate children
                    let name = rel_path
                        .strip_prefix(prefix.trim_matches('/'))
                        .unwrap_or(&rel_path)
                        .trim_start_matches('/')
                        .to_string();

                    if !name.is_empty() && !name.contains('/') {
                        entries.push(StorageEntry {
                            path: name,
                            is_dir: false,
                            metadata: Some(ObjectMetadata {
                                size: obj.size().unwrap_or(0) as u64,
                                last_modified: obj
                                    .last_modified()
                                    .and_then(|dt: &AwsDateTime| aws_datetime_to_system_time(dt)),
                                content_type: None,
                                etag: obj.e_tag().map(|s: &str| s.to_string()),
                            }),
                        });
                    }
                }
            }

            // Process common prefixes (directories)
            for prefix_obj in result.common_prefixes() {
                if let Some(prefix_str) = prefix_obj.prefix() {
                    let rel_path = self.strip_prefix(prefix_str);
                    let name = rel_path
                        .strip_prefix(prefix.trim_matches('/'))
                        .unwrap_or(&rel_path)
                        .trim_matches('/')
                        .to_string();

                    if !name.is_empty() && !name.contains('/') {
                        entries.push(StorageEntry {
                            path: name,
                            is_dir: true,
                            metadata: None,
                        });
                    }
                }
            }

            // Check for more results
            if result.is_truncated() == Some(true) {
                continuation_token = result.next_continuation_token().map(|s| s.to_string());
            } else {
                break;
            }
        }

        Ok(entries)
    }

    async fn list_recursive(&self, prefix: &str) -> Result<Vec<StorageEntry>, StorageError> {
        let full_prefix = self.build_key(prefix)?;
        let full_prefix = if full_prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", full_prefix.trim_end_matches('/'))
        };

        debug!(
            "S3 list_recursive: bucket={}, prefix={}",
            self.bucket, full_prefix
        );

        let mut entries = Vec::new();
        let mut continuation_token: Option<String> = None;
        let mut seen_dirs = std::collections::HashSet::new();

        loop {
            let mut request = self.client.list_objects_v2().bucket(&self.bucket);

            if !full_prefix.is_empty() {
                request = request.prefix(&full_prefix);
            }

            if let Some(token) = continuation_token {
                request = request.continuation_token(token);
            }

            let result = request
                .send()
                .await
                .map_err(|e| StorageError::Other(format!("S3 ListObjectsV2 error: {}", e)))?;

            for obj in result.contents() {
                if let Some(key) = obj.key() {
                    let rel_path = self.strip_prefix(key);
                    let name = rel_path
                        .strip_prefix(prefix.trim_matches('/'))
                        .unwrap_or(&rel_path)
                        .trim_start_matches('/')
                        .to_string();

                    if name.is_empty() {
                        continue;
                    }

                    // Add synthetic directory entries for parent paths
                    let parts: Vec<&str> = name.split('/').collect();
                    for i in 0..parts.len().saturating_sub(1) {
                        let dir_path = parts[..=i].join("/");
                        if seen_dirs.insert(dir_path.clone()) {
                            entries.push(StorageEntry {
                                path: dir_path,
                                is_dir: true,
                                metadata: None,
                            });
                        }
                    }

                    // Add the file entry
                    entries.push(StorageEntry {
                        path: name,
                        is_dir: false,
                        metadata: Some(ObjectMetadata {
                            size: obj.size().unwrap_or(0) as u64,
                            last_modified: obj
                                .last_modified()
                                .and_then(|dt: &AwsDateTime| aws_datetime_to_system_time(dt)),
                            content_type: None,
                            etag: obj.e_tag().map(|s: &str| s.to_string()),
                        }),
                    });
                }
            }

            if result.is_truncated() == Some(true) {
                continuation_token = result.next_continuation_token().map(|s| s.to_string());
            } else {
                break;
            }
        }

        Ok(entries)
    }

    async fn read_stream(&self, path: &str) -> Result<ByteStream, StorageError> {
        let key = self.build_key(path)?;
        debug!("S3 read_stream: bucket={}, key={}", self.bucket, key);

        let result = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;

        match result {
            Ok(output) => {
                // Convert AWS ByteStream to AsyncRead, then wrap in ReaderStream
                let async_read = output.body.into_async_read();
                let stream =
                    ReaderStream::new(async_read).map(|result| result.map_err(StorageError::Io));

                Ok(Box::pin(stream))
            }
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_no_such_key() {
                    Err(StorageError::NotFound(path.to_string()))
                } else {
                    Err(StorageError::Other(format!(
                        "S3 GetObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    async fn read_range_stream(
        &self,
        path: &str,
        offset: u64,
        length: u64,
    ) -> Result<ByteStream, StorageError> {
        if length == 0 {
            return Ok(Box::pin(futures::stream::empty()));
        }
        let end = offset
            .checked_add(length - 1)
            .ok_or_else(|| StorageError::Other("range overflow".into()))?;
        let output = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(self.build_key(path)?)
            .range(format!("bytes={offset}-{end}"))
            .send()
            .await
            .map_err(|error| StorageError::Other(format!("S3 range GET failed: {error}")))?;
        let stream = ReaderStream::new(output.body.into_async_read())
            .map(|result| result.map_err(StorageError::Io));
        Ok(Box::pin(stream))
    }

    async fn write_file(&self, path: &str, source: &std::path::Path) -> Result<(), StorageError> {
        let body = aws_sdk_s3::primitives::ByteStream::from_path(source)
            .await
            .map_err(|error| StorageError::Other(format!("cannot stream source file: {error}")))?;
        let content_type = if path.ends_with(".mp4") {
            "video/mp4"
        } else if path.ends_with(".jpg") {
            "image/jpeg"
        } else {
            "application/octet-stream"
        };
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(self.build_key(path)?)
            .body(body)
            .content_type(content_type)
            .send()
            .await
            .map_err(|error| StorageError::Other(format!("S3 file upload failed: {error}")))?;
        Ok(())
    }

    async fn read_range(
        &self,
        path: &str,
        offset: u64,
        length: u64,
    ) -> Result<Bytes, StorageError> {
        let key = self.build_key(path)?;
        // S3 Range header format: bytes=start-end (inclusive)
        let end = offset.saturating_add(length).saturating_sub(1);
        let range = format!("bytes={}-{}", offset, end);
        debug!(
            "S3 read_range: bucket={}, key={}, range={}",
            self.bucket, key, range
        );

        let result = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(&key)
            .range(&range)
            .send()
            .await;

        match result {
            Ok(output) => {
                let data =
                    output.body.collect().await.map_err(|e| {
                        StorageError::Other(format!("Failed to read S3 body: {}", e))
                    })?;
                Ok(data.into_bytes())
            }
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_no_such_key() {
                    Err(StorageError::NotFound(path.to_string()))
                } else {
                    Err(StorageError::Other(format!(
                        "S3 GetObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    async fn create_dir(&self, _path: &str) -> Result<(), StorageError> {
        // S3 doesn't have directories - they're implicit from object keys
        // This is a no-op for S3
        Ok(())
    }

    fn storage_type(&self) -> &'static str {
        "s3"
    }

    fn root_path(&self) -> String {
        if self.prefix.is_empty() {
            format!("s3://{}", self.bucket)
        } else {
            format!("s3://{}/{}", self.bucket, self.prefix)
        }
    }

    async fn signed_url(&self, path: &str, expiry: Duration) -> Option<String> {
        let key = self.build_key(path).ok()?;
        debug!(
            "S3 signed_url: bucket={}, key={}, expiry={:?}",
            self.bucket, key, expiry
        );

        let presigning_config = PresigningConfig::builder()
            .expires_in(expiry)
            .build()
            .ok()?;

        let presigned = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(&key)
            .presigned(presigning_config)
            .await
            .ok()?;

        Some(presigned.uri().to_string())
    }

    fn supports_redirect(&self) -> bool {
        true
    }

    async fn write_if_match(
        &self,
        path: &str,
        data: Bytes,
        expected_etag: Option<&str>,
    ) -> Result<String, StorageError> {
        let key = self.build_key(path)?;
        debug!(
            "S3 write_if_match: bucket={}, key={}, expected_etag={:?}",
            self.bucket, key, expected_etag
        );

        // For S3, we need to check first then write (no atomic conditional write)
        // This is a race condition but acceptable for our use case
        let current_meta = self.metadata(path).await.ok();

        match (expected_etag, &current_meta) {
            // Expect file to not exist, but it does
            (None, Some(_)) => {
                return Err(StorageError::PreconditionFailed(format!(
                    "Object already exists: {}",
                    path
                )));
            }
            // Expect specific ETag, but file doesn't exist
            (Some(expected), None) => {
                return Err(StorageError::PreconditionFailed(format!(
                    "Object does not exist, expected etag {}: {}",
                    expected, path
                )));
            }
            // Expect specific ETag, check it matches
            (Some(expected), Some(meta)) => {
                let current_etag = meta.etag.as_deref().unwrap_or("");
                // S3 ETags may have quotes around them
                let expected_normalized = expected.trim_matches('"');
                let current_normalized = current_etag.trim_matches('"');
                if current_normalized != expected_normalized {
                    return Err(StorageError::PreconditionFailed(format!(
                        "ETag mismatch: expected {}, got {}: {}",
                        expected, current_etag, path
                    )));
                }
            }
            // No expectation and file doesn't exist - OK to create
            (None, None) => {}
        }

        // Perform the write
        let put_result = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(&key)
            .body(AwsByteStream::from(data))
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 PutObject error: {}", e)))?;

        // Return the new ETag
        let new_etag = put_result.e_tag().unwrap_or("").to_string();
        Ok(new_etag)
    }
}

impl std::fmt::Debug for S3Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Storage")
            .field("bucket", &self.bucket)
            .field("prefix", &self.prefix)
            .finish()
    }
}

// ============================================================================
// Chunked Upload Implementation for S3
// ============================================================================

const S3_UPLOADS_PREFIX: &str = "__uploads";
const S3_MIN_PART_SIZE: u64 = 5 * 1024 * 1024; // 5MB minimum for S3 parts

/// Internal state for S3 multipart uploads.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct S3UploadState {
    /// Basic upload info (shared with filesystem implementation)
    #[serde(flatten)]
    info: UploadInfo,
    /// S3 multipart upload ID
    multipart_upload_id: String,
    /// Completed parts with their ETags
    completed_parts: Vec<S3CompletedPart>,
    /// Size of data buffered but not yet uploaded as a part
    buffered_size: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct S3CompletedPart {
    part_number: i32,
    e_tag: String,
}

impl S3Storage {
    /// Get the key for upload metadata.
    fn upload_meta_key(&self, upload_id: &str) -> String {
        if self.prefix.is_empty() {
            format!("{}/{}.json", S3_UPLOADS_PREFIX, upload_id)
        } else {
            format!("{}/{}/{}.json", self.prefix, S3_UPLOADS_PREFIX, upload_id)
        }
    }

    /// Get the key for upload buffer data. Each offset has its own, so that
    /// the state always finds the buffer that it was saved with, even if the
    /// server stopped before it could save the next state.
    fn upload_buffer_key(&self, info: &UploadInfo) -> String {
        let name = format!("{}-{}.buffer", info.upload_id, info.current_offset);
        if self.prefix.is_empty() {
            format!("{}/{}", S3_UPLOADS_PREFIX, name)
        } else {
            format!("{}/{}/{}", self.prefix, S3_UPLOADS_PREFIX, name)
        }
    }

    /// Generate a unique upload ID.
    fn generate_upload_id() -> String {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        use std::time::UNIX_EPOCH;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let random: u64 = RandomState::new().build_hasher().finish();
        format!("{:x}{:016x}", timestamp, random)
    }

    /// Load upload state from S3.
    async fn load_upload_state(&self, upload_id: &str) -> Result<S3UploadState, StorageError> {
        let key = self.upload_meta_key(upload_id);

        let result = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;

        match result {
            Ok(output) => {
                let data = output.body.collect().await.map_err(|e| {
                    StorageError::Other(format!("Failed to read upload state: {}", e))
                })?;
                let state: S3UploadState =
                    serde_json::from_slice(&data.into_bytes()).map_err(|e| {
                        StorageError::Other(format!("Failed to parse upload state: {}", e))
                    })?;
                Ok(state)
            }
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_no_such_key() {
                    Err(StorageError::UploadNotFound(upload_id.to_string()))
                } else {
                    Err(StorageError::Other(format!(
                        "S3 GetObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    /// Save upload state to S3.
    async fn save_upload_state(&self, state: &S3UploadState) -> Result<(), StorageError> {
        let key = self.upload_meta_key(&state.info.upload_id);
        let data = serde_json::to_vec(state)
            .map_err(|e| StorageError::Other(format!("Failed to serialize upload state: {}", e)))?;

        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(&key)
            .body(AwsByteStream::from(data))
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 PutObject error: {}", e)))?;

        Ok(())
    }

    /// Read the current buffer for an upload.
    async fn read_buffer(&self, info: &UploadInfo) -> Result<Bytes, StorageError> {
        let key = self.upload_buffer_key(info);

        let result = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;

        match result {
            Ok(output) => {
                let data =
                    output.body.collect().await.map_err(|e| {
                        StorageError::Other(format!("Failed to read buffer: {}", e))
                    })?;
                Ok(data.into_bytes())
            }
            Err(e) => {
                let service_error = e.into_service_error();
                if service_error.is_no_such_key() {
                    // No buffer yet, return empty
                    Ok(Bytes::new())
                } else {
                    Err(StorageError::Other(format!(
                        "S3 GetObject error: {}",
                        service_error
                    )))
                }
            }
        }
    }

    /// Write buffer data.
    async fn write_buffer(&self, info: &UploadInfo, data: Bytes) -> Result<(), StorageError> {
        let key = self.upload_buffer_key(info);

        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(&key)
            .body(AwsByteStream::from(data))
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 PutObject error: {}", e)))?;

        Ok(())
    }

    /// Delete buffer data.
    async fn delete_buffer(&self, info: &UploadInfo) -> Result<(), StorageError> {
        let key = self.upload_buffer_key(info);
        let _ = self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await;
        Ok(())
    }

    /// The buffer that belongs to this state, or an error if any of it is gone
    async fn read_whole_buffer(&self, state: &S3UploadState) -> Result<Bytes, StorageError> {
        if state.buffered_size == 0 {
            return Ok(Bytes::new());
        }
        let buffer = self.read_buffer(&state.info).await?;
        if buffer.len() as u64 != state.buffered_size {
            return Err(StorageError::Other(format!(
                "Part of the upload of {} is lost. Upload it again.",
                state.info.path
            )));
        }
        Ok(buffer)
    }

    /// Whether the whole file is in its place
    async fn is_uploaded(&self, info: &UploadInfo) -> bool {
        (self.metadata(&info.path).await).is_ok_and(|file| file.size == info.total_size)
    }

    /// Upload a part to S3 multipart upload.
    async fn upload_part(
        &self,
        state: &S3UploadState,
        part_number: i32,
        data: Bytes,
    ) -> Result<String, StorageError> {
        let key = self.build_key(&state.info.path)?;

        let result = self
            .client
            .upload_part()
            .bucket(&self.bucket)
            .key(&key)
            .upload_id(&state.multipart_upload_id)
            .part_number(part_number)
            .body(AwsByteStream::from(data))
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 UploadPart error: {}", e)))?;

        let etag = result.e_tag().unwrap_or("").to_string();
        Ok(etag)
    }
}

#[async_trait]
impl ChunkedUpload for S3Storage {
    async fn create_upload(
        &self,
        path: &str,
        total_size: u64,
        metadata: Option<&str>,
    ) -> Result<String, StorageError> {
        let key = self.build_key(path)?;

        // Create S3 multipart upload
        let result = self
            .client
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(&key)
            .send()
            .await
            .map_err(|e| StorageError::Other(format!("S3 CreateMultipartUpload error: {}", e)))?;

        let multipart_upload_id = result
            .upload_id()
            .ok_or_else(|| StorageError::Other("No upload ID returned".to_string()))?
            .to_string();

        // Generate our own upload ID for tracking
        let upload_id = Self::generate_upload_id();

        // Create upload state
        let state = S3UploadState {
            info: UploadInfo {
                upload_id: upload_id.clone(),
                path: path.to_string(),
                total_size,
                current_offset: 0,
                metadata: metadata.map(String::from),
                created_at: SystemTime::now(),
            },
            multipart_upload_id,
            completed_parts: Vec::new(),
            buffered_size: 0,
        };

        // Save state
        self.save_upload_state(&state).await?;

        Ok(upload_id)
    }

    async fn append_chunk(
        &self,
        upload_id: &str,
        offset: u64,
        data: Bytes,
    ) -> Result<u64, StorageError> {
        let mut state = self.load_upload_state(upload_id).await?;

        // Verify offset matches
        if offset != state.info.current_offset {
            return Err(StorageError::OffsetMismatch {
                expected: state.info.current_offset,
                actual: offset,
            });
        }

        // Read existing buffer and append new data
        let before = state.info.clone();
        let mut buffer = self.read_whole_buffer(&state).await?.to_vec();
        buffer.extend_from_slice(&data);

        let data_len = data.len() as u64;
        state.info.current_offset += data_len;
        state.buffered_size = buffer.len() as u64;

        // Check if we have enough for a part (5MB minimum, except for final part)
        while state.buffered_size >= S3_MIN_PART_SIZE {
            let part_number = (state.completed_parts.len() + 1) as i32;

            // Take 5MB for this part
            let part_data: Vec<u8> = buffer.drain(..S3_MIN_PART_SIZE as usize).collect();
            let part_bytes = Bytes::from(part_data);

            // Upload part
            let etag = self.upload_part(&state, part_number, part_bytes).await?;

            state.completed_parts.push(S3CompletedPart {
                part_number,
                e_tag: etag,
            });

            state.buffered_size = buffer.len() as u64;
        }

        // Save remaining buffer
        if !buffer.is_empty() {
            self.write_buffer(&state.info, Bytes::from(buffer)).await?;
        }

        // Save state
        self.save_upload_state(&state).await?;
        if state.info.current_offset != before.current_offset {
            self.delete_buffer(&before).await?;
        }

        Ok(state.info.current_offset)
    }

    async fn get_upload_info(&self, upload_id: &str) -> Result<UploadInfo, StorageError> {
        let state = self.load_upload_state(upload_id).await?;
        Ok(state.info)
    }

    async fn complete_upload(&self, upload_id: &str) -> Result<(), StorageError> {
        let mut state = self.load_upload_state(upload_id).await?;

        // Verify upload is complete
        if state.info.current_offset != state.info.total_size {
            return Err(StorageError::Other(format!(
                "Upload incomplete: {} of {} bytes",
                state.info.current_offset, state.info.total_size
            )));
        }

        // Upload any remaining buffer as the final part
        if state.buffered_size > 0 {
            let buffer = self.read_whole_buffer(&state).await?;
            let part_number = (state.completed_parts.len() + 1) as i32;
            match self.upload_part(&state, part_number, buffer).await {
                Ok(e_tag) => state
                    .completed_parts
                    .push(S3CompletedPart { part_number, e_tag }),
                Err(_) if self.is_uploaded(&state.info).await => {}
                Err(e) => return Err(e),
            }
        }

        // Complete the multipart upload
        let key = self.build_key(&state.info.path)?;

        let completed_parts: Vec<CompletedPart> = state
            .completed_parts
            .iter()
            .map(|p| {
                CompletedPart::builder()
                    .part_number(p.part_number)
                    .e_tag(&p.e_tag)
                    .build()
            })
            .collect();

        let completed_upload = CompletedMultipartUpload::builder()
            .set_parts(Some(completed_parts))
            .build();

        if let Err(e) = self
            .client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(&key)
            .upload_id(&state.multipart_upload_id)
            .multipart_upload(completed_upload)
            .send()
            .await
        {
            let e = e.into_service_error();
            // Then this was done before the server stopped
            if aws_sdk_s3::error::ProvideErrorMetadata::code(&e) != Some("NoSuchUpload")
                || !self.is_uploaded(&state.info).await
            {
                return Err(StorageError::Other(format!(
                    "S3 CompleteMultipartUpload error: {}",
                    e
                )));
            }
        }
        self.delete_buffer(&state.info).await?;

        // Delete metadata
        let meta_key = self.upload_meta_key(upload_id);
        let _ = self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(&meta_key)
            .send()
            .await;

        Ok(())
    }

    async fn terminate_upload(&self, upload_id: &str) -> Result<(), StorageError> {
        // Try to load state to get multipart upload ID
        if let Ok(state) = self.load_upload_state(upload_id).await {
            // Abort the multipart upload
            let key = self.build_key(&state.info.path)?;
            let _ = self
                .client
                .abort_multipart_upload()
                .bucket(&self.bucket)
                .key(&key)
                .upload_id(&state.multipart_upload_id)
                .send()
                .await;
            self.delete_buffer(&state.info).await?;
        }

        // Delete metadata
        let meta_key = self.upload_meta_key(upload_id);
        let _ = self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(&meta_key)
            .send()
            .await;

        Ok(())
    }

    async fn list_uploads(&self) -> Result<Vec<UploadInfo>, StorageError> {
        let prefix = if self.prefix.is_empty() {
            format!("{}/", S3_UPLOADS_PREFIX)
        } else {
            format!("{}/{}/", self.prefix, S3_UPLOADS_PREFIX)
        };

        let mut uploads = Vec::new();
        let mut continuation_token: Option<String> = None;

        loop {
            let mut request = self
                .client
                .list_objects_v2()
                .bucket(&self.bucket)
                .prefix(&prefix);

            if let Some(token) = continuation_token {
                request = request.continuation_token(token);
            }

            let result = request
                .send()
                .await
                .map_err(|e| StorageError::Other(format!("S3 ListObjectsV2 error: {}", e)))?;

            for obj in result.contents() {
                if let Some(key) = obj.key()
                    && key.ends_with(".json")
                {
                    // Extract upload ID from key
                    let filename = key.rsplit('/').next().unwrap_or("");
                    if let Some(upload_id) = filename.strip_suffix(".json")
                        && let Ok(state) = self.load_upload_state(upload_id).await
                    {
                        uploads.push(state.info);
                    }
                }
            }

            if result.is_truncated() == Some(true) {
                continuation_token = result.next_continuation_token().map(|s| s.to_string());
            } else {
                break;
            }
        }

        Ok(uploads)
    }

    async fn cleanup_expired_uploads(&self, max_age: Duration) -> Result<usize, StorageError> {
        let uploads = self.list_uploads().await?;
        let now = SystemTime::now();
        let mut cleaned = 0;

        for upload in uploads {
            let age = now
                .duration_since(upload.created_at)
                .unwrap_or(Duration::ZERO);

            if age > max_age && self.terminate_upload(&upload.upload_id).await.is_ok() {
                cleaned += 1;
            }
        }

        Ok(cleaned)
    }
}

#[cfg(test)]
mod video_storage_tests {
    use super::*;

    /// Run against a disposable local S3 server (MinIO or Moto), with test AWS credentials supplied
    /// in the environment. Creates and removes its own uniquely named bucket.
    #[tokio::test]
    #[ignore = "requires TENRANKAI_TEST_S3_ENDPOINT and disposable S3 credentials"]
    async fn streams_video_file_ranges_and_server_side_copy() {
        let endpoint = std::env::var("TENRANKAI_TEST_S3_ENDPOINT").unwrap();
        assert!(
            endpoint.starts_with("http://127.0.0.1:"),
            "use a local disposable server"
        );
        let bucket = format!("tenrankai-video-{}", std::process::id());
        let storage = S3Storage::new(
            bucket.clone(),
            "video-tests".into(),
            Some("us-east-1".into()),
            Some(endpoint),
        )
        .await
        .unwrap();
        storage
            .client
            .create_bucket()
            .bucket(&bucket)
            .send()
            .await
            .unwrap();
        let source = tempfile::NamedTempFile::new().unwrap();
        let original: Vec<_> = (0..1_048_576).map(|n| (n % 251) as u8).collect();
        tokio::fs::write(source.path(), &original).await.unwrap();
        storage
            .write_file("camera clip.mp4", source.path())
            .await
            .unwrap();
        assert_eq!(
            storage.metadata("camera clip.mp4").await.unwrap().size,
            original.len() as u64
        );
        let mut range = storage
            .read_range_stream("camera clip.mp4", 256_000, 65_537)
            .await
            .unwrap();
        let mut bytes = Vec::new();
        while let Some(chunk) = range.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(bytes, original[256_000..321_537]);
        storage
            .copy("camera clip.mp4", "copied clip.mp4")
            .await
            .unwrap();
        assert_eq!(
            storage.read("copied clip.mp4").await.unwrap().as_ref(),
            original.as_slice()
        );
        assert!(
            storage
                .read_range_stream("camera clip.mp4", 0, 0)
                .await
                .unwrap()
                .next()
                .await
                .is_none()
        );
        assert!(
            storage
                .read_range_stream("camera clip.mp4", u64::MAX, 2)
                .await
                .is_err()
        );
        storage.delete("camera clip.mp4").await.unwrap();
        storage.delete("copied clip.mp4").await.unwrap();
        storage
            .client
            .delete_bucket()
            .bucket(bucket)
            .send()
            .await
            .unwrap();
    }
}
