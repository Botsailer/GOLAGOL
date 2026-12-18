package com.example.golagol

import android.annotation.SuppressLint
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import java.net.InetSocketAddress
import java.net.Socket

/** Foreground only. Port 7779 is mapped exclusively on the USB transport. */
internal class PhoneMic(private val manager: AudioManager, private val session: String) {
    @Volatile var route = "Waiting"
        private set
    @Volatile private var running = true
    @Volatile private var socket: Socket? = null

    fun start() = Thread({
        while (running) {
            try {
                Socket().use { s ->
                    socket = s
                    s.soTimeout = 2000
                    s.tcpNoDelay = true
                    s.connect(InetSocketAddress("127.0.0.1", 7779), 1000)
                    val out = s.getOutputStream()
                    val hello = org.json.JSONObject().put("role", "mic")
                        .put("proof", session.take(18))
                    out.write((hello.toString() + "\n").toByteArray())
                    val proof = ByteArray(18)
                    java.io.DataInputStream(s.getInputStream()).readFully(proof)
                    if (String(proof) == session.takeLast(18) && running) capture(out)
                }
            } catch (_: Exception) {
                // USB removed, device changed or PC audio endpoint unavailable.
            }
            if (running) Thread.sleep(1000)
        }
    }, "phone-mic").start()

    fun stop() {
        running = false
        runCatching { socket?.close() }
    }

    private fun input(): AudioDeviceInfo? {
        val devices = manager.getDevices(AudioManager.GET_DEVICES_INPUTS)
        return devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_WIRED_HEADSET }
            ?: devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_MIC }
    }

    @SuppressLint("MissingPermission") // Activity gates start on RECORD_AUDIO.
    private fun capture(out: java.io.OutputStream) {
        val selected = input() ?: return
        val format = AudioFormat.Builder().setSampleRate(48000)
            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build()
        val record = AudioRecord.Builder().setAudioSource(MediaRecorder.AudioSource.MIC)
            .setAudioFormat(format).build()
        try {
            if (!record.setPreferredDevice(selected)) return
            record.startRecording()
            val buf = ByteArray(960)
            var chunks = 0
            while (running) {
                val before = record.routedDevice?.id
                val count = record.read(buf, 0, buf.size)
                if (!running || count <= 0) break
                // Android can override a preference. Discard audio on any unexpected route.
                if (record.routedDevice?.id != selected.id) break
                if (++chunks % 20 == 0 && input()?.id != selected.id) break
                if (before == selected.id) {
                    out.write(buf, 0, count)
                    route = if (selected.type == AudioDeviceInfo.TYPE_WIRED_HEADSET) "3.5 mm" else "Phone"
                }
            }
        } finally {
            route = "Waiting"
            record.release()
        }
    }
}
