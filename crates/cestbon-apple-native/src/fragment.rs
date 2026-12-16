//! HLS 分段 MP4 的 AAC / ALAC 音轨。配置借用初始化段，样本借用原始媒体区间。
use std::{fmt, ops::Range};

#[derive(Debug, PartialEq, Eq)]
pub enum FragmentError {
    Missing([u8; 4]),
    SampleProtection([u8; 4]),
    Invalid(&'static str),
    UnsupportedFormat(&'static str),
}
impl fmt::Display for FragmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(kind) => write!(f, "音频分片缺少 {} 盒", String::from_utf8_lossy(kind)),
            Self::SampleProtection(kind) => write!(
                f,
                "音频分片使用尚未接入的 {} 样本保护信息",
                String::from_utf8_lossy(kind)
            ),
            Self::Invalid(reason) | Self::UnsupportedFormat(reason) => f.write_str(reason),
        }
    }
}
impl std::error::Error for FragmentError {}
type Result<T> = std::result::Result<T, FragmentError>;
use FragmentError::Invalid;

/// Apple 原生解码器使用的音频格式 FourCC。
pub const CODEC_AAC: u32 = u32::from_be_bytes(*b"aac ");
pub const CODEC_ALAC: u32 = u32::from_be_bytes(*b"alac");

#[derive(Clone, Copy)]
pub struct AudioDescription<'a> {
    pub sample_rate: u32,
    pub channels: u16,
    pub codec: u32,
    pub bits_per_sample: u32,
    pub frames_per_packet: u32,
    /// AAC 的 AudioSpecificConfig 或 ALAC 的 24 字节 ALACSpecificConfig。
    pub codec_config: &'a [u8],
    /// 样本描述为 enca，保护参数由同一授权会话消费。
    pub protected: bool,
    pub protection: Option<AudioProtection<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioProtection<'a> {
    pub scheme: [u8; 4],
    pub default_iv: Option<&'a [u8]>,
    pub per_sample_iv_size: u8,
    pub crypt_byte_block: u8,
    pub skip_byte_block: u8,
}

#[derive(Clone, Copy)]
struct Defaults {
    description_index: u32,
    duration: u32,
    size: u32,
}

pub struct AudioTrack<'a> {
    pub timescale: u32,
    /// elst 指定的媒体起点，单位为音轨 timescale；播放时间为媒体时间减去此值。
    pub priming_media_time: u64,
    id: u32,
    descriptions: Vec<AudioDescription<'a>>,
    defaults: Defaults,
}

/// 时间戳和时长均以音轨的 timescale 计量，描述索引从 1 开始。
pub struct AudioSample<'a, D = &'a [u8]> {
    pub dts: u64,
    pub pts: i64,
    pub duration: u32,
    pub description_index: u32,
    pub data: D,
    pub protection: Option<SampleProtection<'a>>,
}

/// 当前样本的保护元数据。IV 来自 senc 或 tenc，条目原样借用 senc。
#[derive(Clone, Copy)]
pub struct SampleProtection<'a> {
    pub iv: [u8; 16],
    /// 每项按大端编码保存 2 字节明文长度和 4 字节受保护长度。
    /// 空列表表示整个样本采用音轨默认保护参数。
    pub subsamples: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subsample {
    pub clear_bytes: u16,
    pub protected_bytes: u32,
}

impl SampleProtection<'_> {
    pub fn ranges(&self) -> impl Iterator<Item = Subsample> + '_ {
        self.subsamples
            .as_chunks::<6>()
            .0
            .iter()
            .map(|item| Subsample {
                clear_bytes: u16::from_be_bytes([item[0], item[1]]),
                protected_bytes: u32::from_be_bytes([item[2], item[3], item[4], item[5]]),
            })
    }
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (value, rest) = data
        .split_at_checked(len)
        .ok_or(Invalid("音频分片字段不完整"))?;
    *data = rest;
    Ok(value)
}

fn array<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = data
        .split_first_chunk()
        .ok_or(Invalid("音频分片字段不完整"))?;
    *data = rest;
    Ok(*value)
}

fn word(data: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(array(data)?))
}

fn optional_word(data: &mut &[u8], flags: u32, flag: u32) -> Result<Option<u32>> {
    (flags & flag != 0).then(|| word(data)).transpose()
}

struct Mp4Box<'a> {
    kind: [u8; 4],
    start: usize,
    payload: &'a [u8],
    end: usize,
}

fn boxes(mut data: &[u8]) -> impl Iterator<Item = Result<Mp4Box<'_>>> {
    let mut end = 0;
    std::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        let result = (|| {
            let start = end;
            let available = data.len();
            let size = word(&mut data)?;
            let kind = array(&mut data)?;
            let size = match size {
                0 => available,
                1 => usize::try_from(u64::from_be_bytes(array(&mut data)?))
                    .map_err(|_| Invalid("音频分片盒尺寸溢出"))?,
                n => n as usize,
            };
            let len = size
                .checked_sub(available - data.len())
                .ok_or(Invalid("音频分片盒尺寸无效"))?;
            let payload = take(&mut data, len)?;
            end += size;
            Ok(Mp4Box {
                kind,
                start,
                payload,
                end,
            })
        })();
        if result.is_err() {
            data = &[];
        }
        Some(result)
    })
}

fn matching<'a>(
    data: &'a [u8],
    kind: &'static [u8; 4],
) -> impl Iterator<Item = Result<Mp4Box<'a>>> {
    boxes(data).filter(move |entry| match entry {
        Ok(item) => item.kind == *kind,
        Err(_) => true,
    })
}

fn child<'a>(data: &'a [u8], kind: &'static [u8; 4]) -> Result<&'a [u8]> {
    Ok(matching(data, kind)
        .next()
        .ok_or(FragmentError::Missing(*kind))??
        .payload)
}

