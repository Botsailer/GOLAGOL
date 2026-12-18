# GOLAGOL

GOLAGOL streams a Windows desktop to an Android phone for stereo viewing.

Download **GOLAGOL.exe** and **GOLAGOL.apk** from [Releases](https://github.com/Botsailer/GOLAGOL/releases). The Windows x64 app downloads FFmpeg, Android Platform Tools, and the optional virtual display driver's files from their original publishers on first launch. The app checks each archive's SHA-256 hash. Driver installation is available through the virtual display controls in the app.

## Release automation

Pushes to any branch build and test the Android app, build the Windows executable, and publish both files together. Builds from branches other than the default branch are marked as prereleases. The EXE embeds the same signed APK offered as a separate download.

GitHub Actions uses `GOLAGOL_KEYSTORE_BASE64` and `GOLAGOL_SIGNING_PASSWORD` in repository Actions secrets. The PKCS#12 key uses the alias `golagol`. Keep a secure backup of the key and use the same key for future updates. Android may require a one-time manual replacement of an existing APK signed with a different key.

## Local builds

Build the APK with `gradlew.bat :app:assembleRelease`. Put the [llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261215) UCRT x64 compiler's `bin` directory on PATH and install the Rust `x86_64-pc-windows-gnullvm` target. Run `desktop\prepare_res.ps1 -ExternalTools` from the project directory, then run `cargo build --release --locked --no-default-features` from `desktop`.
