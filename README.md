<img src="assets/logo.svg" align="right" width="72" alt="MacCanvas screen-and-canvas logo">

# MacCanvas

A lightweight Windows viewer for macOS Screen Sharing.
One portable viewer. No extra DLLs or subscription.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/connections-dark.png">
  <img alt="MacCanvas showing saved Macs and the connection workspace" src="docs/images/connections-light.png">
</picture>

*The app follows the Windows theme. Screenshot uses demonstration machines.*

## Features

- **Sharp scaling:** fit a 4K desktop to your screen without changing the Mac's resolution.
- **Visible cursor:** keep your normal Windows pointer and accessibility size.
- **Easy connections:** searchable Mac list, quick connect, and an animated, collapsible sidebar.
- **Protected logins:** Windows Credential Manager storage; **Windows Hello is mandatory for every saved login**. Saved passwords cannot be displayed.
- **Live statistics:** animated download/upload history, automatic kbps/Mbps units, and an optional FPS counter.
- **HEVC performance modes:** Apple's H.265 stream at up to 30 or 60 FPS, with encrypted control/video, a custom bitrate ceiling, GPU decoding on the GPU Windows chooses or the integrated or dedicated GPU you pick, and a bundled native fallback.
- **Mac audio:** optional HEVC-session playback through your Windows output, with local volume and mute controls.
- **Quality controls:** lossless VNC and JPEG options, maximum update rate, and a VNC bandwidth target, with an in-app comparison guide.
- **Familiar controls:** mouse, keyboard, smooth Windows-sensitive scrolling with an adjustable Mac scroll speed, full screen, and optional Ctrl-to-Command shortcuts that keep Windows word editing.
- **Glass-inspired appearance:** black/charcoal in dark mode, Apple-style whites and grays in light mode, and system-blue controls. Follows Windows appearance preferences.
- **Easy updates:** checks the official release on launch and prompts before a verified, one-click update and restart.
- **Clipboard and files:** text, links, images, rich text, and file drag and drop in High Performance mode, plus opt-in VNC text sharing and verified SFTP transfers.
- **Local security audit:** structured JSONL evidence, process ancestry, connection history, and file-transfer receipts.

## Install

**Windows 10/11 x64**, PowerShell 5.1+. Run as your normal user:

```powershell
irm https://raw.githubusercontent.com/false00/maccanvas/main/install.ps1 | iex
```

