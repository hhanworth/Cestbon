//! Apple Music 网页目录凭据的动态发现、缓存和共享刷新。

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cache;
mod error;
mod jwt;
mod manager;
mod token;
mod web_player;

pub use error::{TokenError, TokenResource};
pub use jwt::{MAX_BUNDLE_BYTES, select_web_player_jwt};
pub use manager::{BundleSource, Clock, REFRESH_TIMEOUT, SystemClock, WebPlayerTokenManager};
pub use token::{EXPIRY_MARGIN_SECONDS, WebPlayerJwt, WebPlayerTokenMetadata};

pub use web_player::WebPlayerSource;
