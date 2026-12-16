use crate::{NativeError, RuntimeConfig};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// 内置动态库或发行包中的完整运行目录。
#[derive(Clone)]
pub struct RuntimeBundle {
    files: &'static [(&'static str, &'static [u8])],
    directory: PathBuf,
}

impl RuntimeBundle {
    /// 修订号由构建确定，用于隔离同一机器上的不同构建。
    pub fn new(
        cache: PathBuf,
        revision: &'static str,
        files: &'static [(&'static str, &'static [u8])],
    ) -> Option<Self> {
        if let Some(directory) = std::env::var_os("CESTBON_APPLE_RUNTIME") {
            return Some(Self::from_directory(directory.into()));
        }
        if let Ok(executable) = std::env::current_exe()
            && let Some(directory) = executable.parent().map(|p| p.join("apple-runtime"))
            && directory.is_dir()
        {
            return Some(Self::from_directory(directory));
        }
        (!files.is_empty()).then(|| Self {
            files,
            directory: cache.join("apple-runtime").join(revision),
        })
    }

    /// 完整目录包含 hybris/、android/ 与 lib64/，在原位置加载，不重复展开。
    pub fn from_directory(directory: PathBuf) -> Self {
        Self {
            files: &[],
            directory,
        }
    }

    pub async fn prepare(self, state: PathBuf) -> Result<RuntimeConfig, NativeError> {
        tokio::task::spawn_blocking(move || {
            if !self.files.is_empty() {
                self.install().map_err(|error| {
                    NativeError::Initialization(format!("无法展开 Apple 运行库：{error}"))
                })?;
            }
            let directory =
                fs::canonicalize(&self.directory).map_err(|error| NativeError::Load {
                    path: self.directory.clone(),
                    reason: error.to_string(),
                })?;
            for file in [
                "hybris/libhybris-common.so",
                "hybris/linker/mm.so",
                "android/libcestbon_apple_abi.so",
                "lib64/libandroidappmusic.so",
            ] {
                let path = directory.join(file);
                if !path.is_file() {
                    return Err(NativeError::Load {
                        path,
                        reason: "Apple 运行目录不完整，请重新准备运行库".into(),
                    });
                }
            }
            Ok(RuntimeConfig::with_state(
                directory.clone(),
                directory,
                state,
            ))
        })
        .await
        .map_err(|error| NativeError::Initialization(error.to_string()))?
    }

    fn install(&self) -> io::Result<()> {
        if self.directory.is_dir() {
            return Ok(());
        }
        let stage = self
            .directory
            .with_extension(format!("tmp-{}", std::process::id()));
        fs::create_dir_all(
            stage
                .parent()
                .ok_or_else(|| io::Error::other("缺少应用缓存目录"))?,
        )?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&stage)?;
        let result =
            self.write_files(&stage)
                .and_then(|()| match fs::rename(&stage, &self.directory) {
                    Ok(()) => Ok(()),
                    Err(_) if self.directory.is_dir() => fs::remove_dir_all(&stage),
                    Err(error) => Err(error),
                });
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }

    fn write_files(&self, stage: &Path) -> io::Result<()> {
        for directory in ["hybris/linker", "android", "lib64"] {
            fs::create_dir_all(stage.join(directory))?;
        }
        for (name, bytes) in self.files {
            fs::write(stage.join(name), bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static FILES: &[(&str, &[u8])] = &[
        ("hybris/libhybris-common.so", b"host"),
        ("hybris/linker/mm.so", b"linker"),
        ("android/libcestbon_apple_abi.so", b"shim"),
        ("lib64/libandroidappmusic.so", b"apple"),
    ];

    #[tokio::test]
    async fn embedded_and_adjacent_runtimes_prepare_the_same_complete_layout() {
        let root = std::env::temp_dir().join(format!("cestbon-bundle-{}", std::process::id()));
        let directory = root.join("apple-runtime");
        let bundle = RuntimeBundle {
            files: FILES,
            directory: directory.clone(),
        };
        let embedded = bundle.prepare(root.join("state")).await.unwrap();
        assert_eq!(
            embedded.shim,
            directory.join("android/libcestbon_apple_abi.so")
        );
        let external = RuntimeBundle::from_directory(directory.clone())
            .prepare(root.join("other-state"))
            .await
            .unwrap();
        assert_eq!(embedded.host_library, external.host_library);
        assert_eq!(embedded.libraries, external.libraries);
        assert_ne!(embedded.state, external.state);
        std::fs::remove_file(&external.shim).unwrap();
        assert!(
            matches!(RuntimeBundle::from_directory(directory).prepare(root.join("state")).await,
            Err(NativeError::Load { path, .. }) if path.ends_with("android/libcestbon_apple_abi.so"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
