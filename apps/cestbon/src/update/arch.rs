use super::{Update, network_error};
use aws_lc_rs::digest;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    os::fd::AsRawFd,
    path::Path,
    process::{Output, Stdio},
    time::{Duration, Instant},
};
use tokio::process::Command;

const PACMAN: &str = "/usr/bin/pacman";
const PKEXEC: &str = "/usr/bin/pkexec";

pub(super) fn check_platform() -> Result<(), String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) || !Path::new(PACMAN).is_file() {
        return Err("应用内更新需要 Arch Linux x86_64 和 pacman。".into());
    }
    Ok(())
}

// 运行中的二进制可能比本机已安装的包旧，例如用户刚从终端更新过。
pub(super) async fn newer_than_installed(version: &str) -> Result<bool, String> {
    let local = Command::new(PACMAN)
        .args(["-Q", "cestbon"])
        .env("LC_ALL", "C")
        .output()
        .await
        .map_err(|_| "无法查询已安装的 Cestbon 版本。")?;
    if !local.status.success() {
        // 直接运行解压版时 pacman 没有此包的记录。
        if local.status.code() == Some(1)
            && String::from_utf8_lossy(&local.stderr).contains("package 'cestbon' was not found")
        {
            return Ok(true);
        }
        return Err(format!("无法读取本机安装版本。{}", diagnostic(&local)));
    }
    let output = String::from_utf8_lossy(&local.stdout);
    let installed = output
        .trim()
        .strip_prefix("cestbon ")
        .ok_or("无法识别本机安装版本。")?;
    let result = Command::new("/usr/bin/vercmp")
        .args([version, installed])
        .output()
        .await
        .map_err(|_| "无法运行 vercmp 比较安装版本。")?;
    if !result.status.success() {
        return Err("无法比较本机安装版本。".into());
    }
    match result.stdout.trim_ascii() {
        b"1" => Ok(true),
        b"0" | b"-1" => Ok(false),
        _ => Err("无法比较本机安装版本。".into()),
    }
}

// 只在包内容和包信息都通过校验后才构造此类型。保留同一份不可修改的文件直到 pacman 退出。
#[derive(Debug)]
pub struct VerifiedPackage {
    file: File,
    version: String,
}

fn package_path(file: &File) -> String {
    format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd())
}

pub(super) async fn download(
    update: &Update,
    mut response: reqwest::Response,
    progress: impl Fn(u64),
) -> Result<VerifiedPackage, String> {
    const WRONG_SIZE: &str = "安装包大小与发布信息不符，请重新下载。";
    if response.content_length().is_some_and(|n| n != update.size) {
        return Err(WRONG_SIZE.into());
    }
    // 匿名临时文件随下载取消、校验失败或退出自动释放，不存在可替换的缓存路径。
    let mut file = File::from(
        memfd_create(
            "cestbon.pkg.tar.zst",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )
        .map_err(|_| "无法创建安装包临时文件。")?,
    );
    let mut received = 0;
    let mut last = None;
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        received += chunk.len() as u64;
        if received > update.size {
            return Err(WRONG_SIZE.into());
        }
        file.write_all(&chunk)
            .map_err(|_| "无法写入临时安装包，请检查可用空间。")?;
        if received < update.size
            && last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(100))
        {
            progress(received);
            last = Some(Instant::now());
        }
    }
    if received != update.size {
        return Err(WRONG_SIZE.into());
    }
    progress(received);
    verify(file, update).await
}

async fn verify(mut file: File, update: &Update) -> Result<VerifiedPackage, String> {
    fcntl_add_seals(
        &file,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )
    .map_err(|_| "无法锁定安装包内容，已停止更新。")?;
    let (file, hash) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        file.rewind()?;
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        Ok((file, hash.finish()))
    })
    .await
    .map_err(|_| "校验任务中断。")?
    .map_err(|_| "无法读取安装包。")?;
    if hash.as_ref() != update.checksum {
        return Err("安装包 SHA-256 校验失败，已丢弃文件。".into());
    }
    // -p/--print 只预览事务，普通用户即可确认包内的名称、版本和架构。
    let path = package_path(&file);
    let preview = Command::new(PACMAN)
        .args(["-Up", "--print-format", "%n %v %a %l", "--", &path])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| "无法运行 pacman 检查安装包。")?;
    let expected = format!("cestbon {} x86_64 {path}", update.version);
    if !preview.status.success() {
        return Err(format!("pacman 无法验证安装包。{}", diagnostic(&preview)));
    }
    if !String::from_utf8_lossy(&preview.stdout)
        .lines()
        .any(|line| line == expected)
    {
        return Err("安装包内的名称、版本或架构与发布信息不符。".into());
    }
    Ok(VerifiedPackage {
        file,
        version: update.version.clone(),
    })
}

fn diagnostic(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .rev()
        .find(|line| !line.is_empty())
        .unwrap_or("请检查 pacman 的配置和数据库锁。")
        .chars()
        .take(180)
        .collect()
}

fn installer(file: &File) -> Command {
    // 用户在界面明确确认，提权只覆盖这一次非交互式本地包事务。
    let mut command = Command::new(PKEXEC);
    command
        .args([
            "--disable-internal-agent",
            PACMAN,
            "-U",
            "--noconfirm",
            "--needed",
            "--",
            &package_path(file),
        ])
        .stdin(Stdio::null());
    command
}

impl VerifiedPackage {
    pub async fn install(&self) -> Result<(), String> {
        if !newer_than_installed(&self.version).await? {
            return Err("系统已安装相同或更新的版本，请重新启动 Cestbon。".into());
        }
        let result = installer(&self.file)
            .output()
            .await
            .map_err(|_| "无法运行 pkexec，请安装 polkit 和桌面认证代理。")?;
        install_result(&result)
    }
}

fn install_result(result: &Output) -> Result<(), String> {
    match result.status.code() {
        Some(0) => Ok(()),
        Some(126) => Err("已取消授权，尚未安装更新。".into()),
        Some(127) => Err("未获得安装授权，请检查 polkit 和桌面认证代理。".into()),
        _ => Err(format!("pacman 安装失败。{}", diagnostic(result))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    #[test]
    fn update_authorizes_only_one_fixed_pacman_transaction() {
        let file = File::open("/dev/null").unwrap();
        let cmd = installer(&file);
        let cmd = cmd.as_std();
        assert_eq!(cmd.get_program(), "/usr/bin/pkexec");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "--disable-internal-agent",
                "/usr/bin/pacman",
                "-U",
                "--noconfirm",
                "--needed",
                "--",
                &package_path(&file)
            ]
        );
    }

    #[test]
    fn update_handles_cancellation_denial_and_package_errors() {
        let result = |code| {
            install_result(&Output {
                status: ExitStatus::from_raw(code << 8),
                stdout: vec![],
                stderr: b"failed to lock database\n".to_vec(),
            })
        };
        assert!(result(0).is_ok());
        assert!(result(126).unwrap_err().contains("取消"));
        assert!(result(127).unwrap_err().contains("polkit"));
        assert!(result(1).unwrap_err().contains("lock database"));
    }
}