fn descriptor<'a>(data: &mut &'a [u8], expected: u8) -> Result<&'a [u8]> {
    if array::<1>(data)?[0] != expected {
        return Err(Invalid("AAC 解码描述符类型无效"));
    }
    let mut len = 0;
    for _ in 0..4 {
        let byte = array::<1>(data)?[0];
        len = (len << 7) | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return take(data, len);
        }
    }
    Err(Invalid("AAC 解码描述符长度无效"))
}

fn aac_config(mut esds: &[u8]) -> Result<&[u8]> {
    take(&mut esds, 4)?;
    let mut es = descriptor(&mut esds, 3)?;
    take(&mut es, 2)?;
    let flags = array::<1>(&mut es)?[0];
    if flags & 0x80 != 0 {
        take(&mut es, 2)?;
    }
    if flags & 0x40 != 0 {
        let len = array::<1>(&mut es)?[0];
        take(&mut es, usize::from(len))?;
    }
    if flags & 0x20 != 0 {
        take(&mut es, 2)?;
    }
    let mut decoder = descriptor(&mut es, 4)?;
    if take(&mut decoder, 13)?[0] != 0x40 {
        return Err(Invalid("音轨缺少 MPEG-4 音频配置"));
    }
    descriptor(&mut decoder, 5)
}

fn protection(sinf: &[u8]) -> Result<AudioProtection<'_>> {
    let mut schm = child(sinf, b"schm")?;
    if take(&mut schm, 4)?[0] != 0 {
        return Err(Invalid("音轨保护方案版本无效"));
    }
    let scheme = array(&mut schm)?;
    if scheme != *b"cbcs" {
        return Err(Invalid("音轨保护方案不是 CBCS"));
    }
    word(&mut schm)?;
    let mut tenc = child(child(sinf, b"schi")?, b"tenc")?;
    let version = take(&mut tenc, 4)?[0];
    if version > 1 {
        return Err(Invalid("音轨保护参数版本无效"));
    }
    let header = take(&mut tenc, 4)?;
    let pattern = if version == 0 { 0 } else { header[1] };
    if header[2] != 1 {
        return Err(Invalid("音轨保护参数没有声明默认受保护样本"));
    }
    let per_sample_iv_size = header[3];
    if !matches!(per_sample_iv_size, 0 | 16) {
        return Err(Invalid("CBCS 样本 IV 长度须为 16 字节"));
    }
    take(&mut tenc, 16)?;
    let default_iv = if per_sample_iv_size == 0 {
        if array::<1>(&mut tenc)?[0] != 16 {
            return Err(Invalid("CBCS 默认 IV 长度须为 16 字节"));
        }
        Some(take(&mut tenc, 16)?)
    } else {
        None
    };
    Ok(AudioProtection {
        scheme,
        default_iv,
        per_sample_iv_size,
        crypt_byte_block: pattern >> 4,
        skip_byte_block: pattern & 15,
    })
}

