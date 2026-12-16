//! 当前曲目租约内的按需 HLS 读取。资源地址与内容标识仅在内存中流转。
use crate::fragment::{AudioTrack, CODEC_AAC, CODEC_ALAC, FragmentError};
use cestbon_domain::StreamingQuality;
use reqwest::{Client, StatusCode, header};
use std::{
    fmt,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::task::JoinHandle;
use url::Url;

const PLAYLIST_LIMIT: usize = 8 * 1024 * 1024;
const INIT_LIMIT: usize = 8 * 1024 * 1024;
const MEDIA_LIMIT: usize = 32 * 1024 * 1024;
// 首段的渐进交付只覆盖开头 4 MiB，超出后等待原有的完整分片。
const PREFIX_LIMIT: usize = 4 * 1024 * 1024;
static MEDIA_CLIENT: OnceLock<Client> = OnceLock::new();

fn media_client() -> Result<Client, HlsError> {
    if let Some(client) = MEDIA_CLIENT.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .https_only(true)
        .referer(false)
        .timeout(Duration::from_secs(30))
        .build()?;
    Ok(MEDIA_CLIENT.get_or_init(|| client).clone())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HlsError {
    Url,
    Transport,
    Timeout,
    Http(u16),
    Playlist,
    NoSupportedAudio,
    Protection,
    Range,
    TooLarge,
}

impl fmt::Display for HlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Url => "HLS 资源地址无效",
            Self::Transport => "HLS 网络请求失败",
            Self::Timeout => "HLS 网络请求超时",
            Self::Http(code) => return write!(f, "HLS 服务返回 HTTP {code}"),
            Self::Playlist => "HLS 点播清单无效",
            Self::NoSupportedAudio => "HLS 主清单缺少 ALAC 或 AAC-LC 音频版本",
            Self::Protection => "HLS 媒体段使用了不支持的内容保护格式",
            Self::Range => "HLS 媒体字节范围不匹配",
            Self::TooLarge => "HLS 响应超过缓冲上限",
        })
    }
}

impl std::error::Error for HlsError {}

impl From<reqwest::Error> for HlsError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ByteRange {
    start: u64,
    end: u64, // 含末字节
}

#[derive(Clone, PartialEq, Eq)]
struct Resource {
    uri: Box<str>,
    range: Option<ByteRange>,
}

#[derive(Clone)]
enum Entry {
    Init(Resource),
    Media {
        resource: Resource,
        content_id: Option<Arc<str>>,
        end_us: u64,
    },
}

pub(crate) enum HlsPart<'a> {
    Init(&'a [u8]),
    Media {
        bytes: &'a [u8],
        total: usize,
        offset: u64,
        content_id: Option<&'a str>,
    },
}

// 已校验的原始分片只在同一租约内复用。限制总字节和数量，避免长曲目累积内存。
#[derive(Default)]
struct RecentParts(std::collections::VecDeque<(Resource, Arc<Vec<u8>>)>);
impl RecentParts {
    const LIMIT: usize = 12 * 1024 * 1024;
    fn get(&mut self, resource: &Resource) -> Option<Arc<Vec<u8>>> {
        let i = self.0.iter().position(|(key, _)| key == resource)?;
        let entry = self.0.remove(i)?;
        let data = entry.1.clone();
        self.0.push_front(entry);
        Some(data)
    }
    fn insert(&mut self, resource: Resource, data: Arc<Vec<u8>>) {
        if data.capacity() > Self::LIMIT {
            return;
        }
        self.0.retain(|(key, _)| *key != resource);
        self.0.push_front((resource, data));
        while self.0.len() > 3
            || self.0.iter().map(|(_, v)| v.capacity()).sum::<usize>() > Self::LIMIT
        {
            self.0.pop_back();
        }
    }
}

// 只给首次播放/定位的目标分片开启分批交付。接收方忙时合并通知，不阻塞下载。
struct Prefix {
    rx: tokio::sync::mpsc::Receiver<(usize, Vec<u8>)>,
    bytes: Vec<u8>,
}

