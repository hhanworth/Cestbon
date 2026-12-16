<div align="center">

<img src="packaging/cestbon.png" width="112" alt="Cestbon 的黑绒小猴图标">

# Cestbon · 怡宝

**简体中文** · [English](doc/README.en.md)

**在 Linux 上，把本地收藏和 Apple Music 放进同一个播放队列。**

[安装到 Arch Linux 或 Ubuntu](#install) · [液态玻璃与歌词](#listen) · [Apple Music 与 DRM](#apple-music) · [账号安全](#safety) · [致谢](#credits)

<img src="docs/assets/artist.webp" width="1000" alt="杨千嬅的艺人页实录。动态背景在歌曲排行上方播放，底部悬浮着播放控制条。">

<sub>艺人页 · 支持动态背景的艺人会在页首播放短片。打开“减少动态效果”即可保留静态封面。</sub>

</div>

<a id="install"></a>

## 安装到 Linux

从 [GitHub Releases](https://github.com/hhanworth/Cestbon/releases) 下载对应的安装包和同名的 `.sha256` 校验文件。两种安装包均适用于 64 位 Intel 和 AMD 处理器。访问私有仓库时，请先登录有权限的 GitHub 账号。

在下载目录打开终端，按发行版选择下面一组命令。第一条命令用于检查文件完整性，确认校验通过后再安装。安装包未签名，请从可信来源下载。

### Arch Linux · x86_64

```sh
sha256sum -c cestbon-0.1.0-2-x86_64.pkg.tar.zst.sha256
sudo pacman -U ./cestbon-0.1.0-2-x86_64.pkg.tar.zst
```

### Ubuntu 24.04 LTS · amd64

```sh
sha256sum -c cestbon_0.1.0-1_amd64.deb.sha256
sudo apt install ./cestbon_0.1.0-1_amd64.deb
```

### 首次启动

两种安装包都已包含 Apple Music 所需的 Android 原生库和 libhybris 兼容层。安装后即可在应用里登录，无需准备 Android 设备、模拟器或额外服务。

在应用菜单里搜索 **怡宝** 或 **Cestbon**，也可以在终端运行 `cestbon`。请用普通用户身份启动。

- **听本地音乐**　从文件管理器打开歌曲，或在设置中选择音乐目录。支持 FLAC、MP3、WAV、AAC 和 ALAC。本地播放可以离线使用。
- **听 Apple Music**　点左下角的“登录 Apple Music”，按提示完成验证。资料库同步期间仍可浏览和搜索。完整播放订阅曲目需要有效订阅。
- **选择输出设备**　打开“设置 → 播放 → 声音输出”。选“跟随系统”后，在桌面切换到耳机，播放器也会跟随切换。
- **检查更新**　Ubuntu 或私有仓库用户请从 GitHub Releases 手动更新。Arch Linux 用户可以在公开发布后打开“设置 → 高级 → 检查更新”，或在应用菜单中选择“检查更新”。确认版本和更新说明后，点“下载更新”。可以在后台下载或取消，再从同一入口查看进度。

<details>
<summary>本机环境、更新与卸载</summary>

本机使用 Arch Linux x86_64、niri 26.04（Wayland）、PipeWire 1.6.12、WirePlumber 0.5.19 和 FFmpeg 9.1。文件选择由 XDG Desktop Portal 提供。其他桌面可使用各自的 Portal 后端。

**Arch Linux 应用内更新**只在手动检查时访问本项目的 GitHub Releases。下载完成后，播放器核对文件大小、SHA-256 和包内的名称、版本、架构。点击“授权并安装”后，系统会通过 polkit 弹窗授权一次 `pkexec pacman -U`。安装完成后，退出并重新打开播放器。更新功能需要 `polkit` 和正在运行的桌面认证代理，不需要常驻的 root 服务。

**手动更新**时，先退出播放器，下载新版安装包和校验文件，再按上面的步骤校验和安装，注意替换文件名。

**卸载**时，Arch Linux 使用 `sudo pacman -R cestbon`，Ubuntu 使用 `sudo apt remove cestbon`。卸载会保留主目录里的音乐、设置和登录数据。如果要移除当前登录会话，请先在应用中退出账号。

</details>

<a id="listen"></a>

## 一边翻唱片，一边听歌

### 液态玻璃

滚动“新发现”时，专辑封面从播放条下方穿过。透过玻璃可以看到封面的颜色和轮廓，按钮始终留在原位。开启“降低透明度”或使用软件渲染时，播放条改用实色背景。

<p align="center"><img src="docs/assets/glass.webp" width="900" alt="滚动新发现时，彩色专辑封面经过液态玻璃播放条下方的局部实录"></p>

### 逐字歌词

点播放条的歌词按钮，在右侧跟着唱。展开“正在播放”后，当前一句会随歌声逐字点亮，前后几句退到背景。逐字时间和翻译取决于曲目提供的数据。

<p align="center"><img src="docs/assets/lyrics.webp" width="1000" alt="正在播放《南山南》，左侧是封面和无损播放控件，右侧歌词随演唱进度高亮"></p>

本地歌曲也可以用同步歌词。把 `歌曲名.lrc` 或 `歌曲名.ttml` 和同名音频放在一起即可。也可以手动选择歌词文件，或使用歌曲内嵌的歌词。

### 队列与电台

听专辑时遇到想听的单曲，可以选“下一首播放”。开启 **∞ 自动连播** 后，手动加入的歌曲先播，推荐接在后面。曲目型电台在应用内连续播放，直播和整期节目会在你确认后打开 Apple Music 网页。

<details>
<summary>查看浅色主题下的广播页</summary>

<img src="docs/assets/radio.webp" width="1000" alt="广播页的推荐单集和最近内容，左侧是资料库导航">

</details>

<a id="apple-music"></a>

## Apple Music 从搜索到播放

**浏览与搜索。** 输入歌名时，Cestbon 直接从 Apple Music 的 Web 目录获取歌曲、艺人、专辑和公开歌单。“新发现”和“广播”的栏目也来自网页和目录接口。公开内容无需登录，搜索结果用本机界面呈现。

**登录与资料库。** 登录和双重认证由随包提供的 Android 原生库处理。登录后，Cestbon 使用这次会话提供的授权，通过 Apple Music 的 Web API 同步资料库、个人推荐和最近播放。添加喜爱、创建歌单和追加歌曲也会写回你的 Apple Music 账户。在线歌词优先请求逐字版本，取不到时再尝试原生歌词服务。

**订阅播放与 DRM。** 点下播放后，原生库向 Apple 申请曲目资源和 [FairPlay](https://developer.apple.com/streaming/fps/) 播放许可。Cestbon 选择音轨并读取流媒体分片，原生库在授权会话中处理受保护的音频。解码后的声音和本地歌曲共用同一套音频输出。能搜索到的歌曲仍可能受地区、订阅或版权限制。离线缓存可用于浏览资料库，不提供订阅音乐下载或密钥导出。

**音质。** 默认“无损”优先选择最高 24 位 / 48 kHz 的 ALAC。“高解析度无损”将上限提高到 24 位 / 192 kHz。“高质量”使用 AAC。没有符合偏好的 ALAC 音轨时会选择 AAC。点击播放条上的无损标识可以查看这首歌的实际规格，蓝牙编码和系统重采样仍会影响最终输出。

<a id="safety"></a>

## 登录前需要知道什么？

**Cestbon 是非官方客户端。** 登录时，密码和验证码会经过本机的 Cestbon 登录框和随包提供的原生库。只有在信任安装包来源时才建议登录。你也可以不登录，只听本地音乐和浏览公开曲库。

- **凭据如何处理？** 原生库直接向 Apple 认证。Cestbon 不把密码写入配置或资料库，登录请求不经项目方服务器中转。原生库和应用拥有相同的进程权限，闭源组件的内部行为无法仅凭本项目源码核实。
- **为什么收到新设备提醒？** Apple 可能把本次登录识别为 Android 客户端。播放器会在本机生成设备标识，Apple 可能要求额外验证。网页或原生接口变动也可能使登录和播放暂时不可用。
- **退出后还留下什么？** 关闭窗口会保留会话，方便下次自动登录。在应用内退出账号才会清理当前会话和个人资料库缓存。设备标识、一般封面缓存、本地播放和搜索记录另行保存。

<details>
<summary>本机数据保存在什么地方？</summary>

默认路径遵循 XDG 设置。反馈问题时，请勿附上原始账号目录、令牌、完整请求头或带个人信息的截图。

- `~/.config/cestbon/config.toml` 保存音乐目录、外观、音质和设备偏好。
- `~/.local/share/cestbon/library.sqlite3` 保存本地索引、播放队列、播放和搜索记录。
- `~/.local/state/cestbon/` 保存设备标识、账号会话和云端资料库快照。
- `~/.cache/cestbon/` 保存封面、公开页面和网页凭据。

</details>

<a id="credits"></a>

## 致谢

<img src="docs/assets/headphones.webp" alt="戴耳机听歌的小猴" width="110" align="right">

- 感谢 WorldObservationLog 的 [wrapper-lite](https://github.com/WorldObservationLog/wrapper/tree/lite)、[libhybris](https://github.com/libhybris/libhybris) 以及 Android 开源项目。它们为原生接口适配、动态库加载和兼容层提供了基础。
- [Slint](https://slint.dev/)、[FemtoVG](https://github.com/femtovg/femtovg) 和 [Softbuffer](https://github.com/rust-windowing/softbuffer) 支撑桌面界面、玻璃材质和软件渲染。
- [Symphonia](https://github.com/pdeljanov/Symphonia)、Lofty、Rubato、[CPAL](https://github.com/RustAudio/cpal) 和 [PipeWire](https://pipewire.org/) 分别负责音频解码、标签读取、重采样和声音输出。FFmpeg 负责动态背景与封面的视频解码。
- Tokio、Reqwest、SQLite 和 zbus 为后台任务、网络请求、资料库和桌面媒体键提供支持。
- Cestbon 参考了 [wrapper-lite](https://github.com/SyngUp/wrapper/tree/bf6543eea84a9759db2343c53508b9bb7f970b3c) 的 Android 接口声明与设备兼容配置，随包的运行库也来自这一固定版本的依赖集合。Cestbon 通过 libhybris 和自己的 C++ 适配层，在播放器进程内调用原生库。使用时无需启动 wrapper-lite，也不会为它开放本机 HTTP 端口。

## 许可证与版权

Copyright © 2026 hhanworth 与 Cestbon 贡献者。Cestbon 自有源码采用 [GNU 通用公共许可证第 3 版](LICENSE)（`GPL-3.0-only`）。详见[版权声明](COPYRIGHT)。

Cestbon 随附的 Apple Music Android 原生库及其他 Apple 专有二进制组件的版权归 **Apple Inc.** 所有。wrapper-lite 的开源许可证不涵盖这些组件，本项目不授予其再分发权。

其他第三方组件保留各自的许可证与版权声明。安装后可在 `/usr/share/licenses/cestbon/` 和 `/usr/lib/cestbon/apple-runtime/notices/` 查阅随包声明。
