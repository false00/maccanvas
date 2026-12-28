<img src="assets/logo.svg" align="right" width="72" alt="MacCanvas screen-and-canvas logo">

# MacCanvas

**Your Mac, from Windows.** MacCanvas is a lightweight, open-source viewer for
macOS Screen Sharing. Use your Mac's desktop, clipboard, sound, and files without
installing a Mac-side agent or paying for a subscription.

**[Download for Windows](https://github.com/false00/maccanvas/releases/latest)**
· [Get started](#get-started)
· [Report a bug](https://github.com/false00/maccanvas/issues)

[![Windows checks](https://github.com/false00/maccanvas/actions/workflows/ci.yml/badge.svg)](https://github.com/false00/maccanvas/actions/workflows/ci.yml)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/demo-dark.gif">
  <img alt="MacCanvas controlling a remote Mac desktop, toggling reverse scroll direction, collapsing the sidebar, and opening Mission Control" src="docs/images/demo-light.gif">
</picture>

*Live High Performance session from Windows to a Mac mini — toggling reverse
scroll direction, collapsing the sidebar, and opening Mission Control.
MacCanvas follows your Windows light or dark theme.*

## Why MacCanvas?

- **A sharp desktop:** fit a 4K Mac screen to your window without changing the
  Mac's resolution.
- **High Performance streaming:** HEVC/H.265 at up to 30 or 60 FPS, with GPU
  decoding and a bundled software fallback.
- **Familiar input:** keyboard and mouse control, smooth scrolling, and optional
  Ctrl-to-Command shortcuts that preserve Windows word editing.
- **Unobstructed full screen:** HDR-compatible Windows rendering and controls
  that hide until you hover at the top center.
- **Clipboard and files:** Unicode text, images, rich text, and file drag and
  drop in High Performance mode; SSH/SFTP for file browsing.
- **Optional Mac audio:** playback through your Windows speakers, with local
  volume and mute.
- **Easy reconnects:** saved Macs, a last-connection shortcut, and Windows
  Hello approval for saved logins.
- **Useful controls:** adjustable quality, decoding GPU, live traffic/FPS, and
  verified updates from the official releases.

## Get started

### 1. Get the Windows app

Download **MacCanvas-windows-x64.exe** from
[Releases](https://github.com/false00/maccanvas/releases/latest) and run it.
It is portable; no installer is required.
This README follows the current source; release notes describe the features
included in each packaged version.

For Desktop and Start-menu shortcuts, run this in PowerShell as your normal user:

```powershell
irm https://raw.githubusercontent.com/false00/maccanvas/main/install.ps1 | iex
```

**The app is unsigned.** Use the official downloads and
[review the installer](install.ps1) before running it. SHA-256 verification
detects changed downloads; it does not establish publisher trust.

### 2. Enable Screen Sharing on your Mac

Open **System Settings → General → Sharing → Screen Sharing** and allow your
macOS account. Make sure the Windows PC can reach the Mac over your local
network or VPN.

### 3. Connect

Choose **New connection**, enter the Mac's name, host/IP address, and port
(`5900` by default), then select **Mac account** and enter your macOS username
and password. Click **Connect to Mac**.

To save the login, enable **Save login in Credential Manager** before connecting.
Every saved-login use requires Windows Hello; manual login remains available.
The home screen offers your last Mac on later launches. Add another from
**New** in the **Your Macs** sidebar.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/connections-dark.png">
  <img alt="MacCanvas showing saved Macs and the connection workspace" src="docs/images/connections-light.png">
</picture>

*Example connection workspace using demonstration machines.*

**Use a VPN for internet access. Never expose port 5900 publicly.** Standard
VNC screen and input traffic is not encrypted, even with Mac account login.

## Compatibility

| | Requirements |
| --- | --- |
| Windows client | Windows 10/11 x64. Default GPU rendering uses Direct3D 12; the installer needs PowerShell 5.1+. |
| High Performance HEVC | A compatible Apple-silicon Mac on macOS 14 or later, Mac account login, and UDP access on the VNC port and the next port (usually `5900`/`5901`). |
| Standard VNC | A Mac with Screen Sharing enabled. Choose **Auto (lossless VNC)** or another VNC mode in **Quality** for older Macs or networks without HEVC access. |
| Audio and native file drag/drop | High Performance HEVC sessions. File browsing through **Files** uses SSH/SFTP instead. |

For the separate Screen Sharing **VNC password**, choose a VNC mode in Quality
and **VNC password** as the login method; it is not your Mac account password.

HEVC hardware decoding needs a compatible 8-bit 4:4:4 GPU/driver. NVIDIA uses
NVDEC when available; Intel/AMD use Windows Media Foundation and the Windows
HEVC decoder component. Otherwise, the bundled software decoder is used.
NVIDIA and Intel paths have been tested on hardware; AMD hardware remains untested.

Windows HDR can stay enabled. The Mac stream is currently SDR; Windows maps
it into the HDR desktop. This is HDR-display compatibility, not native HDR
video streaming from the Mac.

## Everyday controls

### Full screen

The top-right **Mission Control** and **Exit full screen** controls and the
traffic/FPS overlay hide after three seconds. A ripple at the top center hints
where to find them: pause the pointer there to reveal the controls. They do not
block clicks to the Mac, and opening Mission Control hides the overlay right
away so the Mac's top Spaces bar stays clear.

For multiple monitors, **Keep the pointer on the Mac screen in full screen**
keeps the cursor at the Mac's edges while MacCanvas is in front. It releases
the pointer when you leave the app or drag a Mac file into Explorer.

### Keyboard and scrolling

**Ctrl shortcuts act as Command** makes Ctrl+C/V/F act like Mac Command
shortcuts. **Keep Windows word shortcuts** preserves Ctrl+Left/Right and
Ctrl+Backspace/Delete for word movement and deletion. Its info button explains
the shortcuts and what happens when the option is off.

Use the **Mission Control** button in the toolbar (or full-screen overlay), or
press **Ctrl+Alt+Up**, to open Mission Control on the remote Mac without a
trackpad. High Performance sessions use Apple's native Mission Control command
when the Mac advertises it; standard VNC sends macOS's default `Control+Up`
shortcut.

Scrolling follows Windows mouse settings. Adjust **Mac scroll speed** in the
sidebar from 1% to 500%; 100% matches Windows and **Reset** restores it. Enable
**Reverse scroll direction** directly underneath to flip scroll direction in
MacCanvas without changing Windows or macOS settings. High Performance mode
uses smooth wheel/trackpad gestures when the Mac supports them; standard VNC
uses paced wheel steps.

### Clipboard and files

High Performance sessions share Unicode text, URLs, images, and rich text by
default. Use normal copy/paste shortcuts, or open **Clipboard: On/Off** to
change **Share clipboard with Mac**. Drag files between Finder in MacCanvas
and Windows Explorer.

Standard VNC has opt-in text sharing. **Copy Mac** and **Send Windows** also
provide encrypted Unicode clipboard access through SSH. **Files** browses and
transfers files over SFTP.

For SSH/SFTP, enable **Remote Login** on the Mac and verify its SSH fingerprint.
[Clipboard and file setup, limits, and troubleshooting](docs/sharing.md).

## Picture quality and GPUs

Open **Quality** before or during a connection. The default is **HEVC at up to
60 FPS with adaptive bitrate**. Choose HEVC 30 for lower load, or use the
in-app comparison guide to choose a VNC method.

- **Video decoding:** Automatic follows Windows' GPU choice for MacCanvas;
  Integrated and Dedicated choose the power-saving or high-performance GPU.
  The UI names the GPUs and shows what Windows currently chooses. If the chosen
  GPU cannot decode the stream, decoding falls back to software.
- **Bitrate:** leave HEVC adaptive, or enter a custom Mbps ceiling. It is a
  request to the Mac, not a constant bitrate or strict traffic cap. The separate
  VNC bandwidth target paces screen requests; it does not throttle input or SFTP.
- **Screen size:** smaller Mac screens stay at native size. Enable
  **Enlarge smaller Mac screens to fill the window** to enlarge them instead.
- **Status:** hover over the line beneath the picture for scaling, decoder,
  and settings in use. Idle desktops can correctly show **0 FPS**.

**Apply** reconnects when changing HEVC presets, transports, bitrate ceiling,
or decoding GPU; saved logins require fresh Hello approval. Other VNC changes
apply live. Temporary HEVC connection failures retry automatically;
**Cancel/Disconnect** stops retries.

## Audio

Open the speaker button and choose **Enable audio**. MacCanvas downloads and
verifies an optional AAC converter, reusing the cached component when unchanged.
Enabling/retrying audio reconnects an active HEVC session, with Hello approval
for saved logins.

Volume and mute affect only MacCanvas, not the Mac. No microphone audio is
captured or sent. [Audio component and license](crates/audio-codec-tool/README.md).

## Privacy and logs

Saved passwords stay in Windows Credential Manager, never in profile files.
Every saved-login attempt, including SSH, requires fresh Windows Hello approval.
Cancellation does not read or send the password. Hello is an app approval gate,
not extra encryption of Windows credentials.

Choose **Forget saved login** to remove a credential without deleting the Mac.
Saved logins are tied to their address, port, and login method; forget the login
before changing those details.

Local JSONL logs help diagnose connection, rendering, and transfer problems.
Open the log folder from **About**. Passwords, PINs, keystrokes, clipboard data,
and file contents are never logged. Logs do contain sensitive metadata such as
endpoints and file paths, and are not encrypted or tamper-proof.
[Log locations, retention, diagnostics, and verification](docs/security-logging.md).

## Updates and removal

Use **Check updates** in the sidebar, then **What's new** or **Update & restart**.
Disconnect first; the executable's folder must be writable. The installer
command also updates installed copies.

To uninstall an installed copy, close MacCanvas and run:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/false00/maccanvas/main/install.ps1))) -Uninstall
```

Uninstall removes the app and shortcuts but preserves profiles, credentials,
audio components, and logs. Forget saved logins in the app first if you want
them removed. For a portable copy, delete the executable.

## Build from source

Install rustup, Visual Studio C++ Build Tools, and CMake 3.15+. The repository
pins its Rust toolchain.

```powershell
git clone https://github.com/false00/maccanvas.git
Set-Location maccanvas
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --release --locked
```

The executable is `target\x86_64-pc-windows-msvc\release\maccanvas.exe`.
Use a release build for performance testing. The
[Windows CI workflow](.github/workflows/ci.yml) runs the full test and installer checks.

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
Share only relevant, sanitized log excerpts—never passwords or an entire real log.

If MacCanvas is useful to you, a GitHub star helps other Windows/Mac users find it.

## License and acknowledgments

**Viewer: [AGPL-3.0-or-later](LICENSE).** The optional audio component has separate
[0BSD/Fraunhofer terms](crates/audio-codec-tool/README.md).
[Third-party notices](THIRD_PARTY_NOTICES.txt) are also available with `--licenses`.

Built with Rust and Slint. Protocol references and prior art include
[TigerVNC](https://tigervnc.org/), RealVNC, TightVNC, the original VNC authors,
[iShareScreen](https://github.com/renegadelink/iShareScreen), and
[Moonlight](https://github.com/moonlight-stream/moonlight-qt).
