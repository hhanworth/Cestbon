use crate::NativeError;
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

pub(super) fn load_or_create(path: &Path) -> Result<CString, NativeError> {
    let id = load(path)
        .or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                create(path)
            } else {
                Err(error)
            }
        })
        .map_err(|error| NativeError::Load {
            path: path.to_owned(),
            reason: error.to_string(),
        })?;
    CString::new(id).map_err(|_| NativeError::DeviceUnconfigured)
}

fn load(path: &Path) -> io::Result<String> {
    let id = fs::read_to_string(path)?;
    if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "设备标识格式无效",
        ));
    }
    Ok(id)
}

fn create(path: &Path) -> io::Result<String> {
    let mut bytes = [0; 8];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let id = format!("{:016x}", u64::from_be_bytes(bytes));
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("缺少设备状态目录"))?;
    fs::create_dir_all(parent)?;
    let stage = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&stage)?;
    let result = file
        .write_all(id.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::hard_link(&stage, path));
    let cleanup = fs::remove_file(&stage);
    match result {
        Ok(()) => cleanup.map(|()| id),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            cleanup.and_then(|()| load(path))
        }
        Err(error) => Err(error),
    }
}
