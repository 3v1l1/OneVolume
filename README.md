# OneVolume 1.0.1

OneVolume adjusts stereo playback levels for selected Linux browsers and video players. Start it from the applications menu, then play media. Use the switch to compare levels. Close the window to exit. Keep your usual speakers or headphones selected as the system output.

**Source release for Linux.** Earlier AppImages, their SHA256SUMS file and the legacy Flatpak manifest belong to older builds. Use the Python launcher for 1.0.1.

## Install from source

Use a running Linux desktop with PipeWire, WirePlumber, GTK 4, Python 3.10+, a Rust toolchain supporting edition 2024 and the locked dependencies, Cargo, a C compiler, pkg-config, libclang, and development headers for GTK 4, PipeWire and SPA. The commands pw-dump, pw-metadata and wpctl must be available. The initial Cargo build may need network access. No model download is required.

Close any existing OneVolume window. In the extracted source directory run as your regular desktop user

```sh
python3 onevolume.py --install
~/.local/bin/onevolume-beta
```

The launcher keeps the previous installation paths for upgrades. It sets the live routing environment. Running the raw Cargo binary alone leaves routing inactive. Installation builds locally, tests the default configuration and installs a menu entry named OneVolume. The existing beta installation is replaced on upgrade. Back it up first if you want to retain it.

## Report and remove

After closing the window, use either command as needed

```sh
~/.local/bin/onevolume-beta --report
~/.local/bin/onevolume-beta --uninstall
```

Uninstall keeps session reports in the XDG state directory, normally ~/.local/state/onevolume-beta. Logs can contain application names and local paths. Review before sharing.

## What changed in 1.0.1

The Zorin OS test build passed 70 Python and 82 Rust tests with one Rust test ignored. A clean local clone installed in a temporary home, routed Flatpak VLC through OneVolume and returned it to direct stereo on exit.

Before the latest recovery adjustment, on 36 matched speech pairs, median recovery to within 2 dB below the input improved from 240 ms to 70 ms. The first 100 ms improved by a median 5.4 dB. **18 of 36 openings still measured more than 1 dB below input.** In 48 loud returns, the highest first-20-ms RMS was −10.34 dBFS. These offline measurements apply to the test material.

### Dialogue after loud scenes

At 48 kHz, when at least 2.5 ms of additional stereo audio is already queued, OneVolume checks for a quiet opening after sustained loud audio. It briefly blends back toward the original signal before peak limiting. It falls back to normal processing when the preview is unavailable. This responds to signal levels and can also affect music.

In offline replays of two voices at two levels, three gaps and three block sizes, all 36 openings stayed within 1 dB below input over the first 100 ms. Worst attenuation fell from 0.77 to 0.57 dB and median recovery to within 2 dB below input improved from 40 to 20 ms. In two synthetic sets used during development, 191 of 192 openings met the same 1 dB target. One missed by 0.011 dB. These results apply to the test clips. Actual movies, music and other voices may behave differently.

- Positive gain is bounded using each block’s original level and peak. Entering bypass resets the processor. Quiet passages can temporarily recover up to 12 dB of attenuation towards unity, with a faster rise than the normal controller. Listen for pumping, abrupt changes and the opening syllables of speech. This rule applies to music too.
- For calls without a microphone stream, close the app and run `~/.local/bin/onevolume-beta --players-only`. This session excludes all supported browsers including video tabs. Ordinary launches retain browser processing.
- After worker exit 70 the launcher checks for a new PipeWire server for up to 15 seconds. It reopens only with a different server cookie, WirePlumber and a supported output. It allows at most three automatic relaunches per minute and preserves `--players-only`. It skips recovery after a reported disable or intentional close. A player may need separate recovery.
- Queue reports count refills within 100 ms, later refills and a pending refill. The missing frame total counts the deficit on the first short pull of each episode. These counts cannot establish audibility or replace listening.

## Scope and limitations

- Previous engine tests used Zorin OS, PipeWire 1.0.5, WirePlumber 0.4.17, Brave, Flatpak VLC, built-in speakers and wired headphones. Firefox, Chrome and Chromium are also eligible. Real calls, other Bluetooth hardware and other browser configurations require separate testing.
- A matching microphone capture can bypass the whole browser, including a muted track. Listen-only calls and notifications can look like media. Disable processing for calls if in doubt. Discord desktop is outside the allowlist.
- Unsupported streams manually moved to OneVolume Input may be released. Avoid choosing that virtual input as the system default. Ambiguous outputs can cause the app to exit. Multiple processed streams share gain.
- Quiet dialogue may start softly after loud audio. Sudden loud transitions, including after re-enabling or leaving bypass, may briefly sound louder than expected. The limiter targets sample peaks, with no true-peak guarantee.
- If playback stops after an audio server restart, resume or reopen the player. If automatic recovery times out, reopen OneVolume. A watchdog exit also requires relaunch. Use the launcher rather than starting multiple raw binaries.
- On the earlier build, the measured digital monitor delay was 42.67 ms. Device delay and acoustic output were not measured. An eight-hour silent test recorded zero dropped frames, one paused route sample and 160 short reads. Of these, 156 were near transitions, three clustered in two consecutive reports and one lacked context. Audible continuity was not tested.

## Optional Bluetooth recovery

For a Bluetooth speaker that returns in mono after a PipeWire restart, start OneVolume with the speaker already selected in stereo. Install `pactl` and `bluetoothctl` for this optional mode.

```sh
~/.local/bin/onevolume-beta --recover-bluetooth
```

This opts in for one launch. After a server replacement, the launcher waits 15 seconds, checks twice one second apart, and attempts a single disconnect and A2DP reconnect only if the same Bluetooth device is still the default and is now mono. It skips detected capture, call and active playback streams. Keep playback paused while waiting. A reconnect interrupts the device and can change its available microphone profile. Avoid this option during calls. The checks cannot prevent a call starting during a reconnect. The launcher does not set the default output or force a device change on a normal launch.

### Tested speaker setup

On openSUSE Tumbleweed with PipeWire 1.6.12, WirePlumber 0.5.21, Firefox and a Sony SRS-XB100, a device-specific prototype restored stereo after a server restart. The general option above uses the launch-time default instead of a saved device address. Hardware validation of the general option is pending.

In one paired playback test, seven of eight tones met the microphone quality checks at all three levels. The laptop microphone measured relative changes of +18.76, +17.18 and +7.79 dB. Digital changes on those tones were +18.00, +16.53 and +7.53 dB. A microphone startup overload ended within 0.25 seconds and was excluded during warm-up. These are relative changes for that setup, not calibrated sound pressure levels or perceived loudness.

The digital path from OneVolume input to the Bluetooth monitor measured 32 ms across ten markers. The median delays to the laptop mic were 283.52 ms from the direct output monitor and 325.35 ms from OneVolume input on separate runs. The difference includes variations in Bluetooth buffering and capture timing.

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
