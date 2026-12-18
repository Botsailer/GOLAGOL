package com.example.golagol

import android.os.SystemClock
import java.io.DataInputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.io.IOException

/**
 * Connects to the PC over the USB tunnel (`adb reverse tcp:7777 tcp:7777`), announces the
 * phone's display metrics and then receives framed packets:
 *
 *   [type:u8][length:u32 big-endian][payload]
 *   type 0 = JSON settings, type 1 = one H.264 access unit (Annex-B),
 *   type 2 = raw 16-bit PCM audio
 *
 * Once a second it sends a one-line JSON health report back (frames received, worst gap, …),
 * so the PC can show whether the stream is smooth.
 *
 * It reconnects forever, so the order in which you start the app / PC tool doesn't matter.
 */
class StreamClient(
    private val port: Int,
    private val hello: () -> String,
    private val listener: Listener,
) {
    interface Listener {
        fun onState(text: String)
        fun onSettings(json: String)
        /** [data] is reused for the next frame: consume it before returning. */
        fun onVideo(data: ByteArray, len: Int)
        fun onAudio(pcm: ByteArray)
        fun onDisconnected()
        /** One-line JSON health report; receives this connection's network numbers. */
        fun healthJson(rxFrames: Int, rxMaxGapMs: Int, rxKbps: Int): String
    }

    private val socketLock = Any()
    @Volatile private var running = false
    @Volatile private var socket: Socket? = null
    private var thread: Thread? = null

    // Grow-only buffer for video frames: no per-frame allocation, so no GC churn while streaming.
    private var videoBuf = ByteArray(INITIAL_VIDEO_BUFFER)

    fun start() {
        if (running) return
        running = true
        thread = Thread({ loop() }, "stream-client").also {
            it.priority = Thread.MAX_PRIORITY
            it.start()
        }
    }

    fun stop() {
        synchronized(socketLock) {
            running = false
            try { socket?.close() } catch (_: IOException) {}
        }
        thread?.interrupt()
        thread = null
    }

    private inline fun dispatch(action: () -> Unit) {
        synchronized(socketLock) {
            if (running) action()
        }
    }

    private fun loop() {
        while (running) {
            try {
                dispatch { listener.onState("Waiting for PC… (USB debugging + GOLAGOL on the PC)") }
                val s = Socket()
                synchronized(socketLock) {
                    if (!running) {
                        s.close()
                        return
                    }
                    socket = s
                }
                s.tcpNoDelay = true
                s.receiveBufferSize = 256 * 1024
                s.connect(InetSocketAddress("127.0.0.1", port), 1500)
                val out = s.getOutputStream()
                out.write(hello().toByteArray())
                out.flush()
                dispatch { listener.onState("Connected, waiting for video…") }
                val input = DataInputStream(s.getInputStream().buffered(32 * 1024))

                var frames = 0
                var bytes = 0L
                var maxGap = 0L
                var lastFrame = 0L
                var lastReport = SystemClock.elapsedRealtime()
                while (running) {
                    val type = input.readUnsignedByte()
                    val len = input.readInt()
                    if (len < 0 || len > MAX_PACKET) throw IOException("bad packet size $len")
                    when (type) {
                        1 -> {
                            if (len > videoBuf.size) videoBuf = ByteArray(maxOf(len, videoBuf.size * 2).coerceAtMost(MAX_PACKET))
                            input.readFully(videoBuf, 0, len)
                            val now = SystemClock.elapsedRealtime()
                            if (lastFrame != 0L) maxGap = maxOf(maxGap, now - lastFrame)
                            lastFrame = now
                            frames++
                            bytes += len
                            dispatch { listener.onVideo(videoBuf, len) }
                        }
                        else -> {
                            val payload = ByteArray(len)
                            input.readFully(payload)
                            dispatch {
                                if (type == 0) listener.onSettings(String(payload))
                                else if (type == 2) listener.onAudio(payload)
                            }
                        }
                    }
                    val now = SystemClock.elapsedRealtime()
                    val span = now - lastReport
                    if (span >= 1000) {
                        val kbps = (bytes * 8 / span).toInt()
                        out.write(listener.healthJson(frames, maxGap.toInt(), kbps).toByteArray())
                        out.flush()
                        frames = 0
                        bytes = 0
                        maxGap = 0
                        lastReport = now
                    }
                }
            } catch (_: InterruptedException) {
                return
            } catch (_: Exception) {
                // connection refused / dropped — fall through and retry
            } finally {
                try { socket?.close() } catch (_: Exception) {}
                socket = null
                if (videoBuf.size > INITIAL_VIDEO_BUFFER) videoBuf = ByteArray(INITIAL_VIDEO_BUFFER)
            }
            if (!running) return
            dispatch { listener.onDisconnected() }
            try { Thread.sleep(700) } catch (_: InterruptedException) { return }
        }
    }

    private companion object {
        const val INITIAL_VIDEO_BUFFER = 128 * 1024
        const val MAX_PACKET = 16 * 1024 * 1024
    }
}