pub(crate) struct HlsVod {
    client: Client,
    base: Url,
    codec: u32,
    entries: Vec<Entry>,
    cursor: usize,
    first_media: bool,
    prefix: Option<Prefix>,
    buffer: Arc<Vec<u8>>,
    recent: Arc<Mutex<RecentParts>>,
    pending: Option<JoinHandle<Result<Arc<Vec<u8>>, HlsError>>>,
    prepared_init: Option<(Resource, Arc<Vec<u8>>)>,
}

impl HlsVod {
    // 仅在当前租约中保留完整 VOD 索引和已验证的初始化段。
    pub(crate) async fn open(asset_url: &str, quality: StreamingQuality) -> Result<Self, HlsError> {
        let url = Url::parse(asset_url).map_err(|_| HlsError::Url)?;
        Self::open_with(media_client()?, url, quality).await
    }

    pub(crate) fn at(&self, position_us: u64) -> Self {
        let mut reader = Self {
            client: self.client.clone(),
            base: self.base.clone(),
            codec: self.codec,
            entries: self.entries.clone(),
            cursor: 0,
            first_media: true,
            prefix: None,
            buffer: Arc::default(),
            recent: self.recent.clone(),
            pending: None,
            prepared_init: self.prepared_init.clone(),
        };
        reader.seek(position_us);
        reader
    }

    async fn open_with(
        client: Client,
        url: Url,
        quality: StreamingQuality,
    ) -> Result<Self, HlsError> {
        let mut playlist = Vec::new();
        let master = fetch(&client, url, None, &mut playlist, PLAYLIST_LIMIT).await?;
        let variants = audio_variants(text(&playlist)?)?;
        let mut best = None;
        if quality != StreamingQuality::HighQuality {
            let limit = if quality == StreamingQuality::Lossless {
                48_000
            } else {
                192_000
            };
            // 主清单码率不等于 PCM 精度。逐个读取初始化段，只保留当前最佳版本。
            for variant in variants
                .iter()
                .filter(|variant| variant.codec == CODEC_ALAC)
            {
                let mut candidate = Self::from_variant(client.clone(), &master, variant).await?;
                let Some((bits, rate)) = candidate.inspect_alac().await? else {
                    continue;
                };
                if rate > limit {
                    continue;
                }
                let rank = (bits, rate);
                if best.as_ref().is_none_or(|(old_rank, old_uri, _)| {
                    rank > *old_rank || (rank == *old_rank && variant.uri.as_ref() < *old_uri)
                }) {
                    best = Some((rank, variant.uri.as_ref(), candidate));
                }
            }
        }
        if let Some((_, _, selected)) = best {
            return Ok(selected);
        }
        let aac = variants
            .iter()
            .filter(|variant| variant.codec == CODEC_AAC)
            .max_by(|a, b| {
                a.bandwidth
                    .cmp(&b.bandwidth)
                    .then_with(|| b.uri.cmp(&a.uri))
            })
            .ok_or(HlsError::NoSupportedAudio)?;
        Self::from_variant(client, &master, aac).await
    }

    async fn from_variant(
        client: Client,
        master: &Url,
        variant: &AudioVariant,
    ) -> Result<Self, HlsError> {
        let media = master.join(&variant.uri).map_err(|_| HlsError::Url)?;
        let mut playlist = Vec::new();
        let base = fetch(&client, media, None, &mut playlist, PLAYLIST_LIMIT).await?;
        let entries = parse_vod(text(&playlist)?)?;
        Ok(Self {
            client,
            base,
            codec: variant.codec,
            entries,
            cursor: 0,
            first_media: false,
            prefix: None,
            buffer: Arc::default(),
            recent: Arc::default(),
            pending: None,
            prepared_init: None,
        })
    }

