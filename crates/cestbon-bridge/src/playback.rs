//! 已登录的 Apple 原生会话通过统一播放器提供 PCM。
mod catalog;
mod station;
use crate::{
    account::{AccountService, AccountSnapshot, Phase},
    native::{NativeError, NativeRuntime, auth::AuthInteraction},
};
use cestbon_application::{LyricsSource, OpenSource, PlaybackProvider, PlaybackRequest};
use cestbon_audio::{AudioError, PreparedSource};
use std::time::Duration;
use tokio::sync::watch;

/// 账号服务持有会话，播放器持有每次播放的音频与租约。
pub struct NativePlayback {
    account: AccountService,
    catalog: catalog::Catalog,
}

impl NativePlayback {
    /// 绑定应用持有的账号服务，首次播放时才打开原生媒体会话。
    pub fn new(account: AccountService, region: &str) -> Result<Self, reqwest::Error> {
        Ok(Self {
            account,
            catalog: catalog::Catalog::new(region)?,
        })
    }
}

impl PlaybackProvider for NativePlayback {
    fn station(
        &self,
        seed: cestbon_application::StationSeed,
    ) -> cestbon_application::StationSource<'_> {
        Box::pin(async move {
            authenticated(self.account.subscribe())
                .await
                .map_err(|e| e.to_string())?;
            let native = NativeRuntime::shared().map_err(|e| e.to_string())?;
            let seed = if let cestbon_application::StationSeed::Song(id) = seed {
                let song = authorized_song(self.account.subscribe(), &id)
                    .await
                    .map_err(|e| e.to_string())?;
                cestbon_application::StationSeed::Song(
                    cestbon_domain::TrackId::new(format!("apple-music:song:{song}")).unwrap(),
                )
            } else {
                seed
            };
            self.catalog.station(&native, seed).await
        })
    }
    fn lyrics(&self, track: cestbon_domain::TrackId) -> LyricsSource<'_> {
        Box::pin(async move {
            let song = authorized_song(self.account.subscribe(), &track)
                .await
                .map_err(|error| error.to_string())?;
            let native = NativeRuntime::shared().map_err(|error| error.to_string())?;
            if let Ok(Some(doc)) =
                tokio::time::timeout(Duration::from_secs(5), self.catalog.lyrics(&native, song))
                    .await
            {
                return Ok(Some(doc));
            }
            native
                .lyrics(song)
                .await
                .map_err(|error| error.to_string())?
                .map(|text| cestbon_lyrics::parse_ttml(&text).map_err(|error| error.to_string()))
                .transpose()
        })
    }
    fn related(&self, track: cestbon_domain::TrackId) -> cestbon_application::RelatedSource<'_> {
        Box::pin(async move {
            let song = authorized_song(self.account.subscribe(), &track)
                .await
                .map_err(|e| e.to_string())?;
            let native = NativeRuntime::shared().map_err(|e| e.to_string())?;
            let mut rows = self.catalog.related(&native, song).await?;
            let state = self.account.subscribe();
            let account = state.borrow();
            // 已入库歌曲与目录歌曲共用目录身份，避免自动连播重复点播过的录音。
            if track.as_str().starts_with("apple-music:library-song:") {
                let mapped: std::collections::HashMap<_, _> = account
                    .library_songs
                    .iter()
                    .filter_map(|s| Some((s.catalog_song.as_deref()?, &s.track)))
                    .collect();
                for row in &mut rows {
                    if let Some(t) = row
                        .id()
                        .as_str()
                        .strip_prefix("apple-music:song:")
                        .and_then(|id| mapped.get(id))
                    {
                        *row = (*t).clone().with_artwork_url(row.artwork_url());
                    }
                }
            }
            Ok(rows)
        })
    }
    fn unavailable_tracks(&self) -> std::collections::HashSet<cestbon_domain::TrackId> {
        self.account
            .subscribe()
            .borrow()
            .library_songs
            .iter()
            .filter(|s| s.catalog_song.is_none())
            .map(|s| s.track.id().clone())
            .collect()
    }
    fn preparation_timeout(&self) -> Duration {
        Duration::from_secs(605)
    }
    fn open(&self, request: PlaybackRequest) -> OpenSource<'_> {
        Box::pin(async move {
            let song = authorized_song(self.account.subscribe(), request.track.id()).await?;
            let native = NativeRuntime::shared().map_err(|error| {
                AudioError::Source(format!("Apple Music 运行时不可用（{error}）"))
            })?;
            let duration_us = request
                .track
                .duration()
                .and_then(|duration| u64::try_from(duration.as_micros()).ok());
            let mut interaction = if request.preload {
                AuthInteraction::for_preload()
            } else {
                AuthInteraction::for_playback()
            };
            let mut retried = false;
            let stream = loop {
                if !request.preload {
                    self.account
                        .observe_playback(interaction.clone())
                        .await
                        .map_err(|error| AudioError::Source(error.into()))?;
                }
                match native
                    .open_pcm_with_interaction(
                        song,
                        request.position_us,
                        duration_us,
                        request.quality,
                        interaction.clone(),
                    )
                    .await
                {
                    Ok(stream) => break stream,
                    Err(NativeError::PlaybackConflict) if !retried && !request.preload => {
                        retried = true;
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                        interaction = AuthInteraction::retry_playback();
                    }
                    Err(NativeError::TransferRequested) => {
                        interaction = interaction
                            .transfer_attempt()
                            .map_err(|e| AudioError::Source(e.to_string()))?;
                    }
                    Err(NativeError::InvalidCredentials) => {
                        return Err(AudioError::Source("Apple Music 会话需要重新登录。".into()));
                    }
                    Err(NativeError::Cancelled) => {
                        return Err(AudioError::Source("已取消 Apple Music 播放。".into()));
                    }
                    Err(other) => {
                        return Err(AudioError::Source(format!(
                            "Apple Music 播放失败（{other}）"
                        )));
                    }
                }
            };
            if !request.preload {
                self.account
                    .confirm_playback()
                    .await
                    .map_err(|error| AudioError::Source(error.into()))?;
            }
            Ok(PreparedSource::Pcm(stream))
        })
    }
}

