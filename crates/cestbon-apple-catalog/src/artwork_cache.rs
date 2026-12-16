use super::{CatalogError, Client, StatusCode, http_status_error, search::decode_cover};
use cestbon_domain::Thumbnail;
use reqwest::header::{
    CACHE_CONTROL, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, RETRY_AFTER,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

const MEMORY_BYTES: usize = 32 * 1024 * 1024;
const DISK_BYTES: usize = 256 * 1024 * 1024;
const DEFAULT_LIFETIME: u64 = 24 * 60 * 60;
const MAX_LIFETIME: u64 = 7 * 24 * 60 * 60;
const RETRY_DELAY: u64 = 60;

type RequestLock = tokio::sync::Mutex<()>;

#[derive(Clone)]
struct Cached {
    pixels: Arc<Thumbnail>,
    etag: Option<String>,
    modified: Option<String>,
    checked_at: u64,
    lifetime: u64,
    generation: u64,
    retry_after: u64,
    expired_notified: bool,
}
impl Cached {
    fn thumbnail(&self) -> Thumbnail {
        Thumbnail {
            width: self.pixels.width,
            height: self.pixels.height,
            rgba: self.pixels.rgba.clone(),
        }
    }
}

#[derive(Default)]
struct Storage {
    db: Option<Connection>,
    images: VecDeque<(String, Cached)>,
}

pub(super) struct ArtworkCache {
    path: Option<PathBuf>,
    storage: Mutex<Storage>,
    requests: Mutex<HashMap<String, Weak<RequestLock>>>,
    network: tokio::sync::Semaphore,
    disk_decoders: Arc<tokio::sync::Semaphore>,
    generation: AtomicU64,
    revision: AtomicU64,
}
impl Default for ArtworkCache {
    fn default() -> Self {
        let root = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
        Self::new(root.map(|root| root.join("cestbon/artwork.sqlite3")))
    }
}
impl ArtworkCache {
    fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            storage: Mutex::new(Storage::default()),
            requests: Mutex::new(HashMap::new()),
            network: tokio::sync::Semaphore::new(4),
            disk_decoders: Arc::new(tokio::sync::Semaphore::new(4)),
            generation: AtomicU64::new(0),
            revision: AtomicU64::new(0),
        }
    }
    pub(super) fn revision(&self) -> u64 {
        let Ok(mut storage) = self.storage.try_lock() else {
            return self.revision.load(Ordering::Relaxed);
        };
        let expired = storage
            .images
            .iter_mut()
            .fold(false, |expired, (_, cached)| {
                if !cached.expired_notified
                    && now() >= cached.retry_after
                    && (cached.retry_after > 0
                        || now().saturating_sub(cached.checked_at)
                            >= cached.lifetime.max(RETRY_DELAY))
                {
                    cached.expired_notified = true;
                    true
                } else {
                    expired
                }
            });
        if expired {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        self.revision.load(Ordering::Relaxed)
    }
    pub(super) fn refresh(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
    fn request(&self, url: &str) -> Arc<RequestLock> {
        let mut requests = self.requests.lock().unwrap();
        requests.retain(|_, request| request.strong_count() > 0);
        if let Some(request) = requests.get(url).and_then(Weak::upgrade) {
            return request;
        }
        let request = Arc::new(RequestLock::new(()));
        requests.insert(url.into(), Arc::downgrade(&request));
        request
    }
    fn db<'a>(&self, storage: &'a mut Storage) -> Option<&'a mut Connection> {
        if storage.db.is_none() {
            let path = self.path.as_ref()?;
            std::fs::create_dir_all(path.parent()?).ok()?;
            let db = Connection::open(path).ok()?;
            db.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS artwork (
                    url TEXT PRIMARY KEY, body BLOB NOT NULL,
                    etag TEXT, modified TEXT, checked_at INTEGER NOT NULL,
                    lifetime INTEGER NOT NULL, accessed_at INTEGER NOT NULL
                );",
            )
            .ok()?;
            storage.db = Some(db);
        }
        storage.db.as_mut()
    }
    fn remember(storage: &mut Storage, url: &str, cached: Cached) {
        storage.images.retain(|(key, _)| key != url);
        storage.images.push_back((url.into(), cached));
        let mut bytes: usize = storage
            .images
            .iter()
            .map(|(_, image)| image.pixels.rgba.len())
            .sum();
        while bytes > MEMORY_BYTES {
            let Some((_, removed)) = storage.images.pop_front() else {
                break;
            };
            bytes -= removed.pixels.rgba.len();
        }
    }
    fn memory(storage: &mut Storage, url: &str) -> Option<Cached> {
        let index = storage.images.iter().position(|(key, _)| key == url)?;
        let entry = storage.images.remove(index)?;
        let cached = entry.1.clone();
        storage.images.push_back(entry);
        Some(cached)
    }
    fn read(&self, url: &str) -> Option<Cached> {
        let mut storage = self.storage.lock().unwrap();
        if let Some(cached) = Self::memory(&mut storage, url) {
            return Some(cached);
        }
        let db = self.db(&mut storage)?;
        let record = db
            .query_row(
                "SELECT body, etag, modified, checked_at, lifetime FROM artwork WHERE url = ?1",
                [url],
                |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()
            .ok()??;
        // Decode outside the storage lock so independent covers can load in parallel.
        drop(storage);
        let decoded = decode_cover(record.0);
        let mut storage = self.storage.lock().unwrap();
        if let Some(newer) = Self::memory(&mut storage, url) {
            return Some(newer);
        }
        let db = self.db(&mut storage)?;
        let pixels = match decoded {
            Ok(pixels) => pixels,
            Err(_) => {
                let _ = db.execute("DELETE FROM artwork WHERE url = ?1", [url]);
                return None;
            }
        };
        let _ = db.execute(
            "UPDATE artwork SET accessed_at = ?2 WHERE url = ?1",
            params![url, now() as i64],
        );
        let cached = Cached {
            pixels: Arc::new(pixels),
            etag: record.1,
            modified: record.2,
            checked_at: record.3 as u64,
            lifetime: record.4 as u64,
            generation: 0,
            retry_after: 0,
            expired_notified: false,
        };
        Self::remember(&mut storage, url, cached.clone());
        Some(cached)
    }
    fn store(&self, url: &str, cached: Cached, body: Option<&[u8]>, persist: bool) {
        let mut storage = self.storage.lock().unwrap();
        if let Some(db) = self.db(&mut storage) {
            if !persist {
                let _ = db.execute("DELETE FROM artwork WHERE url = ?1", [url]);
            } else if let Some(body) = body {
                let _ = db.execute(
                    "INSERT INTO artwork(url, body, etag, modified, checked_at, lifetime, accessed_at)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?5)
                     ON CONFLICT(url) DO UPDATE SET body=excluded.body, etag=excluded.etag,
                     modified=excluded.modified, checked_at=excluded.checked_at,
                     lifetime=excluded.lifetime, accessed_at=excluded.accessed_at",
                    params![url, body, cached.etag, cached.modified, cached.checked_at as i64, cached.lifetime as i64],
                );
                Self::trim(db);
            } else {
                let _ = db.execute(
                    "UPDATE artwork SET etag=?2, modified=?3, checked_at=?4, lifetime=?5, accessed_at=?4 WHERE url=?1",
                    params![url, cached.etag, cached.modified, cached.checked_at as i64, cached.lifetime as i64],
                );
            }
        }
        if persist {
            Self::remember(&mut storage, url, cached);
        } else {
            storage.images.retain(|(key, _)| key != url);
        }
    }
    fn trim(db: &mut Connection) {
        let bytes = db.query_row(
            "SELECT coalesce(sum(length(body)),0) FROM artwork",
            [],
            |row| row.get::<_, i64>(0),
        );
        let Ok(mut bytes) = bytes else { return };
        if bytes <= DISK_BYTES as i64 {
            return;
        }
        let Ok(mut query) =
            db.prepare("SELECT url, length(body) FROM artwork ORDER BY accessed_at ASC")
        else {
            return;
        };
        let Ok(rows) = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        }) else {
            return;
        };
        let expired: Vec<_> = rows
            .filter_map(Result::ok)
            .take_while(|(_, size)| {
                if bytes <= DISK_BYTES as i64 {
                    return false;
                }
                bytes = bytes.saturating_sub(*size);
                true
            })
            .map(|(url, _)| url)
            .collect();
        drop(query);
        for url in expired {
            let _ = db.execute("DELETE FROM artwork WHERE url=?1", [url]);
        }
    }
    fn stale(&self, cached: &Cached) -> bool {
        cached.generation != self.generation.load(Ordering::Relaxed)
            || (now() >= cached.retry_after
                && (cached.retry_after > 0
                    || now().saturating_sub(cached.checked_at) >= cached.lifetime))
    }
    fn retry_later(&self, url: &str) {
        let mut storage = self.storage.lock().unwrap();
        if let Some((_, cached)) = storage.images.iter_mut().find(|(key, _)| key == url) {
            cached.retry_after = now() + RETRY_DELAY;
            cached.generation = self.generation.load(Ordering::Relaxed);
            cached.expired_notified = false;
        }
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
async fn read(cache: &Arc<ArtworkCache>, url: &Url) -> Option<Cached> {
    let cache = cache.clone();
    let key = url.to_string();
    let permit = cache.disk_decoders.clone().acquire_owned().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        cache.read(&key)
    })
    .await
    .ok()
    .flatten()
}
pub(super) async fn fetch(
    client: &Client,
    cache: &Arc<ArtworkCache>,
    url: Url,
) -> Result<Thumbnail, CatalogError> {
    let memory = if let Ok(mut storage) = cache.storage.try_lock() {
        ArtworkCache::memory(&mut storage, url.as_str())
    } else {
        let cache = cache.clone();
        let key = url.to_string();
        tokio::task::spawn_blocking(move || {
            ArtworkCache::memory(&mut cache.storage.lock().unwrap(), &key)
        })
        .await
        .ok()
        .flatten()
    };
    let cached = if let Some(cached) = memory {
        cached
    } else {
        // The URL lock coalesces disk decoding as well as downloads. A stale memory hit never waits for HTTP.
        let lock = cache.request(url.as_str());
        let _guard = lock.lock().await;
        let Some(cached) = read(cache, &url).await else {
            return refresh(client, cache, url, false)
                .await
                .map(|cached| cached.thumbnail());
        };
        cached
    };
    if cache.stale(&cached) {
        let lock = cache.request(url.as_str());
        if let Ok(guard) = lock.try_lock_owned() {
            let client = client.clone();
            let cache = cache.clone();
            tokio::spawn(async move {
                let _guard = guard;
                if refresh(&client, &cache, url.clone(), true).await.is_err() {
                    cache.retry_later(url.as_str());
                }
            });
        }
    }
    Ok(cached.thumbnail())
}
async fn refresh(
    client: &Client,
    cache: &Arc<ArtworkCache>,
    url: Url,
    revalidate: bool,
) -> Result<Cached, CatalogError> {
    let _permit = cache
        .network
        .acquire()
        .await
        .map_err(|_| CatalogError::InvalidResponse)?;
    let old = if revalidate {
        read(cache, &url).await
    } else {
        None
    };
    let generation = cache.generation.load(Ordering::Relaxed);
    let mut request = client.get(url.clone());
    if let Some(old) = &old {
        if let Some(etag) = &old.etag {
            request = request.header(IF_NONE_MATCH, etag);
        } else if let Some(modified) = &old.modified {
            request = request.header(IF_MODIFIED_SINCE, modified);
        }
    }
    let mut response = request.send().await.map_err(CatalogError::transport)?;
    let headers = response.headers();
    let header = |name| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let directives = header(CACHE_CONTROL).unwrap_or_default();
    let persist = !directives
        .split(',')
        .any(|directive| directive.trim() == "no-store");
    let lifetime = if directives
        .split(',')
        .any(|directive| directive.trim() == "no-cache")
    {
        0
    } else {
        directives
            .split(',')
            .find_map(|directive| {
                directive
                    .trim()
                    .strip_prefix("max-age=")?
                    .trim_matches('"')
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or_else(|| {
                old.as_ref()
                    .map_or(DEFAULT_LIFETIME, |cached| cached.lifetime)
            })
            .min(MAX_LIFETIME)
    };
    let etag = header(ETAG);
    let modified = header(LAST_MODIFIED);
    if response.status() == StatusCode::NOT_MODIFIED {
        let mut cached = old.ok_or(CatalogError::InvalidResponse)?;
        cached.checked_at = now();
        cached.lifetime = lifetime;
        cached.etag = etag.or(cached.etag);
        cached.modified = modified.or(cached.modified);
        cached.generation = generation;
        cached.retry_after = 0;
        cached.expired_notified = false;
        let result = cached.clone();
        let cache = cache.clone();
        tokio::task::spawn_blocking(move || cache.store(url.as_str(), cached, None, persist))
            .await
            .map_err(|_| CatalogError::InvalidResponse)?;
        return Ok(result);
    }
    if !response.status().is_success() {
        return Err(http_status_error(
            response.status(),
            response.headers().get(RETRY_AFTER),
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(CatalogError::transport)? {
        if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(CatalogError::ResponseTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    let cache = cache.clone();
    tokio::task::spawn_blocking(move || {
        let pixels = Arc::new(decode_cover(bytes.clone())?);
        let changed = revalidate && old.as_ref().is_none_or(|old| old.pixels != pixels);
        let cached = Cached {
            pixels,
            etag,
            modified,
            checked_at: now(),
            lifetime,
            generation,
            retry_after: 0,
            expired_notified: false,
        };
        cache.store(url.as_str(), cached.clone(), Some(&bytes), persist);
        if changed {
            cache.revision.fetch_add(1, Ordering::Relaxed);
        }
        Ok(cached)
    })
    .await
    .map_err(|_| CatalogError::InvalidResponse)?
}

#[cfg(test)]
mod tests;