    async fn inspect_alac(&mut self) -> Result<Option<(u32, u32)>, HlsError> {
        let Some(Entry::Init(resource)) = self.entries.first() else {
            return Err(HlsError::Playlist);
        };
        let resource = resource.clone();
        let url = self.base.join(&resource.uri).map_err(|_| HlsError::Url)?;
        let mut initialization = Vec::new();
        fetch(
            &self.client,
            url,
            resource.range,
            &mut initialization,
            INIT_LIMIT,
        )
        .await?;
        let track = match AudioTrack::parse(&initialization) {
            Ok(track) => track,
            Err(FragmentError::UnsupportedFormat(_)) => return Ok(None),
            Err(_) => return Err(HlsError::Playlist),
        };
        let mut descriptions = track.descriptions();
        let description = descriptions.next().ok_or(HlsError::Playlist)?;
        if descriptions.any(|other| {
            other.codec != description.codec
                || other.bits_per_sample != description.bits_per_sample
                || other.sample_rate != description.sample_rate
                || other.channels != description.channels
        }) {
            return Err(HlsError::Playlist);
        }
        if description.codec != CODEC_ALAC {
            return Err(HlsError::Playlist);
        }
        let format = (description.bits_per_sample, description.sample_rate);
        drop(descriptions);
        self.prepared_init = Some((resource, Arc::new(initialization)));
        Ok(Some(format))
    }

    pub(crate) fn codec(&self) -> u32 {
        self.codec
    }

    // 为解码状态保留目标前的少量媒体时间；定位到分片边界时读取前一段。
    fn seek(&mut self, position_us: u64) {
        let warmup = position_us.saturating_sub(100_000);
        let Some(target) = self
            .entries
            .iter()
            .position(|entry| matches!(entry, Entry::Media { end_us, .. } if *end_us > warmup))
            .or_else(|| {
                self.entries
                    .iter()
                    .rposition(|entry| matches!(entry, Entry::Media { .. }))
            })
        else {
            return;
        };
        let initialization = self.entries[..target]
            .iter()
            .rposition(|entry| matches!(entry, Entry::Init(_)));
        self.entries = self
            .entries
            .drain(..)
            .enumerate()
            .filter_map(|(index, entry)| {
                (index >= target || Some(index) == initialization).then_some(entry)
            })
            .collect();
        if self.prepared_init.as_ref().is_some_and(|(cached, _)|
            !matches!(self.entries.first(), Some(Entry::Init(resource)) if resource == cached)) {
            self.prepared_init = None;
        }
    }

    // 当前分片由调用者消费时，后台最多读取下一段。丢弃 HlsVod 会取消网络任务。
    fn prefetch(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let Some(entry) = self.entries.get(self.cursor) else {
            return;
        };
        if matches!(entry, Entry::Init(resource) if self.prepared_init.as_ref().is_some_and(|(cached, _)| cached == resource))
        {
            return;
        }
        let (resource, limit) = match entry {
            Entry::Init(resource) => (resource.clone(), INIT_LIMIT),
            Entry::Media { resource, .. } => (resource.clone(), MEDIA_LIMIT),
        };
        let client = self.client.clone();
        let base = self.base.clone();
        let recent = self.recent.clone();
        let progress = if self.first_media && matches!(entry, Entry::Media { .. }) {
            self.first_media = false;
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            self.prefix = Some(Prefix {
                rx,
                bytes: Vec::new(),
            });
            Some(tx)
        } else {
            None
        };
        self.pending = Some(tokio::spawn(async move {
            if let Some(hit) = recent.lock().unwrap().get(&resource) {
                return Ok(hit);
            }
            let url = base.join(&resource.uri).map_err(|_| HlsError::Url)?;
            let mut buffer = Vec::new();
            fetch_progress(&client, url, resource.range, &mut buffer, limit, progress).await?;
            let buffer = Arc::new(buffer);
            recent.lock().unwrap().insert(resource, buffer.clone());
            Ok(buffer)
        }));
    }

    /// 当前初始化段之后首个媒体分片的授权内容标识。
    pub(crate) fn next_content_id(&self) -> Option<&str> {
        self.entries.get(self.cursor).and_then(|entry| match entry {
            Entry::Media { content_id, .. } => content_id.as_deref(),
            Entry::Init(_) => None,
        })
    }

