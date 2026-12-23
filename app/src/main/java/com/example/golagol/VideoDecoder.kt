package com.example.golagol

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import java.util.concurrent.atomic.AtomicInteger

/**
 * Low-latency H.264 hardware decoder that renders straight into [surface]
 * (a SurfaceTexture owned by the GL renderer).
 *
 * Every frame is decoded: a dropped frame breaks the picture until the next key frame, which is
 * what made the stream "choke". Only if the decoder stays stuck for [INPUT_WAIT_MS] is a frame
 * dropped. On output, if several frames are ready at once only the newest is shown, so latency
 * never builds up.
 */
class VideoDecoder(surface: Surface, width: Int, height: Int) {
    private val codec: MediaCodec
    private val outThread: Thread

    @Volatile private var running = true
    @Volatile private var outputFailure: Exception? = null
    private var needKey = true

    // health counters (read and reset once a second by takeStats)
    private val decoded = AtomicInteger()
    private val shown = AtomicInteger()
    private val dropped = AtomicInteger()
    private val waitingKey = AtomicInteger()
    private val maxShowGap = AtomicInteger()

    init {
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            setInteger(MediaFormat.KEY_PRIORITY, 0) // real-time
            setInteger(MediaFormat.KEY_OPERATING_RATE, 120)
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, (width * height / 2).coerceAtLeast(512 * 1024))
            // Vendor switches that stop chips from holding frames back (ignored where unsupported).
            setInteger("vendor.qti-ext-dec-low-latency.enable", 1) // Qualcomm
            setInteger("vendor.qti-ext-dec-picture-order.enable", 1) // Qualcomm: output in decode order
            setInteger("vendor.low-latency.enable", 1) // MediaTek / Exynos
            setInteger("vendor.rtc-ext-dec-low-latency.enable", 1) // Exynos
        }
        codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        try {
            codec.configure(format, surface, null, 0)
            codec.start()
        } catch (e: Exception) {
            codec.release()
            throw e
        }
        outThread = Thread({
            val info = MediaCodec.BufferInfo()
            var lastShow = 0L
            while (running) {
                try {
                    var i = codec.dequeueOutputBuffer(info, 10_000)
                    if (i < 0) continue
                    // If several frames are ready, skip straight to the newest one.
                    while (true) {
                        val next = codec.dequeueOutputBuffer(info, 0)
                        if (next < 0) break
                        codec.releaseOutputBuffer(i, false)
                        i = next
                    }
                    codec.releaseOutputBuffer(i, true) // render immediately
                    val now = SystemClock.elapsedRealtime()
                    if (lastShow != 0L) {
                        val gap = (now - lastShow).toInt()
                        // The stats reader can reset the maximum between reads (API 23).
                        while (true) {
                            val previous = maxShowGap.get()
                            if (gap <= previous || maxShowGap.compareAndSet(previous, gap)) break
                        }
                    }
                    lastShow = now
                    shown.incrementAndGet()
                } catch (e: Exception) {
                    if (running) outputFailure = e
                    break
                }
            }
        }, "decoder-out").also {
            it.priority = Thread.MAX_PRIORITY
            it.start()
        }
    }

    @Synchronized
    fun lostFrame() { needKey = true; dropped.incrementAndGet() }

    fun feed(data: ByteArray, len: Int) {
        if (!running) return
        outputFailure?.let { throw IllegalStateException("Decoder output failed", it) }
        if (needKey) {
            if (!looksLikeKeyFrame(data, len)) {
                waitingKey.incrementAndGet()
                return
            }
            needKey = false
        }
        try {
            var i = codec.dequeueInputBuffer(5_000)
            if (i < 0) {
                val deadline = SystemClock.elapsedRealtime() + INPUT_WAIT_MS
                while (i < 0 && running && SystemClock.elapsedRealtime() < deadline) {
                    i = codec.dequeueInputBuffer(5_000)
                }
            }
            if (i < 0) {
                dropped.incrementAndGet()
                needKey = true
                return
            }
            val buf = codec.getInputBuffer(i) ?: return
            buf.clear()
            if (len > buf.capacity()) {
                codec.queueInputBuffer(i, 0, 0, 0, 0)
                dropped.incrementAndGet()
                needKey = true
                return
            }
            buf.put(data, 0, len)
            codec.queueInputBuffer(i, 0, len, SystemClock.elapsedRealtimeNanos() / 1000, 0)
            decoded.incrementAndGet()
        } catch (e: IllegalStateException) {
            Log.w("VideoDecoder", "Decoder input failed", e)
            throw e
        }
    }

    /** [decoded, shown, dropped, framesSkippedWaitingForKey, worstGapBetweenShownFramesMs], then reset. */
    fun takeStats(): IntArray = intArrayOf(
        decoded.getAndSet(0), shown.getAndSet(0), dropped.getAndSet(0), waitingKey.getAndSet(0),
        maxShowGap.getAndSet(0),
    )

    @Synchronized
    fun stop() {
        running = false
        try { outThread.join(200) } catch (_: Exception) {}
        try { codec.stop() } catch (_: Exception) {}
        try { codec.release() } catch (_: Exception) {}
    }

    /** True if the first bytes contain an SPS (7) or IDR slice (5) NAL unit. */
    private fun looksLikeKeyFrame(d: ByteArray, len: Int): Boolean {
        val limit = minOf(len - 4, 256)
        var i = 0
        while (i < limit) {
            if (d[i].toInt() == 0 && d[i + 1].toInt() == 0 && d[i + 2].toInt() == 1) {
                val t = d[i + 3].toInt() and 0x1f
                if (t == 7 || t == 5) return true
                i += 3
            } else i++
        }
        return false
    }

    private companion object {
        /** How long to wait for a free decoder input slot before giving up on a frame. */
        const val INPUT_WAIT_MS = 80L
    }
}
