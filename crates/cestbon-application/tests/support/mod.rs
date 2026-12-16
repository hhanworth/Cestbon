use cestbon_domain::{Track, TrackId};
use std::{fs, path::Path};
pub fn silence(path: &Path, seconds: u32) -> Track {
    let bytes = 16_000 * seconds;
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
    wav.resize(44 + bytes as usize, 0);
    fs::write(path, wav).unwrap();
    Track::new(
        TrackId::new(format!("local:{}", path.display())).unwrap(),
        "Fixture",
    )
    .unwrap()
}