    /// 借用当前缓冲直到消费完成；请求失败时下次调用仍读取同一项。
    pub(crate) async fn next(&mut self) -> Result<Option<HlsPart<'_>>, HlsError> {
        if matches!(self.entries.get(self.cursor), Some(Entry::Init(resource))
            if self.prepared_init.as_ref().is_some_and(|(cached, _)| cached == resource))
        {
            self.buffer = self.prepared_init.take().ok_or(HlsError::Playlist)?.1;
        } else {
            self.prefetch();
            let Some(pending) = self.pending.as_mut() else {
                return Ok(None);
            };
            if let Some(mut prefix) = self.prefix.take()
                && !pending.is_finished()
                && let Some((total, chunk)) = prefix.rx.recv().await
            {
                if prefix.bytes.is_empty() {
                    prefix.bytes = chunk;
                } else {
                    prefix.bytes.reserve_exact(chunk.len());
                    prefix.bytes.extend_from_slice(&chunk);
                }
                let prefix = self.prefix.insert(prefix);
                let Entry::Media {
                    resource,
                    content_id,
                    ..
                } = &self.entries[self.cursor]
                else {
                    return Err(HlsError::Playlist);
                };
                return Ok(Some(HlsPart::Media {
                    bytes: &prefix.bytes,
                    total,
                    offset: resource.range.map_or(0, |r| r.start),
                    content_id: content_id.as_deref(),
                }));
            }
            let result = pending.await;
            self.pending.take();
            self.buffer = result.map_err(|_| HlsError::Transport)??;
        }
        let current = self.cursor;
        self.cursor += 1;
        self.prefetch();
        Ok(Some(match &self.entries[current] {
            Entry::Init(_) => HlsPart::Init(&self.buffer),
            Entry::Media {
                resource,
                content_id,
                ..
            } => HlsPart::Media {
                bytes: &self.buffer,
                total: self.buffer.len(),
                offset: resource.range.map_or(0, |range| range.start),
                content_id: content_id.as_deref(),
            },
        }))
    }
}

impl Drop for HlsVod {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.abort();
        }
    }
}

async fn fetch(
    client: &Client,
    url: Url,
    range: Option<ByteRange>,
    out: &mut Vec<u8>,
    limit: usize,
) -> Result<Url, HlsError> {
    fetch_progress(client, url, range, out, limit, None).await
}
async fn fetch_progress(
    client: &Client,
    url: Url,
    range: Option<ByteRange>,
    out: &mut Vec<u8>,
    limit: usize,
    progress: Option<tokio::sync::mpsc::Sender<(usize, Vec<u8>)>>,
) -> Result<Url, HlsError> {
    let result = fetch_once(client, url.clone(), range, out, limit, progress.as_ref()).await;
    // 限同一 URL、音质和字节范围，只重试一次。若已发出部分样本，不能把新响应接在旧前缀后面。
    if matches!(
        result,
        Err(HlsError::Transport | HlsError::Timeout | HlsError::Http(500..=599))
    ) && (out.is_empty() || progress.is_none())
    {
        tokio::time::sleep(Duration::from_millis(350)).await;
        return fetch_once(client, url, range, out, limit, progress.as_ref()).await;
    }
    result
}

