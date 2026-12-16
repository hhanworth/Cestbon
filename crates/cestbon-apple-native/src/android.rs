//! The runtime's own Android data directories.
//!
//! Bionic reads `ANDROID_DATA` and `ANDROID_ROOT` while loading tzdata and
//! other system data. CoreFoundation dereferences the resulting time zone
//! object, so a missing tzdata aborts a native session inside the host process.
//! The loader publishes these paths in Bionic's own environment.
use super::NativeError;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Host locations holding individual `TZif` files.
const ZONEINFO_SOURCES: [&str; 3] = ["/usr/share/zoneinfo", "/usr/lib/zoneinfo", "/etc/zoneinfo"];
/// Bionic reads a 24-byte header, then an index of 52-byte entries: a 40-byte
/// NUL-padded name, a big-endian start offset, a big-endian length, and four
/// bytes of padding.
const HEADER_BYTES: usize = 24;
const ENTRY_BYTES: usize = 52;
const ENTRY_NAME_BYTES: usize = 40;
/// `tzdata\0` plus a version string; bionic requires byte 11 to be NUL.
const MAGIC: &[u8; 12] = b"tzdata\0\0\0\0\0\0";

/// Android's merged tzdata, as read by this libc's `__bionic_open_tzdata_path`:
/// `tzdata\0`, a version string, a big-endian index offset, a big-endian data
/// offset, the index, then the concatenated `TZif` payloads.
fn merged_tzdata(source: &Path) -> Result<Vec<u8>, NativeError> {
    let mut zones = Vec::new();
    collect(source, source, &mut zones)?;
    if zones.is_empty() {
        return Err(NativeError::Initialization(format!(
            "no time zone data under {}",
            source.display()
        )));
    }
    zones.sort_by(|a, b| a.0.cmp(&b.0));
    let mut index = Vec::new();
    let mut body = Vec::new();
    for (name, data) in zones {
        let mut entry = [0u8; ENTRY_BYTES];
        let bytes = name.as_bytes();
        if bytes.len() > ENTRY_NAME_BYTES {
            continue;
        }
        entry[..bytes.len()].copy_from_slice(bytes);
        entry[ENTRY_NAME_BYTES..ENTRY_NAME_BYTES + 4]
            .copy_from_slice(&(body.len() as u32).to_be_bytes());
        entry[ENTRY_NAME_BYTES + 4..ENTRY_NAME_BYTES + 8]
            .copy_from_slice(&(data.len() as u32).to_be_bytes());
        index.extend_from_slice(&entry);
        body.extend_from_slice(&data);
    }
    let mut output = Vec::with_capacity(HEADER_BYTES + index.len() + body.len());
    // Header: magic and version through byte 11, then the two big-endian offsets
    // at bytes 12 and 16. Byte 11 must be NUL for bionic to accept the file.
    let mut header = [0u8; HEADER_BYTES];
    header[..MAGIC.len()].copy_from_slice(MAGIC);
    header[12..16].copy_from_slice(&(HEADER_BYTES as u32).to_be_bytes());
    header[16..20].copy_from_slice(&((HEADER_BYTES + index.len()) as u32).to_be_bytes());
    output.extend_from_slice(&header);
    output.extend_from_slice(&index);
    output.extend_from_slice(&body);
    debug_assert_eq!(output.len(), HEADER_BYTES + index.len() + body.len());
    Ok(output)
}

fn collect(
    root: &Path,
    directory: &Path,
    zones: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), NativeError> {
    let entries =
        fs::read_dir(directory).map_err(|e| NativeError::Initialization(e.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|e| NativeError::Initialization(e.to_string()))?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // posix/ and right/ duplicate the canonical zones.
        if matches!(name.as_ref(), "posix" | "right") {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| NativeError::Initialization(e.to_string()))?;
        if kind.is_dir() {
            collect(root, &path, zones)?;
        } else if kind.is_file() {
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let relative = relative.to_string_lossy().into_owned();
            if relative.len() > ENTRY_NAME_BYTES {
                continue;
            }
            let data = fs::read(&path).map_err(|e| NativeError::Initialization(e.to_string()))?;
            if data.starts_with(b"TZif") {
                zones.push((relative, data));
            }
        }
    }
    Ok(())
}

/// Directories handed to the loader for this runtime only.
pub(super) struct AndroidRoots {
    data: PathBuf,
    system: PathBuf,
}

impl AndroidRoots {
    /// `directory` is the caller-owned runtime state directory.
    pub(super) fn prepare(directory: &Path) -> Result<Self, NativeError> {
        let data = directory.join("android-data");
        let system = directory.join("android-system");
        let zoneinfo = data.join("misc/zoneinfo");
        fs::create_dir_all(&zoneinfo).map_err(|e| NativeError::Initialization(e.to_string()))?;
        fs::create_dir_all(system.join("usr/share/zoneinfo"))
            .map_err(|e| NativeError::Initialization(e.to_string()))?;
        let source = ZONEINFO_SOURCES
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_dir())
            .ok_or_else(|| NativeError::Initialization("host has no /usr/share/zoneinfo".into()))?;
        let tzdata = merged_tzdata(&source)?;
        let target = zoneinfo.join("tzdata");
        // Write beside the target and rename, so a concurrent reader never sees
        // a partially written index.
        let staged = zoneinfo.join(format!("tzdata.{}.tmp", std::process::id()));
        fs::write(&staged, &tzdata).map_err(|e| NativeError::Initialization(e.to_string()))?;
        fs::rename(&staged, &target).map_err(|e| NativeError::Initialization(e.to_string()))?;
        Ok(Self { data, system })
    }
    pub(super) fn data(&self) -> &Path {
        &self.data
    }
    pub(super) fn system(&self) -> &Path {
        &self.system
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_tzdata_uses_androids_index_layout() {
        let source = PathBuf::from("/usr/share/zoneinfo");
        if !source.is_dir() {
            return;
        }
        let data = merged_tzdata(&source).unwrap();
        assert_eq!(&data[..MAGIC.len()], MAGIC);
        assert_eq!(data[11], 0);
        let index_offset = u32::from_be_bytes(data[12..16].try_into().unwrap()) as usize;
        let data_offset = u32::from_be_bytes(data[16..20].try_into().unwrap()) as usize;
        assert_eq!(index_offset, HEADER_BYTES);
        assert_eq!((data_offset - index_offset) % ENTRY_BYTES, 0);
        let entry = &data[index_offset..index_offset + ENTRY_BYTES];
        let name: Vec<u8> = entry[..ENTRY_NAME_BYTES]
            .iter()
            .copied()
            .take_while(|b| *b != 0)
            .collect();
        assert!(!name.is_empty());
        let start = u32::from_be_bytes(
            entry[ENTRY_NAME_BYTES..ENTRY_NAME_BYTES + 4]
                .try_into()
                .unwrap(),
        ) as usize;
        let length = u32::from_be_bytes(
            entry[ENTRY_NAME_BYTES + 4..ENTRY_NAME_BYTES + 8]
                .try_into()
                .unwrap(),
        ) as usize;
        // Payload offsets are relative to the data offset.
        assert!(data[data_offset + start..data_offset + start + length].starts_with(b"TZif"));
    }
}
