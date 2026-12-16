use cestbon_domain::{FeedPage, FeedTarget};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Default)]
pub(super) struct FeedCache {
    public: Option<PathBuf>,
    personal: Option<PathBuf>,
    gate: Arc<tokio::sync::Mutex<()>>,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    storefront: String,
    target: FeedTarget,
    page: FeedPage,
}
impl FeedCache {
    pub(super) fn new(public: Option<PathBuf>, personal: Option<PathBuf>) -> Self {
        Self {
            public,
            personal,
            gate: Default::default(),
        }
    }
    fn path(&self, target: &FeedTarget) -> Option<&PathBuf> {
        if matches!(target, FeedTarget::Home { personalized: true }) {
            self.personal.as_ref()
        } else {
            self.public.as_ref()
        }
    }
    pub(super) async fn load(&self, storefront: &str, target: &FeedTarget) -> Option<FeedPage> {
        let path = self.path(target)?.clone();
        let guard = self.gate.clone().lock_owned().await;
        let storefront = storefront.to_owned();
        let target = target.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let entries: Vec<Entry> = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            let mut page = entries
                .into_iter()
                .find(|entry| entry.storefront == storefront && entry.target == target)?
                .page;
            if matches!(target, FeedTarget::Home { personalized: true }) {
                super::feed::normalize_recent(&mut page);
            }
            Some(page)
        })
        .await
        .ok()
        .flatten()
    }
    pub(super) async fn clear_personal(&self) {
        let Some(path) = self.personal.clone() else {
            return;
        };
        let guard = self.gate.clone().lock_owned().await;
        let _ = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            std::fs::remove_file(path)
        })
        .await;
    }
    pub(super) async fn save(&self, storefront: &str, target: &FeedTarget, page: &FeedPage) {
        if page.personalization_error == Some(cestbon_domain::CatalogFailure::Unauthorized)
            || page.sections.is_empty()
        {
            return;
        }
        let Some(path) = self.path(target).cloned() else {
            return;
        };
        let guard = self.gate.clone().lock_owned().await;
        let entry = Entry {
            storefront: storefront.into(),
            target: target.clone(),
            page: FeedPage {
                personalization_error: None,
                ..page.clone()
            },
        };
        let _ = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let _guard = guard;
            let mut entries: Vec<Entry> = std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            if entries.iter().any(|old| {
                old.storefront == entry.storefront
                    && old.target == entry.target
                    && old.page == entry.page
            }) {
                return Ok(());
            }
            entries.retain(|old| old.storefront != entry.storefront || old.target != entry.target);
            entries.push(entry);
            if entries.len() > 8 {
                entries.drain(..entries.len() - 8);
            }
            let bytes = serde_json::to_vec(&entries)?;
            let Some(parent) = path.parent() else {
                return Ok(());
            };
            std::fs::create_dir_all(parent)?;
            let temporary = path.with_extension("tmp");
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            use std::io::Write;
            options.open(&temporary)?.write_all(&bytes)?;
            std::fs::rename(temporary, path)
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_domain::{CatalogFailure, FeedCard, FeedSection, Thumbnail};

    #[tokio::test]
    async fn reopens_metadata_without_pixels_and_logout_removes_only_personal_home() {
        let dir = std::env::temp_dir().join(format!("cestbon-feed-cache-{}", std::process::id()));
        let personal = dir.join("account/feed-cache.json");
        let public = dir.join("public/feed-cache.json");
        let home = FeedTarget::Home { personalized: true };
        let open = || FeedCache::new(Some(public.clone()), Some(personal.clone()));
        let mut page = FeedPage {
            title: "主页".into(),
            sections: vec![FeedSection {
                items: vec![FeedCard {
                    key: "mix".into(),
                    title: "每日推荐".into(),
                    artwork_url: Some("cover".into()),
                    artwork: Some(Arc::new(Thumbnail {
                        width: 1,
                        height: 1,
                        rgba: vec![10, 20, 30, 255],
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let cache = open();
        cache.save("cn", &home, &page).await;
        cache.save("cn", &FeedTarget::Discover, &page).await;
        drop(cache);
        let cache = open();
        let from_disk = cache.load("cn", &home).await.unwrap();
        assert!(from_disk.sections[0].items[0].artwork.is_none());
        assert_eq!(
            from_disk.sections[0].items[0].artwork_url.as_deref(),
            Some("cover")
        );
        assert!(cache.load("us", &home).await.is_none());
        page.title = "已更新的推荐".into();
        page.personalization_error = Some(CatalogFailure::TimedOut);
        cache.save("cn", &home, &page).await;
        let updated = cache.load("cn", &home).await.unwrap();
        assert_eq!(updated.title, "已更新的推荐");
        assert!(updated.personalization_error.is_none());
        page.title = "授权失效".into();
        page.personalization_error = Some(CatalogFailure::Unauthorized);
        cache.save("cn", &home, &page).await;
        assert_eq!(cache.load("cn", &home).await.unwrap(), updated);
        cache.clear_personal().await;
        assert!(cache.load("cn", &home).await.is_none());
        assert_eq!(
            cache.load("cn", &FeedTarget::Discover).await.unwrap(),
            from_disk
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
