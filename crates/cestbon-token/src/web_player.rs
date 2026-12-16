use std::io::Read;
use std::time::{Duration, SystemTime};

use html5gum::{DefaultEmitter, Token, Tokenizer};
use reqwest::header::{
    ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, LOCATION, RETRY_AFTER,
};
use reqwest::{Client, Response};
use url::Url;

use crate::{BundleSource, MAX_BUNDLE_BYTES, REFRESH_TIMEOUT, TokenError, TokenResource};

const APPLE_ORIGIN: &str = "https://music.apple.com/";
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_BUNDLES: usize = 8;
const MAX_REDIRECTS: usize = 3;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Bounded discovery of executable JavaScript from an Apple Music storefront.
///
/// Only the HTTPS music.apple.com origin is permitted. Redirects are checked
/// before another request is sent. Requests carry no account token or cookies.
/// No JavaScript is executed, and no response or credential is logged/persisted.
#[derive(Clone)]
pub struct WebPlayerSource {
    client: Client,
    origin: Url,
    page: Url,
}

impl WebPlayerSource {
    /// Creates a source for a two-letter storefront such as `cn` or `us`.
    pub fn new(storefront: &str) -> Result<Self, TokenError> {
        if storefront.len() != 2 || !storefront.bytes().all(|c| c.is_ascii_alphabetic()) {
            return Err(TokenError::InvalidStorefront);
        }
        let origin = Url::parse(APPLE_ORIGIN).map_err(|_| TokenError::DisallowedOrigin)?;
        let page = origin
            .join(&format!("{}/browse", storefront.to_ascii_lowercase()))
            .map_err(|_| TokenError::InvalidStorefront)?;
        Ok(Self {
            client: http_client_builder(REQUEST_TIMEOUT)
                .build()
                .map_err(|_| TokenError::Transport)?,
            origin,
            page,
        })
    }

    async fn discover_and_fetch(&self) -> Result<String, TokenError> {
        let (page_url, html) = self
            .fetch(self.page.clone(), TokenResource::Page, MAX_PAGE_BYTES)
            .await?;
        let scripts = discover_scripts(&html, &page_url, &self.origin)?;
        let mut combined = String::new();
        for script in scripts {
            let remaining = MAX_BUNDLE_BYTES.checked_sub(combined.len() + 1).ok_or(
                TokenError::ResponseTooLarge {
                    resource: TokenResource::Bundle,
                },
            )?;
            let (_, body) = self.fetch(script, TokenResource::Bundle, remaining).await?;
            combined.push_str(&body);
            combined.push('\n');
        }
        Ok(combined)
    }

    async fn fetch(
        &self,
        mut url: Url,
        resource: TokenResource,
        limit: usize,
    ) -> Result<(Url, String), TokenError> {
        for redirects in 0..=MAX_REDIRECTS {
            if !same_origin(&url, &self.origin) {
                return Err(TokenError::DisallowedOrigin);
            }
            let accept = match resource {
                TokenResource::Page => "text/html",
                TokenResource::Bundle => "text/javascript, application/javascript",
            };
            let response = self
                .client
                .get(url.clone())
                .header(ACCEPT, accept)
                .header(ACCEPT_ENCODING, "gzip, identity")
                .send()
                .await
                .map_err(network_error)?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(TokenError::InvalidRedirect)?;
                let mut next = url
                    .join(location)
                    .map_err(|_| TokenError::InvalidRedirect)?;
                next.set_fragment(None);
                if !same_origin(&next, &self.origin) {
                    return Err(TokenError::DisallowedOrigin);
                }
                if redirects == MAX_REDIRECTS {
                    return Err(TokenError::TooManyRedirects);
                }
                url = next;
                continue;
            }
            if status != 200 {
                return Err(TokenError::HttpStatus {
                    status,
                    retry_after: retry_after(
                        response
                            .headers()
                            .get(RETRY_AFTER)
                            .and_then(|value| value.to_str().ok()),
                        SystemTime::now(),
                    ),
                });
            }
            return Ok((url, read_body(response, resource, limit).await?));
        }
        Err(TokenError::TooManyRedirects)
    }
}

impl BundleSource for WebPlayerSource {
    async fn fetch_bundle(&self) -> Result<String, TokenError> {
        tokio::time::timeout(REFRESH_TIMEOUT, self.discover_and_fetch())
            .await
            .map_err(|_| TokenError::RefreshTimedOut)?
    }
}

fn http_client_builder(timeout: Duration) -> reqwest::ClientBuilder {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
        .user_agent(concat!("Cestbon/", env!("CARGO_PKG_VERSION")))
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
}

