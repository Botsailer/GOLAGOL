package com.example.golagol

import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.view.Surface
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.hypot

internal data class HeadPan(val x: Float, val y: Float) {
    companion object {
        val CENTER = HeadPan(0f, 0f)
    }
}

/** Samples the phone's viewing direction relative to the pose captured at recenter. */
internal class HeadTracking(
    private val manager: SensorManager,
    private val displayRotation: () -> Int,
    private val onPan: (HeadPan) -> Unit,
) : SensorEventListener {
    private val sensor = manager.getDefaultSensor(Sensor.TYPE_GAME_ROTATION_VECTOR)
        ?: manager.getDefaultSensor(Sensor.TYPE_ROTATION_VECTOR)
    private val raw = FloatArray(9)
    private val screen = FloatArray(9)
    private val reference = FloatArray(9)
    private var active = false
    private var centered = false
    private var lastRotation = Surface.ROTATION_0
    private var lastPan = HeadPan.CENTER
    private var sensitivityX = 1f
    private var sensitivityY = 1f

    fun setSensitivity(x: Float, y: Float) {
        sensitivityX = x.coerceIn(0.25f, 3f)
        sensitivityY = y.coerceIn(0.25f, 3f)
    }

    fun setEnabled(enabled: Boolean): Boolean {
        if (enabled == active) return active
        if (enabled) {
            active = sensor?.let {
                manager.registerListener(this, it, SensorManager.SENSOR_DELAY_GAME)
            } ?: false
        } else {
            manager.unregisterListener(this)
            active = false
        }
        recenter()
        return active
    }

    fun recenter() {
        centered = false
        lastPan = HeadPan.CENTER
        onPan(lastPan)
    }

    override fun onSensorChanged(event: SensorEvent) {
        if (!active) return
        val rotation = displayRotation()
        SensorManager.getRotationMatrixFromVector(raw, event.values)
        when (rotation) {
            Surface.ROTATION_90 ->
                SensorManager.remapCoordinateSystem(raw, SensorManager.AXIS_Y, SensorManager.AXIS_MINUS_X, screen)
            Surface.ROTATION_180 ->
                SensorManager.remapCoordinateSystem(raw, SensorManager.AXIS_MINUS_X, SensorManager.AXIS_MINUS_Y, screen)
            Surface.ROTATION_270 ->
                SensorManager.remapCoordinateSystem(raw, SensorManager.AXIS_MINUS_Y, SensorManager.AXIS_X, screen)
            else -> raw.copyInto(screen)
        }
        if (!centered || lastRotation != rotation) {
            screen.copyInto(reference)
            lastRotation = rotation
            centered = true
            lastPan = HeadPan.CENTER
            onPan(lastPan)
            return
        }
        val pan = calculateHeadPan(reference, screen, sensitivityX, sensitivityY)
        if (abs(lastPan.x - pan.x) >= REDRAW_THRESHOLD || abs(lastPan.y - pan.y) >= REDRAW_THRESHOLD) {
            lastPan = pan
            onPan(pan)
        }
    }

    override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit

    private companion object {
        const val REDRAW_THRESHOLD = 0.004f
    }
}

/** The matrices are row-major, with screen X, Y and Z directions in their columns. */
internal fun calculateHeadPan(
    reference: FloatArray,
    screen: FloatArray,
    sensitivityX: Float = 1f,
    sensitivityY: Float = 1f,
): HeadPan {
    // The view points away from the screen surface, along minus Z.
    val x = -(reference[0] * screen[2] + reference[3] * screen[5] + reference[6] * screen[8])
    val y = -(reference[1] * screen[2] + reference[4] * screen[5] + reference[7] * screen[8])
    val forward = reference[2] * screen[2] + reference[5] * screen[5] + reference[8] * screen[8]
    val yaw = atan2(x, forward)
    // Elevation is relative to the horizontal plane, even while looking sideways.
    val pitch = atan2(y, hypot(x, forward))
    return HeadPan(
        (yaw * sensitivityX / 0.49f).coerceIn(-1f, 1f),   // about 28 degrees at 1x
        (pitch * sensitivityY / 0.38f).coerceIn(-1f, 1f), // about 22 degrees at 1x
    )
}

/** Allow a margin beyond the desktop so its corners reach the clearer part of the lens. */
internal fun readingTravel(inverseZoom: Float): Float {
    val fitTravel = (1f - inverseZoom).coerceAtLeast(0f)
    // Fade the margin in as zoom increases so 1x still shows a stationary desktop.
    val lensMargin = minOf(inverseZoom * 0.4f, fitTravel * 3f)
    return fitTravel + lensMargin
}

/** Equal-sized views must fit around both calibrated optical centers. */
internal fun stereoWidth(width: Float, left: Float, right: Float): Float {
    val mid = width * 0.5f
    return 2f * minOf(left, mid - left, right - mid, width - right).coerceAtLeast(1f)
}
