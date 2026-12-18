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

    private fun yaw(angle: Float) =
        floatArrayOf(cos(angle), 0f, sin(angle), 0f, 1f, 0f, -sin(angle), 0f, cos(angle))
}