fn same_origin(url: &Url, origin: &Url) -> bool {
    url.origin() == origin.origin() && url.username().is_empty() && url.password().is_none()
}

fn discover_scripts(html: &str, page: &Url, origin: &Url) -> Result<Vec<Url>, TokenError> {
    let mut emitter = DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    let mut base = page.clone();
    let mut saw_base = false;
    let mut template_depth = 0usize;
    let mut attributes = Vec::new();
    for token in Tokenizer::new_with_emitter(html, emitter) {
        match token.map_err(|_| TokenError::InvalidResponseEncoding {
            resource: TokenResource::Page,
        })? {
            Token::StartTag(tag) if tag.name.as_ref() == b"template" => template_depth += 1,
            Token::EndTag(tag) if tag.name.as_ref() == b"template" => {
                template_depth = template_depth.saturating_sub(1)
            }
            Token::StartTag(tag) if template_depth == 0 => {
                if tag.name.as_ref() == b"base" && !saw_base {
                    if let Some(href) = tag.attributes.get(&b"href"[..]) {
                        let text = std::str::from_utf8(&href.value)
                            .map_err(|_| TokenError::DisallowedOrigin)?;
                        base = page
                            .join(text.trim())
                            .map_err(|_| TokenError::DisallowedOrigin)?;
                        if !same_origin(&base, origin) {
                            return Err(TokenError::DisallowedOrigin);
                        }
                        saw_base = true;
                    }
                } else if tag.name.as_ref() == b"script" {
                    let supported_type = tag.attributes.get(&b"type"[..]).is_none_or(|value| {
                        let kind = String::from_utf8_lossy(&value.value);
                        matches!(
                            kind.trim().to_ascii_lowercase().as_str(),
                            "" | "module" | "text/javascript" | "application/javascript"
                        )
                    });
                    if supported_type && let Some(src) = tag.attributes.get(&b"src"[..]) {
                        attributes.push(String::from_utf8(src.value.to_vec()).map_err(|_| {
                            TokenError::InvalidResponseEncoding {
                                resource: TokenResource::Page,
                            }
                        })?);
                    }
                }
            }
            _ => {}
        }
    }
    let mut scripts = Vec::new();
    for src in attributes {
        if src.trim().is_empty() {
            continue;
        }
        let Ok(mut url) = base.join(src.trim()) else {
            continue;
        };
        url.set_fragment(None);
        if !same_origin(&url, origin) || scripts.contains(&url) {
            continue;
        }
        if scripts.len() == MAX_BUNDLES {
            return Err(TokenError::TooManyBundles);
        }
        scripts.push(url);
    }
    if scripts.is_empty() {
        return Err(TokenError::BundleNotFound);
    }
    Ok(scripts)
}

async fn read_body(
    mut response: Response,
    resource: TokenResource,
    limit: usize,
) -> Result<String, TokenError> {
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let correct_type = match resource {
        TokenResource::Page => content_type == "text/html",
        TokenResource::Bundle => matches!(
            content_type.as_str(),
            "text/javascript"
                | "application/javascript"
                | "application/x-javascript"
                | "text/ecmascript"
                | "application/ecmascript"
        ),
    };
    if !correct_type {
        return Err(TokenError::UnexpectedContentType { resource });
    }
    let encoding = response
        .headers()
        .get(CONTENT_ENCODING)
        .map(|value| {
            value
                .to_str()
                .unwrap_or("invalid")
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if !matches!(encoding.as_str(), "" | "identity" | "gzip") {
        return Err(TokenError::InvalidResponseEncoding { resource });
    }
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(TokenError::ResponseTooLarge { resource });
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(TokenError::ResponseTooLarge { resource });
        }
        bytes.extend_from_slice(&chunk);
    }
    let output = if encoding == "gzip" {
        let mut decoded = Vec::new();
        flate2::read::MultiGzDecoder::new(bytes.as_slice())
            .take(limit as u64 + 1)
            .read_to_end(&mut decoded)
            .map_err(|_| TokenError::InvalidResponseEncoding { resource })?;
        if decoded.len() > limit {
            return Err(TokenError::ResponseTooLarge { resource });
        }
        decoded
    } else {
        bytes
    };
    String::from_utf8(output).map_err(|_| TokenError::InvalidResponseEncoding { resource })
}

fn network_error(error: reqwest::Error) -> TokenError {
    if error.is_timeout() {
        TokenError::RefreshTimedOut
    } else {
        TokenError::Transport
    }
}

fn retry_after(value: Option<&str>, now: SystemTime) -> Option<Duration> {
    let value = value?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    httpdate::parse_http_date(value)
        .ok()
        .map(|date| date.duration_since(now).unwrap_or_default())
}

#[cfg(test)]
mod tests;