async fn fetch_once(
    client: &Client,
    url: Url,
    range: Option<ByteRange>,
    out: &mut Vec<u8>,
    limit: usize,
    progress: Option<&tokio::sync::mpsc::Sender<(usize, Vec<u8>)>>,
) -> Result<Url, HlsError> {
    out.clear();
    let max = if let Some(r) = range {
        let length = r
            .end
            .checked_sub(r.start)
            .and_then(|n| n.checked_add(1))
            .ok_or(HlsError::Range)?;
        if length > limit as u64 {
            return Err(HlsError::TooLarge);
        }
        length as usize
    } else {
        limit
    };
    let mut request = client.get(url).header(header::ACCEPT_ENCODING, "identity");
    if let Some(r) = range {
        request = request.header(header::RANGE, format!("bytes={}-{}", r.start, r.end));
    }
    let mut response = request.send().await?;
    if !response.status().is_success() {
        return Err(HlsError::Http(response.status().as_u16()));
    }
    if let Some(r) = range {
        let returned = response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|h| h.to_str().ok());
        if response.status() != StatusCode::PARTIAL_CONTENT
            || returned.and_then(content_range) != Some(r)
        {
            return Err(HlsError::Range);
        }
    } else if response.status() != StatusCode::OK {
        return Err(HlsError::Range);
    }
    if let Some(size) = response.content_length() {
        if size > max as u64 {
            return Err(HlsError::TooLarge);
        }
        out.reserve_exact(size as usize);
    }
    let total = range
        .map(|_| max)
        .or_else(|| response.content_length().map(|n| n as usize));
    let mut reported = 0;
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > max - out.len() {
            return Err(HlsError::TooLarge);
        }
        out.extend_from_slice(&chunk);
        if let Some(tx) = progress
            && let Some(size) = total
            && out.len() <= PREFIX_LIMIT
            && out.len() - reported >= 256 * 1024
            && out.len() + 64 * 1024 < size
            && let Ok(permit) = tx.try_reserve()
        {
            permit.send((size, out[reported..].to_vec()));
            reported = out.len();
        }
    }
    if range.is_some() && out.len() != max {
        return Err(HlsError::Range);
    }
    Ok(response.url().clone())
}

fn content_range(value: &str) -> Option<ByteRange> {
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    let range = ByteRange {
        start: first.parse().ok()?,
        end: last.parse().ok()?,
    };
    if total != "*" && range.end >= total.parse::<u64>().ok()? {
        return None;
    }
    Some(range)
}

fn text(bytes: &[u8]) -> Result<&str, HlsError> {
    let s = std::str::from_utf8(bytes).map_err(|_| HlsError::Playlist)?;
    if s.lines().next() != Some("#EXTM3U") {
        return Err(HlsError::Playlist);
    }
    Ok(s)
}

// HLS 属性中的逗号可出现在引号内（例如 CODECS 列表和签名 URI）。
fn attribute<'a>(mut list: &'a str, name: &str) -> Result<Option<&'a str>, HlsError> {
    while !list.is_empty() {
        let (key, rest) = list.split_once('=').ok_or(HlsError::Playlist)?;
        let (value, tail) = if let Some(quoted) = rest.strip_prefix('"') {
            let (value, tail) = quoted.split_once('"').ok_or(HlsError::Playlist)?;
            let tail = if tail.is_empty() {
                tail
            } else {
                tail.strip_prefix(',').ok_or(HlsError::Playlist)?
            };
            (value, tail)
        } else {
            rest.split_once(',').unwrap_or((rest, ""))
        };
        if key.trim() == name {
            return Ok(Some(value));
        }
        list = tail;
    }
    Ok(None)
}

#[derive(Debug, PartialEq, Eq)]
struct AudioVariant {
    uri: Box<str>,
    codec: u32,
    bandwidth: u64,
}

fn audio_variants(playlist: &str) -> Result<Vec<AudioVariant>, HlsError> {
    let mut pending = None;
    let mut variants = Vec::new();
    for line in playlist.lines() {
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let codec = match attribute(attrs, "CODECS")? {
                Some("alac") => Some(CODEC_ALAC),
                Some("mp4a.40.2") => Some(CODEC_AAC),
                _ => None,
            };
            let bandwidth = attribute(attrs, "AVERAGE-BANDWIDTH")?
                .or(attribute(attrs, "BANDWIDTH")?)
                .map(|value| value.parse().map_err(|_| HlsError::Playlist))
                .transpose()?
                .unwrap_or(0);
            pending = codec.map(|codec| (codec, bandwidth));
        } else if !line.starts_with('#')
            && !line.is_empty()
            && let Some((codec, bandwidth)) = pending.take()
        {
            if variants.len() >= 32 {
                return Err(HlsError::TooLarge);
            }
            variants.push(AudioVariant {
                uri: line.into(),
                codec,
                bandwidth,
            });
        }
    }
    if variants.is_empty() {
        Err(HlsError::NoSupportedAudio)
    } else {
        Ok(variants)
    }
}

