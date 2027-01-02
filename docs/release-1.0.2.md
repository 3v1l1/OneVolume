## Run OneVolume

Download **OneVolume-1.0.2-x86_64.AppImage**. Close older copies, open Terminal in Downloads and run

```sh
chmod +x OneVolume-1.0.2-x86_64.AppImage
./OneVolume-1.0.2-x86_64.AppImage
```

Choose your regular stereo output and play a video in Brave, Firefox or VLC. Keep the window open. If mounting fails, add `--appimage-extract-and-run`. This build uses system GTK 4, Python 3, PipeWire tools and libraries, and WirePlumber. It targets x86-64 Ubuntu 24.04 and compatible desktops. For a menu installation, download the source tarball and follow the [installation guide](https://github.com/3v1l1/OneVolume/blob/v1.0.2/README.md). The SHA256SUMS release asset covers both downloads.

## Changes

- The launcher can request one stereo reconnect at startup with `--restore-stereo`. The separate `--recover-bluetooth` option handles audio server replacement. Both are off by default. Close calls, recording apps and Sound settings and pause media before using either. The device can disconnect briefly.
- Missing stereo output links get bounded retries. The window suggests the A2DP profile when stereo is unavailable.
- A short silent gap without buffered audio can now preserve the dialogue recovery window for up to two seconds. Quiet opening syllables and sudden changes can still be audible.
- Updated three Rust dependencies. Experimental neural processing remains disabled.

## Test scope

The development AppImage ran on Zorin OS with Brave and VLC. The uninterrupted VLC run recorded zero short reads and dropped frames. An earlier session with manual pauses and toggles had three short reads. The source builds were tested in five Linux containers. The portable launcher was exercised with simulated stereo hardware and PipeWire restarts on Ubuntu.

**Sony SRS-XB100 mono startup recovery is awaiting a physical test.** Previous Bluetooth restart and microphone measurements used earlier builds. Browser calls without a microphone stream can still be processed. Use `--players-only` to exclude browsers.
