# Giga Grabber
A fast and stable [Mega](https://mega.nz) downloader using Reqwest for HTTP and Iced for the UI. Learn more on [chanchan.dev](https://chanchan.dev/work/giga-grabber).

## Features
- Concurrent downloads with customizable concurrency budget to optimize performance across all file sizes.
- Exponential backoff & timeouts, per-file cancellation & pausing, and other quality of life features.
- A customizable downloads page: hide the columns, controls, and panels you don't need, or turn on live throughput, request, and active-download graphs.
- In the event of a crash or other failure, partial downloads can be resumed with minimal data loss. With Restore downloads on, the app also brings back the download list.
- End-to-end encryption for all downloads.
- Download speeds can exceed 70MB/s on a single worker in ideal conditions.
- Cross-platform support (Windows, macOS, Linux, and Android).
- Simple CLI for downloading files & folders, one link at a time or from a list.
- Links to a single file or folder inside a share download only that item.
- Choose where files are saved, in the settings or with `--output`.
- Downloads continue by themselves when MEGA's bandwidth limit ends.

## CLI Usage
```shell
Usage: giga_grabber.exe [OPTIONS] [URL]...

Arguments:
  [URL]...
          MEGA links to download

Options:
  -i, --input-file <FILE>
          Text file with one MEGA link per line, or - to read from standard input

  -o, --output <DIR>
          Folder to save files in, created when missing (default: downloads)

      --max-workers <MAX_WORKERS>
          Maximum number of concurrent download workers (1-10, default: 10)

      --concurrency-budget <CONCURRENCY_BUDGET>
          Concurrency budget for weighted downloads (1-100, default: 10)

      --max-retries <MAX_RETRIES>
          Maximum number of retry attempts (default: 3)

      --timeout <TIMEOUT>
          Request timeout in seconds (default: 20)

      --max-retry-delay <MAX_RETRY_DELAY>
          Maximum retry delay in seconds (default: 30)

      --min-retry-delay <MIN_RETRY_DELAY>
          Minimum retry delay in seconds (default: 10)

      --proxy-mode <PROXY_MODE>
          Proxy mode: none, single, or random (default: single for one proxy, random for several)

          Possible values:
          - none:   No proxy
          - single: Use a single proxy
          - random: Use a random proxy from the list

      --proxies <PROXIES>
          Proxy URL (can be specified multiple times for random mode)

      --proxy-file <FILE>
          Text file with one proxy per line. An address without a scheme is an HTTP proxy

      --wait-for-quota
          Wait for MEGA's bandwidth limit to end and continue, which can take hours

  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

Blank lines and lines that begin with `#` are skipped in both kinds of file.

The exit code is 0 when every file was downloaded and 1 when any link or file failed or was left unfinished.

## GUI

### Downloads in progress
![Downloads in progress with live throughput, request, and active download graphs](https://chanchan.dev/cdn-cgi/image/width=828,fit=scale-down,format=auto/images/projects/giga-grabber/downloads-graphs-v1.4.1.png)

### Customization and themes
Hide the parts of the downloads page you don't need, choose a layout preset, style the live graphs, and switch between themes.

![Switching graph styles, layout presets, and themes](https://chanchan.dev/images/projects/giga-grabber/customization-demo-v1.4.1.gif)

### Settings
![Graph settings with a live preview](https://chanchan.dev/cdn-cgi/image/width=828,fit=scale-down,format=auto/images/projects/giga-grabber/settings-graphs-v1.4.1.png)

## Where Files Are Kept
The app saves downloads in `Giga Grabber` inside your Downloads folder, unless you choose another folder in the settings. The CLI saves them in `downloads` inside the current directory, unless you use `--output`.

The settings, saved downloads and log are kept in one folder:

| System | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\giga-grabber` |
| macOS | `~/Library/Application Support/giga-grabber` |
| Linux | `~/.local/share/giga-grabber` |

Version 1.5.0 and earlier kept these files in the folder the app was started in. To bring them along, start the new version from that folder the first time. Your downloads then keep going to the same place as before.

## Android
The app needs Android 8 or later on a 64-bit device. Each release from 1.5.3 has an APK to install.

Downloads continue in the background, with a notification that shows how much is left. If the app was swiped away and then loses its connection, open it again to continue.

On Android 11 and later, downloads are saved in `Download/Giga Grabber`. You can choose another folder in the settings, as long as it is inside `Download` or `Documents`, where Android lets apps save files. Before Android 11 they are saved in `Android/data/com.cflmstudios.gigagrabber/files/Download`, which a computer can reach over USB.

Building it needs the Android SDK with NDK 28.2.13676358, a JDK (17 or later), Rust with the targets for the devices you build for, and [cargo-ndk](https://github.com/bbqsrc/cargo-ndk). Set `ANDROID_HOME` to the SDK.

```shell
rustup target add aarch64-linux-android
cargo install cargo-ndk
cd android
./gradlew installDebug -Pabis=arm64-v8a
```

Use `-Pabis=x86_64` and the `x86_64-linux-android` target for an emulator.

## iOS
The iOS app is in development and has no releases yet. Downloads are saved in the app's own folder, which the Files app shows under "On My iPhone".

Downloads continue while you use other apps or the screen is locked. Closing the app in the app switcher stops them until you open it again. With a proxy, downloads only run while the app is open. Files are downloaded in parts, and pausing discards the unfinished ones.

Building it needs a Mac with Xcode and Rust with the targets for the devices you build for.

```shell
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
open ios/GigaGrabber.xcodeproj
```

Xcode also builds the Rust library. To run the app on a device, choose your team under Signing & Capabilities.

## Verify Release Provenance
Release binaries include GitHub Actions build provenance. After downloading a release asset, verify it with the GitHub CLI:

```shell
gh attestation verify --owner chanderlud <filename-or-url>
```

## Contributing
All contributions are welcome.

## Star History
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/star-history/star-history-dark.svg">
  <img alt="Star history chart" src=".github/star-history/star-history-light.svg">
</picture>

## Warnings
- Using proxies or a VPN to bypass Mega's download limit is a violation of their [Terms of Service](https://mega.nz/terms).
- Giga Grabber can use a massive amount of bandwidth. Carefully consider the options you use.
