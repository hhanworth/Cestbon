//! Test-only source of owned, unencrypted AAC access units. No account or URLs.
use cestbon_application::{OpenSource, PlaybackProvider, PlaybackRequest};
use cestbon_audio::{
    AudioError, DecodedAudio, EncodedPacket, EncodedStream, PacketCodec, PcmStream, PreparedSource,
    SourceFormat, StreamFormat,
};
use std::{
    fs::File,
    num::NonZeroU32,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use symphonia::core::{
    formats::{TrackType, probe::Hint},
    io::MediaSourceStream,
};
use tokio::sync::Semaphore;
pub struct Fixture {
    format: StreamFormat,
    packets: Vec<(u64, Box<[u8]>)>,
    pub gate: Semaphore,
    pub leases: Arc<AtomicUsize>,
}
struct Lease(Arc<AtomicUsize>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl Fixture {
    pub fn new() -> Self {
        let file = File::open(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../cestbon-audio/tests/fixtures/mono-aac.m4a"),
        )
        .unwrap();
        let mut reader = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                MediaSourceStream::new(Box::new(file), Default::default()),
                Default::default(),
                Default::default(),
            )
            .unwrap();
        let t = reader.default_track(TrackType::Audio).unwrap();
        let params = t.codec_params.as_ref().unwrap().audio().unwrap();
        let format = StreamFormat {
            codec: PacketCodec::Aac,
            sample_rate: 48000,
            timescale: NonZeroU32::new(48000).unwrap(),
            extra: params.extra_data.clone().unwrap(),
        };
        let mut packets = Vec::new();
        while let Some(p) = reader.next_packet().unwrap() {
            packets.push((p.dur.get(), p.data));
        }
        Self {
            format,
            packets,
            gate: Semaphore::new(0),
            leases: Arc::default(),
        }
    }
}
impl PlaybackProvider for Fixture {
    fn open(&self, request: PlaybackRequest) -> OpenSource<'_> {
        Box::pin(async move {
            if request.track.id().as_str() == "fixture:pcm" {
                let format = SourceFormat {
                    codec: PacketCodec::Alac,
                    bits_per_sample: 24,
                    sample_rate: 96_000,
                    channels: 2,
                };
                let (mut sender, stream) = PcmStream::channel(0, Some(2_000_000));
                tokio::spawn(async move {
                    for _ in 0..4 {
                        let pcm = DecodedAudio::new(vec![0.0001; 96_000], 2, 96_000).unwrap();
                        if sender.send(pcm).await.is_err() {
                            return;
                        }
                    }
                    sender.finish();
                });
                return Ok(PreparedSource::Pcm(stream.with_source_format(format)));
            }
            if request.track.id().as_str() == "fixture:refused" {
                return Err(AudioError::Source("fixture: access denied".into()));
            }
            if request.position_us == 0 {
                self.gate.acquire().await.unwrap().forget();
            }
            let (mut tx, input) = EncodedStream::channel(self.format.clone(), Some(4_000_000))?;
            let input = if request.track.id().as_str() == "fixture:live" {
                input.with_live_timeline()
            } else {
                input
            };
            self.leases.fetch_add(1, Ordering::SeqCst);
            let data = self.packets.clone();
            tokio::spawn(async move {
                let mut pts = 0;
                for (duration, bytes) in data.iter().cycle().take(188) {
                    if tx
                        .packet(EncodedPacket {
                            pts,
                            duration: *duration,
                            trim_start_frames: 0,
                            trim_end_frames: 0,
                            data: bytes.clone(),
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                    pts += *duration as i64;
                }
                tx.finish();
            });
            Ok(PreparedSource::Stream(
                input.with_playback_guard(Lease(self.leases.clone())),
            ))
        })
    }
}
