use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

pub const NOW: u64 = 1_700_000_000;

pub fn header() -> Value {
    json!({"alg": "ES256", "typ": "JWT", "kid": "WebPlayKid"})
}

pub fn claims(expires_at: u64) -> Value {
    json!({"iss": "AMPWebPlay", "exp": expires_at})
}

pub fn jwt(header: &Value, claims: &Value) -> String {
    format!(
        "{}.{}.{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(header).unwrap()),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap()),
        URL_SAFE_NO_PAD.encode([0u8; 64]),
    )
}

pub fn bundle(expires_at: u64) -> String {
    let token = jwt(&header(), &claims(expires_at));
    include_str!("../fixtures/web-player.js").replace("{{WEB_PLAYER_JWT}}", &token)
}
