use image::{ImageFormat, ImageReader, Limits};
use lofty::{file::TaggedFileExt, picture::PictureType};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

const MAX_BYTES: usize = 16 * 1024 * 1024;
/// A decoded thumbnail and dark backdrop tint. No media file or decoder is
/// retained by UI snapshots. Bytes are tightly packed, unpremultiplied RGBA8.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Artwork {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub tint: [u8; 3],
}
fn invalid(e: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}
fn thumbnail(bytes: &[u8], edge: u32) -> io::Result<Artwork> {
    if bytes.len() > MAX_BYTES {
        return Err(invalid("封面超过 16 MiB"));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    if !matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png)) {
        return Err(invalid("封面不是 JPEG 或 PNG"));
    }
    let mut limit = Limits::default();
    limit.max_image_height = Some(4096);
    limit.max_image_width = Some(4096);
    limit.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limit);
    let cover = reader.decode().map_err(invalid)?;
    let cover = if cover.width() > edge || cover.height() > edge {
        cover.thumbnail(edge, edge)
    } else {
        cover
    }
    .into_rgba8();
    let mut sum = [0u64; 3];
    let mut weight = 0u64;
    for p in cover.pixels() {
        weight += u64::from(p[3]);
        for (i, n) in sum.iter_mut().enumerate() {
            *n += u64::from(p[i]) * u64::from(p[3]);
        }
    }
    Ok(Artwork {
        width: cover.width(),
        height: cover.height(),
        rgba: cover.into_raw(),
        tint: sum.map(|x| 18 + (x / weight.max(1) * 2 / 5) as u8),
    })
}
/// Loads `cover.jpg` / `cover.png` next to a track, then its embedded front
/// cover (or first picture). Missing art is not an audio error.
pub fn read_artwork(path: &Path) -> io::Result<Option<Artwork>> {
    read_artwork_sized(path, 1024)
}

/// Loads a 512-pixel cover for library cards without retaining the full-size image.
pub fn read_artwork_thumbnail(path: &Path) -> io::Result<Option<Artwork>> {
    read_artwork_sized(path, 512)
}

type FileStamp = Option<(u64, SystemTime)>;
struct CachedArtwork {
    path: PathBuf,
    edge: u32,
    files: [FileStamp; 3],
    pixels: Option<Arc<Artwork>>,
}
const MEMORY_BYTES: usize = 64 * 1024 * 1024;
static ARTWORK_CACHE: OnceLock<Mutex<VecDeque<CachedArtwork>>> = OnceLock::new();

fn file_stamp(path: &Path) -> FileStamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn read_artwork_sized(path: &Path, edge: u32) -> io::Result<Option<Artwork>> {
    let files = [
        file_stamp(path),
        file_stamp(&path.with_file_name("cover.jpg")),
        file_stamp(&path.with_file_name("cover.png")),
    ];
    let cache = ARTWORK_CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    {
        let mut cache = cache.lock().unwrap();
        if let Some(index) = cache
            .iter()
            .position(|entry| entry.path == path && entry.edge == edge && entry.files == files)
        {
            let entry = cache.remove(index).unwrap();
            let pixels = entry.pixels.as_deref().cloned();
            cache.push_back(entry);
            return Ok(pixels);
        }
    }
    let pixels = load_artwork_sized(path, edge)?;
    let mut cache = cache.lock().unwrap();
    cache.retain(|entry| entry.path != path || entry.edge != edge);
    cache.push_back(CachedArtwork {
        path: path.into(),
        edge,
        files,
        pixels: pixels.clone().map(Arc::new),
    });
    let mut bytes: usize = cache
        .iter()
        .filter_map(|entry| entry.pixels.as_ref())
        .map(|pixels| pixels.rgba.len())
        .sum();
    while bytes > MEMORY_BYTES || cache.len() > 512 {
        let Some(removed) = cache.pop_front() else {
            break;
        };
        bytes -= removed
            .pixels
            .as_ref()
            .map_or(0, |pixels| pixels.rgba.len());
    }
    Ok(pixels)
}

fn load_artwork_sized(path: &Path, edge: u32) -> io::Result<Option<Artwork>> {
    for name in ["cover.jpg", "cover.png"] {
        match File::open(path.with_file_name(name)) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
                return thumbnail(&bytes, edge).map(Some);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let file = lofty::read_from_path(path).map_err(invalid)?;
    let pictures = || file.tags().iter().flat_map(|t| t.pictures());
    pictures()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures().next())
        .map(|p| thumbnail(p.data(), edge))
        .transpose()
}
#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    #[test]
    fn bounded_rgba_and_tint_from_local_cover() {
        let dir = std::env::temp_dir().join(format!("cestbon-cover-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let cover = dir.join("cover.png");
        RgbaImage::from_pixel(1280, 320, Rgba([200, 50, 10, 255]))
            .save(&cover)
            .unwrap();
        let a = read_artwork(&dir.join("song.wav")).unwrap().unwrap();
        assert_eq!(
            (a.width, a.height, a.rgba.len()),
            (1024, 256, 1024 * 256 * 4)
        );
        assert_eq!(a.tint, [98, 38, 22]);
        let small = read_artwork_thumbnail(&dir.join("song.wav"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (small.width, small.height, small.rgba.len()),
            (512, 128, 512 * 128 * 4)
        );
        assert_eq!(small.tint, a.tint);
        std::fs::write(&cover, b"invalid image").unwrap();
        assert!(read_artwork(&dir.join("song.wav")).is_err());
        RgbaImage::from_pixel(80, 80, Rgba([30, 60, 120, 255]))
            .save(&cover)
            .unwrap();
        let replacement = read_artwork_thumbnail(&dir.join("song.wav"))
            .unwrap()
            .unwrap();
        assert_eq!((replacement.width, replacement.height), (80, 80));
        assert_eq!(&replacement.rgba[..4], &[30, 60, 120, 255]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
