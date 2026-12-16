mod support;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cestbon_token::{MAX_BUNDLE_BYTES, TokenError, select_web_player_jwt};
use serde_json::json;
use support::{NOW, bundle, claims, header, jwt};

#[test]
fn selects_and_deduplicates_a_matching_candidate() {
    let raw = jwt(&header(), &claims(NOW + 900));
    let text = format!("{}\nconst again = '{raw}';", bundle(NOW + 900));
    let selected = select_web_player_jwt(&text, NOW).unwrap();
    assert!(selected.expose_secret() == raw);
    assert_eq!(selected.metadata().expires_at, NOW + 900);
    assert!(selected.is_usable_at(NOW));
    assert!(!format!("{selected:?}").contains(&raw));
}

#[test]
fn ignores_non_web_player_jwts_without_scoring() {
    for (field, value) in [("alg", "HS256"), ("typ", "OTHER"), ("kid", "Unrecognized")] {
        let mut altered = header();
        altered[field] = json!(value);
        let raw = jwt(&altered, &claims(NOW + 900));
        let text = format!("const irrelevant = '{raw}'; {}", bundle(NOW + 800));
        assert_eq!(
            select_web_player_jwt(&text, NOW)
                .unwrap()
                .metadata()
                .expires_at,
            NOW + 800
        );
        assert!(matches!(
            select_web_player_jwt(&raw, NOW),
            Err(TokenError::CandidateNotFound)
        ));
    }
    let raw = jwt(&header(), &json!({"iss": "OtherIssuer", "exp": NOW + 900}));
    assert!(matches!(
        select_web_player_jwt(&raw, NOW),
        Err(TokenError::CandidateNotFound)
    ));
}

#[test]
fn rejects_distinct_candidates_instead_of_guessing_by_expiry() {
    let text = format!("{}\n{}", bundle(NOW + 800), bundle(NOW + 900));
    assert!(matches!(
        select_web_player_jwt(&text, NOW),
        Err(TokenError::CandidateAmbiguous)
    ));
}

#[test]
fn checks_the_expiry_margin_inclusively() {
    for expires_at in [NOW - 1, NOW, NOW + 119, NOW + 120] {
        assert!(matches!(
            select_web_player_jwt(&bundle(expires_at), NOW),
            Err(TokenError::CandidateNotFound)
        ));
    }
    assert!(select_web_player_jwt(&bundle(NOW + 121), NOW).is_ok());
    assert!(matches!(
        select_web_player_jwt(&bundle(u64::MAX), u64::MAX),
        Err(TokenError::CandidateNotFound)
    ));
}

#[test]
fn requires_an_integer_exp_and_valid_optional_nbf() {
    for payload in [
        json!({"iss": "AMPWebPlay"}),
        json!({"iss": "AMPWebPlay", "exp": "9999999999"}),
        json!({"iss": "AMPWebPlay", "exp": -1}),
        json!({"iss": "AMPWebPlay", "exp": NOW + 900, "nbf": NOW + 1}),
        json!({"iss": "AMPWebPlay", "exp": NOW + 900, "nbf": "tomorrow"}),
    ] {
        assert!(matches!(
            select_web_player_jwt(&jwt(&header(), &payload), NOW),
            Err(TokenError::CandidateNotFound)
        ));
    }
    let payload = json!({"iss": "AMPWebPlay", "exp": NOW + 900, "nbf": NOW});
    let token = select_web_player_jwt(&jwt(&header(), &payload), NOW).unwrap();
    assert_eq!(token.metadata().not_before, Some(NOW));
    assert!(!token.is_usable_at(NOW - 1));
}

#[test]
fn malformed_segments_and_signatures_are_not_candidates() {
    let head = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header()).unwrap());
    let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims(NOW + 900)).unwrap());
    let sig = URL_SAFE_NO_PAD.encode([0u8; 64]);
    for raw in [
        "no token here".to_owned(),
        format!("{head}.{body}"),
        format!("{head}.{body}.{sig}.extra"),
        format!("not-json.{body}.{sig}"),
        format!("{head}.not-json.{sig}"),
        format!("{head}.{body}.a"),
        format!("{head}.{body}.{}", URL_SAFE_NO_PAD.encode([0u8; 63])),
        format!(".{body}.{sig}"),
    ] {
        assert!(matches!(
            select_web_player_jwt(&raw, NOW),
            Err(TokenError::CandidateNotFound)
        ));
    }
}

#[test]
fn bounds_bundle_and_candidate_work() {
    assert!(matches!(
        select_web_player_jwt(&"x".repeat(MAX_BUNDLE_BYTES + 1), NOW),
        Err(TokenError::BundleTooLarge)
    ));
    let mut payload = claims(NOW + 900);
    payload["extra"] = json!("x".repeat(20_000));
    assert!(matches!(
        select_web_player_jwt(&jwt(&header(), &payload), NOW),
        Err(TokenError::CandidateNotFound)
    ));
}

#[test]
fn errors_and_token_debug_never_echo_bundle_secrets() {
    let raw = jwt(&header(), &claims(NOW + 900));
    let text = format!("const secret = '{raw}'; {}", bundle(NOW + 800));
    let error = select_web_player_jwt(&text, NOW).unwrap_err();
    assert!(!format!("{error} {error:?}").contains(&raw));
    let token = select_web_player_jwt(&raw, NOW).unwrap();
    let debug = format!("{token:?}");
    assert!(debug.contains("REDACTED"));
    assert!(!debug.contains(&raw));
}
