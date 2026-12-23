package com.example.golagol

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * Plays the PC's audio (16-bit PCM) with the low-latency AudioTrack path.
 * Writes happen on their own thread; if it falls behind, old chunks are dropped so audio
 * never drifts far from the picture.
 */
class AudioPlayer(private val manager: android.media.AudioManager, sampleRate: Int, channels: Int) {
    private val queue = ArrayBlockingQueue<ByteArray>(MAX_QUEUED)
    private val track: AudioTrack
    @Volatile private var running = true
    private val thread: Thread

    init {
        val mask = if (channels == 1) AudioFormat.CHANNEL_OUT_MONO else AudioFormat.CHANNEL_OUT_STEREO
        val minBuf = AudioTrack.getMinBufferSize(sampleRate, mask, AudioFormat.ENCODING_PCM_16BIT)
        track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build()
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setSampleRate(sampleRate)
                    .setChannelMask(mask)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .build()
            )
            .apply {
                if (android.os.Build.VERSION.SDK_INT >= 26) {
                    setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                }
            }
            .setBufferSizeInBytes(minBuf * 2)
            .build()
        track.play()
        thread = Thread({
            while (running) {
                val chunk = queue.poll(100, TimeUnit.MILLISECONDS) ?: continue
                try { track.write(chunk, 0, chunk.size) } catch (_: Exception) { break }
            }
        }, "audio-out").also { it.start() }
    }

    private var output = 0
    private val devices = object : android.media.AudioDeviceCallback() {
        override fun onAudioDevicesAdded(added: Array<out android.media.AudioDeviceInfo>) = route(output)
        override fun onAudioDevicesRemoved(removed: Array<out android.media.AudioDeviceInfo>) = route(output)
    }

    init { manager.registerAudioDeviceCallback(devices, android.os.Handler(android.os.Looper.getMainLooper())) }

    @Synchronized fun route(choice: Int) {
        if (!running) return
        output = choice
        val target = manager.getDevices(android.media.AudioManager.GET_DEVICES_OUTPUTS).firstOrNull {
            when (choice) {
                1 -> it.type == android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
                2 -> it.type == android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET ||
                    it.type == android.media.AudioDeviceInfo.TYPE_WIRED_HEADPHONES
                3 -> it.type == android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ||
                    it.type == android.media.AudioDeviceInfo.TYPE_BLE_HEADSET ||
                    it.type == android.media.AudioDeviceInfo.TYPE_BLE_SPEAKER
                else -> false
            }
        }
        track.preferredDevice = target
    }

    @Synchronized fun actualOutput(): String {
        if (!running) return "Off"
        return when (track.routedDevice?.type) {
            android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> "Speaker"
            android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET,
            android.media.AudioDeviceInfo.TYPE_WIRED_HEADPHONES -> "3.5 mm"
            android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
            android.media.AudioDeviceInfo.TYPE_BLE_HEADSET,
            android.media.AudioDeviceInfo.TYPE_BLE_SPEAKER -> "Bluetooth"
            else -> "System"
        }
    }

    fun setVolume(v: Float) {
        try { track.setVolume(v.coerceIn(0f, 1f)) } catch (_: Exception) {}
    }

    fun feed(pcm: ByteArray) {
        if (!running) return
        while (!queue.offer(pcm)) queue.poll() // drop oldest
    }

    @Synchronized fun stop() {
        manager.unregisterAudioDeviceCallback(devices)
        running = false
        try { thread.join(200) } catch (_: Exception) {}
        try { track.stop() } catch (_: Exception) {}
        try { track.release() } catch (_: Exception) {}
    }

    private companion object {
        const val MAX_QUEUED = 6
    }
}
