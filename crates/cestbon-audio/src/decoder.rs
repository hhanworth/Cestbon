use super::{AudioError, DecodedAudio, PacketCodec, SourceFormat};
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use symphonia::core::{
    codecs::audio::{AudioCodecParameters, AudioDecoder},
    formats::{FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::MediaSourceStream,
    packet::Packet,
    units::{Time, TimeBase},
};

pub(super) struct FileDecoder {
    path: PathBuf,
    reader: Box<dyn FormatReader>,
    decoder: PacketDecoder,
    track: u32,
    skip_to_us: Option<u64>,
    pub duration_us: Option<u64>,
}

impl FileDecoder {
    pub fn open(path: &Path, start_us: u64) -> Result<Self, AudioError> {
        let file = File::open(path).map_err(|source| AudioError::Io {
            path: path.into(),
            source,
        })?;
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let decode_error = |message: String| AudioError::Decode {
            path: path.into(),
            message,
        };
        let mut reader = symphonia::default::get_probe()
            .probe(
                &hint,
                MediaSourceStream::new(Box::new(file), Default::default()),
                Default::default(),
                Default::default(),
            )
            .map_err(|e| decode_error(e.to_string()))?;
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or_else(|| decode_error("no audio track".into()))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| decode_error("missing audio codec parameters".into()))?;
        let decoder = PacketDecoder::new(params, track.time_base).map_err(&decode_error)?;
        let (track, time_base, duration_us) = (
            track.id,
            track.time_base,
            track
                .duration
                .and_then(|d| track.time_base?.calc_duration(d))
                .and_then(|t| t.as_micros().try_into().ok()),
        );
        if start_us > 0 {
            if time_base.is_none() {
                return Err(decode_error("track has no seek time base".into()));
            }
            // Seek inside the final packet when the user requests the exact end.
            let seek_us = duration_us.map_or(start_us, |d: u64| start_us.min(d.saturating_sub(1)));
            reader
                .seek(
                    SeekMode::Accurate,
                    SeekTo::Time {
                        time: Time::from_micros_u64(seek_us),
                        track_id: Some(track),
                    },
                )
                .map_err(|e| decode_error(e.to_string()))?;
        }
        Ok(Self {
            path: path.into(),
            reader,
            decoder,
            track,
            skip_to_us: (start_us > 0).then_some(start_us),
            duration_us,
        })
    }

    /// Use the selected track's codec, not the extension or the converted f32 samples.
    pub fn lossless_format(&self, first: &DecodedAudio) -> Option<SourceFormat> {
        use symphonia::core::codecs::audio::well_known::*;
        let params = self.decoder.decoder.codec_params();
        let (codec, bits_per_sample) = match params.codec {
            // The MP4 reader passes the validated ALACSpecificConfig to the decoder.
            // The sample entry's sample size may say 16 even for a 24-bit track.
            CODEC_ID_ALAC => (
                PacketCodec::Alac,
                u32::from(*params.extra_data.as_ref()?.get(5)?),
            ),
            CODEC_ID_FLAC => (PacketCodec::Flac, params.bits_per_sample?),
            CODEC_ID_PCM_U8 | CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S24LE | CODEC_ID_PCM_S32LE
            | CODEC_ID_PCM_F32LE | CODEC_ID_PCM_F64LE => {
                (PacketCodec::Pcm, params.bits_per_sample?)
            }
            _ => return None,
        };
        Some(SourceFormat {
            codec,
            bits_per_sample,
            sample_rate: first.sample_rate(),
            channels: first.channels(),
        })
    }

    /// Decodes at most one packet of returned PCM. After a demuxer seek, decode
    /// preroll but do not present frames preceding the requested time.
    pub fn next(&mut self) -> Result<Option<DecodedAudio>, AudioError> {
        let error = |e: symphonia::core::errors::Error| AudioError::Decode {
            path: self.path.clone(),
            message: e.to_string(),
        };
        while let Some(packet) = self.reader.next_packet().map_err(&error)? {
            if packet.track_id != self.track {
                continue;
            }
            if let Some(pcm) = self
                .decoder
                .decode(&packet, &mut self.skip_to_us, 0, 0)
                .map_err(|message| AudioError::Decode {
                    path: self.path.clone(),
                    message,
                })?
            {
                return Ok(Some(pcm));
            }
        }
        Ok(None)
    }
}

/// Common packet decode and rational PTS trim, used for both local demuxer
/// packets and packets delivered by a provider-owned stream.
pub(super) struct PacketDecoder {
    decoder: Box<dyn AudioDecoder>,
    time_base: Option<TimeBase>,
}
impl PacketDecoder {
    pub fn new(params: &AudioCodecParameters, time_base: Option<TimeBase>) -> Result<Self, String> {
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &Default::default())
            .map_err(|e| e.to_string())?;
        Ok(Self { decoder, time_base })
    }
    pub fn decode(
        &mut self,
        packet: &Packet,
        skip_to: &mut Option<u64>,
        trim_start: usize,
        trim_end: usize,
    ) -> Result<Option<DecodedAudio>, String> {
        let decoded = self.decoder.decode(packet).map_err(|e| e.to_string())?;
        let channels = decoded.spec().channels().count();
        let rate = decoded.spec().rate();
        if !(1..=2).contains(&channels) || !(1..=super::MAX_SAMPLE_RATE).contains(&rate) {
            return Err(format!("{rate} Hz, {channels} channels"));
        }
        let mut samples = Vec::<f32>::new();
        decoded.copy_to_vec_interleaved(&mut samples);
        let total = samples.len() / channels;
        if trim_start.saturating_add(trim_end) > total {
            return Err("无效的编码延迟或尾部填充".into());
        }
        let mut first = trim_start;
        if let Some(target) = *skip_to {
            let base = self
                .time_base
                .ok_or("missing packet time base after seek")?;
            let denom = base.denom.get();
            let delta = (i128::from(target) * i128::from(denom)
                - i128::from(packet.pts.get()) * i128::from(base.numer.get()) * 1_000_000)
                .max(0) as u128;
            let skip = (delta * u128::from(rate)).div_ceil(u128::from(denom) * 1_000_000);
            if skip >= (total - trim_start - trim_end) as u128 {
                return Ok(None);
            }
            first += skip as usize;
            *skip_to = None;
        }
        samples.truncate((total - trim_end) * channels);
        samples.drain(..first * channels);
        if samples.is_empty() {
            Ok(None)
        } else {
            DecodedAudio::new(samples, channels as u16, rate)
                .map(Some)
                .map_err(|e| e.to_string())
        }
    }
}
