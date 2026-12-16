use super::*;
use std::fs;

/// Six seconds of position-coded PCM, spanning multiple WAV packets.
fn wav() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "cestbon-audio-{}-{}.wav",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let bytes = 96_000_u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(8_000u32.to_le_bytes());
    wav.extend(16_000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    for i in 0..48_000 {
        wav.extend((i as i16).to_le_bytes());
    }
    fs::write(&path, wav).unwrap();
    path
}
#[test]
fn streams_every_packet_and_seeks_to_a_frame_inside_the_last_second() {
    let path = wav();
    for start in [0usize, 40_013] {
        let mut decoder = FileDecoder::open(&path, start as u64 * 125).unwrap();
        assert_eq!(decoder.duration_us, Some(6_000_000));
        let mut i = start;
        while let Some(pcm) = decoder.next().unwrap() {
            assert_eq!(
                decoder.lossless_format(&pcm),
                Some(SourceFormat {
                    codec: PacketCodec::Pcm,
                    bits_per_sample: 16,
                    sample_rate: 8_000,
                    channels: 1,
                })
            );
            for &s in pcm.samples() {
                assert_eq!(s, f32::from(i as i16) / 32_768.0);
                i += 1;
            }
        }
        assert_eq!(i, 48_000);
    }
    fs::remove_file(path).unwrap();
}
#[test]
fn stereo_24_bit_alac_matches_source_samples_from_start_and_in_packet_seek() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stereo-24.m4a");
    for (start_us, mut frame) in [(0, 0_i32), (100_000, 4800), (100_001, 4801)] {
        let mut decoder = FileDecoder::open(&path, start_us).unwrap();
        while let Some(pcm) = decoder.next().unwrap() {
            assert_eq!(
                decoder.lossless_format(&pcm),
                Some(SourceFormat {
                    codec: PacketCodec::Alac,
                    bits_per_sample: 24,
                    sample_rate: 48_000,
                    channels: 2,
                })
            );
            assert_eq!((pcm.sample_rate(), pcm.channels()), (48_000, 2));
            for pair in pcm.samples().as_chunks::<2>().0 {
                for (channel, sample) in pair.iter().enumerate() {
                    let value = (frame * 1733 + channel as i32 * 4400) % (1 << 24) - (1 << 23);
                    assert_eq!(
                        *sample,
                        value as f32 / (1 << 23) as f32,
                        "frame {frame} channel {channel}"
                    );
                }
                frame += 1;
            }
        }
        assert_eq!(frame, 8197);
    }
}

