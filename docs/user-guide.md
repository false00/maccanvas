# MacCanvas user guide

Day-to-day use of MacCanvas. To install it and make your first connection, see
[Get started](../README.md#get-started) in the README.

- [Full screen](#full-screen)
- [Keyboard and scrolling](#keyboard-and-scrolling)
- [Clipboard and files](#clipboard-and-files)
- [Picture quality and GPUs](#picture-quality-and-gpus)
- [Audio](#audio)
- [Saved logins and Windows Hello](#saved-logins-and-windows-hello)
- [Logs](#logs)

## Full screen

The top-right **Mission Control** and **Exit full screen** controls and the
traffic/FPS overlay hide after three seconds. A ripple at the top center hints
where to find them: pause the pointer there to reveal the controls. They don't
block clicks to the Mac, and opening Mission Control hides the overlay right
away so the Mac's top Spaces bar stays clear.

For multiple monitors, **Keep the pointer on the Mac screen in full screen**
keeps the cursor at the Mac's edges while MacCanvas is in front. It releases
the pointer when you leave the app or drag a Mac file into Explorer.

## Keyboard and scrolling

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

## Clipboard and files

High Performance sessions share Unicode text, URLs, images, and rich text by
default. Use normal copy/paste shortcuts, or open **Clipboard: On/Off** to
change **Share clipboard with Mac**. Drag files between Finder in MacCanvas
and Windows Explorer.

Standard VNC has opt-in text sharing. **Copy Mac** and **Send Windows** also
provide encrypted Unicode clipboard access through SSH. **Files** browses and
transfers files over SFTP.

For SSH/SFTP, enable **Remote Login** on the Mac and verify its SSH fingerprint.
See [Clipboard and files](sharing.md) for setup, limits, and troubleshooting.

## Picture quality and GPUs

Open **Quality** before or during a connection. The default is HEVC at up to
60 FPS with adaptive bitrate. Choose HEVC 30 for lower load, or use the in-app
comparison guide to choose a VNC method.

- **Video decoding:** Automatic follows Windows' GPU choice for MacCanvas;
  Integrated and Dedicated choose the power-saving or high-performance GPU.
  The UI names the GPUs and shows what Windows currently chooses. If the chosen
  GPU can't decode the stream, MacCanvas decodes it in software.
- **Bitrate:** leave HEVC adaptive, or enter a maximum in Mbps. MacCanvas
  passes it to the Mac as a target, and actual traffic can vary. The separate
  VNC bandwidth target paces screen updates and doesn't affect input or SFTP.
- **Screen size:** smaller Mac screens stay at native size. Enable
  **Enlarge smaller Mac screens to fill the window** to enlarge them instead.
- **Status:** hover over the line under the picture to see scaling, decoder,
  and active settings. An idle Mac shows **0 FPS** because nothing on screen
  is changing.

**Apply** reconnects when you change HEVC presets, transports, the bitrate
ceiling, or the decoding GPU; saved logins need a fresh Hello approval. Other
VNC changes apply live. Temporary HEVC connection failures retry automatically;
**Cancel** or **Disconnect** stops retrying.

## Audio

Open the speaker button and choose **Enable audio**. MacCanvas downloads and
verifies an optional AAC converter, and reuses the cached copy while it's
unchanged. Enabling or retrying audio reconnects an active HEVC session, with
Hello approval for saved logins.

Volume and mute change only MacCanvas's playback; the Mac's own volume stays
as it is. MacCanvas never captures or sends microphone audio. See
[Audio component and license](../crates/audio-codec-tool/README.md).

## Saved logins and Windows Hello

Saved passwords are stored in Windows Credential Manager, never in MacCanvas's
settings file. Every saved-login use, including SSH, needs a fresh Windows Hello
approval. If you cancel Hello, the password is never read or sent. Hello
controls when MacCanvas may use a password; the credential itself is protected
by Windows Credential Manager as usual.

Choose **Forget saved login** to remove a credential without deleting the Mac.
Saved logins are tied to their address, port, and login method, so forget the
login before changing those details.

## Logs

MacCanvas keeps local JSONL logs to help diagnose connection, rendering, and
transfer problems. Open the folder from **About → Open log folder**. Passwords,
PINs, keystrokes, clipboard contents, and file contents are never logged. Logs
do record sensitive metadata such as addresses and file paths. They're stored
unencrypted, and software running under your account can read or change them.

See [where your data is stored](../README.md#where-your-data-is-stored) for
file locations, and the [security log reference](security-logging.md) for
retention, diagnostics, and verification.
