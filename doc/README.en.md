<div align="center">

<img src="../packaging/cestbon.png" width="112" alt="Cestbon’s black monkey mascot">

# Cestbon · 怡宝

[简体中文](../README.md) · **English**

**Play your local collection and Apple Music in one queue on Linux.**

[Install](#install) · [Player and lyrics](#listen) · [Apple Music and DRM](#apple-music) · [Account safety](#safety) · [Credits](#credits)

<img src="../docs/assets/artist.webp" width="1000" alt="Miriam Yeung’s artist page with a video header, top songs and a floating playback bar">

<sub>Some artist pages feature a short video. Turn on Reduce Motion to show a still image instead.</sub>

</div>

<a id="install"></a>

## Install on Linux

Download the package for your distribution and its matching `.sha256` file from [GitHub Releases](https://github.com/hhanworth/Cestbon/releases). Both packages are for 64-bit Intel and AMD processors. Sign in to GitHub with an account that has access if the repository is private.

Run the commands for your distribution in the download directory. The first command checks the download. Continue only if it prints `OK`. The packages are unsigned, so download them from a source you trust.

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

### First launch

Search for **Cestbon** or **怡宝** in your application menu, or run `cestbon` as your regular user. Both packages include the Android native libraries and the libhybris compatibility layer. You can sign in from the app without an Android device, emulator or separate wrapper service.

- **Play local music offline.** Open a track from your file manager or choose a music folder in Settings. Supported formats include FLAC, MP3, WAV, AAC and ALAC.
- **Connect Apple Music.** Select **登录 Apple Music** (Sign in to Apple Music) in the lower left and follow the verification prompts. You can browse and search while your library syncs. Playing full subscription tracks requires an active subscription.
- **Choose an audio output.** Go to **设置 → 播放 → 声音输出** (Settings → Playback → Audio Output). Select **跟随系统** (Follow System) to switch to headphones when you change the default device on your desktop.

<details>
<summary>Desktop requirements, updates and removal</summary>

Cestbon uses PipeWire for audio and XDG Desktop Portal for the file picker. Use the portal backend for your desktop. The development setup runs Arch Linux x86_64 with niri 26.04 on Wayland, PipeWire 1.6.12, WirePlumber 0.5.19 and FFmpeg 9.1.

**Manual updates.** Quit Cestbon, download the new package and checksum, then repeat the installation steps with the new filenames. Use this method on Ubuntu and for private GitHub releases.

**In-app updates on Arch Linux.** For public releases, choose **设置 → 高级 → 检查更新** (Settings → Advanced → Check for Updates) or use the application menu. Cestbon checks GitHub Releases only when you ask. Review the release notes and select Download Update. You can check progress or cancel the download from the same menu. Cestbon verifies the file size, SHA-256 digest, package name, version and architecture before installation. Authorize and Install uses polkit to approve a single `pkexec pacman -U` operation. You need `polkit` and a running desktop authentication agent. No persistent root service is required. Restart Cestbon after installation.

**Uninstall.** Run `sudo pacman -R cestbon` on Arch or `sudo apt remove cestbon` on Ubuntu. Your music, preferences and session data stay in your home directory. Sign out in the app first if you want to clear your session.

</details>

<a id="listen"></a>

## Player and lyrics

### Liquid Glass

As you scroll through New, album artwork shows through the playback bar behind the controls. Turn on Reduce Transparency or use software rendering for a solid background.

<p align="center"><img src="../docs/assets/glass.webp" width="900" alt="Album covers scrolling behind the translucent playback bar"></p>

### Sing along with synced lyrics

Select the lyrics button on the playback bar to open the lyrics panel. Expand Now Playing to follow each word as it lights up. Word timing and translations depend on the track.

<p align="center"><img src="../docs/assets/lyrics.webp" width="1000" alt="Now Playing with album art and lossless controls on the left and synced lyrics on the right"></p>

For local tracks, put the lyrics file beside the audio file and use the same base name, such as `Song.flac` and `Song.lrc` or `Song.ttml`. You can also select a lyrics file manually or use embedded lyrics.

### Queue and radio

Use Play Next to slip a song into the middle of an album. With **∞ Autoplay** enabled, tracks you queue yourself play before recommendations. Song-based stations play in the app. Live broadcasts and full episodes open on the Apple Music website after you confirm.

<details>
<summary>See Radio in light mode</summary>

<img src="../docs/assets/radio.webp" width="1000" alt="Radio recommendations and recent episodes, with library navigation on the left">

</details>

<a id="apple-music"></a>

## How Apple Music works

**Browsing and search.** Cestbon queries Apple Music’s web catalog for songs, artists, albums and public playlists. The New and Radio sections also draw on Apple Music’s website and catalog APIs. You can browse public content without signing in.

**Sign-in and library sync.** The bundled Android libraries handle sign-in and two-factor authentication. Cestbon uses the authorized session with the Apple Music web API to sync your library, recommendations and recently played tracks. Marking favorites, creating playlists and adding songs to playlists also updates your Apple Music account. Cestbon requests word-synced lyrics first and falls back to the native lyrics service when needed.

**Subscription playback and DRM.** The native libraries request track resources and a [FairPlay](https://developer.apple.com/streaming/fps/) playback license from Apple. Cestbon selects an audio track and reads the stream segments. The native libraries handle protected audio within the authorized session. Local and streamed tracks share the same audio output. Region, subscription and licensing restrictions may prevent playback even when a track appears in search. The offline cache lets you browse your library. Cestbon does not download subscription tracks for offline listening or export keys.

**Audio quality.** The default Lossless setting prefers ALAC up to 24-bit/48 kHz. Hi-Res Lossless raises the limit to 24-bit/192 kHz. High Quality uses AAC, which is also the fallback when no suitable ALAC track is available. Select the lossless badge on the playback bar to see the track’s actual format. Bluetooth codecs and system resampling can affect what reaches your headphones.

<a id="safety"></a>

## Before you sign in

**Cestbon is an unofficial client.** Your password and verification code pass through Cestbon’s local sign-in form and the bundled native libraries. Sign in only if you trust the package source. Local playback and public catalog browsing work without an account.

- **Who handles my credentials?** The native libraries authenticate directly with Apple. Cestbon does not write your password to its configuration or library database, and sign-in requests do not pass through a project server. The closed-source libraries run with the same permissions as the app. This repository alone cannot verify their internal behavior.
- **Why did Apple report a new device?** Cestbon generates a device identifier locally. Apple may recognize the session as an Android client and ask for additional verification. Changes to Apple’s web or native interfaces may temporarily interrupt sign-in or playback.
- **What happens when I sign out?** Closing the window keeps your session for next time. Signing out in the app clears the current session and your personal cloud library cache. The device identifier, general artwork cache, local playback history and search history are stored separately.

<details>
<summary>Where does Cestbon store my data?</summary>

The default paths follow the XDG directory settings. When reporting problems, leave out raw account directories, tokens, full request headers and screenshots containing personal information.

- `~/.config/cestbon/config.toml` stores your music folder, appearance, audio quality and device preferences.
- `~/.local/share/cestbon/library.sqlite3` stores the local index, queue, playback history and search history.
- `~/.local/state/cestbon/` stores the device identifier, account session and cloud library snapshots.
- `~/.cache/cestbon/` stores artwork, public pages and web player credentials.

</details>

<a id="credits"></a>

## Credits

<img src="../docs/assets/headphones.webp" alt="Cestbon’s monkey wearing headphones" width="110" align="right">

- WorldObservationLog’s [wrapper-lite](https://github.com/WorldObservationLog/wrapper/tree/lite), [libhybris](https://github.com/libhybris/libhybris) and the Android Open Source Project provide the foundation for native API support, library loading and compatibility.
- [Slint](https://slint.dev/), [FemtoVG](https://github.com/femtovg/femtovg) and [Softbuffer](https://github.com/rust-windowing/softbuffer) power the interface, glass effects and software rendering.
- [Symphonia](https://github.com/pdeljanov/Symphonia) decodes audio, Lofty reads tags and Rubato handles resampling. [CPAL](https://github.com/RustAudio/cpal) and [PipeWire](https://pipewire.org/) handle audio output. FFmpeg decodes video for animated backgrounds and artwork.
- Tokio, Reqwest, SQLite and zbus support background tasks, networking, the library database and desktop media controls.
- Cestbon uses Android interface declarations, device compatibility settings and runtime dependencies from a [pinned wrapper-lite revision](https://github.com/SyngUp/wrapper/tree/bf6543eea84a9759db2343c53508b9bb7f970b3c). It calls the native libraries in the player process through libhybris and its own C++ adapter. You do not need to start wrapper-lite or expose a local HTTP port for it.

## License and copyright

Copyright © 2026 hhanworth and the Cestbon contributors. Cestbon’s original source code is licensed under the [GNU General Public License, version 3 only](../LICENSE) (`GPL-3.0-only`). See the [copyright notice](../COPYRIGHT).

The bundled Apple Music for Android libraries and other proprietary Apple binaries are copyright **Apple Inc.** The wrapper-lite open-source license does not cover these components. Cestbon grants no right to redistribute them.

Other third-party components retain their respective licenses and copyright notices. After installation, see `/usr/share/licenses/cestbon/` and `/usr/lib/cestbon/apple-runtime/notices/`.
