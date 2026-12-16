//! The provider publishes already-authorized codec packets. The queue contains
//! no URLs or credentials. Dropping/cancelling a consumer wakes a blocked writer
//! and an idle reader, even if the provider hasn't produced its next packet.
use super::{
    AudioError, DecodedAudio, StreamCancel,
    decoder::PacketDecoder,
    media_queue::{self, End, Reader, Writer},
};
use std::num::NonZeroU32;
use symphonia::core::{
    codecs::audio::{
        AudioCodecParameters,
        well_known::{CODEC_ID_AAC, CODEC_ID_ALAC},
    },
    packet::Packet,
    units::{Duration as Ticks, TimeBase, Timestamp},
};

/// Maximum outstanding encoded bytes in a stream (tiny events cost at least 1 KiB).
pub const ENCODED_WINDOW: usize = 8 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketCodec {
    Aac,
    Alac,
    Flac,
    Pcm,
}
/// Codec setup for one rendition. MP4 timestamps are measured in `timescale` ticks per second.
#[derive(Clone, Debug)]
pub struct StreamFormat {
    pub codec: PacketCodec,
    pub sample_rate: u32,
    pub timescale: NonZeroU32,
    pub extra: Box<[u8]>,
}
/// PTS is the time of the first valid frame, after encoder priming.
pub struct EncodedPacket {
    pub pts: i64,
    pub duration: u64,
    pub trim_start_frames: u32,
    pub trim_end_frames: u32,
    pub data: Box<[u8]>,
}
enum Message {
    Format(StreamFormat),
    Packet(EncodedPacket),
}
pub struct PacketSender(Writer<Message>);
impl PacketSender {
    async fn send(&mut self, message: Message, bytes: usize) -> Result<(), AudioError> {
        if bytes > ENCODED_WINDOW {
            return Err(AudioError::Source("编码包超过 8 MiB".into()));
        }
        self.0.send(message, bytes.max(1024) as u32).await
    }
    pub async fn packet(&mut self, packet: EncodedPacket) -> Result<(), AudioError> {
        let n = packet.data.len();
        self.send(Message::Packet(packet), n).await
    }
    pub async fn change_format(&mut self, format: StreamFormat) -> Result<(), AudioError> {
        let n = format.extra.len();
        self.send(Message::Format(format), n).await
    }
    /// EOF is explicit: an abandoned producer is a failure, not a natural song ending.
    pub fn finish(self) {
        self.0.end(End::Eof);
    }
    pub fn fail(self, reason: String) {
        self.0.end(End::Failed(reason));
    }
}
pub struct EncodedStream {
    reader: Reader<Message>,
    format: StreamFormat,
    pub(crate) duration_us: Option<u64>,
    pub(crate) live: bool,
    pub(super) guard: Option<Box<dyn Send>>,
}
impl EncodedStream {
    pub fn channel(
        format: StreamFormat,
        duration_us: Option<u64>,
    ) -> Result<(PacketSender, Self), AudioError> {
        if format.extra.len() > ENCODED_WINDOW {
            return Err(AudioError::Source("编解码器配置过大".into()));
        }
        let (writer, reader) = media_queue::channel(ENCODED_WINDOW);
        Ok((
            PacketSender(writer),
            Self {
                reader,
                format,
                duration_us,
                live: false,
                guard: None,
            },
        ))
    }
    /// Marks a continuous stream that reconnects at the live edge.
    pub fn with_live_timeline(mut self) -> Self {
        self.duration_us = None;
        self.live = true;
        self
    }
    /// Retain the provider's session until the output owner releases it, even
    /// when the decoder reaches EOF before the last PCM frame is played.
    pub fn with_playback_guard(mut self, guard: impl Send + 'static) -> Self {
        self.guard = Some(Box::new(guard));
        self
    }
    pub fn cancellation(&self) -> StreamCancel {
        self.reader.cancellation()
    }
}
impl StreamFormat {
    fn decoder(&self) -> Result<PacketDecoder, AudioError> {
        if !(1..=super::MAX_SAMPLE_RATE).contains(&self.sample_rate) {
            return Err(AudioError::UnsupportedFormat {
                message: "媒体采样率无效".into(),
            });
        }
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(match self.codec {
                PacketCodec::Aac => CODEC_ID_AAC,
                PacketCodec::Alac => CODEC_ID_ALAC,
                PacketCodec::Flac | PacketCodec::Pcm => {
                    return Err(AudioError::UnsupportedFormat {
                        message: "编码流仅支持 AAC 和 ALAC".into(),
                    });
                }
            })
            .with_sample_rate(self.sample_rate)
            .with_extra_data(self.extra.clone());
        PacketDecoder::new(&params, Some(TimeBase::from_recip(self.timescale)))
            .map_err(AudioError::Source)
    }
}
pub(super) struct StreamDecoder {
    input: EncodedStream,
    decoder: PacketDecoder,
    skip: Option<u64>,
}
impl StreamDecoder {
    pub fn new(input: EncodedStream, start: u64) -> Result<Self, AudioError> {
        let decoder = input.format.decoder()?;
        Ok(Self {
            input,
            decoder,
            skip: Some(start),
        })
    }
    pub fn next(&mut self) -> Result<Option<DecodedAudio>, AudioError> {
        while let Some(message) = self.input.reader.next()? {
            match message {
                Message::Format(format) => {
                    self.decoder = format.decoder()?;
                }
                Message::Packet(p) => {
                    let packet =
                        Packet::new(0, Timestamp::new(p.pts), Ticks::new(p.duration), p.data);
                    if let Some(pcm) = self
                        .decoder
                        .decode(
                            &packet,
                            &mut self.skip,
                            p.trim_start_frames as usize,
                            p.trim_end_frames as usize,
                        )
                        .map_err(AudioError::Source)?
                    {
                        return Ok(Some(pcm));
                    }
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::FileDecoder;
    use std::{fs::File, path::Path};
    use symphonia::core::{
        formats::{TrackType, probe::Hint},
        io::MediaSourceStream,
    };
    fn demux(path: &Path) -> (StreamFormat, Vec<EncodedPacket>) {
        let mut reader = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                MediaSourceStream::new(Box::new(File::open(path).unwrap()), Default::default()),
                Default::default(),
                Default::default(),
            )
            .unwrap();
        let t = reader.default_track(TrackType::Audio).unwrap();
        let id = t.id;
        let params = t.codec_params.as_ref().unwrap().audio().unwrap();
        let format = StreamFormat {
            codec: if params.codec == CODEC_ID_ALAC {
                PacketCodec::Alac
            } else {
                assert_eq!(params.codec, CODEC_ID_AAC);
                PacketCodec::Aac
            },
            sample_rate: params.sample_rate.unwrap(),
            timescale: t.time_base.unwrap().denom,
            extra: params.extra_data.clone().unwrap(),
        };
        let mut packets = Vec::new();
        while let Some(p) = reader.next_packet().unwrap() {
            if p.track_id == id {
                packets.push(EncodedPacket {
                    pts: p.pts.get(),
                    duration: p.dur.get(),
                    trim_start_frames: 0,
                    trim_end_frames: 0,
                    data: p.data,
                });
            }
        }
        (format, packets)
    }
    #[tokio::test]
    async fn encoded_aac_and_alac_match_file_pcm_through_eof() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for file in ["mono-aac.m4a", "stereo-24.m4a"] {
            let path = dir.join(file);
            let (format, packets) = demux(&path);
            let (mut tx, stream) = EncodedStream::channel(format, None).unwrap();
            for packet in packets {
                tx.packet(packet).await.unwrap();
            }
            tx.finish();
            let mut decoded = StreamDecoder::new(stream, 0).unwrap();
            let mut reference = FileDecoder::open(&path, 0).unwrap();
            let mut total = 0;
            while let Some(p) = reference.next().unwrap() {
                assert_eq!(
                    reference.lossless_format(&p).is_some(),
                    file == "stereo-24.m4a"
                );
                let q = decoded.next().unwrap().unwrap();
                assert_eq!(q, p);
                total += q.frames();
            }
            assert!(total > 1024);
            assert!(decoded.next().unwrap().is_none());
        }
    }
    #[tokio::test]
    async fn packet_seek_uses_pts_and_format_switch_reopens_decoder() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let (alac, packets) = demux(&dir.join("stereo-24.m4a"));
        let (aac, next) = demux(&dir.join("mono-aac.m4a"));
        let (mut tx, stream) = EncodedStream::channel(alac, None).unwrap();
        let mut decoder = StreamDecoder::new(stream, 100_001).unwrap();
        for packet in packets {
            tx.packet(packet).await.unwrap();
        }
        tx.change_format(aac).await.unwrap();
        for packet in next {
            tx.packet(packet).await.unwrap();
        }
        tx.finish();
        let mut stereo = 0;
        let mut mono = 0;
        while let Some(p) = decoder.next().unwrap() {
            if p.channels() == 2 {
                stereo += p.frames();
            } else {
                mono += p.frames();
            }
        }
        assert_eq!(stereo, 8197 - 4801);
        assert!(mono > 1024);
    }
    #[tokio::test]
    async fn cancel_interrupts_full_writer_and_empty_reader() {
        let format = StreamFormat {
            codec: PacketCodec::Aac,
            sample_rate: 48000,
            timescale: 48000.try_into().unwrap(),
            extra: Box::default(),
        };
        let packet = |n| EncodedPacket {
            pts: 0,
            duration: 1,
            trim_start_frames: 0,
            trim_end_frames: 0,
            data: vec![0; n].into(),
        };
        let (mut tx, rx) = EncodedStream::channel(format.clone(), None).unwrap();
        let cancel = rx.cancellation();
        tx.packet(packet(ENCODED_WINDOW)).await.unwrap();
        let waiting = tokio::spawn(async move { tx.packet(packet(1)).await });
        cancel.cancel();
        assert!(waiting.await.unwrap().is_err());
        let (_tx, mut rx) = EncodedStream::channel(format.clone(), None).unwrap();
        let cancel = rx.cancellation();
        let waiting = std::thread::spawn(move || rx.reader.next().is_err());
        cancel.cancel();
        assert!(waiting.join().unwrap());
        let (tx, mut rx) = EncodedStream::channel(format, None).unwrap();
        drop(tx);
        assert!(rx.reader.next().is_err());
    }
}
