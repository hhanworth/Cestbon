use std::fmt;
use std::sync::Arc;

/// A web-player candidate must have more than two minutes of remaining lifetime.
pub const EXPIRY_MARGIN_SECONDS: u64 = 120;

/// Non-secret lifetime information for the selected web-player profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WebPlayerTokenMetadata {
    /// Unix time in seconds at which the token expires.
    pub expires_at: u64,
    /// Optional Unix time before which the token must not be used.
    pub not_before: Option<u64>,
}

struct TokenData {
    value: String,
    metadata: WebPlayerTokenMetadata,
}

/// A structurally selected web-player JWT, not a verified signature or user token.
///
/// Values are private and Debug is redacted. There is no Display or Serialize
/// implementation; HTTP adapters must explicitly call [`Self::expose_secret`].
#[derive(Clone)]
pub struct WebPlayerJwt(Arc<TokenData>);

impl WebPlayerJwt {
    pub(crate) fn new(value: String, metadata: WebPlayerTokenMetadata) -> Self {
        Self(Arc::new(TokenData { value, metadata }))
    }

    /// Returns the selected candidate's non-secret lifetime information.
    pub fn metadata(&self) -> WebPlayerTokenMetadata {
        self.0.metadata
    }

    /// Returns the bearer value for a request header. Never log this value.
    pub fn expose_secret(&self) -> &str {
        &self.0.value
    }

    /// Checks `nbf`, when present, and the strict expiry margin at a Unix time.
    pub fn is_usable_at(&self, now: u64) -> bool {
        self.0.metadata.not_before.is_none_or(|start| start <= now)
            && self.0.metadata.expires_at > now.saturating_add(EXPIRY_MARGIN_SECONDS)
    }

    pub(crate) fn same_lease(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for WebPlayerJwt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebPlayerJwt")
            .field("value", &"[REDACTED]")
            .field("metadata", &self.0.metadata)
            .finish()
    }
}
