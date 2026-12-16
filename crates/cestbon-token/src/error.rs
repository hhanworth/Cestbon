use std::fmt;
use std::time::Duration;

/// Network resource whose bounded response could not be consumed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TokenResource {
    /// Storefront HTML document.
    Page,
    /// JavaScript bundle referenced by the document.
    Bundle,
}

/// Credential-safe errors: no raw response, URL, header, or JWT is retained.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TokenError {
    /// The selected private cache could not be cleared.
    CacheUnavailable,
    /// The storefront is not a two-letter country code.
    InvalidStorefront,
    /// No trusted executable script resource was found in the HTML.
    BundleNotFound,
    /// The HTML references too many distinct trusted bundles.
    TooManyBundles,
    /// A document base or redirect leaves the permitted HTTPS origin.
    DisallowedOrigin,
    /// The response exceeded the maximum number of redirects.
    TooManyRedirects,
    /// A redirect did not supply a usable Location value.
    InvalidRedirect,
    /// The declared response type does not match the requested resource.
    UnexpectedContentType {
        /// Resource being fetched; raw header values are not retained.
        resource: TokenResource,
    },
    /// The transfer or decompressed body exceeded its byte limit.
    ResponseTooLarge {
        /// Resource being fetched.
        resource: TokenResource,
    },
    /// The response encoding is unsupported, corrupt, or not valid UTF-8.
    InvalidResponseEncoding {
        /// Resource being fetched.
        resource: TokenResource,
    },
    /// The bundle is larger than the parser's supported bound.
    BundleTooLarge,
    /// No candidate satisfies the current web-player profile and time bounds.
    CandidateNotFound,
    /// More than one distinct, usable candidate matches the profile.
    CandidateAmbiguous,
    /// A selected candidate expired before it could be returned to the caller.
    Expired,
    /// The clock cannot express a time since the Unix epoch.
    ClockUnavailable,
    /// Bundle fetching did not complete within the refresh deadline.
    RefreshTimedOut,
    /// A transport failed without returning an HTTP response.
    Transport,
    /// An HTTP source or idempotent API request returned a failure status.
    HttpStatus {
        /// HTTP status code, without the response body or request headers.
        status: u16,
        /// Parsed Retry-After delay, if supplied by the source.
        retry_after: Option<Duration>,
    },
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CacheUnavailable => f.write_str("无法清除网页目录缓存"),
            Self::InvalidStorefront => f.write_str("invalid Apple storefront country code"),
            Self::BundleNotFound => f.write_str("no trusted JavaScript bundle in storefront HTML"),
            Self::TooManyBundles => f.write_str("too many JavaScript bundles in storefront HTML"),
            Self::DisallowedOrigin => f.write_str("resource leaves the allowed origin"),
            Self::TooManyRedirects => f.write_str("resource redirect limit exceeded"),
            Self::InvalidRedirect => f.write_str("invalid resource redirect"),
            Self::UnexpectedContentType { resource } => {
                write!(f, "unexpected {resource:?} content type")
            }
            Self::ResponseTooLarge { resource } => {
                write!(f, "{resource:?} response exceeds the byte limit")
            }
            Self::InvalidResponseEncoding { resource } => {
                write!(f, "invalid {resource:?} response encoding")
            }
            Self::BundleTooLarge => f.write_str("web-player bundle exceeds the size limit"),
            Self::CandidateNotFound => f.write_str("no usable web-player JWT candidate"),
            Self::CandidateAmbiguous => f.write_str("multiple distinct web-player JWT candidates"),
            Self::Expired => f.write_str("web-player JWT no longer has sufficient lifetime"),
            Self::ClockUnavailable => f.write_str("token clock is unavailable"),
            Self::RefreshTimedOut => f.write_str("web-player JWT refresh timed out"),
            Self::Transport => f.write_str("token source transport failed"),
            Self::HttpStatus { status, .. } => write!(f, "token request returned HTTP {status}"),
        }
    }
}

impl std::error::Error for TokenError {}
