//! The S3 Source: a prefix of an S3-compatible bucket.
//!
//! Requests are signed with `rusty-s3` (SigV4 presigned URLs, sans-IO) and
//! sent with `reqwest` over rustls. Listing is `ListObjectsV2` (paged),
//! `stat` is `HEAD`, `open_read` streams a `GET` body.
//!
//! Relative paths are object keys with the Source prefix removed. Keys that
//! do not make a clean relative path (a trailing `/` "folder" marker, empty,
//! `.` or `..` segments) are skipped. Modification times are cut to whole
//! seconds, because `HEAD` reports them in seconds while listings may carry
//! milliseconds, and the two must agree for a stat after reading.
//!
//! A Post-upload Move is a server-side copy (`PUT` with a signed
//! `x-amz-copy-source`, conditional on the original's ETag), checked by
//! `HEAD` (size and ETag, or both hashed when the ETags differ), then a
//! `DELETE` of the original. An existing target is never overwritten.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::TryStreamExt;
use reqwest::{Client, Response, StatusCode};
use rusty_s3::actions::ListObjectsV2;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use sftpuploader_core::config::SourceConfig;
use sftpuploader_core::hash::Sha256Hasher;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio_util::io::StreamReader;

use crate::secrets::{SecretProvider, s3_access_key, s3_secret_key};
use crate::source::{MoveTarget, Source, SourceError, SourceFile};

/// The region used when a Source sets none (also what MinIO expects).
pub const DEFAULT_REGION: &str = "us-east-1";
/// How long a signed request URL is valid; each is used at once.
const SIGNATURE_LIFETIME: Duration = Duration::from_secs(15 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// No byte for this long on a response is a failure.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Keys per `ListObjectsV2` page (the S3 maximum).
const PAGE_SIZE: usize = 1000;

/// One `type = "s3"` Source.
pub struct S3Source {
    name: String,
    bucket: Bucket,
    /// For other buckets (Post-upload Move targets).
    endpoint: reqwest::Url,
    style: UrlStyle,
    credentials: Credentials,
    /// Empty, or ends with `/`.
    prefix: String,
    client: Client,
}

impl std::fmt::Debug for S3Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Source")
            .field("name", &self.name)
            .field("bucket", &self.bucket.name())
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl S3Source {
    /// Builds the Source from its configuration and the Secrets
    /// `SFTPUPLOADER_S3_<SOURCE>_ACCESS_KEY` / `_SECRET_KEY`. Errors are
    /// configuration errors; nothing is sent yet.
    pub fn open(config: &SourceConfig, secrets: &dyn SecretProvider) -> Result<Self, SourceError> {
        let name = config.name.as_str();
        let err = |message: String| SourceError::new(format!("source '{name}': {message}"));

        let access_name = s3_access_key(name);
        let secret_name = s3_secret_key(name);
        let access = secrets.get(&access_name);
        let secret = secrets.get(&secret_name);
        let missing: Vec<&str> = [(&access, &access_name), (&secret, &secret_name)]
            .into_iter()
            .filter(|(value, _)| value.is_none())
            .map(|(_, name)| name.as_str())
            .collect();
        let (Some(access), Some(secret)) = (access, secret) else {
            return Err(err(format!(
                "S3 credentials missing: set {} (or the `_FILE` variant, or the Secret Store)",
                missing.join(" and ")
            )));
        };

        let bucket_name = config
            .bucket
            .clone()
            .filter(|b| !b.is_empty())
            .ok_or_else(|| err("an `s3` Source needs a `bucket`".into()))?;
        let region = config
            .region
            .clone()
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| DEFAULT_REGION.to_owned());
        let endpoint = match config.endpoint.as_deref().filter(|e| !e.is_empty()) {
            Some(endpoint) => endpoint.to_owned(),
            None => format!("https://s3.{region}.amazonaws.com"),
        };
        let endpoint: reqwest::Url = endpoint
            .parse()
            .map_err(|e| err(format!("invalid `endpoint` {endpoint:?}: {e}")))?;
        let style = if config.force_path_style {
            UrlStyle::Path
        } else {
            UrlStyle::VirtualHost
        };
        let bucket = Bucket::new(endpoint.clone(), style, bucket_name, region).map_err(|e| {
            err(format!(
                "cannot address the bucket ({e:?}); an IP address or a dotted bucket name \
                 needs `force_path_style = true`"
            ))
        })?;

        let prefix = config
            .prefix
            .as_deref()
            .unwrap_or("")
            .trim_start_matches('/')
            .to_owned();
        let prefix = if prefix.is_empty() || prefix.ends_with('/') {
            prefix
        } else {
            format!("{prefix}/")
        };

        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|e| err(format!("cannot set up HTTPS: {e}")))?;

        Ok(Self {
            name: name.to_owned(),
            bucket,
            endpoint,
            style,
            credentials: Credentials::new(access.expose(), secret.expose()),
            prefix,
            client,
        })
    }

    /// `HEAD` of one object: its size and ETag, `None` when it is not there.
    async fn head(&self, bucket: &Bucket, key: &str) -> Result<Option<(u64, String)>, SourceError> {
        let url = bucket
            .head_object(Some(&self.credentials), key)
            .sign(SIGNATURE_LIFETIME);
        let what = format!("stat of '{key}'");
        let response = self.send(self.client.head(url), &what).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(self.status_error(&what, response).await);
        }
        let headers = response.headers();
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let size = header("content-length")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| self.error(&what, "no Content-Length"))?;
        Ok(Some((
            size,
            header("etag").map(unquote).unwrap_or_default(),
        )))
    }

    /// SHA-256 of one object's content.
    async fn hash_of(&self, bucket: &Bucket, key: &str) -> Result<String, SourceError> {
        let url = bucket
            .get_object(Some(&self.credentials), key)
            .sign(SIGNATURE_LIFETIME);
        let what = format!("read of '{key}'");
        let response = self.send(self.client.get(url), &what).await?;
        if !response.status().is_success() {
            return Err(self.status_error(&what, response).await);
        }
        let stream = response
            .bytes_stream()
            .map_err(|e| std::io::Error::other(e.without_url()));
        let mut reader = StreamReader::new(stream);
        let mut hasher = Sha256Hasher::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let n = reader
                .read(&mut buffer)
                .await
                .map_err(|e| self.error(&what, e))?;
            if n == 0 {
                return Ok(hasher.finish_hex());
            }
            hasher.update(&buffer[..n]);
        }
    }

    fn key_of(&self, relative_path: &str) -> String {
        format!("{}{relative_path}", self.prefix)
    }

    /// The relative path of a key, if it makes a clean one.
    fn relative_of<'k>(&self, key: &'k str) -> Option<&'k str> {
        let relative = key.strip_prefix(&self.prefix)?;
        let clean = !relative.is_empty()
            && relative
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        clean.then_some(relative)
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        what: &str,
    ) -> Result<Response, SourceError> {
        request
            .send()
            .await
            // Without the URL: it carries the access key id and a signature.
            .map_err(|e| self.error(what, e.without_url().to_string()))
    }

    fn error(&self, what: &str, message: impl std::fmt::Display) -> SourceError {
        SourceError::new(format!(
            "S3 {what} in bucket '{}': {message}",
            self.bucket.name()
        ))
    }

    /// An error for a non-success response, with the S3 error code if any.
    async fn status_error(&self, what: &str, response: Response) -> SourceError {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        let code = xml_value(&body, "Code");
        let message = xml_value(&body, "Message");
        let detail = match (code, message) {
            (Some(code), Some(message)) => format!("{status} {code}: {message}"),
            (Some(code), None) => format!("{status} {code}"),
            _ => status.to_string(),
        };
        self.error(what, detail)
    }
}

