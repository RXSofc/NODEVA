package com.nodeva.app

/**
 * Pure bottom-nav hit-test geometry (no Android types, VM-testable).
 *
 * rc.3 bug: BumpNavView.onMeasure set its own size but never measured
 * its child touch targets, so FrameLayout laid them out at 0x0 and
 * every tab was unpressable on Ariiq's phone. The fix measures and
 * lays the targets out explicitly; this geometry is the contract the
 * layout and the fallback touch handler both follow: tab i owns the
 * horizontal slice [i*cell, (i+1)*cell) across the full bar height.
 */
object NavHitTest {

    /** Index of the tab owning x, or -1 when outside / degenerate. */
    fun tabIndexAt(x: Float, width: Float, tabCount: Int): Int {
        if (tabCount <= 0 || width <= 0f || x < 0f || x >= width) return -1
        val cell = width / tabCount
        return (x / cell).toInt().coerceIn(0, tabCount - 1)
    }

    /** [left, right) bounds of tab [index] within [width]. */
    fun tabBounds(index: Int, width: Float, tabCount: Int): Pair<Float, Float> {
        if (tabCount <= 0 || width <= 0f) return 0f to 0f
        val cell = width / tabCount
        val i = index.coerceIn(0, tabCount - 1)
        return (i * cell) to ((i + 1) * cell)
    }

    /** Centre x of tab [index] — where the bump/circle glide to. */
    fun tabCenter(index: Int, width: Float, tabCount: Int): Float {
        val (l, r) = tabBounds(index, width, tabCount)
        return (l + r) / 2f
    }

    /**
     * True when every tab target is at least [minTargetPx] wide and
     * the bar is at least that tall (48dp touch-target rule).
     */
    fun targetsMeetMinimum(
        widthPx: Float, heightPx: Float, tabCount: Int, minTargetPx: Float
    ): Boolean {
        if (tabCount <= 0) return false
        return heightPx >= minTargetPx && widthPx / tabCount >= minTargetPx
    }
}
