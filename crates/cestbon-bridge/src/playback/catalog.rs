//! 在线播放附属数据；与资料库复用同一份短期会话授权，不记录响应和凭据。
use crate::native::NativeRuntime;
use cestbon_domain::{Track, TrackId};
use cestbon_lyrics::Lyrics;
use reqwest::{Client, header::HeaderValue};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

pub(super) struct Catalog {
    http: Client,
    pub(super) region: String,
}

impl Catalog {
    pub fn new(region: &str) -> Result<Self, reqwest::Error> {
        let region = if region.len() == 2 && region.bytes().all(|b| b.is_ascii_alphabetic()) {
            region.to_ascii_lowercase()
        } else {
            "cn".to_owned()
        };
        Ok(Self {
            http: Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(6))
                .build()?,
            region,
        })
    }

    pub(super) async fn get(
        &self,
        native: &NativeRuntime,
        resource: &str,
    ) -> Result<Value, String> {
        self.request(
            native,
            self.http.get(format!(
                "https://amp-api.music.apple.com/v1/catalog/{}/{resource}",
                self.region
            )),
        )
        .await
    }

    pub(super) async fn next_tracks(
        &self,
        native: &NativeRuntime,
        station: &str,
    ) -> Result<Value, String> {
        self.request(
            native,
            self.http
                .post(format!(
                    "https://amp-api.music.apple.com/v1/me/stations/next-tracks/{station}"
                ))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body("{}"),
        )
        .await
    }

    async fn request(
        &self,
        native: &NativeRuntime,
        request: reqwest::RequestBuilder,
    ) -> Result<Value, String> {
        let access = native.library_access().await.map_err(|e| e.to_string())?;
        let mut user =
            HeaderValue::from_str(&access.music_user_token).map_err(|_| "用户授权无效")?;
        user.set_sensitive(true);
        let mut response = request
            .bearer_auth(&access.application_token)
            .header("Music-User-Token", user)
            .send()
            .await
            .map_err(|_| "Apple Music 请求失败")?;
        if !response.status().is_success() {
            if matches!(response.status().as_u16(), 401 | 403) {
                native.invalidate_library_access(&access);
            }
            return Err(format!(
                "Apple Music 返回 HTTP {}",
                response.status().as_u16()
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Apple Music 响应读取失败")?
        {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err("Apple Music 响应过大".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "Apple Music 数据格式无效".into())
    }

    pub async fn lyrics(&self, native: &NativeRuntime, song: u64) -> Option<Lyrics> {
        let resource =
            format!("songs/{song}/syllable-lyrics?extend=ttmlLocalizations&l=zh-Hans-CN");
        let body = self.get(native, &resource).await.ok()?;
        syllables(&body, song)
    }

    pub async fn related(&self, native: &NativeRuntime, song: u64) -> Result<Vec<Track>, String> {
        let body = self
            .get(native, &format!("songs/{song}?include=genres,artists"))
            .await?;
        let seed = &body["data"][0];
        let relation = |name: &str| {
            seed["relationships"][name]["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["id"].as_str()?.parse::<u64>().ok())
                .find(|&id| id != 34)
        };
        let artist = relation("artists");
        let genre = relation("genres");
        let (artist_tracks, chart) = tokio::join!(
            async {
                self.get(
                    native,
                    &format!("artists/{}/view/top-songs?limit=20", artist?),
                )
                .await
                .ok()
            },
            async {
                self.get(
                    native,
                    &format!("charts?types=songs&genre={}&limit=50", genre?),
                )
                .await
                .ok()
            }
        );
        let songs = artist_tracks.as_ref().and_then(|v| v["data"].as_array());
        let charts = chart
            .as_ref()
            .and_then(|v| v["results"]["songs"][0]["data"].as_array());
        let candidates = rank_related(
            seed,
            songs.map_or(&[], Vec::as_slice),
            charts.map_or(&[], Vec::as_slice),
        );
        if candidates.is_empty() {
            return Err("没有找到风格相近的可播放歌曲".into());
        }
        Ok(candidates)
    }
}

fn syllables(body: &Value, song: u64) -> Option<Lyrics> {
    let item = &body["data"][0];
    if item["id"].as_str()?.parse::<u64>().ok()? != song {
        return None;
    }
    ["ttmlLocalizations", "ttml"].into_iter().find_map(|field| {
        let text = item["attributes"][field].as_str()?;
        let doc = cestbon_lyrics::parse_ttml(text).ok()?;
        doc.as_timed()?
            .lines()
            .iter()
            .any(|l| !l.words().is_empty())
            .then_some(doc)
    })
}

// 优先同一细分曲风，再考虑同艺人；交错候选以免整段都是同一位歌手。
fn rank_related(seed: &Value, artist: &[Value], chart: &[Value]) -> Vec<Track> {
    let mut seen = HashSet::from([seed["id"].as_str().unwrap_or_default()]);
    let mut rows = Vec::new();
    let preferred = seed["attributes"]["genreNames"][0].as_str();
    for (list, same_artist) in [(artist, true), (chart, false)] {
        for (i, item) in list.iter().enumerate() {
            let a = &item["attributes"];
            let (Some(id), Some(title), Some(ms)) = (
                item["id"].as_str(),
                a["name"].as_str(),
                a["durationInMillis"].as_u64(),
            ) else {
                continue;
            };
            if !a["playParams"].is_object()
                || id.parse::<u64>().is_err()
                || !seen.insert(id)
                || ms == 0
            {
                continue;
            }
            let matches = preferred.is_some() && a["genreNames"][0].as_str() == preferred;
            let Ok(track) = Track::new(
                TrackId::new(format!("apple-music:song:{id}")).unwrap(),
                title,
            ) else {
                continue;
            };
            rows.push((
                !matches,
                i * if same_artist { 3 } else { 1 },
                track
                    .with_metadata(
                        a["artistName"].as_str().map(str::to_owned),
                        a["albumName"].as_str().map(str::to_owned),
                        Some(Duration::from_millis(ms)),
                    )
                    .with_artwork_url(a["artwork"]["url"].as_str()),
            ));
        }
    }
    rows.sort_by_key(|(other, rank, _)| (*other, *rank));
    rows.into_iter().map(|(_, _, track)| track).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn accepts_only_timed_spans_for_the_requested_catalog_song() {
        let mut body = json!({"data":[{"id":"18","attributes":{"ttmlLocalizations":"<tt><body><p begin='1s'><span begin='1s' end='1.2s'>风</span></p></body></tt>"}}]});
        let doc = syllables(&body, 18).unwrap();
        assert_eq!(
            doc.as_timed().unwrap().lines()[0].words()[0].end,
            Some(Duration::from_millis(1200))
        );
        assert!(syllables(&body, 19).is_none());
        body["data"][0]["attributes"]["ttmlLocalizations"] =
            json!("<tt><body><p begin='1s'>风</p></body></tt>");
        assert!(syllables(&body, 18).is_none());
    }
    #[test]
    fn related_tracks_prefer_matching_subgenre_and_skip_duplicates_and_unavailable_items() {
        let song = |id: &str, genre: &str| json!({"id":id,"attributes":{"name":id,"genreNames":[genre],"durationInMillis":123000,"playParams":{},"artwork":{"url":"https://is1.mzstatic.com/image/{w}x{h}.jpg"}}});
        let mut unavailable = song("4", "民谣");
        unavailable["attributes"]["playParams"] = Value::Null;
        let picks = rank_related(
            &song("1", "民谣"),
            &[song("2", "摇滚"), song("1", "民谣")],
            &[song("3", "民谣"), song("2", "摇滚"), unavailable],
        );
        assert_eq!(
            picks.iter().map(Track::title).collect::<Vec<_>>(),
            ["3", "2"]
        );
        assert_eq!(
            picks[0].artwork_url(),
            Some("https://is1.mzstatic.com/image/{w}x{h}.jpg")
        );
    }
}