Run the same command to update. The installer verifies SHA-256 digests and creates
Desktop and Start-menu shortcuts. Installed copies repair missing or outdated shortcuts
on launch, including after an in-app update. Use `-NoShortcut` to skip both.
Prefer portable? Download `MacCanvas-windows-x64.exe`
from [Releases](https://github.com/false00/maccanvas/releases/latest) and run it.

When a newer version is available, choose **What's new** to read its release
notes, then **Update & restart** or **Later**.
Disconnect first if a Mac session is active. The app verifies the download and
updates its own executable without changing saved Macs or credentials.
Its folder must be writable. **Check updates** in the sidebar retries the check;
the installer command remains available for manual updates.

**Unsigned application:** only run downloads and remote scripts you trust.
[Read the installer](install.ps1) first. Checksums do not establish publisher trust
or bypass Windows application-control policies.

## Connect

1. On the Mac, enable **System Settings → General → Sharing → Screen Sharing**
   and allow your macOS account.
2. Select **New connection** on your first launch, or **New** in the **Your Macs**
   sidebar. Enter the Mac's name, IP/VPN address, and port `5900`.
3. Choose **Mac account** and enter its username/password. Select **Connect to Mac**.
4. To reconnect with Hello, enable **Save login in Credential Manager**.
   Credentials are saved only after a successful login.

The home screen remembers the last Mac you successfully connected to, even
after restarting MacCanvas. **Reconnect** uses its saved login with fresh
Windows Hello approval. Without a saved login, **Sign in to connect** opens that
Mac's details in the sidebar so you can enter your login. Existing settings
without connection history use the most recently added saved Mac. **New
connection** appears here only when no Macs are saved; you can always add
another Mac from the sidebar.

A cold connection retries transient network/startup failures up to three times,
after 1, 2, and 4 seconds. Startup retries reuse the credentials from the same
Windows Hello approval, without prompting again. **Cancel** stops retries.
Authentication failures, denied Hello consent, and security-audit failures are
not retried; an exhausted connection still shows its final error.

**VNC password** is for the separate password configured in Screen Sharing,
not the Mac account password; select a lossless VNC mode in **Quality** to use it.
If necessary, use your macOS short username.

Use a VPN for internet access. **Never expose port 5900 publicly.** Standard
Mac VNC screen and input traffic is not encrypted, even with Mac account login.

## Full screen

Entering and leaving full screen changes the layout immediately, preserving
the picture instead of animating the sidebar across it. Ordinary sidebar
toggles still animate.

Windows HDR can stay enabled. MacCanvas uses Direct3D 12 presentation through
Windows' desktop compositor rather than legacy OpenGL fullscreen presentation.
The current Mac stream is still SDR, 8-bit HEVC or VNC: Windows maps it into the
HDR desktop. This is HDR-display compatibility, not native 10-bit HDR video
streaming from the Mac. Idle viewing remains demand-driven.

The **Exit full screen** button and bandwidth/FPS display hide after three
seconds away from the exit button and the reveal area. Just before they hide,
water-drop ripples spread from the top center of the screen, below the camera.
Rest the pointer there for a moment to slide the controls back; passing through
on the way across the Mac's menu bar doesn't reveal them. The ripples hold still
when Windows animations are off, and neither they nor the reveal area block
clicks to the Mac.

With several monitors, enable **Keep the pointer on the Mac screen in full
screen** in the sidebar so the pointer can't slip onto another monitor at the
Mac's screen edges, Dock, or hot corners. It applies only while MacCanvas is in
front in full screen, and it lets go while you drag a Mac file out to Explorer.

## Scrolling

Each mouse-wheel notch follows **Lines to scroll at a time** in Windows
**Settings → Bluetooth & devices → Mouse**; **One screen at a time** sends a
20-line burst. If the Mac scrolls too far or not far enough, drag the
**Mac scroll speed** slider in the sidebar or type an exact percentage from 1%
to 500% (100% matches Windows; **Reset** returns to it). It applies immediately
to standard VNC and High Performance sessions without changing scrolling in
other Windows apps.

In High Performance sessions, MacCanvas uses the Mac's own precise scrolling
when the Mac offers it: each wheel notch glides over about a tenth of a second,
and precision-touchpad scrolling reaches Mac apps as a trackpad gesture.
Standard VNC, and Macs without precise scrolling, receive evenly paced wheel
steps instead.

## Keyboard

With **Ctrl shortcuts act as Command** enabled, Ctrl shortcuts such as Ctrl+C,
Ctrl+V, and Ctrl+F reach the Mac as Command shortcuts. **Keep Windows word
shortcuts**, beneath it in the sidebar, keeps word editing as in Windows:
Ctrl+Left/Right move by word, and Ctrl+Backspace/Delete delete a word, because
MacCanvas sends Option for those keys, exactly as Alt does. Add Shift to select
by word. Clear it to send Command for those keys too. Select the info button
next to it for a list of these shortcuts and what they do when the option is off.

## Quality and statistics

Open **Quality** before or during a connection. The default is **HEVC / H.265
at up to 60 FPS**, with adaptive bitrate. Existing saved choices are preserved.

The line beneath the Mac's screen says how large the Mac's screen appears, such
as "Mac screen 3840 × 2160, scaled to 50%", and how the picture arrives, such as
"HEVC video up to 60 FPS, decoded by Intel(R) UHD Graphics". Hover over it for
details and the settings in use. Before you connect, it lists the settings the
next connection will use.

A Mac screen smaller than the window stays at its native size for the sharpest
picture. To fill the window instead, for example a 1080p Mac on a high-DPI
Windows display, enable **Enlarge smaller Mac screens to fill the window**.

Methods are listed in recommended order: **HEVC 60, HEVC 30, Auto, ZRLE, Tight,
Tight + JPEG, Hextile, Zlib, Raw, RRE, CoRRE**, with CopyRect available for VNC.
The in-app guide explains CPU cost, image quality, and illustrative
bandwidth ranges. The Mac can choose a fallback or ignore compression hints.
Choose **30 FPS** for lower decoding load or **60 FPS** for smoother motion.
HEVC uses **Mac account** login and needs a compatible Apple-silicon Mac
running macOS 14 or later and UDP access on the VNC port and the next port
(normally `5900` and `5901`). It shares the physical desktop without changing
the Mac's resolution or installing a Mac helper. Native CPU decoding is bundled;
no Windows codec extension is required.

The HEVC presets request different frame-rate ceilings, not fixed bitrates.
Actual FPS depends on the Mac, network, and Windows decoding capacity. The VNC
compression/JPEG and request-bandwidth controls do not apply to HEVC.

For HEVC, enable **Use a manual HEVC bitrate ceiling** and enter any custom
**Mbps** value, such as `0.5`, `25`, or `125.5`. Uncheck it to restore adaptive
defaults. The value is saved and advertised to the Mac for all video network
profiles; it does not change audio bitrate. The wire range is 1 bit/s through
4,294,967,295 bit/s (`0.000001` through `4294.967295` Mbps), with no preset-only
or 60 Mbps application limit. This requests an encoder ceiling, not constant
traffic or a strict packet-level cap: static content uses less bandwidth, bursts
can exceed the average, and the Mac may clamp or reject unsupported rates.

### Client graphics support

| Client GPU | HEVC 4:4:4 decoding | Requirements and verification |
| --- | --- | --- |
| Selected NVIDIA GPU | NVDEC preferred; same-adapter D3D11 fallback | Compatible 8-bit 4:4:4 driver; verified on an RTX 4090 Laptop GPU. No CUDA toolkit required. |
| Intel integrated or discrete GPU | D3D11 through Windows Media Foundation | Compatible 4:4:4 driver and the Windows HEVC decoder component; real 4K pixels and recovery verified on Intel UHD Graphics. |
| AMD integrated or discrete GPU | The same vendor-neutral D3D11 path | Compatible 4:4:4 driver and the Windows HEVC decoder component. Selection/fallback is tested; physical AMD hardware has not been tested for this release. |
| Missing/unsupported hardware decoder | Bundled libde265 CPU fallback | No Windows codec component is required for software decoding; GPU composition/scaling remains available where supported. |

Integrated-only systems are supported; a discrete GPU is not required. **Video
decoding** in **Quality** chooses the GPU that decodes HEVC:

- **Automatic** (the default) follows **Windows' GPU selection** for MacCanvas,
  rather than forcing the discrete GPU or preferring a GPU vendor. Change it in
  **Windows Settings > System > Display > Graphics** (Let Windows decide, Power
  saving, or High performance), then restart MacCanvas.
- **Integrated GPU** uses the GPU Windows ranks for power saving, normally the
  one built into the processor.
- **Dedicated GPU** uses the GPU Windows ranks for high performance, normally a
  separate graphics card.

The list names the GPU each choice uses and says which GPU Windows currently
chooses; on a PC with one GPU, every choice uses it. Both hardware backends use
the chosen adapter; if it cannot decode the stream, the bundled software decoder
is used instead of silently switching to another GPU.
Hardware decoding is selected only when the adapter supports the stream format, and D3D11
output must remain decoder-bound AYUV 4:4:4 rather than silently dropping chroma.
HEVC60 is a ceiling, not a 60 FPS guarantee: older GPUs/CPUs, 4K, and slower links
may benefit from the HEVC30 preset. Run `--video-info` to inspect the installed
adapters and decoder components; actual stream negotiation can still fall back.

**Apply** reconnects the current Mac automatically when switching transports or
HEVC presets, or changing the HEVC bitrate ceiling or decoding GPU; saved logins require fresh
Windows Hello approval. Other quality changes apply live. H.264 playback is not supported.

An idle HEVC desktop can remain connected at 0 FPS, including when video resumes
after a long pause. Periodic video-port keepalives preserve the UDP/NAT path even
when no new pictures are sent. After an established HEVC session suffers a network/control
interruption or an unrecoverable picture stall, MacCanvas retries continuously,
waiting 1, 2, 4, 8, 16, then at most 30 seconds between attempts. **Cancel** or
**Disconnect** stops retries. Each new saved-login reconnect requires Windows Hello;
its startup retries reuse that approval. Declining consent, authentication failures,
and security-audit failures stop retries rather than repeatedly prompting or
bypassing the security gate.

A bandwidth target paces screen requests; **it is not a guaranteed bitrate cap**.
Bursts can exceed it. Keyboard and mouse input are not throttled.
Traffic measures VNC, HEVC/audio SRTP, and SSH payloads, excluding TCP/UDP/VPN overhead and update checks. FPS counts unique desktop
images submitted for display, not monitor refreshes; idle screens can read 0 FPS.

## Audio

Open the **speaker button** and choose **Enable audio**. The app downloads and
verifies a small, separately licensed AAC converter from the matching official
release. Audio works with compatible **HEVC / H.265** sessions; ordinary VNC
does not carry sound. Enabling or retrying sound reconnects an active HEVC
session automatically, with fresh Hello approval for saved logins.

Viewer-only releases reuse the same verified audio converter, so an installed
component remains available after updating MacCanvas. A new audio download is
needed only when the converter component itself changes or is not installed.
Cached converters remain SHA-256 verified; old copies are not accepted as a
substitute for a genuinely changed component.

Playback follows your Windows output device. Volume and mute are local to
MacCanvas; they do not change the Mac's volume. No microphone audio is captured
or sent. Audio content is never written to logs or media files.

The optional converter uses standard LOAS/WAVE pipes, not a linked viewer codec.
[Source and separate license terms](crates/audio-codec-tool/README.md).

## Clipboard and files

In a High Performance session, the clipboard is shared through Apple's encrypted
Screen Sharing connection by default. Copy and paste with Ctrl+C and Ctrl+V in
the Mac window as usual. Both directions support Unicode text, URLs, PNG images,
and RTF in apps that provide or accept those formats. The toolbar shows
**Clipboard: On** or **Off**; to keep the clipboards separate, open it and clear
**Share clipboard with Mac**. The choice is remembered for all Macs. In a narrow
window, toolbar buttons show only their icons; hover over one for its name.

For a standard VNC session, click **Copy Mac** to open the Clipboard panel and
enable optional VNC text sharing. Standard VNC supports Latin-1. Unicode
requires a negotiated UTF-8 extension. **Copy Mac** and **Send Windows** in a
standard VNC session also provide encrypted Unicode text access over SSH.
The first action opens
**Clipboard** for SSH authentication; after connecting, the panel closes and
the requested action runs. Later actions reuse the connection without a dialog.
**Send Windows** updates the Mac clipboard; use Ctrl+V in the Mac app to paste.
With **Ctrl shortcuts act as Command** enabled, Ctrl+F, Ctrl+C, and Ctrl+V
send the corresponding Mac Command shortcuts while the remote desktop is focused.
Use **Files** for SFTP file transfers. The standard VNC clipboard panel and Files
share a single SSH connection. Closing either panel keeps that connection open.

For SSH, enable **Remote Login** in the Mac's Sharing settings and verify the SSH
fingerprint before trusting a new Mac. Saved Mac logins require fresh Windows Hello approval.

Send or receive single files without overwriting existing files. Uploads are
SHA-256 checked by reading them back before the final file is created.
In High Performance mode, drag a file from Explorer onto the Mac desktop or
an open Finder folder in MacCanvas. To download, drag a file from Finder out
of MacCanvas and drop it into a Windows Explorer folder.
[Setup and compatibility](docs/sharing.md).

## Saved-login privacy

Passwords never enter profile files or a saved-password display field.
Every [saved-login attempt](docs/images/saved-login.png), including SSH, requires a fresh Hello approval.
If Hello is unavailable or cancelled, the app neither reads nor sends the saved password.
SSH verifies the host key before requesting Hello.
You may instead enter credentials manually; this does not unlock the saved login.
Unsaved credentials stay in zeroizing process memory only while connected, so
stream-mode changes can reconnect without saving them. Disconnecting clears them.

Delete a Mac in the app, or choose **Forget saved login** on its locked login,
to remove its saved credential. Saved logins are tied to their original address;
forget the login to change a Mac's address, port, or login method. Hello is an
app approval gate, not extra vault encryption: other software running as your
Windows user may access generic Windows credentials.

## Security logging

`~\.maccanvas\log.json` is **JSONL: one JSON record per line**.
Open its folder from **About**.

Local evidence includes executable hashes, build details, Windows identity, parent-process
ancestry, network endpoints, Hello/authentication outcomes, updates, and file-transfer
paths, sizes, and SHA-256 receipts. Logs have per-user Windows permissions and bounded rotation.
Passwords, PINs, keystrokes, clipboard contents, and file contents are never logged.

Logs contain sensitive metadata and are **not encrypted or tamper-proof**.
[Logging, retention, and integrity verification](docs/security-logging.md).

## Remove

Close MacCanvas, then:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/false00/maccanvas/main/install.ps1))) -Uninstall
```

The managed application and its Desktop and Start-menu shortcuts are removed. Profiles, credentials, downloaded audio components, and audit logs are
preserved; delete saved Macs, or forget their saved logins, in the app first to
remove their logins.
For a portable copy, delete the executable.

## Build and credits

Install rustup, Visual Studio C++ Build Tools, and CMake 3.15+, then:

```powershell
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --release --locked
```

The pinned toolchain builds `target\x86_64-pc-windows-msvc\release\maccanvas.exe`.
Rust + Slint with Direct3D 12 GPU rendering, NVIDIA NVDEC or cross-vendor D3D11 decoding on
the chosen GPU for supported 8-bit HEVC 4:4:4 streams, a bundled libde265 software
fallback, and static Microsoft C runtime. D3D11 decoding uses the installed
Windows HEVC decoder component; NVIDIA NVDEC does not need it or a CUDA toolkit.
Windows releases are built and tested in GitHub Actions.

Check clipboard-button focus, pressed appearance, and separate action counts
without touching either clipboard or connecting to a Mac:

```powershell
cargo test --example clipboard_buttons --locked
cargo run --example clipboard_buttons --locked
```

To reuse the official audio converter in a source build, run this before the
Cargo commands above (requires GitHub CLI). Changed converter inputs select a
fresh source build instead:

```powershell
$audio = .\scripts\Prepare-AudioComponent.ps1
$env:MACCANVAS_AUDIO_COMPONENT = $audio.Path
$env:MACCANVAS_AUDIO_COMPONENT_SHA256 = $audio.Sha256
```

Inspect adapter and decoder capabilities without connecting:

```powershell
cargo run --release -- --video-info
```

Its `gpu_choices` section names the GPU Windows chooses for MacCanvas and the
integrated and dedicated GPUs that **Video decoding** can select.

For fallback testing, set `$env:MACCANVAS_VIDEO_DECODER = 'software'` before
launching; remove it with `Remove-Item Env:MACCANVAS_VIDEO_DECODER` to return to
automatic selection. `SLINT_BACKEND=winit-software` selects software UI rendering.
`SLINT_BACKEND=winit-femtovg` selects legacy OpenGL for diagnostics; it can
reproduce fullscreen flicker on HDR displays and is not the default.
Use `MACCANVAS_VIDEO_DECODER=d3d11` to test the Intel/AMD-first D3D11 path on a
hybrid system, or `MACCANVAS_VIDEO_DECODER=nvdec` to test NVIDIA NVDEC only.
These are explicit diagnostic overrides that take precedence over **Video
decoding** in Quality; unset the variable or use `auto` to follow that choice.
GPU decoding and color conversion use NVDEC or D3D11, followed by a readback for
the Slint GPU renderer. Direct D3D11/OpenGL texture sharing is experimental and
disabled by default after failing live presentation testing; it can be requested
with `MACCANVAS_GPU_PRESENTATION=shared` and `SLINT_BACKEND=winit-femtovg` for
diagnostics only. Unsupported streams
or hardware decode errors fall back to libde265. HEVC frames use a bounded
latest-frame pacer, and cached Mac cursor shapes are drawn locally.

Protocol references and prior art: [TigerVNC](https://tigervnc.org/),
RealVNC, TightVNC, the original VNC authors, and
[iShareScreen](https://github.com/renegadelink/iShareScreen) for Apple's
High Performance protocol implementation. Low-latency client rendering patterns
were informed by [Moonlight](https://github.com/moonlight-stream/moonlight-qt).

**Viewer: AGPL-3.0-or-later.** The optional audio converter has separate
[0BSD/Fraunhofer terms](crates/audio-codec-tool/README.md).
Dependency credits: [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)
or `--licenses`.