#[async_trait]
impl Source for S3Source {
    async fn list(&self) -> Result<Vec<SourceFile>, SourceError> {
        let mut files = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut action = ListObjectsV2::new(&self.bucket, Some(&self.credentials));
            action.with_max_keys(PAGE_SIZE);
            if !self.prefix.is_empty() {
                action.with_prefix(self.prefix.as_str());
            }
            if let Some(token) = &token {
                action.with_continuation_token(token.as_str());
            }
            let url = action.sign(SIGNATURE_LIFETIME);
            let response = self.send(self.client.get(url), "listing").await?;
            if !response.status().is_success() {
                return Err(self.status_error("listing", response).await);
            }
            let body = response
                .text()
                .await
                .map_err(|e| self.error("listing", e.without_url()))?;
            let page = ListObjectsV2::parse_response(&body)
                .map_err(|e| self.error("listing", format!("unreadable response: {e}")))?;
            for object in page.contents {
                let Some(relative) = self.relative_of(&object.key) else {
                    continue;
                };
                let modified = object
                    .last_modified
                    .as_deref()
                    .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok())
                    .map(whole_seconds)
                    .unwrap_or(OffsetDateTime::UNIX_EPOCH);
                files.push(SourceFile {
                    relative_path: relative.to_owned(),
                    size: object.size.unwrap_or(0),
                    modified,
                    etag: object.etag.as_deref().map(unquote),
                });
            }
            match page.next_continuation_token {
                Some(next) => token = Some(next),
                None => return Ok(files),
            }
        }
    }

    async fn stat(&self, relative_path: &str) -> Result<Option<SourceFile>, SourceError> {
        let key = self.key_of(relative_path);
        let url = self
            .bucket
            .head_object(Some(&self.credentials), &key)
            .sign(SIGNATURE_LIFETIME);
        let what = format!("stat of '{key}'");
        let response = self.send(self.client.head(url), &what).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(self.status_error(&what, response).await);
        }
        let headers = response.headers();
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let size = header("content-length")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| self.error(&what, "no Content-Length"))?;
        let modified = header("last-modified")
            .and_then(parse_http_date)
            .unwrap_or(OffsetDateTime::UNIX_EPOCH);
        Ok(Some(SourceFile {
            relative_path: relative_path.to_owned(),
            size,
            modified,
            etag: header("etag").map(unquote),
        }))
    }

    async fn open_read(
        &self,
        relative_path: &str,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, SourceError> {
        let key = self.key_of(relative_path);
        let url = self
            .bucket
            .get_object(Some(&self.credentials), &key)
            .sign(SIGNATURE_LIFETIME);
        let what = format!("read of '{key}'");
        let response = self.send(self.client.get(url), &what).await?;
        if !response.status().is_success() {
            return Err(self.status_error(&what, response).await);
        }
        let stream = response
            .bytes_stream()
            .map_err(|e| std::io::Error::other(e.without_url()));
        Ok(Box::new(StreamReader::new(stream)))
    }

    async fn move_to(&self, relative_path: &str, target: &MoveTarget) -> Result<(), SourceError> {
        let MoveTarget::Bucket { bucket, prefix } = target else {
            return Err(SourceError::new(format!(
                "cannot move {relative_path}: an S3 Source moves to a bucket prefix"
            )));
        };
        let to_bucket = match bucket {
            None => self.bucket.clone(),
            Some(name) => Bucket::new(
                self.endpoint.clone(),
                self.style,
                name.clone(),
                self.bucket.region().to_owned(),
            )
            .map_err(|e| SourceError::new(format!("cannot address the bucket '{name}': {e:?}")))?,
        };
        let from = self.key_of(relative_path);
        let to = format!("{prefix}{relative_path}");
        let what = format!("move of '{from}' to '{}/{to}'", to_bucket.name());

        let (size, etag) = self
            .head(&self.bucket, &from)
            .await?
            .ok_or_else(|| self.error(&what, "the object is gone"))?;
        if self.head(&to_bucket, &to).await?.is_some() {
            return Err(self.error(&what, "the target exists"));
        }

        let copy_source = format!("/{}/{}", self.bucket.name(), encode_key(&from));
        let mut copy = to_bucket.put_object(Some(&self.credentials), &to);
        copy.headers_mut()
            .insert("x-amz-copy-source", copy_source.clone());
        copy.headers_mut()
            .insert("x-amz-copy-source-if-match", etag.clone());
        let url = copy.sign(SIGNATURE_LIFETIME);
        let request = self
            .client
            .put(url)
            .header("x-amz-copy-source", copy_source)
            .header("x-amz-copy-source-if-match", etag.clone())
            .header("content-length", "0");
        let response = self.send(request, &what).await?;
        if !response.status().is_success() {
            return Err(self.status_error(&what, response).await);
        }
        // A copy can fail after its 200 status: the body says so.
        let body = response.text().await.unwrap_or_default();
        if body.contains("<Error>") {
            let code = xml_value(&body, "Code").unwrap_or("copy failed");
            return Err(self.error(&what, code));
        }

        let checked = match self.head(&to_bucket, &to).await? {
            Some((copied, copied_etag)) if copied == size => {
                copied_etag == etag
                    || self.hash_of(&to_bucket, &to).await?
                        == self.hash_of(&self.bucket, &from).await?
            }
            _ => false,
        };
        if !checked {
            return Err(self.error(&what, "the copy does not match the original; kept both"));
        }

        let url = self
            .bucket
            .delete_object(Some(&self.credentials), &from)
            .sign(SIGNATURE_LIFETIME);
        let response = self.send(self.client.delete(url), &what).await?;
        if !response.status().is_success() {
            return Err(self.status_error(&what, response).await);
        }
        Ok(())
    }
}

/// Percent-encodes an object key for `x-amz-copy-source` (`/` kept).
fn encode_key(key: &str) -> String {
    key.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn whole_seconds(t: OffsetDateTime) -> OffsetDateTime {
    t.replace_nanosecond(0).unwrap_or(t)
}

fn unquote(etag: &str) -> String {
    etag.trim_matches('"').to_owned()
}

/// An IMF-fixdate (`Wed, 11 Dec 2026 10:00:00 GMT`), as `Last-Modified` has.
fn parse_http_date(value: &str) -> Option<OffsetDateTime> {
    let format = format_description!(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT"
    );
    time::PrimitiveDateTime::parse(value, format)
        .ok()
        .map(|t| t.assume_utc())
}

/// The text of the first `<tag>` element, for S3 error bodies.
fn xml_value<'b>(body: &'b str, tag: &str) -> Option<&'b str> {
    let open = format!("<{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find("</")? + start;
    Some(&body[start..end])
}
