use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use crate::{TokenError, WebPlayerJwt, WebPlayerTokenMetadata};

/// Maximum UTF-8 JavaScript bundle size accepted by the offline parser (8 MiB).
pub const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CANDIDATE_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    exp: u64,
    nbf: Option<u64>,
}

/// Selects one distinct, usable JWT matching the observed Apple web-player profile.
///
/// Identical occurrences are deduplicated by direct comparison. Unknown, malformed,
/// expired, and not-yet-valid candidates are ignored. Two different usable matches
/// are ambiguous; the function does not rank them by expiry or guessed confidence.
/// This checks structure and claims, not the signature's authenticity.
pub fn select_web_player_jwt(bundle: &str, now: u64) -> Result<WebPlayerJwt, TokenError> {
    if bundle.len() > MAX_BUNDLE_BYTES {
        return Err(TokenError::BundleTooLarge);
    }
    let mut selected: Option<WebPlayerJwt> = None;
    for raw in bundle.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        if raw.len() > MAX_CANDIDATE_BYTES {
            continue;
        }
        if selected
            .as_ref()
            .is_some_and(|token| token.expose_secret() == raw)
        {
            continue;
        }
        let Some(candidate) = parse_candidate(raw, now) else {
            continue;
        };
        if selected.is_some() {
            return Err(TokenError::CandidateAmbiguous);
        }
        selected = Some(candidate);
    }
    selected.ok_or(TokenError::CandidateNotFound)
}

fn parse_candidate(raw: &str, now: u64) -> Option<WebPlayerJwt> {
    let mut parts = raw.split('.');
    let header = parts.next()?;
    let payload = parts.next()?;
    let signature = parts.next()?;
    if parts.next().is_some() || header.is_empty() || payload.is_empty() {
        return None;
    }
    let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
    let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    if header.alg != "ES256"
        || header.typ != "JWT"
        || header.kid != "WebPlayKid"
        || claims.iss != "AMPWebPlay"
        || URL_SAFE_NO_PAD.decode(signature).ok()?.len() != 64
    {
        return None;
    }
    let token = WebPlayerJwt::new(
        raw.to_owned(),
        WebPlayerTokenMetadata {
            expires_at: claims.exp,
            not_before: claims.nbf,
        },
    );
    token.is_usable_at(now).then_some(token)
}
