package com.example.golagol

import android.graphics.SurfaceTexture
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.opengl.GLSurfaceView
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer
import java.util.concurrent.atomic.AtomicBoolean
import javax.microedition.khronos.egl.EGLConfig
import javax.microedition.khronos.opengles.GL10
import kotlin.math.min

/**
 * Draws the decoded video once per eye in a single full-screen pass.
 * All geometry is in screen pixels, so the PC can tune it precisely:
 * lens spacing (ipdPx), image scale, vertical shift, convergence, lens distortion, brightness.
 */
class StereoRenderer(
    private val onSurfaceReady: (Surface) -> Unit,
    private val requestRender: () -> Unit,
) : GLSurfaceView.Renderer {

    data class Params(
        val stereo: Boolean = true,
        /** Distance between the two lens centres, in screen pixels. */
        val ipdPx: Float = 0f,
        val scale: Float = 1f,
        val vOffPx: Float = 0f,
        /** Moves both images towards (+) / away from (-) the centre, in pixels. */
        val convergePx: Float = 0f,
        val k1: Float = 0f,
        val k2: Float = 0f,
        val brightness: Float = 1f,
        /** Image rotation in degrees (counter-clockwise). */
        val rotation: Float = 0f,
        val flipH: Boolean = false,
        val flipV: Boolean = false,
        /** Extra independent stretch on top of [scale]. */
        val zoomX: Float = 1f,
        val zoomY: Float = 1f,
        /** Shifts both images sideways, in pixels. */
        val hOffPx: Float = 0f,
        /**
         * 0 = whole picture fits around the lens (no cropping), 1 = fill the eye's height,
         * 2 = fill the eye's whole half of the screen. Zoom ([scale]) is applied on top.
         */
        val fitMode: Int = 0,
        val sharpness: Float = 0f,
        val readingZoom: Float = 1f,
    )

    @Volatile var params = Params()
    @Volatile var videoW = 0
    @Volatile var videoH = 0
    @Volatile internal var headPan = HeadPan.CENTER
    @Volatile internal var headTracking = false

    private val newFrame = AtomicBoolean(false)
    private var hasFrame = false
    private var program = 0
    private var tex = 0
    private var texture: SurfaceTexture? = null
    private var surface: Surface? = null
    private data class DisplaySize(val width: Int, val height: Int)

    @Volatile private var displaySize: DisplaySize? = null
    private var bufferW = 1
    private var bufferH = 1
    private val stm = FloatArray(16)

    private val quad: FloatBuffer = ByteBuffer.allocateDirect(8 * 4).order(ByteOrder.nativeOrder())
        .asFloatBuffer().apply { put(floatArrayOf(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f)); position(0) }

    private var uStm = 0
    private var uRes = 0
    private var uPixelScale = 0
    private var uCenterL = 0
    private var uCenterR = 0
    private var uHalf = 0
    private var uK = 0
    private var uBright = 0
    private var uMono = 0
    private var uRot = 0
    private var uFlip = 0
    private var uDetail = 0
    private var uReading = 0
    private var uPixelMatch = 0

    override fun onSurfaceCreated(gl: GL10?, config: EGLConfig?) {
        program = buildProgram()
        GLES20.glUseProgram(program)
        uStm = GLES20.glGetUniformLocation(program, "uStm")
        uRes = GLES20.glGetUniformLocation(program, "uRes")
        uPixelScale = GLES20.glGetUniformLocation(program, "uPixelScale")
        uCenterL = GLES20.glGetUniformLocation(program, "uCenterL")
        uCenterR = GLES20.glGetUniformLocation(program, "uCenterR")
        uHalf = GLES20.glGetUniformLocation(program, "uHalf")
        uK = GLES20.glGetUniformLocation(program, "uK")
        uBright = GLES20.glGetUniformLocation(program, "uBright")
        uMono = GLES20.glGetUniformLocation(program, "uMono")
        uRot = GLES20.glGetUniformLocation(program, "uRot")
        uFlip = GLES20.glGetUniformLocation(program, "uFlip")
        uDetail = GLES20.glGetUniformLocation(program, "uDetail")
        uPixelMatch = GLES20.glGetUniformLocation(program, "uPixelMatch")
        uReading = GLES20.glGetUniformLocation(program, "uReading")

        val t = IntArray(1)
        GLES20.glGenTextures(1, t, 0)
        tex = t[0]
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, tex)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)

        val oldSurface = surface
        val oldTexture = texture
        hasFrame = false
        newFrame.set(false)
        texture = SurfaceTexture(tex).also { st ->
            st.setOnFrameAvailableListener {
                newFrame.set(true)
                requestRender()
            }
        }
        surface = Surface(texture)
        onSurfaceReady(surface!!)
        oldSurface?.release()
        oldTexture?.release()
    }

    override fun onSurfaceChanged(gl: GL10?, width: Int, height: Int) {
        bufferW = width
        bufferH = height
        GLES20.glViewport(0, 0, width, height)
    }

    fun setDisplaySize(width: Int, height: Int) {
        displaySize = DisplaySize(width, height)
    }

    override fun onDrawFrame(gl: GL10?) {
        if (newFrame.getAndSet(false)) {
            try {
                texture?.updateTexImage()
                texture?.getTransformMatrix(stm)
                hasFrame = true
            } catch (_: Exception) {
            }
        }
        GLES20.glClearColor(0f, 0f, 0f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        val vw = videoW
        val vh = videoH
        if (!hasFrame || vw <= 0 || vh <= 0) return

        val p = params
        val size = displaySize
        val w = (size?.width ?: bufferW).toFloat()
        val h = (size?.height ?: bufferH).toFloat()
        val cy = h / 2f + p.vOffPx
        val lx = (if (p.stereo) w / 2f - p.ipdPx / 2f + p.convergePx else w / 2f) + p.hOffPx
        val rx = (if (p.stereo) w / 2f + p.ipdPx / 2f - p.convergePx else w / 2f) + p.hOffPx
        val availW = if (p.stereo) stereoWidth(w, lx, rx) else w
        val availH = (2f * min(cy, h - cy)).coerceAtLeast(2f)
        // Rotated close to 90/270 degrees: the image's width runs along the screen's height.
        val rotNorm = ((p.rotation % 180f) + 180f) % 180f
        val sideways = rotNorm in 45f..135f
        val effW = if (sideways) vh else vw
        val effH = if (sideways) vw else vh
        val fit = when (p.fitMode) {
            1 -> h / effH
            2 -> maxOf((if (p.stereo) w / 2f else w) / effW, h / effH)
            else -> min(availW / effW, availH / effH)
        } * p.scale
        val halfX = vw * fit / 2f * p.zoomX
        val halfY = vh * fit / 2f * p.zoomY
        val rad = Math.toRadians(p.rotation.toDouble())

        GLES20.glUseProgram(program)
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, tex)
        GLES20.glUniformMatrix4fv(uStm, 1, false, stm, 0)
        GLES20.glUniform2f(uRes, w, h)
        GLES20.glUniform2f(uPixelScale, w / bufferW, h / bufferH)
        GLES20.glUniform2f(uCenterL, lx, cy)
        GLES20.glUniform2f(uCenterR, rx, cy)
        GLES20.glUniform2f(uHalf, halfX, halfY)
        GLES20.glUniform2f(uK, p.k1, p.k2)
        GLES20.glUniform1f(uBright, p.brightness)
        GLES20.glUniform1f(uMono, if (p.stereo) 0f else 1f)
        GLES20.glUniform2f(uRot, Math.cos(rad).toFloat(), Math.sin(rad).toFloat())
        GLES20.glUniform2f(uFlip, if (p.flipH) -1f else 1f, if (p.flipV) -1f else 1f)
        val tracking = p.stereo && headTracking
        val pan = if (tracking) headPan else HeadPan.CENTER
        GLES20.glUniform3f(uDetail, 1f / vw, 1f / vh, p.sharpness)
        val inverseZoom = if (tracking) 1f / p.readingZoom else 1f
        // At near-native scale, align one decoded pixel with one physical pixel.
        // Only snap a flat, unstretched, unrotated image in a full-resolution buffer.
        val pixelMatch = tracking && inverseZoom < 1f && w == bufferW.toFloat() && h == bufferH.toFloat() &&
            kotlin.math.abs(p.rotation) < 0.0001f && kotlin.math.abs(p.k1) < 0.000001f &&
            kotlin.math.abs(p.k2) < 0.000001f && kotlin.math.abs(p.zoomX - p.zoomY) < 0.000001f &&
            kotlin.math.abs(fit * p.zoomX / inverseZoom - 1f) < 0.025f && fit * p.zoomX < 1f
        val span = if (pixelMatch) fit * p.zoomX else inverseZoom
        GLES20.glUniform4f(uReading, pan.x, pan.y, span, readingTravel(span))
        GLES20.glUniform1f(uPixelMatch, if (pixelMatch) 1f else 0f)

        GLES20.glEnableVertexAttribArray(0)
        GLES20.glVertexAttribPointer(0, 2, GLES20.GL_FLOAT, false, 0, quad)
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
    }

    fun release() {
        try { surface?.release() } catch (_: Exception) {}
        try { texture?.release() } catch (_: Exception) {}
        surface = null
        texture = null
    }

    private fun buildProgram(): Int {
        val vs = compile(GLES20.GL_VERTEX_SHADER, VERTEX)
        val fs = compile(GLES20.GL_FRAGMENT_SHADER, FRAGMENT)
        val prog = GLES20.glCreateProgram()
        GLES20.glAttachShader(prog, vs)
        GLES20.glAttachShader(prog, fs)
        GLES20.glBindAttribLocation(prog, 0, "aPos")
        GLES20.glLinkProgram(prog)
        GLES20.glDeleteShader(vs)
        GLES20.glDeleteShader(fs)
        return prog
    }

    private fun compile(type: Int, src: String): Int {
        val s = GLES20.glCreateShader(type)
        GLES20.glShaderSource(s, src)
        GLES20.glCompileShader(s)
        return s
    }

    private companion object {
        const val VERTEX = """
            attribute vec2 aPos;
            void main() { gl_Position = vec4(aPos, 0.0, 1.0); }
        """

        const val FRAGMENT = """
            #extension GL_OES_EGL_image_external : require
            precision highp float;
            uniform samplerExternalOES uTex;
            uniform mat4 uStm;
            uniform vec2 uRes;
            uniform vec2 uPixelScale;
            uniform vec2 uCenterL;
            uniform vec2 uCenterR;
            uniform vec2 uHalf;
            uniform vec2 uK;
            uniform float uBright;
            uniform float uMono;
            uniform vec2 uRot;
            uniform vec2 uFlip;
            uniform vec3 uDetail;
            uniform vec4 uReading;
            uniform float uPixelMatch;
            void main() {
                vec2 p = gl_FragCoord.xy * uPixelScale;
                vec2 c = (uMono > 0.5) ? uCenterL : ((p.x < uRes.x * 0.5) ? uCenterL : uCenterR);
                vec2 o = p - c;
                mat2 rotation = mat2(uRot.x, -uRot.y, uRot.y, uRot.x);
                vec2 q = rotation * o;
                vec2 d = q / uHalf * uFlip;
                float r2 = dot(d, d);
                d *= 1.0 + uK.x * r2 + uK.y * r2 * r2;
                vec2 pan = clamp((rotation * uReading.xy) * uFlip, -1.0, 1.0);
                vec2 uv = (d * uReading.z + pan * uReading.w) * 0.5 + 0.5;
                if (any(greaterThan(abs(d), vec2(1.0))) ||
                    any(lessThan(uv, vec2(0.0))) || any(greaterThan(uv, vec2(1.0)))) {
                    gl_FragColor = vec4(0.0, 0.0, 0.0, 1.0);
                    return;
                }
                if (uPixelMatch > 0.5) {
                    vec2 origin = (pan * uReading.w + 1.0) * 0.5;
                    vec2 pixel = floor(origin / uDetail.xy) + floor(q * uFlip);
                    uv = clamp((pixel + 0.5) * uDetail.xy, 0.5 * uDetail.xy, 1.0 - 0.5 * uDetail.xy);
                }
                vec2 t = (uStm * vec4(uv, 0.0, 1.0)).xy;
                vec3 rgb = texture2D(uTex, t).rgb;
                if (uDetail.z > 0.0) {
                    vec2 x = vec2(uDetail.x, 0.0);
                    vec2 y = vec2(0.0, uDetail.y);
                    vec3 avg = (texture2D(uTex,t+x).rgb + texture2D(uTex,t-x).rgb
                              + texture2D(uTex,t+y).rgb + texture2D(uTex,t-y).rgb) * 0.25;
                    // Limit halos and avoid boosting chroma fringing around thin glyphs.
                    float edge = dot(rgb - avg, vec3(0.2126, 0.7152, 0.0722));
                    rgb += clamp(edge * uDetail.z, -0.10, 0.10);
                }
                gl_FragColor = vec4(rgb * uBright, 1.0);
            }
        """
    }
}