fn description(entry: Mp4Box<'_>) -> Result<AudioDescription<'_>> {
    let mut data = entry.payload;
    let header = take(&mut data, 28)?;
    if header[8..10] != [0, 0] {
        return Err(Invalid("不支持此音频样本描述版本"));
    }
    let protected = entry.kind == *b"enca";
    let (kind, protection) = if protected {
        let sinf = child(data, b"sinf")?;
        let original = child(sinf, b"frma")?;
        (original, Some(protection(sinf)?))
    } else {
        (&entry.kind[..], None)
    };
    let (codec, codec_config, sample_rate, channels, bits_per_sample, frames_per_packet) =
        match kind {
            b"mp4a" => {
                let config = aac_config(child(data, b"esds")?)?;
                let setup =
                    u16::from_be_bytes(*config.first_chunk().ok_or(Invalid("AAC 配置不完整"))?);
                if setup >> 11 != 2 {
                    return Err(Invalid("音频配置不是 AAC-LC"));
                }
                let rates = [
                    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025,
                    8000, 7350,
                ];
                let rate = *rates
                    .get(usize::from((setup >> 7) & 15))
                    .ok_or(Invalid("不支持此 AAC 采样率索引"))?;
                let channels = match (setup >> 3) & 15 {
                    n @ 1..=2 => n,
                    _ => return Err(Invalid("不支持此 AAC 声道配置")),
                };
                (CODEC_AAC, config, rate, channels, 16, 1024)
            }
            b"alac" => {
                let mut config = child(data, b"alac")?;
                if word(&mut config)? != 0 || config.len() != 24 {
                    return Err(Invalid("ALAC 配置必须包含 24 字节且版本为零"));
                }
                let frames = u32::from_be_bytes([config[0], config[1], config[2], config[3]]);
                let bits = u32::from(config[5]);
                let channels = u16::from(config[9]);
                let rate = u32::from_be_bytes([config[20], config[21], config[22], config[23]]);
                if config[4] != 0
                    || !matches!(bits, 16 | 24)
                    || !(1..=2).contains(&channels)
                    || !(1..=192_000).contains(&rate)
                    || !(1..=4096).contains(&frames)
                {
                    return Err(FragmentError::UnsupportedFormat("不支持此 ALAC 解码配置"));
                }
                (CODEC_ALAC, config, rate, channels, bits, frames)
            }
            _ => return Err(Invalid("不支持此音频样本格式")),
        };
    Ok(AudioDescription {
        sample_rate,
        channels,
        codec,
        bits_per_sample,
        frames_per_packet,
        codec_config,
        protected,
        protection,
    })
}

/// tkhd 的 track_ID 和 mdhd 的 timescale 前面都是两项时间字段。
fn value_after_times(mut data: &[u8]) -> Result<u32> {
    let version = take(&mut data, 4)?[0];
    match version {
        0 => take(&mut data, 8)?,
        1 => take(&mut data, 16)?,
        _ => return Err(Invalid("音轨头版本无效")),
    };
    word(&mut data)
}

fn edit_start(trak: &[u8]) -> Result<u64> {
    let Some(edts) = matching(trak, b"edts").next().transpose()? else {
        return Ok(0);
    };
    let mut elst = child(edts.payload, b"elst")?;
    let header = word(&mut elst)?;
    if header & 0x00ff_ffff != 0 || header >> 24 > 1 {
        return Err(Invalid("音轨编辑列表版本或标志无效"));
    }
    if word(&mut elst)? != 1 {
        return Err(Invalid("当前音轨只支持单段编辑列表"));
    }
    let media_time = if header >> 24 == 0 {
        word(&mut elst)?;
        i64::from(i32::from_be_bytes(array(&mut elst)?))
    } else {
        take(&mut elst, 8)?;
        i64::from_be_bytes(array(&mut elst)?)
    };
    if word(&mut elst)? != 0x0001_0000 {
        return Err(Invalid("当前音轨只支持原速播放的编辑列表"));
    }
    if !elst.is_empty() {
        return Err(Invalid("音轨编辑列表含有多余条目"));
    }
    u64::try_from(media_time).map_err(|_| Invalid("当前音轨不支持空编辑段或负媒体起点"))
}

impl<'a> AudioTrack<'a> {
    /// 读取 EXT-X-MAP 指向的初始化段，选择第一个音轨。
    pub fn parse(init: &'a [u8]) -> Result<Self> {
        let moov = child(init, b"moov")?;
        for trak in matching(moov, b"trak") {
            let trak = trak?.payload;
            let mdia = child(trak, b"mdia")?;
            if child(mdia, b"hdlr")?.get(8..12) != Some(b"soun") {
                continue;
            }
            let id = value_after_times(child(trak, b"tkhd")?)?;
            let priming_media_time = edit_start(trak)?;
            let timescale = value_after_times(child(mdia, b"mdhd")?)?;
            if timescale == 0 {
                return Err(Invalid("音轨时间基为零"));
            }
            let stbl = child(child(mdia, b"minf")?, b"stbl")?;
            let mut stsd = child(stbl, b"stsd")?;
            take(&mut stsd, 4)?;
            let count = word(&mut stsd)?;
            let descriptions = boxes(stsd)
                .map(|entry| description(entry?))
                .collect::<Result<Vec<_>>>()?;
            if descriptions.is_empty() || descriptions.len() != count as usize {
                return Err(Invalid("音频样本描述数量无效"));
            }
            for trex in matching(child(moov, b"mvex")?, b"trex") {
                let mut data = trex?.payload;
                take(&mut data, 4)?;
                if word(&mut data)? == id {
                    let defaults = Defaults {
                        description_index: word(&mut data)?,
                        duration: word(&mut data)?,
                        size: word(&mut data)?,
                    };
                    return Ok(Self {
                        timescale,
                        priming_media_time,
                        id,
                        descriptions,
                        defaults,
                    });
                }
            }
            return Err(FragmentError::Missing(*b"trex"));
        }
        Err(Invalid("初始化段没有音轨"))
    }

    /// 初始化段的所有样本描述共用配置时，可在首分片下载期间准备原生渲染器。
    pub fn common_description(&self) -> Option<AudioDescription<'a>> {
        let first = *self.descriptions.first()?;
        self.descriptions
            .iter()
            .all(|description| {
                description.codec == first.codec
                    && description.bits_per_sample == first.bits_per_sample
                    && description.frames_per_packet == first.frames_per_packet
                    && description.sample_rate == first.sample_rate
                    && description.channels == first.channels
                    && description.codec_config == first.codec_config
            })
            .then_some(first)
    }

    /// 返回初始化段的样本描述，用于比较版本的源音频格式。
    pub fn descriptions(&self) -> impl Iterator<Item = AudioDescription<'a>> + '_ {
        self.descriptions.iter().copied()
    }

    pub fn description(&self, index: u32) -> Result<AudioDescription<'a>> {
        index
            .checked_sub(1)
            .and_then(|i| self.descriptions.get(i as usize))
            .copied()
            .ok_or(Invalid("音频样本描述索引越界"))
    }

    /// range_offset 是该 HLS 字节区间在源资源中的起点。数据保持原样，仅借用 mdat 内的样本。
    pub fn samples<'s>(
        &self,
        segment: &'s [u8],
        range_offset: u64,
    ) -> Result<Vec<AudioSample<'s>>> {
        let mdats = matching(segment, b"mdat")
            .map(|item| {
                let item = item?;
                Ok(item.end - item.payload.len()..item.end)
            })
            .collect::<Result<Vec<_>>>()?;
        self.read_samples(segment, range_offset, segment, &mdats)
    }

    /// 只在分片以单个 mdat 结尾，且其声明范围与 HTTP 长度一致时提前解码。
    /// 此时完整 moof（包括所有样本的时间、尺寸与保护信息）已经在内存中。
    pub(crate) fn leading_samples<'s>(
        &self,
        segment: &'s [u8],
        range_offset: u64,
        total: usize,
    ) -> Result<Vec<AudioSample<'s>>> {
        let mut pos = 0;
        while let Some(header) = segment.get(pos..pos + 8) {
            let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
            if size < 8 || size > total.saturating_sub(pos) {
                break;
            }
            if &header[4..] == b"mdat" {
                if pos + size != total {
                    break;
                }
                let payload = pos + 8..total;
                return self.read_samples(
                    segment,
                    range_offset,
                    &segment[..pos],
                    std::slice::from_ref(&payload),
                );
            }
            pos += size;
        }
        Ok(Vec::new())
    }

    fn read_samples<'s>(
        &self,
        segment: &'s [u8],
        range_offset: u64,
        metadata: &'s [u8],
        mdats: &[Range<usize>],
    ) -> Result<Vec<AudioSample<'s>>> {
        let mut samples = Vec::new();
        for moof in matching(metadata, b"moof") {
            let moof = moof?;
            let moof_start = range_offset
                .checked_add(moof.start as u64)
                .ok_or(Invalid("分片偏移溢出"))?;
            for (index, traf) in matching(moof.payload, b"traf").enumerate() {
                let traf = traf?.payload;
                let mut tfhd = child(traf, b"tfhd")?;
                let flags = word(&mut tfhd)?;
                if word(&mut tfhd)? != self.id {
                    continue;
                }
                let base = if flags & 1 != 0 {
                    u64::from_be_bytes(array(&mut tfhd)?)
                } else if index == 0 || flags & 0x020000 != 0 {
                    moof_start
                } else {
                    return Err(Invalid("HLS 音轨缺少独立的分片偏移"));
                };
                let defaults = Defaults {
                    description_index: optional_word(&mut tfhd, flags, 2)?
                        .unwrap_or(self.defaults.description_index),
                    duration: optional_word(&mut tfhd, flags, 8)?.unwrap_or(self.defaults.duration),
                    size: optional_word(&mut tfhd, flags, 0x10)?.unwrap_or(self.defaults.size),
                };
                let protection = self.description(defaults.description_index)?.protection;
                let first_sample = samples.len();
                let mut tfdt = child(traf, b"tfdt")?;
                let mut dts = match take(&mut tfdt, 4)?[0] {
                    0 => u64::from(word(&mut tfdt)?),
                    1 => u64::from_be_bytes(array(&mut tfdt)?),
                    _ => return Err(Invalid("分片解码时间版本无效")),
                };
                let mut position = base;
                for trun in matching(traf, b"trun") {
                    let mut run = trun?.payload;
                    let flags = word(&mut run)?;
                    let version = flags >> 24;
                    if version > 1 {
                        return Err(Invalid("分片样本表版本无效"));
                    }
                    let count = word(&mut run)?;
                    if let Some(offset) = optional_word(&mut run, flags, 1)? {
                        position = base
                            .checked_add_signed(i64::from(offset as i32))
                            .ok_or(Invalid("音频样本偏移溢出"))?;
                    }
                    optional_word(&mut run, flags, 4)?;
                    for _ in 0..count {
                        let duration =
                            optional_word(&mut run, flags, 0x100)?.unwrap_or(defaults.duration);
                        let size = optional_word(&mut run, flags, 0x200)?.unwrap_or(defaults.size);
                        optional_word(&mut run, flags, 0x400)?;
                        let offset = optional_word(&mut run, flags, 0x800)?.unwrap_or(0);
                        let offset = if version == 1 {
                            i64::from(offset as i32)
                        } else {
                            i64::from(offset)
                        };
                        if duration == 0 || size == 0 {
                            return Err(Invalid("音频样本缺少长度或时长"));
                        }
                        let pts = i64::try_from(dts)
                            .ok()
                            .and_then(|t| t.checked_add(offset))
                            .ok_or(Invalid("音频样本显示时间溢出"))?;
                        let data = sample_range(mdats, range_offset, position, size)?;
                        samples.push(AudioSample {
                            dts,
                            pts,
                            duration,
                            description_index: defaults.description_index,
                            data,
                            protection: None,
                        });
                        position = position
                            .checked_add(u64::from(size))
                            .ok_or(Invalid("音频样本偏移溢出"))?;
                        dts = dts
                            .checked_add(u64::from(duration))
                            .ok_or(Invalid("音频样本解码时间溢出"))?;
                    }
                }
                sample_protection(
                    traf,
                    protection,
                    [base, moof_start],
                    range_offset,
                    segment,
                    &mut samples[first_sample..],
                )?;
            }
        }
        if samples.is_empty() {
            return Err(Invalid("媒体分片没有所选音轨的样本"));
        }
        // 保持解码顺序。后续字节到达之前，任何未完整到达的样本都不能交给渲染器。
        Ok(samples
            .into_iter()
            .take_while(|sample| sample.data.end <= segment.len())
            .map(|sample| AudioSample {
                dts: sample.dts,
                pts: sample.pts,
                duration: sample.duration,
                description_index: sample.description_index,
                data: &segment[sample.data],
                protection: sample.protection,
            })
            .collect())
    }
}

