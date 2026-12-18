# GOLAGOL

GOLAGOL streams a Windows desktop to an Android phone for stereo viewing.

Download **GOLAGOL.exe** and **GOLAGOL.apk** from [Releases](https://github.com/Botsailer/GOLAGOL/releases). The Windows x64 app downloads FFmpeg, Android Platform Tools, and the optional virtual display driver's files from their original publishers on first launch. The app checks each archive's SHA-256 hash. Driver installation is available through the virtual display controls in the app.

## Quick start

1. Download the Windows EXE from the latest release. It includes the matching Android viewer. The standalone APK is for manual installation.
2. Enable USB debugging on your Android 14 or newer phone. Connect a data-capable USB cable and approve this PC on the phone.
3. Run GOLAGOL on Windows. Allow the viewer installation if prompted. Start with desktop mirroring and keep the viewer open.
4. Adjust the picture before putting on the headset. To use a separate desktop, install the virtual display driver from the display controls.

## Adjust sliders with the keyboard

Click the **label** to select a slider without changing its value, or drag the slider. The selected track has an outline.

| Control | Action |
| --- | --- |
| Right or Up | Increase by one step |
| Left or Down | Decrease by one step |
| Tab or Shift+Tab | Move between controls |
| Click the number, type a value, then press Enter | Set an exact value |

For example, one step changes reading zoom by 0.05, image zoom by 0.01, or a pixel offset by 1 px. Picture settings update live. Use **Apply (restart stream)** for stream settings that require a restart.

## Reading in VR

In Picture, choose **Reading preset** for up to 1920 pixels across a mirrored desktop at 60 fps, native phone rendering, 1.8x zoom and moderate sharpening. Adjust **Reading zoom** to enlarge text and **Text sharpness** to control edge contrast. Zero disables the extra texture samples. Face forward, then press **Set current view as center** on the PC or double-tap the phone. Turning your head brings the edges into view. Windows display scaling or editor zoom can increase the source glyph size.

## Phone sound and microphone

The PC mirrors its normal default playback device. In Sound, choose Auto, Speaker, 3.5 mm or Bluetooth. Android may override a preferred route. Check the active route shown in Sound.

Enable **USB phone mic** and approve the phone prompt. If needed, Windows downloads [VB-CABLE](https://vb-audio.com/Cable/), verifies the archive hash and installer signature, and opens setup. Approve installation and restart Windows if requested. Use **CABLE Output** as the microphone in call apps. Keep normal speakers as the Windows output and reserve the cable for the mic. Input prefers a wired headset mic and otherwise uses the built-in mic. Unexpected routes are discarded. Leaving the phone viewer stops capture.

## USB and Wi-Fi

Wireless ADB carries data over Wi-Fi. It shares the same network bandwidth as other Wi-Fi traffic. USB and Wi-Fi provide two independent paths.

| Connection | Video and PC sound | Phone mic |
| --- | --- | --- |
| USB debugging | Yes | Yes |
| Wireless debugging only | Yes | No |
| USB + paired Wi-Fi | Yes, with optional video splitting | Yes, via USB |

For Wi-Fi only, put the phone and PC on the same trusted network. Enable **Developer options > Wireless debugging** and pair the phone with Android Studio using **Pair Devices Using Wi-Fi**. Confirm the wireless device appears in `adb devices`. Internet-only WAN streaming is unsupported.

For both paths, leave wireless debugging enabled and connect USB. Enable **Split large frames across USB + paired Wi-Fi** in Advanced stream settings. With the paired ADB service discovered automatically, video frames of at least 32 KiB send their final quarter over Wi-Fi. Smaller frames, playback and controls stay on USB. Wi-Fi delay can increase frame latency. Turn the option off if USB alone is smoother. Wi-Fi loss may require the next keyframe before video recovers. Wireless ADB alone supports video and playback without the USB mic.

## Release automation

Pushes to any branch build and test the Android app, build the Windows executable, and publish both files together. Builds from branches other than the default branch are marked as prereleases. The EXE embeds the same signed APK offered as a separate download.

GitHub Actions uses `GOLAGOL_KEYSTORE_BASE64` and `GOLAGOL_SIGNING_PASSWORD` in repository Actions secrets. The PKCS#12 key uses the alias `golagol`. Keep a secure backup of the key and use the same key for future updates. Android may require a one-time manual replacement of an existing APK signed with a different key.

## Local builds

Build the APK with `gradlew.bat :app:assembleRelease`. Put the [llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261215) UCRT x64 compiler's `bin` directory on PATH and install the Rust `x86_64-pc-windows-gnullvm` target. Run `desktop\prepare_res.ps1 -ExternalTools` from the project directory, then run `cargo build --release --locked --no-default-features` from `desktop`.
