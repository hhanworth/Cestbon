use std::{env, error::Error, fmt::Write, fs, path::PathBuf, process::Command, time::SystemTime};

fn main() -> Result<(), Box<dyn Error>> {
    embed_apple_runtime()?;
    let debug = env::var("PROFILE").is_ok_and(|p| p == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("cupertino".into())
        .with_debug_info(debug);
    slint_build::compile_with_config("ui/app-window.slint", config)?;
    Ok(())
}

fn embed_apple_runtime() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo 未提供构建输出目录")?);
    let repo = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?).join("../..");
    println!("cargo:rerun-if-env-changed=CESTBON_APPLE_RUNTIME");
    let configured = env::var_os("CESTBON_APPLE_RUNTIME");
    let runtime = configured
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("experiments/apple-abi/runtime"));
    let apple = runtime.join("lib64");
    let mut files = Vec::new();
    // Standalone binaries need their own runtime. System packages ship it beside the executable.
    println!("cargo:rerun-if-env-changed=CESTBON_PACKAGE_RUNTIME");
    if env::var("TARGET")? == "x86_64-unknown-linux-gnu"
        && env::var("CESTBON_PACKAGE_RUNTIME").as_deref() != Ok("external")
    {
        let components = [
            "hybris/libhybris-common.so",
            "hybris/linker/mm.so",
            "android/libcestbon_apple_abi.so",
        ];
        for name in components {
            println!("cargo:rerun-if-changed={}", runtime.join(name).display());
        }
        println!("cargo:rerun-if-changed={}", apple.display());
        let prepared = apple.join("libandroidappmusic.so").is_file();
        if prepared && !components.iter().all(|name| runtime.join(name).is_file()) {
            if configured.is_some() {
                return Err(
                    "CESTBON_APPLE_RUNTIME 缺少 hybris/linker 或 android 组件，请提供完整运行目录"
                        .into(),
                );
            }
            let status = Command::new("bash")
                .arg(repo.join("experiments/apple-abi/native/build.sh"))
                .arg("--libraries-only")
                .status()?;
            if !status.success() {
                return Err("Apple 依赖已准备，但原生组件构建失败；请先运行 experiments/apple-abi/native/build.sh --libraries-only".into());
            }
        }
        if prepared {
            files.extend(components.map(|name| (name.to_owned(), runtime.join(name))));
            for entry in fs::read_dir(&apple)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry.path().extension().is_some_and(|e| e == "so")
                {
                    let name = format!("lib64/{}", entry.file_name().to_string_lossy());
                    files.push((name, entry.path()));
                }
            }
            files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            println!("cargo:warning=已内置 {} 个 Apple 运行库文件", files.len());
        } else if configured.is_some() || env::var("PROFILE")? == "release" {
            return Err("Apple 运行库缺少 lib64/libandroidappmusic.so，无法构建完整播放器".into());
        } else {
            println!(
                "cargo:warning=未准备 Apple 运行库；账号功能需要 experiments/apple-abi/native/build.sh --libraries-only LOCAL_PINNED_WRAPPER_SOURCE"
            );
        }
    }

    let revision = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let mut code = format!(
        "const BUNDLE_REVISION: &str = \"{revision}\";\nconst BUNDLE_FILES: &[(&str, &[u8])] = &[\n"
    );
    for (name, path) in files {
        writeln!(
            code,
            "    ({name:?}, include_bytes!({:?})),",
            path.to_str().ok_or("运行库路径无法表示为 UTF-8")?
        )?;
    }
    code.push_str("];\n");
    fs::write(out.join("apple_runtime.rs"), code)?;
    Ok(())
}