fn auxiliary_header(data: &mut &[u8]) -> Result<u8> {
    let header = word(data)?;
    if header & 0x00ff_fffe != 0 {
        return Err(Invalid("样本辅助信息标志无效"));
    }
    if header & 1 != 0 && (array::<4>(data)? != *b"cbcs" || word(data)? != 0) {
        return Err(Invalid("样本辅助信息类型不受支持"));
    }
    Ok((header >> 24) as u8)
}

fn sample_protection<'s>(
    traf: &'s [u8],
    protection: Option<AudioProtection<'_>>,
    [base, moof_start]: [u64; 2],
    range_offset: u64,
    segment: &'s [u8],
    samples: &mut [AudioSample<'s, Range<usize>>],
) -> Result<()> {
    let mut senc = None;
    let mut saiz = None;
    let mut saio = None;
    for item in boxes(traf) {
        let item = item?;
        match &item.kind {
            b"senc" => senc = Some(item.payload),
            b"saiz" => saiz = Some(item.payload),
            b"saio" => saio = Some(item.payload),
            b"sbgp" if item.payload.get(4..8) == Some(b"seig") => {
                return Err(FragmentError::SampleProtection(*b"seig"));
            }
            _ => {}
        }
    }
    let Some(protection) = protection else {
        if senc.is_some() || saiz.is_some() || saio.is_some() {
            return Err(Invalid("未受保护的音轨包含样本保护信息"));
        }
        return Ok(());
    };
    let mut default_iv = [0; 16];
    if let Some(iv) = protection.default_iv {
        default_iv.copy_from_slice(iv);
    }
    let Some(mut data) = senc else {
        if protection.per_sample_iv_size != 0 || saiz.is_some() || saio.is_some() {
            return Err(FragmentError::Missing(*b"senc"));
        }
        for sample in samples {
            sample.protection = Some(SampleProtection {
                iv: default_iv,
                subsamples: &[],
            });
        }
        return Ok(());
    };
    let flags = word(&mut data)?;
    if flags & !2 != 0 {
        return Err(Invalid("样本保护信息版本或标志不受支持"));
    }
    if word(&mut data)? as usize != samples.len() {
        return Err(Invalid("senc 样本数量与音频样本表不一致"));
    }
    if let Some(mut offsets) = saio {
        let version = auxiliary_header(&mut offsets)?;
        if word(&mut offsets)? != 1 {
            return Err(Invalid("样本辅助信息需要一个连续区间"));
        }
        let offset = match version {
            0 => u64::from(word(&mut offsets)?),
            1 => u64::from_be_bytes(array(&mut offsets)?),
            _ => return Err(Invalid("样本辅助信息偏移版本无效")),
        };
        let relative = (data.as_ptr() as usize - segment.as_ptr() as usize) as u64;
        let actual = range_offset
            .checked_add(relative)
            .ok_or(Invalid("样本辅助信息偏移溢出"))?;
        // 独立分片和单文件 HLS 的索引基准可能不同。只接受精确指向本 traf
        // 内 senc 第一条记录的地址，不能把其他盒或相邻音轨的数据当作样本表。
        if !offsets.is_empty()
            || ![base, moof_start, range_offset, 0]
                .into_iter()
                .any(|origin| origin.checked_add(offset) == Some(actual))
        {
            return Err(Invalid("saio 偏移未指向 senc 样本辅助区间"));
        }
    }
    let mut sizes = saiz.unwrap_or_default();
    let default_size = if saiz.is_some() {
        if auxiliary_header(&mut sizes)? != 0 {
            return Err(Invalid("样本辅助信息尺寸版本无效"));
        }
        let size = array::<1>(&mut sizes)?[0];
        if word(&mut sizes)? as usize != samples.len() {
            return Err(Invalid("saiz 样本数量与音频样本表不一致"));
        }
        size
    } else {
        0
    };
    for sample in samples {
        let start = data.len();
        let iv = if protection.per_sample_iv_size == 0 {
            default_iv
        } else {
            array(&mut data)?
        };
        let subsamples = if flags & 2 != 0 {
            let count = u16::from_be_bytes(array(&mut data)?);
            take(&mut data, usize::from(count) * 6)?
        } else {
            &[]
        };
        let protection = SampleProtection { iv, subsamples };
        if !subsamples.is_empty() {
            let total: u64 = protection
                .ranges()
                .map(|range| u64::from(range.clear_bytes) + u64::from(range.protected_bytes))
                .sum();
            if total != sample.data.len() as u64 {
                return Err(Invalid("senc 子样本范围与音频样本尺寸不一致"));
            }
        }
        if saiz.is_some() {
            let size = if default_size == 0 {
                array::<1>(&mut sizes)?[0]
            } else {
                default_size
            };
            if usize::from(size) != start - data.len() {
                return Err(Invalid("saiz 尺寸与 senc 样本辅助信息不一致"));
            }
        }
        sample.protection = Some(protection);
    }
    if !data.is_empty() || !sizes.is_empty() {
        return Err(Invalid("样本辅助信息含有多余条目"));
    }
    Ok(())
}

