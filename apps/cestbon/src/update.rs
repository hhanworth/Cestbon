//! 只从本项目的稳定版 Release 获取 Arch 包。网络返回值不会作为命令或本地路径使用。
mod arch;
#[cfg(test)]
mod tests;

pub use arch::VerifiedPackage;
use reqwest::{Client, Response, StatusCode, redirect};
use semver::Version;
use serde::Deserialize;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/hhanworth/cestbon/releases/latest";
const DOWNLOAD: &str = "https://github.com/hhanworth/cestbon/releases/download";
const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
pub const VERSION: &str = match option_env!("CESTBON_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Debug)]
pub struct Update {
    pub version: String,
    pub notes: String,
    pub size: u64,
    url: String,
    checksum: [u8; 32],
}

fn client() -> Result<Client, String> {
    Client::builder()
        .user_agent(concat!("cestbon/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .referer(false)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .redirect(redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() < 5
                && url.scheme() == "https"
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.error("unexpected GitHub redirect")
            }
        }))
        .build()
        .map_err(network_error)
}

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "连接 GitHub 超时，请稍后重试。".into()
    } else {
        // 重定向后的地址包含临时下载凭据，不能显示或记录。
        "无法从 GitHub 获取更新，请检查网络后重试。".into()
    }
}

async fn get(client: &Client, url: &str, timeout: Duration) -> Result<Response, String> {
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(network_error)?;
    match response.status() {
        StatusCode::OK => Ok(response),
        StatusCode::NOT_FOUND if url == LATEST => {
            Err("未找到公开的 Cestbon 正式版（GitHub 404）。".into())
        }
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            Err("GitHub 限制了访问，请稍后重试。".into())
        }
        status => Err(format!(
            "GitHub 返回 HTTP {}，请稍后重试。",
            status.as_u16()
        )),
    }
}

async fn metadata(client: &Client, url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut response = get(client, url, Duration::from_secs(20)).await?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if data.len() + chunk.len() > limit {
            return Err("发布信息过大，已停止更新。".into());
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

fn parse_checksum(value: &str) -> Result<[u8; 32], String> {
    let mut checksum = [0; 32];
    hex::decode_to_slice(value, &mut checksum).map_err(|_| "SHA-256 校验值格式错误。")?;
    Ok(checksum)
}

// 与发布目录中的 `sha256sum <包名> > <包名>.sha256` 格式一致。
fn sidecar(data: &[u8], filename: &str) -> Result<[u8; 32], String> {
    let mut fields = std::str::from_utf8(data)
        .map_err(|_| "校验文件编码错误。")?
        .split_ascii_whitespace();
    let hash = fields.next().unwrap_or_default();
    if fields.next().map(|s| s.trim_start_matches('*')) != Some(filename) || fields.next().is_some()
    {
        return Err("校验文件与安装包名称不符。".into());
    }
    parse_checksum(hash)
}

fn stable(value: &str) -> Result<Version, String> {
    Version::parse(value)
        .ok()
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
        .ok_or_else(|| "无法识别正式版版本号。".into())
}

impl Release {
    fn package(&self, current: &str) -> Result<Option<(&Asset, String)>, String> {
        if self.draft || self.prerelease {
            return Err("本次发布不是正式版。".into());
        }
        let tag = self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name);
        let version = stable(tag)?;
        let current = stable(current)?;
        if version < current {
            return Ok(None);
        }
        let prefix = format!("cestbon-{version}-");
        let (revision, asset) = self
            .assets
            .iter()
            .filter_map(|asset| {
                let raw = asset
                    .name
                    .strip_prefix(&prefix)?
                    .strip_suffix("-x86_64.pkg.tar.zst")?;
                let revision = raw.parse::<u32>().ok()?;
                (revision > 0 && raw == revision.to_string() && asset.state == "uploaded")
                    .then_some((revision, asset))
            })
            .max_by_key(|(revision, _)| *revision)
            .ok_or("此版本没有匹配的 Arch Linux x86_64 安装包。")?;
        if version == current && revision == 1 {
            return Ok(None);
        }
        if !(1..=MAX_PACKAGE).contains(&asset.size) {
            return Err("发布的安装包大小异常。".into());
        }
        Ok(Some((asset, format!("{version}-{revision}"))))
    }

    async fn update(
        &self,
        client: &Client,
        asset: &Asset,
        version: String,
        base: &str,
    ) -> Result<Update, String> {
        let url = format!("{base}/{}/{}", self.tag_name, asset.name);
        let mut checksum = asset
            .digest
            .as_deref()
            .map(|digest| {
                parse_checksum(
                    digest
                        .strip_prefix("sha256:")
                        .ok_or("发布的摘要算法不是 SHA-256。")?,
                )
            })
            .transpose()?;
        let name = format!("{}.sha256", asset.name);
        if self.assets.iter().any(|a| a.name == name) {
            let data = metadata(client, &format!("{url}.sha256"), 4096).await?;
            let hash = sidecar(&data, &asset.name)?;
            if checksum.is_some_and(|digest| digest != hash) {
                return Err("发布的 SHA-256 校验值不一致，已停止更新。".into());
            }
            checksum = Some(hash);
        }
        Ok(Update {
            url,
            checksum: checksum.ok_or("此版本缺少 SHA-256 校验值，无法安全更新。")?,
            size: asset.size,
            version,
            notes: self
                .body
                .as_deref()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(4096)
                .collect(),
        })
    }
}

pub async fn check() -> Result<Option<Update>, String> {
    arch::check_platform()?;
    let client = client()?;
    let release: Release = serde_json::from_slice(&metadata(&client, LATEST, 1024 * 1024).await?)
        .map_err(|_| "无法读取 GitHub 发布信息。")?;
    let Some((asset, version)) = release.package(VERSION)? else {
        return Ok(None);
    };
    if !arch::newer_than_installed(&version).await? {
        return Ok(None);
    }
    release
        .update(&client, asset, version, DOWNLOAD)
        .await
        .map(Some)
}

impl Update {
    pub async fn download(&self, progress: impl Fn(u64)) -> Result<VerifiedPackage, String> {
        let response = get(&client()?, &self.url, Duration::from_secs(30 * 60)).await?;
        arch::download(self, response, progress).await
    }
}