#[test]
fn underrun_does_not_advance_clock_and_wrap_does_not_replay_samples() {
    let ring = PcmRing::new(4);
    assert_eq!(ring.push(&[0.1, 0.2, 0.3, 0.4, 0.5]), 4);
    let mut first = [0f32; 3];
    ring.render(&mut first, 1.);
    assert_eq!(first, [0.1, 0.2, 0.3]);
    assert_eq!(ring.push(&[0.5, 0.6]), 2);
    let mut second = [1f32; 5];
    ring.render(&mut second, 0.5);
    assert_eq!(second, [0.2, 0.25, 0.3, 0., 0.]);
    assert_eq!(ring.consumed(), 6);
    assert!(ring.drained());
}
#[test]
fn sinc_keeps_timing_across_packets_and_filters_above_nyquist() {
    fn render(hz: f32, input: u32, output: u32, count: usize, packet: usize) -> Vec<f32> {
        let mut converter = Converter::default();
        let mut samples = Vec::new();
        let mut emit = |block: &[f32]| {
            samples.extend_from_slice(block);
            true
        };
        for start in (0..count).step_by(packet) {
            let data = (start..count.min(start + packet))
                .flat_map(|i| {
                    let s = (i as f32 * std::f32::consts::TAU * hz / input as f32).sin();
                    [s, s]
                })
                .collect();
            let pcm = DecodedAudio::new(data, 2, input).unwrap();
            assert!(converter.convert(&pcm, output, 1, &mut emit).unwrap());
        }
        assert!(converter.finish(&mut emit).unwrap());
        samples
    }
    for frames in [1, 441, 512, 1043, 4410] {
        let samples = render(1000., 44100, 48000, frames, 11);
        assert_eq!(samples.len(), (frames * 48000 + 22050) / 44100);
        assert_eq!(samples, render(1000., 44100, 48000, frames, 1024));
    }
    let rms = |v: Vec<f32>| {
        let v = &v[100..v.len() - 100];
        (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt()
    };
    assert!(rms(render(1000., 96000, 48000, 9600, 319)) > 0.65);
    assert!(rms(render(36000., 96000, 48000, 9600, 319)) < 0.01);
}
#[test]
fn stereo_resampling_keeps_channels_and_partial_filter_blocks_across_packets() {
    fn render(chunk: usize) -> Vec<f32> {
        let mut converter = Converter::default();
        let mut output = Vec::new();
        let mut emit = |s: &[f32]| {
            output.extend_from_slice(s);
            true
        };
        let samples: Vec<_> = (0..4410).flat_map(|i| [i as f32 / 4410., 0.]).collect();
        for s in samples.chunks(chunk * 2) {
            let pcm = DecodedAudio::new(s.to_vec(), 2, 44_100).unwrap();
            assert!(converter.convert(&pcm, 48_000, 2, &mut emit).unwrap());
        }
        assert!(converter.finish(&mut emit).unwrap());
        output
    }
    let samples = render(313);
    assert_eq!(samples.len(), 4800 * 2);
    assert_eq!(samples, render(4410));
    assert!(samples[4800] > 0.45);
    assert!(
        samples
            .as_chunks::<2>()
            .0
            .iter()
            .all(|frame| frame[1] == 0.)
    );
}

#[test]
fn missing_and_invalid_files_return_typed_errors_before_device_setup() {
    let path = wav();
    fs::write(&path, b"not audio").unwrap();
    assert!(matches!(
        AudioPlayer::open_file(&path, 0),
        Err(AudioError::Decode { .. })
    ));
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        AudioPlayer::open_file(&path, 0),
        Err(AudioError::Io { .. })
    ));
}

#[test]
#[ignore = "requires ffmpeg to create synthetic encoded fixtures"]
fn streams_and_seeks_wav_flac_mp3_and_aac_to_eof() {
    let tmp = std::env::temp_dir().join(format!("cestbon-codecs-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    for ext in ["wav", "flac", "mp3", "m4a"] {
        let path = tmp.join(format!("silence.{ext}"));
        assert!(
            std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=44100:cl=stereo:d=6"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        for start in [0, 5_000_000] {
            let mut r = FileDecoder::open(&path, start).unwrap();
            let mut frames = 0;
            while let Some(p) = r.next().unwrap() {
                assert_eq!(
                    r.lossless_format(&p).is_some(),
                    matches!(ext, "wav" | "flac")
                );
                assert_eq!((p.channels(), p.sample_rate()), (2, 44_100));
                frames += p.frames();
            }
            let expected = if start == 0 { 264_600 } else { 44_100 };
            assert!(
                frames.abs_diff(expected) < 2048,
                "{ext} at {start} µs: {frames} frames; expected {expected} ± codec padding"
            );
        }
    }
    fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn aligned_fades_are_equal_power_and_leading_silence_does_not_advance_the_clock() {
    let a = PcmRing::new(32);
    let b = PcmRing::new(32);
    a.push(&[1.; 24]);
    b.push(&[1.; 24]);
    a.fade(4, 16, false);
    b.fade(4, 16, true);
    let mut left = [0.; 24];
    let mut right = [0.; 24];
    a.render::<f32>(&mut left, 0.5);
    b.render::<f32>(&mut right, 0.5);
    assert_eq!(b.consumed(), 20);
    assert_eq!(a.consumed(), 24);
    for (l, r) in left.iter().zip(right) {
        assert!((l * l + r * r - 0.25).abs() < 0.00001);
    }
    assert_eq!(left[0], 0.5);
    assert_eq!(left[23], 0.);
}
