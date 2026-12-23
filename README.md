# GOLAGOL

View a Windows desktop on an Android phone in a two-lens headset. GOLAGOL streams one desktop image and draws it once for each eye. Turn your head to read different parts of a magnified desktop. Both eyes see the same content, so the effect is a flat virtual screen without stereoscopic depth.

**[Download for Windows x64](https://github.com/Botsailer/GOLAGOL/releases/latest/download/GOLAGOL.exe)** · [Android APK](https://github.com/Botsailer/GOLAGOL/releases/latest/download/GOLAGOL.apk) · [All releases](https://github.com/Botsailer/GOLAGOL/releases)

## Quick start

1. Download **GOLAGOL.exe**. It includes the matching Android viewer. The viewer requires Android 6.0 (API 23) or newer. Use the standalone APK only if you prefer manual installation.
2. Enable **USB debugging** in Android Developer options. Connect a data-capable USB cable and authorize your PC on the phone.
3. Run the EXE. The release build needs internet access on first launch to download FFmpeg, Android Platform Tools and virtual display driver files. It checks the downloaded archives against pinned SHA-256 hashes.
4. Allow the viewer installation if prompted. Keep it open and start with **Mirror**. For a separate Windows desktop, install the optional virtual display driver from the display controls.
5. Choose **Show entire desktop** to check the fit, or **Reading preset** for larger text. Put on the headset, look straight ahead and click **Set current view as center** on the PC. You can also double-tap the phone to recenter.

## How it works

```text
Windows desktop or virtual display
    │
    ▼
FFmpeg captures the screen and compresses each frame as H.264
    │  Local RTP packets on the PC
    ▼
Rust assembles complete frames and sends them through ADB
    │  USB, paired Wi-Fi, or both
    ▼
Android MediaCodec decodes video into a SurfaceTexture
    │
    ▼
OpenGL ES draws the left and right views using the phone's head position
```

| Component | Technology | What it does |
| --- | --- | --- |
| [Windows controls](desktop/src/main.rs) | Rust, eframe, egui, wgpu | Displays the settings window and sends picture changes to the phone. Serde stores settings as JSON. |
| [Screen capture and encoding](desktop/src/core.rs) | FFmpeg, Windows Graphics Capture, DXGI Desktop Duplication, GDI | Captures a physical or virtual display. Automatic mode prefers Windows Graphics Capture when available. The encoder probes NVIDIA NVENC, AMD AMF and Intel Quick Sync, with software x264 as a fallback. |
| [Device connection](desktop/src/adb.rs) | Android Debug Bridge (ADB), TCP | Detects the phone, installs the viewer and creates reverse tunnels. The viewer connects to a local phone port that ADB forwards to the Windows app. |
| [Android receiver](app/src/main/java/com/example/golagol/StreamClient.kt) | Kotlin, framed video, PCM audio and JSON settings | Reads messages, reuses the video buffer, rejoins split frames and reports playback statistics back to the PC once per second. |
| [Video decoder](app/src/main/java/com/example/golagol/VideoDecoder.kt) | Android MediaCodec, SurfaceTexture | Requests low-latency H.264 decoding. The renderer samples the decoded texture directly, avoiding a full bitmap copy into the Kotlin heap for every frame. |
| [Head tracking](app/src/main/java/com/example/golagol/HeadTracking.kt) | Android SensorManager, game rotation vector or rotation vector | Measures horizontal turns and vertical tilt relative to the centered pose. The phone updates the view locally without waiting for the PC to send a new frame. |
| [Lens rendering](app/src/main/java/com/example/golagol/StereoRenderer.kt) | OpenGL ES 2.0, GLSL | Fits both views around the calibrated lens centers, pans the visible region, corrects distortion and sharpens text. |

The PC uses RTP only for the local handoff from FFmpeg to Rust. The phone receives complete video frames over ADB. The viewer does not require a cloud streaming server.

## USB, Wi-Fi or both

**Wireless ADB runs over Wi-Fi.** USB and Wi-Fi are the two available physical paths. Opening another wireless connection would still share the same radio bandwidth.

| Connection | Video and PC sound | Phone microphone |
| --- | --- | --- |
| USB debugging | Yes | Yes |
| Wireless debugging alone | Yes | No |
| USB + paired wireless debugging | Yes, with optional video splitting | Yes, over USB |

**Wi-Fi only.** Put both devices on the same trusted network. Enable **Developer options → Wireless debugging** and pair the phone using Android Studio's **Pair Devices Using Wi-Fi**. Check that the device appears in `adb devices`. You can then disconnect USB. Internet-only WAN streaming is unsupported.

**USB + Wi-Fi.** Keep USB connected and wireless debugging enabled. In **Advanced stream settings**, select **Split large frames across USB + paired Wi-Fi**. GOLAGOL checks that the discovered wireless device matches the USB phone. For encoded frames of at least 32 KiB, it sends the first 75% over USB and the final 25% over Wi-Fi. Smaller frames, PC sound and controls stay on USB.

The decoder needs both parts before displaying a split frame. A slow Wi-Fi connection can therefore increase latency. If Wi-Fi stalls, GOLAGOL falls back to USB and may wait for the next keyframe to restore the picture. Disable splitting if USB alone feels smoother.

## Reading and head tracking

While streaming, choose **Auto-calibrate text** in Picture. The desktop app uses the phone resolution, lens spacing, offsets and current video dimensions to calculate a reading zoom between 1x and 2.5x. It targets one display pixel per video pixel, resets image stretch and distortion, and keeps your FPS, bitrate and lens positions. Use **Undo calibration** during the same session to restore the previous picture. Recalibrate after changing resolution or lens spacing. The app cannot measure physical lens focus or eyesight.

**Gyro sensitivity X** controls horizontal turns and **Gyro sensitivity Y** controls vertical tilt. At 1x sensitivity, about 28 degrees horizontally or 22 degrees vertically takes you from the center to the pan limit. At 2x, half that movement reaches the limit. The readout estimates video pixels per degree at the current reading zoom. At 1x reading zoom the whole desktop fits, so there is no pan travel.

| Goal | What to change |
| --- | --- |
| See every corner at once | Choose **Show entire desktop**. At 1× the full image fits, so there is no extra area to pan across. |
| Read small text | Choose **Reading preset**. For mirroring, it requests up to 1920 pixels wide, 60 fps and 45 Mbit/s. It enables native phone rendering, 1.5× reading zoom and light sharpening. |
| Reach an edge | Enable **Two lenses** and **Head tracking**, then set **Reading zoom** above 1×. Turn left or right for X and tilt up or down for Y. At full tilt, the view pans a little past the desktop so corner controls move inward from the rim of the lens. A black margin can appear on the outside. |
| Fix a tilted or off-center starting position | Look straight ahead and recenter. Check the live **Head position** X/Y percentages while moving. |
| Fix tall or narrow letters | Use either preset to restore equal horizontal and vertical scale. Both preserve lens spacing, convergence and offsets, and reset rotation, distortion and brightness. |

Each eye uses roughly half the phone's screen width. Fitting a wide desktop into that space can compress fine strokes. Reading zoom shows a smaller part of the desktop using more pixels per letter. When the scale is close to one source pixel per display pixel, the renderer aligns the pixel grids for an unrotated, unstretched view with lens distortion disabled.

If letters are still too small, increase Windows display scaling or the editor's font size. **Text sharpness** boosts edge contrast. Set it to zero to disable the extra texture samples.

### Keyboard controls

Click a slider **label** to select it without changing its value, or drag the slider. The selected track has an outline.

| Control | Action |
| --- | --- |
| Right or Up | Increase by one step |
| Left or Down | Decrease by one step |
| Tab or Shift+Tab | Move between controls |
| Click the number, type a value, then press Enter | Set an exact value |

Picture settings update live. Use **Apply (restart stream)** for stream settings that require a restart.

## Audio and calls

**PC → phone.** [Rust and CPAL](desktop/src/audio.rs) capture the default Windows playback device through WASAPI loopback. The phone plays 16-bit stereo PCM with [Android AudioTrack](app/src/main/java/com/example/golagol/AudioPlayer.kt). In **Sound**, choose Auto, Speaker, 3.5 mm or Bluetooth. Check the active route because Android can override a preference.

**Phone → PC.** Enable **USB phone mic** and approve microphone access on the phone. [Android AudioRecord](app/src/main/java/com/example/golagol/PhoneMic.kt) captures 48 kHz mono audio. A 3.5 mm headset mic takes priority over the built-in mic. The viewer discards audio from unexpected routes, including Bluetooth inputs. Leaving the viewer stops capture.

For calls, keep normal speakers as the default Windows output. GOLAGOL sends the phone mic to [VB-CABLE](https://vb-audio.com/Cable/). Select **CABLE Output** as the microphone in the call app. If the driver is missing, GOLAGOL checks the installer archive hash and setup signature before opening setup. Approve installation and restart Windows if requested.

## Builds and releases

The [GitHub Actions workflow](.github/workflows/release.yml) runs on every branch push. A Windows runner tests the Android app, signs the release APK and builds the Rust EXE with that APK embedded. An Ubuntu runner publishes both files. The default branch produces stable releases. Other branches produce prereleases.

The workflow reads `GOLAGOL_KEYSTORE_BASE64` and `GOLAGOL_SIGNING_PASSWORD` from GitHub Actions secrets. The PKCS#12 key alias is `golagol`. Keep a secure backup of the signing key. Android requires matching signatures for in-place updates. Local builds use debug signing when release credentials are absent.

### Build locally on Windows

Install the Android SDK, a compatible JDK, Rust with target `x86_64-pc-windows-gnullvm` and the [LLVM-MinGW UCRT x64 toolchain](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261215). Add the compiler's `bin` directory to PATH. From the project root in PowerShell, run the following commands.

```powershell
.\gradlew.bat :app:testDebugUnitTest :app:assembleRelease
.\desktop\prepare_res.ps1 -ExternalTools
Push-Location desktop
cargo test --release --locked --no-default-features
cargo build --release --locked --no-default-features
Pop-Location
```

The APK is in `app/build/outputs/apk/release/`. The EXE is in `desktop/target/x86_64-pc-windows-gnullvm/release/`. This build downloads runtime tools on first launch, like the GitHub release.
