//! Optional private disk cache for the public web-player credential. Cached
//! values are selected again against the current clock before any request.
use crate::{WebPlayerJwt, select_web_player_jwt};
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static TEMP: AtomicU64 = AtomicU64::new(0);
const LIMIT: u64 = 16 * 1024;
#[derive(Clone)]
pub(crate) struct DiskCache(pub PathBuf);
impl DiskCache {
    pub async fn load(&self, now: u64) -> Option<WebPlayerJwt> {
        let path = self.0.clone();
        match tokio::task::spawn_blocking(move || -> std::io::Result<Option<WebPlayerJwt>> {
            let file = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if file.metadata()?.permissions().mode() & 0o077 != 0 {
                    return Ok(None);
                }
            }
            let mut text = String::new();
            file.take(LIMIT + 1).read_to_string(&mut text)?;
            if text.len() as u64 > LIMIT {
                return Ok(None);
            }
            Ok(select_web_player_jwt(&text, now)
                .ok()
                .filter(|token| token.expose_secret() == text.trim()))
        })
        .await
        {
            Ok(Ok(token)) => token,
            _ => {
                tracing::warn!(operation = "read", "web-player cache unavailable");
                None
            }
        }
    }
    pub async fn save(&self, token: WebPlayerJwt) {
        let path = self.0.clone();
        let result = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let parent = path
                .parent()
                .ok_or_else(|| std::io::Error::other("cache directory missing"))?;
            let mut dirs = std::fs::DirBuilder::new();
            dirs.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                dirs.mode(0o700);
            }
            dirs.create(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
            let temporary = parent.join(format!(
                ".web-player-{}-{}",
                std::process::id(),
                TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            let result = file
                .write_all(token.expose_secret().as_bytes())
                .and_then(|_| file.sync_all())
                .and_then(|_| std::fs::rename(&temporary, &path));
            if result.is_err() {
                let _ = std::fs::remove_file(temporary);
            }
            result
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!(operation = "write", "web-player cache unavailable");
        }
    }
    pub async fn remove(&self, rejected: Option<WebPlayerJwt>) -> Result<(), crate::TokenError> {
        let path = self.0.clone();
        let removed = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            if let Some(old) = rejected {
                let file = match std::fs::File::open(&path) {
                    Ok(f) => f,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e),
                };
                let mut value = String::new();
                file.take(LIMIT + 1).read_to_string(&mut value)?;
                if value.trim() != old.expose_secret() {
                    return Ok(());
                }
            }
            match std::fs::remove_file(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                r => r,
            }
        })
        .await;
        if matches!(removed, Ok(Ok(()))) {
            Ok(())
        } else {
            tracing::warn!(operation = "remove", "web-player cache unavailable");
            Err(crate::TokenError::CacheUnavailable)
        }
    }
}