fn resource(
    uri: &str,
    spec: Option<&str>,
    previous: Option<(&str, ByteRange)>,
) -> Result<Resource, HlsError> {
    if uri.is_empty() {
        return Err(HlsError::Url);
    }
    let range = if let Some(spec) = spec {
        let (length, offset) = spec
            .split_once('@')
            .map_or((spec, None), |(n, at)| (n, Some(at)));
        let length = length.parse::<u64>().map_err(|_| HlsError::Range)?;
        if length == 0 {
            return Err(HlsError::Range);
        }
        let start = match offset {
            Some(at) => at.parse::<u64>().map_err(|_| HlsError::Range)?,
            None => previous
                .filter(|(prev_uri, _)| *prev_uri == uri)
                .and_then(|(_, prev)| prev.end.checked_add(1))
                .ok_or(HlsError::Range)?,
        };
        let end = start.checked_add(length - 1).ok_or(HlsError::Range)?;
        Some(ByteRange { start, end })
    } else {
        None
    };
    Ok(Resource {
        uri: uri.into(),
        range,
    })
}

fn parse_vod(playlist: &str) -> Result<Vec<Entry>, HlsError> {
    let mut entries = Vec::new();
    let mut previous = None;
    let mut last_map = None;
    let mut extent = None;
    let mut next_duration = None;
    let mut end_us = 0_u64;
    let mut has_media = false;
    let mut ended = false;
    let mut protected = false;
    let mut content_id: Option<Arc<str>> = None;
    for line in playlist.lines() {
        if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let uri = attribute(attrs, "URI")?.ok_or(HlsError::Playlist)?;
            let map = resource(uri, attribute(attrs, "BYTERANGE")?, previous)?;
            if !matches!(last_map.and_then(|i: usize| entries.get(i)), Some(Entry::Init(r)) if *r == map)
            {
                last_map = Some(entries.len());
                entries.push(Entry::Init(map));
            }
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let method = attribute(attrs, "METHOD")?.ok_or(HlsError::Playlist)?;
            protected = method != "NONE";
            if !protected {
                content_id = None;
            } else if attribute(attrs, "KEYFORMAT")? == Some("com.apple.streamingkeydelivery") {
                content_id = Some(
                    attribute(attrs, "URI")?
                        .filter(|uri| method == "SAMPLE-AES" && uri.starts_with("skd://"))
                        .ok_or(HlsError::Protection)?
                        .into(),
                );
            }
        } else if let Some(spec) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            extent = Some(spec);
        } else if let Some(info) = line.strip_prefix("#EXTINF:") {
            let seconds = info
                .split_once(',')
                .ok_or(HlsError::Playlist)?
                .0
                .parse::<f64>()
                .map_err(|_| HlsError::Playlist)?;
            if !seconds.is_finite() || seconds <= 0.0 {
                return Err(HlsError::Playlist);
            }
            next_duration = Some((seconds * 1_000_000.0).round() as u64);
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if !line.is_empty() && !line.starts_with('#') {
            let duration = next_duration.take().ok_or(HlsError::Playlist)?;
            end_us = end_us.checked_add(duration).ok_or(HlsError::Playlist)?;
            if protected && content_id.is_none() {
                return Err(HlsError::Protection);
            }
            let media = resource(line, extent.take(), previous)?;
            previous = media.range.map(|range| (line, range));
            entries.push(Entry::Media {
                resource: media,
                content_id: content_id.clone(),
                end_us,
            });
            has_media = true;
        }
    }
    if !ended || !has_media || next_duration.is_some() || extent.is_some() {
        return Err(HlsError::Playlist);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
