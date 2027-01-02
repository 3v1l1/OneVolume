# OneVolume for Linux

OneVolume helps keep dialogue audible and loud scenes more comfortable. Open it, play a video in Firefox or VLC, and use the on-screen button to hear the difference.

## Quick start

[Download the Linux AppImage for x86-64](https://github.com/3v1l1/OneVolume/releases/download/v1.0.2/OneVolume-1.0.2-x86_64.AppImage) · [Release notes and checksums](https://github.com/3v1l1/OneVolume/releases/tag/v1.0.2)

Close any running copy. Right-click the downloaded file, open **Properties → Permissions**, allow it to run as a program, then double-click it. Or open Terminal and run

```sh
cd ~/Downloads &&
chmod +x OneVolume-1.0.2-x86_64.AppImage &&
./OneVolume-1.0.2-x86_64.AppImage
```

[Play a video](#4-play-a-video) once the window opens. If mounting fails, add `--appimage-extract-and-run` to the last command. Delete the AppImage to remove it. It shares the installed app's session logs and requires system GTK 4, Python 3, PipeWire tools and libraries, and WirePlumber. It targets Ubuntu 24.04 and compatible x86-64 desktops.

**Bluetooth stuck in mono?** Close calls, recording apps and Sound settings, pause videos and close OneVolume. Add `--restore-stereo` to the last command to try one reconnect. This can briefly disconnect the speaker. The Sony mono startup test on physical hardware is pending.

## Optional installation in your applications menu

[Download the 1.0.2 source archive](https://github.com/3v1l1/OneVolume/releases/download/v1.0.2/OneVolume-1.0.2-source.tar.gz) and follow steps 1–3. This builds the app locally and may take several minutes. An existing installation can be upgraded the same way.

## 1. Get your computer ready

You need a Linux desktop using PipeWire and WirePlumber for sound. Open **Terminal** from the applications menu. Copy each command into Terminal with **Ctrl+Shift+V**, then press **Enter**.

Choose **only your Linux version** below. The commands install the tools needed to build OneVolume. If asked for your password, type it and press Enter. Nothing may appear as you type. Review the proposed changes before accepting. If the system proposes removing your current sound software, cancel and ask for help.

<details>
<summary>Ubuntu 24.04, Zorin OS based on Ubuntu 24.04, or Debian 13</summary>

```sh
sudo apt update &&
sudo apt install build-essential pkg-config libclang-dev libgtk-4-dev libpipewire-0.3-dev libspa-0.2-dev python3 pipewire-bin wireplumber desktop-file-utils curl
```

</details>

<details>
<summary>openSUSE Tumbleweed</summary>

```sh
sudo zypper install gcc gcc-c++ make pkg-config clang clang-devel 'pkgconfig(gtk4)' 'pkgconfig(libpipewire-0.3)' python3 pipewire-tools wireplumber desktop-file-utils curl
```

</details>

<details>
<summary>Fedora Workstation</summary>

```sh
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config clang-devel gtk4-devel pipewire-devel python3 pipewire-utils wireplumber desktop-file-utils curl
```

</details>

<details>
<summary>Arch Linux</summary>

This command also updates your system. Follow your usual Arch upgrade precautions.

```sh
sudo pacman -Syu --needed base-devel clang gtk4 pipewire wireplumber python desktop-file-utils curl
```

</details>

**Install Rust** if you don't already have a current Rust toolchain. Rust is the software that builds OneVolume. Follow the [official Rust installation instructions](https://rust-lang.org/tools/install/) for Linux, choose the default installation and reopen Terminal. If you already use rustup, you can update with `rustup update stable`.

Check that your terminal can find the tools and connect to your sound system.

```sh
rustc --version && cargo --version && wpctl status
```

You should see two version numbers and a list of audio devices. If a command fails, stop here and see [Troubleshooting](#troubleshooting).

## 2. Extract the download

1. Open **Files → Downloads**.
2. Right-click **OneVolume-1.0.2-source.tar.gz** and choose **Extract Here** or **Extract**.
3. Open the extracted folder. If you see another folder inside, open it until you see **onevolume.py** and **Cargo.toml** together.
4. Right-click an empty space in that folder and choose **Open in Terminal**. If that option is missing, open Terminal, type `cd ` with a space after it, drag the folder into Terminal and press Enter.

## 3. Install OneVolume

Close any open OneVolume window. This replaces an earlier OneVolume installation for your account. Run the following command **without sudo**.

```sh
python3 onevolume.py --install
```

Leave Terminal open while the app builds. It can stay on the same line for several minutes. When you see **Installed OneVolume in the applications menu**, installation is complete. You can close Terminal.

## 4. Play a video

1. Choose your normal speakers or headphones in **Settings → Sound**. Leave **OneVolume Input** alone.
2. Start at a low, comfortable volume. Open **OneVolume** from your applications menu.
3. Play a video in **Firefox** or **VLC**. Look for **Active** and the name of the app.
4. Click **Disable OneVolume** to compare the original sound. Click **Enable OneVolume** to turn levelling back on.

Keep the window open while listening. Close it to stop OneVolume and return to normal playback.

## Troubleshooting

| What you see | What to do |
|---|---|
| “can't open file … onevolume.py” | Repeat step 2. Open Terminal inside the folder containing that file. |
| “command not found” or Rust edition errors | Check step 1, update Rust and reopen Terminal. |
| `wpctl status` fails | Check that ordinary desktop sound works. Run the command from your desktop account without sudo. |
| Installation stopped | Look for the first error. If a build log was created, open `~/.local/state/onevolume-beta/build.log`. |
| No menu icon | Run `~/.local/bin/onevolume-beta` in Terminal. The old filename is kept for upgrades. It launches 1.0.2 after installation. |
| Select stereo output | Pick your physical output in Sound settings. For Bluetooth, select **High Fidelity Playback (A2DP)** if available. Pause calls first. |
| Video plays but OneVolume stays inactive | Try Firefox or VLC with a stereo video. A tab using the microphone can make the whole browser bypass OneVolume. |
| Sound stopped | Close OneVolume, select your speakers again, then resume or reopen the player. |

If you're still stuck, [open an issue](https://github.com/3v1l1/OneVolume/issues/new) with your Linux version, the app you were playing and the exact error. Remove personal paths and private details before sharing logs.

## Remove a menu installation

Close the window, open Terminal and run

```sh
~/.local/bin/onevolume-beta --uninstall
```

This removes the app and its menu entry. It leaves the session reports and separately installed build tools on your computer.

<details>
<summary>Browsers, calls and optional Bluetooth recovery</summary>

OneVolume recognizes Firefox, Brave, Chromium, Google Chrome, VLC, GNOME Videos, Showtime and mpv when their audio streams identify themselves correctly. Multiple processed streams share one volume adjustment.

Microphone use can exclude an entire browser. Listen-only calls and notifications can still sound like ordinary media to OneVolume. For a call, close OneVolume or restart it with browsers excluded for this session.

```sh
~/.local/bin/onevolume-beta --players-only
```

**Already stuck in mono when opening OneVolume?** In builds that list `--restore-stereo` in `--help`, close OneVolume, stop playback and close calls, recording apps and Sound settings. Keep the speaker selected and run

```sh
~/.local/bin/onevolume-beta --restore-stereo
```

This can briefly disconnect the selected Bluetooth device. It checks for Audio Sink support and an idle device before trying once. Check Sound settings for stereo before resuming playback. If the speaker stays disconnected, reconnect it in Bluetooth settings. This startup option requires `pactl` and `bluetoothctl` and is unavailable in v1.0.1.

**Optional Bluetooth recovery** requires `pactl` and `bluetoothctl`. Start with your speaker selected in stereo. Close any existing OneVolume window, then run

```sh
~/.local/bin/onevolume-beta --recover-bluetooth
```

If the audio server restarts, pause playback while OneVolume checks the output. It may briefly disconnect and reconnect the same device once if it returns in mono. Avoid this mode during calls. It is off by default.

To read the most recent session summary after closing OneVolume, run `~/.local/bin/onevolume-beta --report`.

</details>

<details>
<summary>Testing, limitations and developer instructions</summary>

The 1.0.2 build and installation checks passed on Ubuntu 24.04, Debian 13, Fedora, Arch Linux and openSUSE Tumbleweed. These checks run in containers. Real hardware varies.

On an earlier build on openSUSE Tumbleweed with Firefox and a Sony SRS-XB100, the optional recovery mode restored stereo after a PipeWire restart. Stereo was observed after 25.9 seconds including the test wait. Firefox returned to direct stereo when OneVolume closed. This result covers one device and setup.

In a separate test with that speaker, relative microphone measurements agreed with the digital level changes within 0.76 dB across three levels, using seven shared tones. This was an uncalibrated comparison. The 32 ms digital processing delay excludes Bluetooth and speaker delays.

Quiet speech can still start softly after loud scenes. Sudden transitions can briefly sound louder than expected. The limiter controls sample peaks. Keep the listening volume comfortable.

## Development

```sh
python3 -B test_bluetooth.py
python3 -B -m unittest discover -s src/backend/pipewire
cargo test --locked --release
cargo build --locked --release
```

The default feature is dual-probe. Legacy and experimental feature combinations are unqualified. This is a source distribution. Rust dependencies are resolved through Cargo.lock. GTK and PipeWire use system libraries. The project declares Apache-2.0 in Cargo.toml. See LICENSE. Review third-party notices separately before distributing binaries.

## Local release verification

Close OneVolume and VLC and pause other playback. Use the same desktop session as your normal audio setup. Git, Flatpak VLC, a writable Downloads directory, and enough disk space for a clean build are required. Run from the extracted source directory

```sh
python3 verify_release.py
```

The check uses a temporary Git repository and clone, builds in a temporary home, checks the manifest, launches a silent VLC clip and verifies stereo routing before and after stopping the launcher. It removes the temporary install and leaves verification logs in your home directory. The check uses your live PipeWire session and normal Cargo cache. It does not upload or publish anything. This checks routing only. Listening checks and validation on other distributions are separate.

## Optional local measurement

Run `python3 verify_release.py --speech --room` to add the offline speech test and the internal microphone comparison using the temporary executable. The checks use NumPy from ~/onevolume-model-lab/bin/python. Speech uses FFmpeg, the male.ogg and female.ogg fixtures in ~/onevolume-model-lab/test-audio and ~/Downloads/OneVolume-resume-check.wav. Set OV_COMPARE_ROOT to the absolute source directory of 1.0.0 to add matched comparisons. The reference files must match their recorded hashes.

The offline comparison flags a median opening improvement under 3 dB, a regression over 0.5 dB in any opening, first 20 ms loud return RMS above −9 dBFS or a rise over 1 dB in return RMS or peak. These are experimental criteria for these local fixtures, which are not distributed with the source.

The room test uses pactl, parec and pacat. Select internal speakers and the internal mic. Set a comfortable volume and keep it fixed. Type ROOM to consent. Use the speaker mute key when prompted and confirm the speakers are unmuted afterwards. Captures stay in memory. Reports include app names and measurements. The three 56-second runs use ten-second windows, with at least eight shared tones. Run `python3 test_acoustic.py` with NumPy installed for offline timing regressions. This tests relative changes at selected frequencies. It does not measure calibrated SPL or perceived loudness. Failure to establish a reliable microphone path leaves the acoustic result inconclusive.

</details>
