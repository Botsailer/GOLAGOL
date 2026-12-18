package com.example.golagol

import org.junit.Assert.assertEquals
import org.junit.Test
import kotlin.math.cos
import kotlin.math.sin

class HeadTrackingTest {
    @Test
    fun unchangedPoseStaysCenteredRegardlessOfStartingOrientation() {
        val pose = yaw(0.8f)
        val pan = calculateHeadPan(pose, pose)
        assertEquals(0f, pan.x, 0.0001f)
        assertEquals(0f, pan.y, 0.0001f)
    }

    @Test
    fun turnsCanBringEitherHorizontalEdgeToTheCenter() {
        val reference = yaw(0.2f)
        assertEquals(1f, calculateHeadPan(reference, yaw(-0.4f)).x, 0.0001f)
        assertEquals(-1f, calculateHeadPan(reference, yaw(0.8f)).x, 0.0001f)
    }

    @Test
    fun lookingUpMovesTowardTheTopWithoutHorizontalDrift() {
        val angle = 0.2f
        val pitch = floatArrayOf(1f, 0f, 0f, 0f, cos(angle), -sin(angle), 0f, sin(angle), cos(angle))
        val pan = calculateHeadPan(yaw(0f), pitch)
        assertEquals(0f, pan.x, 0.0001f)
        assertEquals(angle / 0.38f, pan.y, 0.0001f)
    }

    @Test
    fun fullTiltBringsDesktopEdgesInwardAtReadingZoom() {
        assertEquals(0f, readingTravel(1f), 0f)
        for (zoom in listOf(1.2f, 1.43f, 1.5f, 2.05f, 2.5f)) {
            val span = 1f / zoom
            val travel = readingTravel(span)
            // The source edge is at +1. At full tilt it lands 60% of the
            // distance from the optical center to the edge of the rendered view.
            assertEquals(0.6f, (1f - travel) / span, 0.00001f)
            assertEquals(-0.6f, (-1f + travel) / span, 0.00001f)
        }
        assertEquals(0.04f, readingTravel(0.99f), 0.00001f)
    }

    @Test
    fun pitchIsIndependentOfYawInBothDirections() {
        for (p in listOf(-0.23f, 0.23f)) {
            val a = 0.45f
            val pose = floatArrayOf(cos(a), sin(a)*sin(p), sin(a)*cos(p),
                0f, cos(p), -sin(p), -sin(a), cos(a)*sin(p), cos(a)*cos(p))
            assertEquals(p / 0.38f, calculateHeadPan(yaw(0f), pose).y, 0.0001f)
        }
    }

    @Test
    fun fitAccountsForOffsetsAndConvergence() {
        assertEquals(1268f, stereoWidth(2712f, 721f, 2078f), 0.01f)
    }

    @Test
    fun sensitivityScalesEachAxisBeforeClamping() {
        val reference = yaw(0f)
        val angle = 0.15f
        val pitch = floatArrayOf(1f, 0f, 0f, 0f, cos(angle), -sin(angle), 0f, sin(angle), cos(angle))
        assertEquals(0.3f / 0.49f, calculateHeadPan(reference, yaw(-angle), 2f, 0.5f).x, 0.0001f)
        assertEquals(0.075f / 0.38f, calculateHeadPan(reference, pitch, 2f, 0.5f).y, 0.0001f)
        assertEquals(1f, calculateHeadPan(reference, pitch, 1f, 3f).y, 0.0001f)
        assertEquals(-1f, calculateHeadPan(reference, yaw(0.4f), 2f, 1f).x, 0.0001f)
        assertEquals(HeadPan.CENTER.x, calculateHeadPan(reference, reference, 3f, 3f).x, 0f)
    }

    private fun yaw(angle: Float) =
        floatArrayOf(cos(angle), 0f, sin(angle), 0f, 1f, 0f, -sin(angle), 0f, cos(angle))
}