fn sample_range(
    mdats: &[Range<usize>],
    range_offset: u64,
    position: u64,
    size: u32,
) -> Result<Range<usize>> {
    let error = || Invalid("音频样本超出 mdat 区间");
    let start = position
        .checked_sub(range_offset)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(error)?;
    let end = start.checked_add(size as usize).ok_or_else(error)?;
    if mdats
        .iter()
        .any(|range| range.contains(&start) && end <= range.end)
    {
        Ok(start..end)
    } else {
        Err(error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = ((8 + payload.len()) as u32).to_be_bytes();
        [&size[..], kind, payload].concat()
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    fn protected_description(version: u8, iv_size: u8, default_iv: &[u8]) -> Vec<u8> {
        let scheme = atom(
            b"schm",
            &[words(&[0]), b"cbcs".to_vec(), words(&[0x10000])].concat(),
        );
        let mut tenc = vec![version, 0, 0, 0, 0, 0, 1, iv_size];
        tenc.extend([0x71; 16]);
        if iv_size == 0 {
            tenc.push(default_iv.len() as u8);
            tenc.extend(default_iv);
        }
        [
            atom(b"frma", b"mp4a"),
            scheme,
            atom(b"schi", &atom(b"tenc", &tenc)),
        ]
        .concat()
    }

    fn init() -> Vec<u8> {
        init_with_edit(&[])
    }

    fn init_with_edit(edit: &[u8]) -> Vec<u8> {
        let mut decoder = vec![0; 13];
        decoder[0] = 0x40;
        decoder.extend([5, 2, 0x12, 0x10]); // AAC-LC，44.1 kHz，立体声
        let mut esds = vec![0, 0, 0, 0, 3, 22, 0, 1, 0, 4, 17];
        esds.extend(decoder);
        let esds = atom(b"esds", &esds);
        let clear = atom(b"mp4a", &[&[0; 28], &esds[..]].concat());
        let sinf = atom(b"sinf", &protected_description(1, 0, &[0x23; 16]));
        let protected = atom(b"enca", &[&[0; 28], &esds[..], &sinf[..]].concat());
        init_with_descriptions(clear, protected, 44100, 1024, edit)
    }

    fn init_with_descriptions(
        clear: Vec<u8>,
        protected: Vec<u8>,
        rate: u32,
        frames: u32,
        edit: &[u8],
    ) -> Vec<u8> {
        let stsd = atom(b"stsd", &[words(&[0, 2]), clear, protected].concat());
        let minf = atom(b"minf", &atom(b"stbl", &stsd));
        let mdhd = atom(b"mdhd", &words(&[0, 0, 0, rate]));
        let hdlr = atom(b"hdlr", &[&[0; 8][..], b"soun"].concat());
        let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
        let tkhd = atom(b"tkhd", &words(&[0, 0, 0, 7]));
        let trak = atom(b"trak", &[&tkhd[..], &mdia, edit].concat());
        let mvex = atom(b"mvex", &atom(b"trex", &words(&[0, 7, 1, frames, 0, 0])));
        atom(b"moov", &[trak, mvex].concat())
    }

    fn owned_alac_entry() -> Mp4Box<'static> {
        let fixture = include_bytes!("../../cestbon-audio/tests/fixtures/stereo-24.m4a");
        let moov = child(fixture, b"moov").unwrap();
        let trak = child(moov, b"trak").unwrap();
        let mdia = child(trak, b"mdia").unwrap();
        let minf = child(mdia, b"minf").unwrap();
        let stbl = child(minf, b"stbl").unwrap();
        let stsd = child(stbl, b"stsd").unwrap();
        boxes(&stsd[8..]).next().unwrap().unwrap()
    }

    #[test]
    fn alac_cookie_from_owned_24_bit_media_is_borrowed_without_fullbox_header() {
        let entry = owned_alac_entry();
        let config = child(&entry.payload[28..], b"alac").unwrap();
        let desc = description(entry).unwrap();
        assert_eq!(
            (desc.codec, desc.sample_rate, desc.channels),
            (CODEC_ALAC, 48000, 2)
        );
        assert_eq!((desc.bits_per_sample, desc.frames_per_packet), (24, 4096));
        assert_eq!(desc.codec_config.len(), 24);
        assert_eq!(desc.codec_config.as_ptr(), config[4..].as_ptr());
        assert!(!desc.protected);
    }

    #[test]
    fn protected_alac_retains_cookie_and_original_fragment_samples() {
        let entry = owned_alac_entry();
        let clear = atom(&entry.kind, entry.payload);
        let mut sinf = protected_description(1, 0, &[0x23; 16]);
        sinf[8..12].copy_from_slice(b"alac");
        let protected = atom(b"enca", &[entry.payload, &atom(b"sinf", &sinf)].concat());
        let map = init_with_descriptions(clear, protected, 48000, 4096, &[]);
        let track = AudioTrack::parse(&map).unwrap();
        let common = track.common_description().unwrap();
        assert_eq!(
            (
                common.codec,
                common.bits_per_sample,
                common.frames_per_packet
            ),
            (CODEC_ALAC, 24, 4096)
        );
        let description = track.description(2).unwrap();
        assert!(description.protected);
        assert_eq!(description.codec_config, common.codec_config);
        let bytes = segment(segment(0).len() as u32 - 6);
        let samples = track.samples(&bytes, 0).unwrap();
        assert_eq!(samples[0].duration, 4096);
        assert_eq!(samples[1].dts, samples[0].dts + 4096);
        assert_eq!(samples[0].data, &[0xee, 7, 6, 5]);
        assert_eq!(samples[0].protection.unwrap().iv, [0x23; 16]);
    }

    #[test]
    fn invalid_alac_configuration_stops_before_native_decoder() {
        let entry = owned_alac_entry();
        let mut payload = entry.payload.to_vec();
        // SampleEntry 28 字节、alac 盒头 8 字节、FullBox 4 字节。
        let cookie = 40;
        payload[cookie + 5] = 32;
        let unsupported = atom(b"alac", &payload);
        assert!(matches!(
            description(boxes(&unsupported).next().unwrap().unwrap()),
            Err(FragmentError::UnsupportedFormat("不支持此 ALAC 解码配置"))
        ));
        let mut payload = entry.payload.to_vec();
        payload[cookie..cookie + 4].copy_from_slice(&8192u32.to_be_bytes());
        let unsupported = atom(b"alac", &payload);
        assert!(matches!(
            description(boxes(&unsupported).next().unwrap().unwrap()),
            Err(FragmentError::UnsupportedFormat("不支持此 ALAC 解码配置"))
        ));
        let malformed = atom(b"alac", &entry.payload[..entry.payload.len() - 1]);
        assert!(description(boxes(&malformed).next().unwrap().unwrap()).is_err());
    }

    fn segment(offset: u32) -> Vec<u8> {
        let tfhd = atom(b"tfhd", &words(&[0x020002, 7, 2]));
        let tfdt = atom(b"tfdt", &words(&[0x01000000, 1, 3]));
        let first = atom(b"trun", &words(&[0x201, 1, offset, 4]));
        let next = atom(b"trun", &words(&[0x01000b00, 1, 512, 2, (-12i32) as u32]));
        let traf = atom(b"traf", &[tfhd, tfdt, first, next].concat());
        let moof = atom(b"moof", &traf);
        [moof, atom(b"mdat", &[0xee, 7, 6, 5, 1, 2])].concat()
    }

    #[test]
    fn borrowed_samples_follow_track_defaults_and_fragment_description() {
        let map = init();
        let track = AudioTrack::parse(&map).unwrap();
        assert_eq!(track.timescale, 44100);
        assert_eq!(track.priming_media_time, 0);
        assert_eq!(
            track.common_description().unwrap().codec_config,
            &[0x12, 0x10]
        );
        assert!(!track.description(1).unwrap().protected);
        assert!(track.description(3).is_err());
        let first_offset = segment(0).len() as u32 - 6;
        let bytes = segment(first_offset);
        let samples = track.samples(&bytes, 8000).unwrap();
        assert_eq!(samples.len(), 2);
        let first = &samples[0];
        let description = track.description(first.description_index).unwrap();
        assert!(description.protected);
        assert_eq!(
            description.protection.unwrap().default_iv,
            Some(&[0x23; 16][..])
        );
        assert_eq!(description.protection.unwrap().scheme, *b"cbcs");
        assert_eq!(description.codec_config, &[0x12, 0x10]);
        assert_eq!((description.sample_rate, description.channels), (44100, 2));
        assert_eq!(
            (first.dts, first.pts, first.duration),
            (0x1_0000_0003, 0x1_0000_0003, 1024)
        );
        assert_eq!(first.data, &[0xee, 7, 6, 5]);
        assert_eq!(first.data.as_ptr(), bytes[first_offset as usize..].as_ptr());
        let next = &samples[1];
        assert_eq!(
            (next.dts, next.pts, next.duration),
            (first.dts + 1024, first.pts + 1012, 512)
        );
        assert_eq!(next.data, &[1, 2]);
    }

    fn edit(version: u8, media_time: i64, rate: u32) -> Vec<u8> {
        let mut data = words(&[u32::from(version) << 24, 1]);
        if version == 0 {
            data.extend(words(&[44100, media_time as i32 as u32]));
        } else {
            data.extend(44100u64.to_be_bytes());
            data.extend(media_time.to_be_bytes());
        }
        data.extend(rate.to_be_bytes());
        atom(b"edts", &atom(b"elst", &data))
    }

    #[test]
    fn edit_list_exposes_media_origin_in_track_timebase() {
        for (version, priming) in [(0, 2112), (1, 2112), (1, 0x1_0000_0000)] {
            let map = init_with_edit(&edit(version, priming, 0x10000));
            let track = AudioTrack::parse(&map).unwrap();
            assert_eq!(track.priming_media_time, priming as u64);
            assert_eq!(track.timescale, 44100);
        }
    }

    #[test]
    fn edit_list_rejects_empty_segments_and_non_unit_rate() {
        for version in [0, 1] {
            let map = init_with_edit(&edit(version, -1, 0x10000));
            assert!(matches!(
                AudioTrack::parse(&map),
                Err(Invalid("当前音轨不支持空编辑段或负媒体起点"))
            ));
            let map = init_with_edit(&edit(version, 2112, 0x20000));
            assert!(matches!(
                AudioTrack::parse(&map),
                Err(Invalid("当前音轨只支持原速播放的编辑列表"))
            ));
        }
        let edits = atom(b"edts", &atom(b"elst", &words(&[0, 2])));
        assert!(matches!(
            AudioTrack::parse(&init_with_edit(&edits)),
            Err(Invalid("当前音轨只支持单段编辑列表"))
        ));
    }

    #[test]
    fn cbcs_metadata_retains_iv_and_pattern_without_reading_samples() {
        for version in [0, 1] {
            let bytes = protected_description(version, 0, &[0x23; 16]);
            let info = protection(&bytes).unwrap();
            assert_eq!(info.scheme, *b"cbcs");
            assert_eq!(info.default_iv, Some(&[0x23; 16][..]));
            assert_eq!(info.per_sample_iv_size, 0);
            assert_eq!((info.crypt_byte_block, info.skip_byte_block), (0, 0));
        }
        let mut bytes = protected_description(1, 16, &[]);
        let at = bytes.windows(4).position(|b| b == b"tenc").unwrap() + 4;
        bytes[at + 5] = 0x19;
        let info = protection(&bytes).unwrap();
        assert_eq!(info.per_sample_iv_size, 16);
        assert_eq!(info.default_iv, None);
        assert_eq!((info.crypt_byte_block, info.skip_byte_block), (1, 9));
    }

    #[test]
    fn rejects_unsupported_scheme_and_incomplete_default_iv() {
        let mut bytes = protected_description(1, 0, &[0x23; 16]);
        let at = bytes.windows(4).position(|b| b == b"cbcs").unwrap();
        bytes[at..at + 4].copy_from_slice(b"cenc");
        assert_eq!(protection(&bytes), Err(Invalid("音轨保护方案不是 CBCS")));
        let bytes = protected_description(1, 0, &[0x23; 8]);
        assert_eq!(
            protection(&bytes),
            Err(Invalid("CBCS 默认 IV 长度须为 16 字节"))
        );
        let bytes = protected_description(1, 0, &[0x23; 16]);
        assert!(protection(&bytes[..bytes.len() - 1]).is_err());
    }

    fn protected_segment(auxiliary_size: u8, offset_delta: i32, first_size: u32) -> Vec<u8> {
        let tfhd = atom(b"tfhd", &words(&[0x02001a, 7, 2, 1024, 0]));
        let tfdt = atom(b"tfdt", &words(&[0x01000000, 0, 0]));
        let senc = atom(
            b"senc",
            &[
                words(&[2, 2]),
                vec![0, 1, 0, 0],
                words(&[first_size]),
                vec![0, 1, 0, 0],
                words(&[2]),
            ]
            .concat(),
        );
        let saiz = atom(
            b"saiz",
            &[words(&[0]), vec![auxiliary_size], words(&[2])].concat(),
        );
        let auxiliary_offset = 16 + tfhd.len() + tfdt.len() + 16;
        let saio = atom(
            b"saio",
            &words(&[
                0,
                1,
                (auxiliary_offset as i64 + i64::from(offset_delta)) as u32,
            ]),
        );
        let sbgp = atom(
            b"sbgp",
            &[words(&[0]), b"roll".to_vec(), words(&[1, 2, 1])].concat(),
        );
        let build = |offset| {
            let trun = atom(b"trun", &words(&[0x201, 2, offset, 4, 2]));
            atom(
                b"moof",
                &atom(
                    b"traf",
                    &[&tfhd[..], &tfdt, &senc, &saiz, &saio, &sbgp, &trun].concat(),
                ),
            )
        };
        let moof = build(build(0).len() as u32 + 8);
        [moof, atom(b"mdat", &[0xee, 7, 6, 5, 1, 2])].concat()
    }

    #[test]
    fn progressive_prefix_never_publishes_partial_or_duplicate_samples() {
        let map = init();
        let track = AudioTrack::parse(&map).unwrap();
        let data = protected_segment(8, 0, 4);
        let size = data.len();
        let mut used = 0;
        let mut decoded = Vec::new();
        for n in 0..size {
            let rows = track.leading_samples(&data[..n], 1127, size).unwrap();
            assert_eq!(rows.len(), usize::from(n >= size - 2));
            for row in &rows[used..] {
                assert!(row.protection.is_some());
                decoded.extend_from_slice(row.data);
            }
            used = rows.len();
        }
        let all = track.samples(&data, 1127).unwrap();
        for row in &all[used..] {
            decoded.extend_from_slice(row.data);
        }
        assert_eq!(decoded, &data[size - 6..]);
        assert!(
            track
                .leading_samples(&data[..size - 1], 1127, size + 1)
                .unwrap()
                .is_empty()
        );
        assert!(track.samples(&data[..size - 1], 1127).is_err());
    }
    #[test]
    fn cbcs_senc_ranges_match_saiz_saio_and_sample_bytes() {
        let map = init();
        let track = AudioTrack::parse(&map).unwrap();
        let bytes = protected_segment(8, 0, 4);
        let samples = track.samples(&bytes, 1127).unwrap();
        assert_eq!(samples.len(), 2);
        for sample in samples {
            let protection = sample.protection.unwrap();
            assert_eq!(protection.iv, [0x23; 16]);
            assert_eq!(protection.subsamples.len(), 6);
            assert_eq!(
                protection.ranges().collect::<Vec<_>>(),
                vec![Subsample {
                    clear_bytes: 0,
                    protected_bytes: sample.data.len() as u32
                }]
            );
            assert!(protection.subsamples.as_ptr() >= bytes.as_ptr());
            assert!(protection.subsamples.as_ptr() < bytes[bytes.len() - 1..].as_ptr());
        }
        assert!(track.samples(&protected_segment(7, 0, 4), 1127).is_err());
        assert!(track.samples(&protected_segment(8, 1, 4), 1127).is_err());
        assert!(track.samples(&protected_segment(8, 0, 3), 1127).is_err());
    }

    #[test]
    fn saio_must_address_the_same_first_entry_across_hls_offset_bases() {
        let init = init();
        let track = AudioTrack::parse(&init).unwrap();
        let prefix = atom(b"styp", &[0; 12]);
        for delta in [0, prefix.len() as i32, 4096 + prefix.len() as i32] {
            let bytes = [prefix.clone(), protected_segment(8, delta, 4)].concat();
            assert_eq!(track.samples(&bytes, 4096).unwrap().len(), 2);
            let partial = track
                .leading_samples(&bytes[..bytes.len() - 1], 4096, bytes.len())
                .unwrap();
            assert_eq!(partial.len(), 1);
            let bad = [prefix.clone(), protected_segment(8, delta + 1, 4)].concat();
            assert!(track.samples(&bad, 4096).is_err());
        }
    }

    #[test]
    fn per_sample_iv_is_retained_with_original_subsample_entries() {
        let first_iv = [0x15; 16];
        let second_iv = [0x27; 16];
        let mut entries = words(&[2, 2]);
        for (iv, clear, protected) in [(first_iv, 1u16, 3u32), (second_iv, 0, 2)] {
            entries.extend(iv);
            entries.extend(1u16.to_be_bytes());
            entries.extend(clear.to_be_bytes());
            entries.extend(protected.to_be_bytes());
        }
        let traf = atom(b"senc", &entries);
        let mut samples = [
            AudioSample {
                dts: 0,
                pts: 0,
                duration: 1024,
                description_index: 1,
                data: 0..4,
                protection: None,
            },
            AudioSample {
                dts: 1024,
                pts: 1024,
                duration: 1024,
                description_index: 1,
                data: 4..6,
                protection: None,
            },
        ];
        sample_protection(
            &traf,
            Some(AudioProtection {
                scheme: *b"cbcs",
                default_iv: None,
                per_sample_iv_size: 16,
                crypt_byte_block: 0,
                skip_byte_block: 0,
            }),
            [0, 0],
            0,
            &traf,
            &mut samples,
        )
        .unwrap();
        assert_eq!(samples[0].protection.unwrap().iv, first_iv);
        assert_eq!(samples[1].protection.unwrap().iv, second_iv);
        assert_eq!(
            samples[0].protection.unwrap().ranges().next().unwrap(),
            Subsample {
                clear_bytes: 1,
                protected_bytes: 3
            }
        );
    }

    #[test]
    fn rejects_sample_crossing_mdat_and_truncated_box() {
        let map = init();
        let track = AudioTrack::parse(&map).unwrap();
        let bytes = segment(segment(0).len() as u32 - 5);
        assert!(track.samples(&bytes, 8000).is_err());
        assert!(track.samples(&bytes[..bytes.len() - 1], 8000).is_err());
    }
}
