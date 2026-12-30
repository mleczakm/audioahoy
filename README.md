# AudioAhoy & GrajTam

[![AudioAhoy — stream audio between devices over Wi-Fi](brands/audioahoy/github.jpg)](https://mleczakm.github.io/aplikacje/audioahoy/)

Listen to your laptop on headphones paired with your phone, or use your phone as a microphone for your computer. AudioAhoy sends encrypted audio directly over your local network. No account or server required.

[Getting started](https://mleczakm.github.io/aplikacje/audioahoy/) · [GrajTam po polsku](https://mleczakm.github.io/aplikacje/grajtam/) · [Build from source](#build) · [Brand assets](branding/)

| | Sends system sound | Sends microphone | Plays received sound | Acts as a microphone for other apps |
|---|---|---|---|---|
| Linux (PipeWire or PulseAudio) | Yes, optionally muting the computer | Yes | Yes | Yes, built in |
| Windows 10+ | Yes, no driver needed | Yes | Yes | With [VB-CABLE](https://vb-audio.com/Cable/) |
| macOS 14.6+ | Yes, no driver needed | Yes | Yes | With [BlackHole](https://existential.audio/blackhole/) |
| Any browser, including iPhone | No | Yes | Yes | No |
| Android 9+ | Android 10+, if the other app allows it | Yes | Yes | No |

**GrajTam** to polskie wydanie tej samej aplikacji. Możesz połączyć GrajTam na telefonie z AudioAhoy na komputerze i odwrotnie. [Instrukcja po polsku](https://mleczakm.github.io/aplikacje/grajtam/) · [Odtwarzacz w przeglądarce](https://mleczakm.github.io/aplikacje/grajtam/app/)

## Language

Change **Language** at the top of the desktop or Android app at any time. Both editions include English, Polish, German, Spanish, French, Italian and Brazilian Portuguese. AudioAhoy starts in English and GrajTam in Polish. Your choice is saved separately for each app. The desktop QR link suggests the current language to the web player.

Wybierz **Język** u góry okna lub ekranu telefonu. Zmiana języka nie wymaga ponownego łączenia ani instalowania drugiego wydania.

## Use it

1. Open AudioAhoy on both devices. On the one that has the sound, turn on **Others can listen to**.
2. On the other, pick the device from the list and press **Connect**.

**iPhone, or any phone without the app:** on the computer, click **Show QR code** and scan it with the phone's camera. The link opens a [web app](https://mleczakm.github.io/aplikacje/audioahoy/app/) that you can add to the home screen. The sound still goes straight from the computer to the phone.

**Phone as a microphone:** on the computer, turn on **Others can send sound here** and pick the virtual microphone (Linux), BlackHole (Mac) or CABLE Input (Windows). On the phone, turn on **Send it this phone's sound**, turn off listening, and connect. Then choose "AudioAhoy-Microphone", BlackHole or CABLE Output in your call app.

**Over USB:** turn on USB tethering on the phone and type the computer's address by hand. This gives the lowest and steadiest delay.

If devices don't find each other, type the address. Guest Wi-Fi networks often block devices from talking to each other. The firewall must allow UDP port 48800, and 48801 for browsers.

## Moving around and losing Wi-Fi

A connection belongs to the two devices, not to their addresses. When either address changes, or both do, they find each other again on the local network and carry on.

- **Moving between mesh points:** choose the **Roaming** delay to hear no gap. It keeps three seconds of sound in reserve and fills in what was missed. With the other settings, sound pauses until the phone is back online.
- **Leaving and coming back:** after more than a minute away, AudioAhoy reconnects by itself when the device rejoins, even at a new address. Keep the app running.
- **Several computers:** your phone remembers the ones you have connected to. If the one you're listening to goes to sleep or is turned off, the phone moves to another that is awake, usually within 5 to 10 seconds. It never leaves a computer that still answers, even if that computer changes its address or the other one starts up later. Turn this off with **If it goes away, switch to another one I've used**.
- Both devices must be on the same local network. Some mesh systems put guests or 2.4 GHz devices on a separate one.

## When sound devices misbehave

There is no refresh button, because AudioAhoy does that itself. It reopens the sound device when you switch outputs, headphones disconnect, the sound server restarts, the computer wakes from sleep, or a device freezes without reporting an error. Sound is usually back within one to four seconds.

## Sound quality

- Lossless PCM at 16-bit/44.1 kHz, 24-bit/48 kHz or 24-bit/96 kHz, or Opus from 96 to 320 kbps.
- Lost packets are requested again, and usually arrive before they are needed. Any that don't are concealed.
- The buffer adapts to the network. **Low** starts near 12 ms, **Balanced** near 30 ms and **Stable** near 130 ms, plus the delay of the sound hardware itself. Bluetooth headphones add their own 100-250 ms.
- The two sound cards never run at exactly the same speed. AudioAhoy corrects for this by resampling very slightly, so what arrives is lossless but the final output is not bit-for-bit identical.

## Security

AudioAhoy is made for networks you trust, such as your home.

- **Nothing is shared until you turn it on.** After that, any device on the local network can connect without a code. Connections from outside it are refused.
- **On a network you share with others**, turn on **Ask for a code**. The code is checked with SPAKE2, so it can't be worked out from recorded traffic, and a device stops answering after ten failed attempts in a minute.
- **Audio is always encrypted**, with ChaCha20-Poly1305 between apps and DTLS to browsers. Without a code, encryption between apps protects against someone recording the traffic, but not against someone posing as the other device.
- **Browsers** need the QR link. It holds a secret token and the computer's certificate fingerprint, so a web page can't connect without it. Treat the link like a key. **Replace** makes a new one.

Device names and addresses are visible on the local network. The code has not had an outside security review, so don't expose the ports to the internet.

## Install

Choose **AudioAhoy** (English) or **GrajTam** (Polish). The apps share a protocol and version but have independent settings and update identities. Install the same brand for future updates. Users of the previous SoundFerry development builds should pair again.

Check [Releases](https://github.com/mleczakm/audioahoy/releases) for packages. If none are available yet, [build from source](#build).

- **Arch, Manjaro:** `sudo pacman -U audioahoy-*.pkg.tar.zst`
- **Debian, Ubuntu, Mint:** `sudo apt install ./audioahoy_*.deb`
- **Fedora, openSUSE:** `sudo dnf install ./audioahoy-*.rpm`, or `sudo zypper install --allow-unsigned-rpm ./audioahoy-*.rpm`
- **Other Linux:** unpack the archive and run `./install.sh`.
- **Windows:** run the setup file, or unpack the portable zip. It isn't signed, so Windows may show a warning: choose More info, then Run anyway. Allow it through the firewall on private networks when asked.
- **Mac:** open the `.dmg` and drag the app to Applications. It isn't notarized by Apple, so the first time you must allow it under System Settings > Privacy & Security.
- **Android:** open the `.apk` and allow installing from that source.

## Command line

```
audioahoy host --share system --play mic
audioahoy connect 192.168.1.20 --latency low
audioahoy --help
```

## Build

AudioAhoy is the default desktop distribution. Export `BRAND=grajtam` for GrajTam (PowerShell `$env:BRAND="grajtam"`). The internal Cargo target is still `soundferry`. Packaging maps it to the selected CLI name. The installers require Python 3 to render their metadata. Android builds both variants, or choose `assembleAudioahoyRelease` or `assembleGrajtamRelease` for one.

| | Command | Needs |
|---|---|---|
| Linux | `packaging/linux/build.sh` | Rust 1.95+, [nfpm](https://nfpm.goreleaser.com) for the packages |
| Windows | `cargo build --release -p soundferry` | Rust, Visual Studio Build Tools |
| Mac | `packaging/macos/build.sh` | Rust, Xcode command line tools |
| Android | `cd android && ./gradlew assembleRelease` | Rust with Android targets, `cargo install cargo-ndk`, JDK 17, SDK 35, NDK 27.2 |
| Tests | `cargo test --release -p soundferry-core` | Rust |

CI checks both distributions. A single release tag builds both brands from the same commit. To release, set the version in `Cargo.toml`, then push a matching tag:

```
git tag v0.1.0 && git push origin v0.1.0
```

Or create a release with that new tag on the GitHub website. Either way, that builds every package, test-installs the Linux and Windows ones, and adds them to the GitHub release.

### Android signing

On the maintainer’s Mac or Linux machine, run `python3 packaging/android/setup.py` from the persistent clone of `mleczakm/audioahoy`. It needs JDK 17+, Python 3, Git and GitHub CLI signed in with permissions to manage Actions secrets and run workflows. The command creates a single release key in the ignored `.android-signing/` directory, uploads four Actions secrets via standard input, then requests a one-time rebuild of the two test-signed v0.1.0 APKs. Back up the entire private directory separately in encrypted storage. Never commit it, share it or remove it with `git clean -x`.

Releases require `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD`. Both APK signatures are verified before upload. The manual rebuild uses the original source commit and updates only the two APKs, checksums and signing note. Regular tag builds still produce all platforms. Pull-request checks use a disposable key and publish nothing.

## Known limits

- **Windows:** nothing is sent while the computer is silent, so the receiver may count a gap when sound starts again.
- **Mac:** if the current output device also has a microphone, as many USB headsets do, its system sound can't be captured directly. AudioAhoy says so instead of sending the microphone. Use BlackHole or another output.
- **Android:** apps can forbid recording, and most paid music and video apps do. Phone calls can't be captured.
- Stereo only.

## Layout

- `core/`: network protocol, encryption, codecs, jitter buffer, resampler, and `web.rs` for browsers
- `desktop/`: window, command line, Linux, Mac and Windows audio
- `android/`: Kotlin app and `native/`, its Rust audio layer
