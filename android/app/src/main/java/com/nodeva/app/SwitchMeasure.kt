package com.nodeva.app

/**
 * Pure measure resolution for fixed-size custom views (rc.8).
 *
 * Root cause of the rc.7 giant empty Background-operation card:
 * NodevaSwitch had no onMeasure, so View's default applied —
 * getDefaultSize() returns the FULL spec size for AT_MOST/EXACTLY.
 * In a horizontal row the switch was measured as wide as the whole
 * row, crushing the weighted text column to ~0px; the text then
 * wrapped into hundreds of invisible lines and the row grew to
 * several screens tall with the switch track stranded mid-card.
 *
 * Every fixed-size custom view must resolve its desired size
 * against the spec instead: EXACTLY wins, AT_MOST clamps,
 * UNSPECIFIED takes the desired size. Kept Android-free so the
 * geometry is unit-testable on the VM
 * (scripts/test-switch-measure.sh), same pattern as NavHitTest.
 */
object SwitchMeasure {
    // MeasureSpec mode values (android.view.View.MeasureSpec).
    const val UNSPECIFIED = 0
    const val EXACTLY = 1 shl 30
    const val AT_MOST = 2 shl 30 // wraps to Int.MIN_VALUE, as in AOSP

    fun resolve(desiredPx: Int, mode: Int, specSizePx: Int): Int =
        when (mode) {
            EXACTLY -> specSizePx
            AT_MOST -> minOf(desiredPx, specSizePx)
            else -> desiredPx
        }
}
