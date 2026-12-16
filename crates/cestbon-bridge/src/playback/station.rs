use super::{NativeRuntime, catalog::Catalog};
use cestbon_application::{Station, StationPage, StationSeed};
use cestbon_domain::{Track, TrackId};
use serde_json::Value;
use std::time::Duration;

fn station_id(id: &str) -> Result<&str, String> {
    if id.starts_with("ra.")
        && id.len() > 3
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        Ok(id)
    } else {
        Err("电台标识无效".into())
    }
}

fn station_tracks(body: &Value) -> Result<Vec<Track>, String> {
    let items = body["data"].as_array().ok_or("电台曲目格式无效")?;
    let rows = items
        .iter()
        .filter_map(|item| {
            let a = &item["attributes"];
            let id = item["id"].as_str()?.parse::<u64>().ok()?;
            if item["type"] != "songs" || id == 0 {
                return None;
            }
            Some(
                Track::new(
                    TrackId::new(format!("apple-music:song:{id}")).ok()?,
                    a["name"].as_str()?,
                )
                .ok()?
                .with_metadata(
                    a["artistName"].as_str().map(str::to_owned),
                    a["albumName"].as_str().map(str::to_owned),
                    a["durationInMillis"]
                        .as_u64()
                        .filter(|&ms| ms > 0)
                        .map(Duration::from_millis),
                )
                .with_artwork_url(a["artwork"]["url"].as_str()),
            )
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Err("电台暂时没有可播放的歌曲，请稍后重试。".into());
    }
    Ok(rows)
}

impl Catalog {
    pub(super) async fn station(
        &self,
        native: &NativeRuntime,
        seed: StationSeed,
    ) -> Result<StationPage, String> {
        let station = if let StationSeed::Continue(station) = seed {
            station
        } else {
            let resource = match &seed {
                StationSeed::Station(id) => format!("stations/{}", station_id(id)?),
                StationSeed::Artist(id) => format!(
                    "artists/{}/station",
                    id.parse::<u64>().map_err(|_| "艺人标识无效")?
                ),
                StationSeed::Song(id) => format!(
                    "songs/{}/station",
                    id.as_str()
                        .strip_prefix("apple-music:song:")
                        .and_then(|id| id.parse::<u64>().ok())
                        .ok_or("歌曲标识无效")?
                ),
                StationSeed::Continue(_) => unreachable!(),
            };
            let response = self.get(native, &resource).await?;
            let item = &response["data"][0];
            let id = station_id(item["id"].as_str().ok_or("此内容在当前地区没有关联电台")?)?;
            let a = &item["attributes"];
            if a["isLive"] == true || a["playParams"]["format"] == "stream" {
                let url = a["url"]
                    .as_str()
                    .filter(|url| url.starts_with("https://music.apple.com/"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        format!("https://music.apple.com/{}/station/{id}", self.region)
                    });
                return Ok(StationPage::Stream(url));
            }
            Station {
                id: id.into(),
                title: a["name"].as_str().unwrap_or("广播电台").into(),
            }
        };
        let response = self.next_tracks(native, station_id(&station.id)?).await?;
        Ok(StationPage::Tracks(station, station_tracks(&response)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stations_keep_server_order_and_ignore_non_audio_resources() {
        let tracks = station_tracks(&json!({"data":[
            {"type":"songs","id":"52","attributes":{"name":"春天","artistName":"青","albumName":"四季","durationInMillis":170200,"artwork":{"url":"https://is1.mzstatic.com/{w}.jpg"}}},
            {"type":"music-videos","id":"8","attributes":{"name":"MV"}},
            {"type":"songs","id":"9","attributes":{"name":"秋日"}}
        ]})).unwrap();
        assert_eq!(
            tracks.iter().map(Track::title).collect::<Vec<_>>(),
            ["春天", "秋日"]
        );
        assert_eq!(tracks[0].artist(), Some("青"));
        assert_eq!(tracks[0].id().as_str(), "apple-music:song:52");
        assert_eq!(tracks[0].duration(), Some(Duration::from_millis(170200)));
        assert!(station_tracks(&json!({"data":[]})).is_err());
        assert!(station_id("ra.u-abc_1").is_ok());
        assert!(station_id("ra.q/next?x").is_err());
    }
}
