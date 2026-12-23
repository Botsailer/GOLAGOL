package com.example.golagol

import android.graphics.Color
import android.hardware.SensorManager
import android.opengl.EGL14
import android.opengl.GLSurfaceView
import android.os.Build
import android.os.Bundle
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.Surface
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONObject
import kotlin.math.roundToInt
import javax.microedition.khronos.egl.EGL10
import javax.microedition.khronos.egl.EGLConfig
import javax.microedition.khronos.egl.EGLDisplay

/**
 * Full-screen stereo viewer. The phone just displays; the PC drives every setting
 * (lens spacing, scale, offsets, distortion, …) over the same USB connection.
 */
class MainActivity : ComponentActivity(), StreamClient.Listener {

    private lateinit var glView: GLSurfaceView
    private lateinit var status: TextView
    private lateinit var renderer: StereoRenderer
    private lateinit var headTracking: HeadTracking
    private lateinit var gestures: GestureDetector
    @Volatile private var session = ""
    @Volatile private var mic: PhoneMic? = null
    private var requestedSession: String? = null
    private var approved = false
    private var askingPermission = false
    private var denied = false
    private var prompt: android.app.AlertDialog? = null
    private val micPermission = registerForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()
    ) { granted ->
        askingPermission = false
        denied = !granted
        approved = granted
        if (granted) requestedSession?.let { updateMic(true, it) }
        else if (!shouldShowRequestPermissionRationale(android.Manifest.permission.RECORD_AUDIO)) {
            android.app.AlertDialog.Builder(this).setMessage(R.string.mic_settings)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.settings) { _, _ ->
                    startActivity(android.content.Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        android.net.Uri.parse("package:$packageName")))
                }.show()
        }
    }

    private fun updateMic(enabled: Boolean, id: String) {
        if (!enabled) denied = false
        if (!enabled || requestedSession != id) {
            mic?.stop()
            mic = null
            prompt?.dismiss()
            prompt = null
            requestedSession = null
        }
        if (askingPermission || denied || !enabled || id != session || client == null || mic != null) return
        if (approved && checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestedSession = id
            mic = PhoneMic(getSystemService(android.media.AudioManager::class.java), id).also { it.start() }
        } else if (requestedSession == null) {
            requestedSession = id
            prompt = android.app.AlertDialog.Builder(this).setMessage(R.string.mic_reason)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(android.R.string.ok) { _, _ ->
                    askingPermission = true
                    micPermission.launch(android.Manifest.permission.RECORD_AUDIO)
                }.show()
        }
    }

    private var headCenterRequest = 0L
    private var client: StreamClient? = null
    @Volatile private var nativeRender = true

    private val lock = Any()
    private var surface: Surface? = null
    @Volatile private var decoder: VideoDecoder? = null
    private var decoderW = 0
    private var decoderH = 0
    private var wantW = 0
    private var wantH = 0
    @Volatile private var audio: AudioPlayer? = null
    private var audioRate = 0
    private var audioCh = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val panel = viewerDisplay()
        window.attributes = window.attributes.apply {
            if (Build.VERSION.SDK_INT >= 30) {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            } else if (Build.VERSION.SDK_INT >= 28) {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
            // Run the panel at its highest refresh rate: each new frame reaches the screen sooner.
            panel?.supportedModes
                ?.filter { it.physicalWidth == panel.mode.physicalWidth }
                ?.maxByOrNull { it.refreshRate }
                ?.let { preferredDisplayModeId = it.modeId }
        }
        WindowCompat.setDecorFitsSystemWindows(window, false)
        WindowInsetsControllerCompat(window, window.decorView).apply {
            hide(WindowInsetsCompat.Type.systemBars())
            systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }

        glView = object : GLSurfaceView(this) {
            override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
                super.onSizeChanged(w, h, oldw, oldh)
                updateRenderSize(w, h)
            }

            override fun onTouchEvent(event: MotionEvent): Boolean {
                return if (renderer.headTracking) gestures.onTouchEvent(event) else super.onTouchEvent(event)
            }

            override fun performClick(): Boolean {
                super.performClick()
                if (!renderer.headTracking) return false
                headTracking.recenter()
                return true
            }
        }
        glView.setEGLContextClientVersion(2)
        glView.setEGLConfigChooser(::chooseViewerConfig)
        renderer = StereoRenderer(::onSurfaceReady) { glView.requestRender() }
        headTracking = HeadTracking(
            checkNotNull(getSystemService(SensorManager::class.java)),
            { glView.display?.rotation ?: Surface.ROTATION_0 },
        ) { pan ->
            renderer.headPan = pan
            glView.requestRender()
        }
        gestures = GestureDetector(this, object : GestureDetector.SimpleOnGestureListener() {
            override fun onDown(e: MotionEvent) = true

            override fun onDoubleTap(e: MotionEvent): Boolean = glView.performClick()
        })
        // Sensible local default until the PC sends its own: 63 mm lens spacing.
        renderer.params = StereoRenderer.Params(ipdPx = 63f / 25.4f * resources.displayMetrics.xdpi)
        glView.setRenderer(renderer)
        glView.renderMode = GLSurfaceView.RENDERMODE_WHEN_DIRTY

        status = TextView(this).apply {
            setTextColor(Color.WHITE)
            textSize = 16f
            gravity = Gravity.CENTER
            setText(R.string.waiting_for_pc)
        }
        setContentView(FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            addView(glView, FrameLayout.LayoutParams(-1, -1))
            addView(status, FrameLayout.LayoutParams(-1, -1))
        })
    }

    private fun updateRenderSize(width: Int, height: Int) {
        if (width <= 0 || height <= 0) return
        renderer.setDisplaySize(width, height)
        val shortEdge = minOf(width, height)
        if (nativeRender || shortEdge <= MAX_RENDER_SHORT_EDGE) {
            glView.holder.setSizeFromLayout()
        } else {
            val scale = MAX_RENDER_SHORT_EDGE.toFloat() / shortEdge
            glView.holder.setFixedSize((width * scale).roundToInt(), (height * scale).roundToInt())
        }
    }

    private fun chooseViewerConfig(egl: EGL10, display: EGLDisplay): EGLConfig {
        val attrs = intArrayOf(
            EGL10.EGL_SURFACE_TYPE, EGL10.EGL_WINDOW_BIT,
            EGL10.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
            EGL10.EGL_RED_SIZE, 5,
            EGL10.EGL_GREEN_SIZE, 6,
            EGL10.EGL_BLUE_SIZE, 5,
            EGL10.EGL_NONE,
        )
        val value = IntArray(1)
        check(egl.eglChooseConfig(display, attrs, null, 0, value) && value[0] > 0)
        val configs = arrayOfNulls<EGLConfig>(value[0])
        check(egl.eglChooseConfig(display, attrs, configs, configs.size, value))
        fun attribute(config: EGLConfig, name: Int): Int {
            check(egl.eglGetConfigAttrib(display, config, name, value))
            return value[0]
        }
        val available = configs.filterNotNull()
        val flat = available.filter {
            attribute(it, EGL10.EGL_DEPTH_SIZE) == 0 &&
                attribute(it, EGL10.EGL_STENCIL_SIZE) == 0 &&
                attribute(it, EGL10.EGL_SAMPLE_BUFFERS) == 0
        }
        // Prefer 8-bit color to keep antialiased glyph edges free of RGB565 dithering.
        return flat.firstOrNull {
            attribute(it, EGL10.EGL_RED_SIZE) >= 8 &&
                attribute(it, EGL10.EGL_GREEN_SIZE) >= 8 &&
                attribute(it, EGL10.EGL_BLUE_SIZE) >= 8 &&
                attribute(it, EGL10.EGL_ALPHA_SIZE) == 0
        } ?: flat.firstOrNull() ?: available.first()
    }

    override fun onResume() {
        super.onResume()
        glView.onResume()
        client = StreamClient(PORT, ::helloJson, this).also { it.start() }
    }

    override fun onPause() {
        approved = false
        updateMic(false, "")
        client?.stop()
        client = null
        stopHeadTracking()
        stopDecoder()
        stopAudio()
        glView.onPause()
        synchronized(lock) {
            stopDecoderLocked()
            surface = null
            wantW = 0
            wantH = 0
        }
        renderer.release()
        super.onPause()
    }

    override fun onDestroy() {
        renderer.release()
        super.onDestroy()
    }

    // ---- GL surface ------------------------------------------------------------------

    private fun onSurfaceReady(s: Surface) {
        synchronized(lock) {
            stopDecoderLocked()
            surface = s
            startDecoderIfPossibleLocked()
        }
    }

    private fun startDecoderIfPossibleLocked() {
        val s = surface ?: return
        if (wantW <= 0 || wantH <= 0) return
        if (decoder != null && decoderW == wantW && decoderH == wantH) return
        stopDecoderLocked()
        try {
            decoder = VideoDecoder(s, wantW, wantH)
            decoderW = wantW
            decoderH = wantH
        } catch (e: Exception) {
            setStatus("Decoder error: ${e.message}")
        }
    }

    private fun stopDecoder() = synchronized(lock) { stopDecoderLocked() }

    private fun stopDecoderLocked() {
        decoder?.stop()
        decoder = null
        decoderW = 0
        decoderH = 0
    }

    // ---- StreamClient.Listener (network thread) --------------------------------------

    override fun onState(text: String) = setStatus(text)

    override fun onSettings(json: String) {
        val o = try { JSONObject(json) } catch (_: Exception) { return }
        val fullResolution = o.optBoolean("native_render", true)
        if (fullResolution != nativeRender) {
            nativeRender = fullResolution
            runOnUiThread {
                updateRenderSize(glView.width, glView.height)
                glView.requestRender()
            }
        }
        val old = renderer.params
        val stereo = o.optBoolean("stereo", old.stereo)
        val trackHead = stereo && o.optBoolean("head_tracking")
        val centerRequest = o.optLong("head_center_request")
        runOnUiThread {
            if (client == null) return@runOnUiThread
            updateMic(o.optBoolean("mic"), o.optString("session"))
            headTracking.setSensitivity(
                o.optDouble("gyro_x", 1.0).toFloat(),
                o.optDouble("gyro_y", 1.0).toFloat(),
            )
            renderer.headTracking = headTracking.setEnabled(trackHead)
            if (centerRequest != headCenterRequest) {
                headCenterRequest = centerRequest
                headTracking.recenter()
            }
            glView.requestRender()
        }
        renderer.params = StereoRenderer.Params(
            stereo = stereo,
            ipdPx = o.optDouble("ipd_px", old.ipdPx.toDouble()).toFloat(),
            scale = o.optDouble("scale", old.scale.toDouble()).toFloat(),
            vOffPx = o.optDouble("v_off", old.vOffPx.toDouble()).toFloat(),
            convergePx = o.optDouble("converge", old.convergePx.toDouble()).toFloat(),
            k1 = o.optDouble("k1", old.k1.toDouble()).toFloat(),
            k2 = o.optDouble("k2", old.k2.toDouble()).toFloat(),
            brightness = o.optDouble("brightness", old.brightness.toDouble()).toFloat(),
            rotation = o.optDouble("rot", old.rotation.toDouble()).toFloat(),
            flipH = o.optBoolean("flip_h", old.flipH),
            flipV = o.optBoolean("flip_v", old.flipV),
            zoomX = o.optDouble("zoom_x", old.zoomX.toDouble()).toFloat(),
            zoomY = o.optDouble("zoom_y", old.zoomY.toDouble()).toFloat(),
            hOffPx = o.optDouble("h_off", old.hOffPx.toDouble()).toFloat(),
            fitMode = o.optInt("fit", old.fitMode),
            sharpness = o.optDouble("sharpness", 0.0).toFloat().coerceIn(0f, 1f),
            readingZoom = o.optDouble("reading_zoom", 1.0).toFloat().coerceIn(1f, 2.5f),
        )
        val rate = o.optInt("audio_rate", 0)
        val ch = o.optInt("audio_ch", 2)
        if (rate > 0) {
            synchronized(lock) {
                if (audio == null || audioRate != rate || audioCh != ch) {
                    audio?.stop()
                    audio = try { AudioPlayer(getSystemService(android.media.AudioManager::class.java), rate, ch) } catch (_: Exception) { null }
                    audioRate = rate
                    audioCh = ch
                }
                audio?.route(o.optInt("output"))
                audio?.setVolume(o.optDouble("volume", 1.0).toFloat())
            }
        } else if (o.has("audio_rate")) {
            stopAudio()
        }
        val vw = o.optInt("vw", 0)
        val vh = o.optInt("vh", 0)
        if (vw > 0 && vh > 0) {
            renderer.videoW = vw
            renderer.videoH = vh
            synchronized(lock) {
                wantW = vw
                wantH = vh
                startDecoderIfPossibleLocked()
            }
            setStatus(null)
        }
        glView.requestRender()
    }

    override fun onLostFrame() { decoder?.lostFrame() }

    override fun onVideo(data: ByteArray, len: Int) {
        decoder?.feed(data, len)
    }

    override fun healthJson(rxFrames: Int, rxMaxGapMs: Int, rxKbps: Int): String {
        val d = decoder?.takeStats() ?: IntArray(5)
        return JSONObject().apply {
            put("health", 1)
            val pan = renderer.headPan
            put("pan_x", (pan.x * 100).roundToInt())
            put("pan_y", (pan.y * 100).roundToInt())
            put("mic_route", mic?.route ?: "Off")
            put("speaker_route", audio?.actualOutput() ?: "Off")
            put("rx", rxFrames)
            put("rx_gap", rxMaxGapMs)
            put("kbps", rxKbps)
            put("dec", d[0])
            put("shown", d[1])
            put("drop", d[2])
            put("wait_key", d[3])
            put("show_gap", d[4])
            put("heap_mb", (Runtime.getRuntime().let { it.totalMemory() - it.freeMemory() } shr 20).toInt())
        }.toString() + "\n"
    }

    override fun onAudio(pcm: ByteArray) {
        audio?.feed(pcm)
    }

    private fun stopAudio() = synchronized(lock) {
        audio?.stop()
        audio = null
        audioRate = 0
    }

    private fun stopHeadTracking() {
        renderer.headTracking = false
        headTracking.setEnabled(false)
    }

    override fun onDisconnected() {
        runOnUiThread { updateMic(false, ""); stopHeadTracking() }
        stopDecoder()
        stopAudio()
        synchronized(lock) { wantW = 0; wantH = 0 }
        renderer.videoW = 0
        renderer.videoH = 0
        glView.requestRender()
    }

    private fun setStatus(text: String?) {
        runOnUiThread {
            status.text = text ?: ""
            status.visibility = if (text.isNullOrEmpty()) android.view.View.GONE else android.view.View.VISIBLE
        }
    }

    @Suppress("DEPRECATION")
    private fun viewerDisplay() = if (Build.VERSION.SDK_INT >= 30) display else windowManager.defaultDisplay

    @Suppress("DEPRECATION")
    private fun helloJson(): String {
        val panel = viewerDisplay()
        val dm = resources.displayMetrics
        val bounds = if (Build.VERSION.SDK_INT >= 30) {
            windowManager.maximumWindowMetrics.bounds
        } else {
            val size = android.graphics.Point(dm.widthPixels, dm.heightPixels)
            panel?.getRealSize(size)
            android.graphics.Rect(0, 0, size.x, size.y)
        }
        val refresh = panel?.refreshRate ?: 60f
        return JSONObject().apply {
            session = java.util.UUID.randomUUID().toString()
            put("session", session)
            put("app", "golagol")
            put("w", maxOf(bounds.width(), bounds.height()))
            put("h", minOf(bounds.width(), bounds.height()))
            put("xdpi", dm.xdpi.toDouble())
            put("ydpi", dm.ydpi.toDouble())
            put("refresh", refresh.toDouble())
        }.toString() + "\n"
    }

    private companion object {
        const val PORT = 7777
        const val MAX_RENDER_SHORT_EDGE = 960
    }
}