async fn authorized_song(
    mut state: watch::Receiver<AccountSnapshot>,
    track: &cestbon_domain::TrackId,
) -> Result<u64, AudioError> {
    authenticated(state.clone()).await?;
    if track.as_str().starts_with("apple-music:library-song:") {
        state
            .wait_for(|account| {
                account.phase != Phase::SignedIn
                    || account.library != crate::account::LibraryState::Loading
                    || catalog_song(account, track).is_ok()
            })
            .await
            .map_err(|_| AudioError::Source("Apple Music 账号服务已关闭".into()))?;
    }
    catalog_song(&state.borrow(), track)
}

fn catalog_song(
    account: &AccountSnapshot,
    track: &cestbon_domain::TrackId,
) -> Result<u64, AudioError> {
    let identity = track.as_str();
    let identifier = identity.strip_prefix("apple-music:song:").or_else(|| {
        account
            .library_songs
            .iter()
            .chain(account.tracks.iter())
            .find(|item| item.track.id() == track)
            .and_then(|item| item.catalog_song.as_deref())
    });
    identifier
        .and_then(|value| value.parse().ok())
        .filter(|id| *id != 0)
        .ok_or_else(|| AudioError::Source("这首资料库歌曲没有可播放的 Apple Music 目录版本".into()))
}

async fn authenticated(mut state: watch::Receiver<AccountSnapshot>) -> Result<(), AudioError> {
    let account = state
        .wait_for(|account| account.phase != Phase::Restoring)
        .await
        .map_err(|_| AudioError::Source("Apple Music 账号服务已关闭。".into()))?;
    match account.phase {
        Phase::SignedIn => Ok(()),
        Phase::Authenticating | Phase::AwaitingChallenge => {
            Err(AudioError::Source("请先完成 Apple Music 登录。".into()))
        }
        _ => Err(AudioError::Source("请先登录 Apple Music。".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn library_song_uses_authorized_catalog_mapping() {
        use cestbon_domain::{Track, TrackId};
        let id = TrackId::new("apple-music:library-song:fixture").unwrap();
        let item = crate::account::CloudTrack {
            track: Track::new(id.clone(), "测试歌曲").unwrap(),
            catalog_song: Some("42".into()),
        };
        let account = AccountSnapshot {
            library_songs: vec![item].into(),
            ..Default::default()
        };
        assert_eq!(catalog_song(&account, &id).unwrap(), 42);
        assert!(catalog_song(&AccountSnapshot::default(), &id).is_err());
        assert_eq!(
            catalog_song(&account, &TrackId::new("apple-music:song:99").unwrap()).unwrap(),
            99
        );
    }

    #[tokio::test]
    async fn playback_uses_cached_and_first_page_mappings_before_sync_finishes() {
        use cestbon_domain::{Track, TrackId};
        let id = TrackId::new("apple-music:library-song:early").unwrap();
        let item = crate::account::CloudTrack {
            track: Track::new(id.clone(), "第一批歌曲").unwrap(),
            catalog_song: Some("42".into()),
        };
        let (publish, state) = watch::channel(AccountSnapshot {
            phase: Phase::SignedIn,
            library: crate::account::LibraryState::Loading,
            ..Default::default()
        });
        let mut pending = Box::pin(authorized_song(state.clone(), &id));
        assert!(
            tokio::time::timeout(Duration::from_millis(5), &mut pending)
                .await
                .is_err()
        );
        publish.send_modify(|s| s.library_songs = vec![item].into());
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .unwrap(),
            42
        );
        publish.send_modify(|s| s.library_cached = true);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), authorized_song(state, &id))
                .await
                .unwrap()
                .unwrap(),
            42
        );
        assert!(publish.borrow().library == crate::account::LibraryState::Loading);
    }

    #[tokio::test]
    async fn restored_account_opens_only_after_restoration_completes() {
        let (publish, state) = watch::channel(AccountSnapshot {
            phase: Phase::Restoring,
            ..Default::default()
        });
        let mut waiting = Box::pin(authenticated(state));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut waiting)
                .await
                .is_err()
        );
        publish.send_modify(|state| state.phase = Phase::SignedIn);
        waiting.await.unwrap();
    }

    #[tokio::test]
    async fn failed_restoration_reports_login_requirement() {
        let (publish, state) = watch::channel(AccountSnapshot {
            phase: Phase::Restoring,
            ..Default::default()
        });
        publish.send_modify(|state| state.phase = Phase::Expired);
        let error = authenticated(state).await.unwrap_err();
        assert!(error.to_string().contains("请先登录 Apple Music"));
    }

    #[tokio::test]
    async fn signed_out_account_and_closed_service_report_errors() {
        let (_publish, state) = watch::channel(AccountSnapshot::default());
        assert!(authenticated(state).await.is_err());
        let (publish, state) = watch::channel(AccountSnapshot {
            phase: Phase::Restoring,
            ..Default::default()
        });
        drop(publish);
        let error = authenticated(state).await.unwrap_err();
        assert!(error.to_string().contains("账号服务已关闭"));
    }
}
