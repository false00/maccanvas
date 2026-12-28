<img src="assets/logo.svg" align="right" width="72" alt="MacCanvas screen-and-canvas logo">

# MacCanvas

**Your Mac, from Windows.** MacCanvas is an open-source Windows app for macOS
Screen Sharing. Unlike most Windows VNC viewers, it supports Apple's High
Performance mode: HEVC video at up to 60 FPS, Mac audio, a shared clipboard
with images and rich text, and file drag and drop. Intel and older Macs connect
over standard VNC. Nothing to install on the Mac, no sign-up, and no
subscription.

**[Download MacCanvas for Windows](https://github.com/false00/maccanvas/releases/latest/download/MacCanvas-windows-x64.exe)**
(x64, portable, unsigned)
· [Get started](#get-started)
· [User guide](docs/user-guide.md)
· [How it works](#how-it-works)
· [Release notes](https://github.com/false00/maccanvas/releases/latest)

[![Latest release](https://img.shields.io/github/v/release/false00/maccanvas)](https://github.com/false00/maccanvas/releases/latest)
[![Windows checks](https://github.com/false00/maccanvas/actions/workflows/ci.yml/badge.svg)](https://github.com/false00/maccanvas/actions/workflows/ci.yml)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/demo-dark.gif">
  <img alt="MacCanvas on Windows controlling a Mac: scrolling a web page, pasting an image copied on Windows into Notes, then using Mission Control to switch to Terminal and run echo Hello World!" src="docs/images/demo-light.gif">
</picture>

*Live High Performance session from Windows to a Mac mini, shown at 2× speed:
scrolling a page, pasting an image copied on Windows into Notes, then switching
to Terminal through Mission Control. MacCanvas follows your Windows light or
dark theme.*

## Why MacCanvas?

- **High Performance streaming:** HEVC/H.265 at up to 60 FPS, with GPU
  decoding and a bundled software fallback.
- **A sharp desktop:** fit a 4K Mac screen to your window without changing the
  Mac's resolution.
- **Familiar input:** smooth scrolling and optional Ctrl-to-Command shortcuts
  that keep Windows word editing.
- **Unobstructed full screen:** HDR-compatible Windows rendering and controls
  that hide until you hover at the top center.
- **Clipboard and files:** Unicode text, images, rich text, and file drag and
  drop in High Performance mode; SSH/SFTP for file browsing.
- **Optional Mac audio:** playback through your Windows speakers, with local
  volume and mute.
- **Easy reconnects:** saved Macs, a last-connection shortcut, and Windows
  Hello approval for saved logins.
- **Tuning and updates:** quality presets, decoding GPU choice, a live traffic
  and FPS readout, and verified in-app updates.

## Get started

**You need:** a Windows 10/11 x64 PC and a Mac with Screen Sharing turned on,
on the same network or connected through a VPN. The default
[High Performance mode](https://support.apple.com/guide/mac-help/share-the-screen-of-another-mac-mh14066/mac)
also needs an Apple-silicon Mac on macOS 14 or later. Other Macs use standard
VNC; see [Compatibility](#compatibility).

### 1. Install MacCanvas on Windows

Choose one option:

**Option A: portable app.** Download
[MacCanvas-windows-x64.exe](https://github.com/false00/maccanvas/releases/latest/download/MacCanvas-windows-x64.exe)
and run it. There is nothing to install; keep the file wherever you like. To
check the download, run `Get-FileHash .\MacCanvas-windows-x64.exe` in its folder
and compare the result with the SHA-256 shown next to the file on the
[release page](https://github.com/false00/maccanvas/releases/latest).

**Option B: installer with shortcuts.** Run this in PowerShell as your normal
user; administrator rights aren't needed. It uses the installer published with
the latest release:

```powershell
irm https://github.com/false00/maccanvas/releases/latest/download/install.ps1 | iex
```

It downloads the latest release, verifies its SHA-256, installs it to
`%LOCALAPPDATA%\Programs\MacCanvas`, adds Start-menu and Desktop shortcuts,
and opens MacCanvas. Run the same command later to update.

**The app is unsigned**, so Windows may warn you the first time you open a
downloaded copy. If your browser says the file isn't commonly downloaded,
choose to keep it. If **Windows protected your PC** appears, select
**More info**, then **Run anyway**. Only do this for files from the
[official releases](https://github.com/false00/maccanvas/releases), and
[review the installer](install.ps1) before running it.

<details>
<summary>Installer options</summary>

Run the installer as a script block to pass options, for example:

```powershell
& ([scriptblock]::Create((irm https://github.com/false00/maccanvas/releases/latest/download/install.ps1))) -NoShortcut -NoLaunch
```

| Option | Effect |
| --- | --- |
| `-Version vX.Y.Z` | Install a specific release instead of the latest. |
| `-InstallDirectory <path>` | Use another local folder that is empty or holds an earlier MacCanvas install. Pass it again to update or uninstall that copy. |
| `-NoShortcut` | Don't create Start-menu or Desktop shortcuts. |
| `-NoLaunch` | Don't open MacCanvas after installing. |
| `-Uninstall` | Remove an installed copy; see [Updates and removal](#updates-and-removal). |

</details>

### 2. Turn on Screen Sharing on your Mac

1. On the Mac, open **System Settings → General → Sharing**. On macOS 12 and
   earlier, open **System Preferences → Sharing**.
2. If **Remote Management** is on, turn it off. macOS can't run it and Screen
   Sharing at the same time.
3. Turn on **Screen Sharing**, then make sure your macOS account is allowed
   under **Allow access for**. On macOS 13 and later, this setting is behind the
   Info (ⓘ) button next to Screen Sharing.
4. The same panel shows the Mac's address, such as `vnc://192.168.1.20`. In
   MacCanvas, enter only the IP address or name, without `vnc://`.

The Windows PC must be able to reach the Mac over your local network or a VPN.
Names ending in `.local` only work on the same local network, so use the Mac's
IP address over a VPN.

### 3. Connect

In MacCanvas, choose **New connection**. Enter a name for the Mac, its host or
IP address, and port `5900` (the default). Keep **Mac account** as the login
method, enter your macOS username and password, and click **Connect to Mac**.

**Intel Mac, macOS 13 or earlier, or no UDP access to the Mac?** Open
**Quality** and choose **Auto (lossless VNC)** before connecting.

To save the login, turn on **Save login in Credential Manager** before
connecting. On later launches, the home screen offers to reconnect to your last
Mac. Add more Macs with **New** or **Add a Mac** in the **Your Macs** sidebar.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/connections-dark.png">
  <img alt="MacCanvas showing saved Macs and the Reconnect screen" src="docs/images/connections-light.png">
</picture>

*Saved Macs and the Reconnect screen, using demonstration machines.*

**To connect over the internet, use a VPN. Never expose port 5900 publicly.**
Standard VNC screen and input traffic is not encrypted, even with Mac account
login.

## Compatibility

| | Requirements |
| --- | --- |
| Windows client | Windows 10/11 x64. Default GPU rendering uses Direct3D 12; the installer needs PowerShell 5.1+. |
| High Performance HEVC | A compatible Apple-silicon Mac on macOS 14 or later, Mac account login, and UDP access on the VNC port and the next port (usually `5900`/`5901`). |
| Standard VNC | A Mac with Screen Sharing enabled. Choose **Auto (lossless VNC)** or another VNC mode in **Quality** for older Macs or networks without HEVC access. |
| Audio and native file drag/drop | High Performance HEVC sessions. File browsing through **Files** uses SSH/SFTP instead. |

To sign in with a Screen Sharing VNC password instead of your Mac account,
choose a VNC mode in **Quality** and **VNC password** as the login method.

Hardware HEVC decoding needs a GPU and driver that handle 8-bit 4:4:4 HEVC:
NVDEC on NVIDIA, or Media Foundation with the Windows HEVC decoder component on
Intel and AMD. Otherwise MacCanvas uses its bundled software decoder. NVIDIA and
Intel have been tested on real hardware; AMD hasn't been tested yet.

Windows HDR can stay on. The Mac's stream is SDR, and Windows maps it into the
HDR desktop.

## Using MacCanvas

The [user guide](docs/user-guide.md) covers full screen, keyboard and scrolling,
clipboard and file transfer, picture quality and GPU choice, and audio. A few
tips:

- Press **Ctrl+Alt+Up** to open Mission Control on the Mac.
- Open **Quality** to switch between HEVC and VNC modes, set a bitrate ceiling,
  or pick the GPU that decodes video.
- Choose **Enable audio** from the speaker button to hear the Mac.
- For SFTP file browsing, turn on **Remote Login** on the Mac.

## Privacy and your data

Saved passwords stay in Windows Credential Manager, and MacCanvas asks for
Windows Hello every time it uses one. Logs stay on your PC and never include
passwords, PINs, keystrokes, clipboard contents, or file contents. They do
include connection details such as addresses and file paths, so sanitize
excerpts before sharing them. See the
[user guide](docs/user-guide.md#saved-logins-and-windows-hello) and the
[security log reference](docs/security-logging.md) for details.

### Where your data is stored

| What | Location |
| --- | --- |
| Settings and saved Macs | `%LOCALAPPDATA%\MacCanvas\settings.json` |
| Logs | `%USERPROFILE%\.maccanvas\log.json`, with older logs archived as `.jsonl` files in the same folder |
| Saved passwords | Windows Credential Manager, as `MacCanvas/profile/…` generic credentials |
| Optional audio component | `%LOCALAPPDATA%\MacCanvas\components\audio` |
| Installed app (installer only) | `%LOCALAPPDATA%\Programs\MacCanvas` |

To open a folder, paste its path into the File Explorer address bar or the Run
dialog (Win+R). For logs, you can also use **About → Open log folder**. Despite
its `.json` extension, `log.json` holds one JSON record per line. If you start
MacCanvas with `--data-dir <folder>`, settings and logs are kept in that folder
instead, with logs under `<folder>\audit`.

## Updates and removal

Use **Check updates** in the sidebar, then **What's new** to read the release
notes or **Update & restart** to install. Disconnect first, and make sure the
app's folder is writable. Running the installer command again also updates an
installed copy. These docs follow the latest source; the
[release notes](https://github.com/false00/maccanvas/releases) list what each
version includes.

To uninstall an installed copy, close MacCanvas and run:

```powershell
& ([scriptblock]::Create((irm https://github.com/false00/maccanvas/releases/latest/download/install.ps1))) -Uninstall
```

Uninstalling removes the app and its shortcuts and keeps your settings, saved
logins, audio component, and logs. For a portable copy, delete the `.exe`.

To remove all MacCanvas data as well, first choose **Forget saved login** for
each saved Mac, then delete the `%LOCALAPPDATA%\MacCanvas` and
`%USERPROFILE%\.maccanvas` folders. See
[Where your data is stored](#where-your-data-is-stored) for what each one holds.

## How it works

MacCanvas is written in Rust. Its [Slint](https://slint.dev) UI renders through
wgpu on Direct3D 12.

- **High Performance mode** implements Apple's protocol, ported to Rust from
  [iShareScreen](https://github.com/renegadelink/iShareScreen). Control
  messages use an encrypted connection, and HEVC video and AAC-ELD audio arrive
  over UDP as SRTP (AES-256 with HMAC-SHA1).
- **Standard VNC** implements RFB with ZRLE, Tight, Hextile, Zlib, and other
  encodings, plus Mac account and VNC password login.
- **Video decoding** uses NVDEC on NVIDIA GPUs and Media Foundation with
  Direct3D 11 on Intel and AMD. If the GPU decoder fails, even mid-session,
  MacCanvas switches to its bundled libde265 software decoder.
- **Audio** from the Mac is decoded by an optional converter built on
  Fraunhofer FDK AAC and played through WASAPI.
- **Clipboard and file transfer** use Apple's pasteboard and file-transfer
  messages in High Performance mode. SSH and SFTP, via russh, power the
  **Files** browser and the encrypted clipboard buttons used with standard VNC.
- **Credentials** stay in Windows Credential Manager, and a local, hash-chained
  JSONL audit log records security-relevant events.

### Design decisions

- **No silent downgrade.** If High Performance mode can't start, MacCanvas
  says why and leaves the switch to standard VNC, whose screen and input
  traffic is unencrypted, up to you.
- **Windows Hello on every saved-login use.** MacCanvas reads a saved password
  only after Hello approves that connection, so nobody can reconnect through
  MacCanvas without it. The password itself is a normal Credential Manager
  entry, which other programs running as you can read.
- **Pinned SSH host keys, with no override.** A changed host key blocks the
  connection before any password is sent, and there's no "connect anyway"
  option.
- **The audio codec stays separate.** FDK AAC has its own license terms, so its
  converter ships as a separate download that MacCanvas fetches only when you
  enable audio. MacCanvas verifies its SHA-256 before running it and runs it in
  its own process inside a Windows job object with a memory limit.
- **Releases come only from CI.** GitHub Actions builds, tests, and publishes
  every release. The installer and the in-app updater check each download's
  size and SHA-256 against GitHub's published digest before replacing anything.

## Build from source

Install Git, rustup, Visual Studio Build Tools with the **Desktop development
with C++** workload, and CMake 3.15+. The repository pins its Rust toolchain.

```powershell
git clone https://github.com/false00/maccanvas.git
Set-Location maccanvas
cargo build --release --locked
```

The executable is `target\x86_64-pc-windows-msvc\release\maccanvas.exe`.
Use a release build for performance testing.

Before opening a pull request, run the tests and lints:

```powershell
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
```

The [Windows CI workflow](.github/workflows/ci.yml) runs the full test and installer checks.

<details>
<summary>Reuse the official audio component in a source build</summary>

With GitHub CLI installed, run this before building to reuse the verified audio
component when its inputs are unchanged:

```powershell
$audio = .\scripts\Prepare-AudioComponent.ps1
$env:MACCANVAS_AUDIO_COMPONENT = $audio.Path
$env:MACCANVAS_AUDIO_COMPONENT_SHA256 = $audio.Sha256
```

</details>

## Feedback and contributing

[Bug reports and feature ideas](https://github.com/false00/maccanvas/issues)
and [pull requests](https://github.com/false00/maccanvas/pulls) are welcome.
For a useful bug report, include reproduction steps, Windows/macOS
versions, stream mode, GPU choice, and whether Windows HDR is enabled.
Share only relevant, sanitized log excerpts. Never share passwords or an entire real log.

If MacCanvas is useful to you, a GitHub star helps other Windows/Mac users find it.

## License and acknowledgments

**Viewer: [AGPL-3.0-or-later](LICENSE).** The optional audio component has separate
[0BSD/Fraunhofer terms](crates/audio-codec-tool/README.md).
[Third-party notices](THIRD_PARTY_NOTICES.txt) are also available with `--licenses`.

Built with Rust and Slint. Protocol references and prior art include
[TigerVNC](https://tigervnc.org/), RealVNC, TightVNC, the original VNC authors,
[iShareScreen](https://github.com/renegadelink/iShareScreen), and
[Moonlight](https://github.com/moonlight-stream/moonlight-qt).
