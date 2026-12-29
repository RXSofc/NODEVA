package com.nodeva.app

/**
 * VM unit tests for bottom-nav hit-test geometry — the rc.3
 * unpressable-tabs regression. Pure Kotlin, no Android runtime:
 * compile with kotlinc and run main (scripts/test-nav-hittest.sh).
 */
private var passed = 0
private var failed = 0

private fun check(name: String, cond: Boolean) {
    if (cond) { passed++; println("PASS $name") }
    else { failed++; println("FAIL $name") }
}

fun main() {
    val tabs = 6
    val w = 1080f // typical phone width px
    val cell = w / tabs

    // Every tab centre hit-tests to itself.
    for (i in 0 until tabs) {
        check("centre of tab $i", NavHitTest.tabIndexAt(
            NavHitTest.tabCenter(i, w, tabs), w, tabs) == i)
    }
    // Edges: first pixel, last pixel, boundaries belong to the
    // tab on their right, outside is -1.
    check("x=0 is tab 0", NavHitTest.tabIndexAt(0f, w, tabs) == 0)
    check("x=width-1 is last tab",
        NavHitTest.tabIndexAt(w - 1f, w, tabs) == tabs - 1)
    check("boundary x=cell is tab 1",
        NavHitTest.tabIndexAt(cell, w, tabs) == 1)
    check("x just left of boundary is tab 0",
        NavHitTest.tabIndexAt(cell - 0.01f, w, tabs) == 0)
    check("x<0 is -1", NavHitTest.tabIndexAt(-1f, w, tabs) == -1)
    check("x=width is -1", NavHitTest.tabIndexAt(w, w, tabs) == -1)
    check("zero width is -1", NavHitTest.tabIndexAt(10f, 0f, tabs) == -1)
    check("zero tabs is -1", NavHitTest.tabIndexAt(10f, w, 0) == -1)

    // Bounds tile the full width with no gaps or overlaps — the
    // property the 0x0-target bug violated.
    var cursor = 0f
    var tiles = true
    for (i in 0 until tabs) {
        val (l, r) = NavHitTest.tabBounds(i, w, tabs)
        if (l != cursor || r <= l) tiles = false
        cursor = r
    }
    check("tab bounds tile full width, no gaps", tiles && cursor == w)

    // 48dp minimum: 360dp-wide phone, 6 tabs, 88dp bar.
    check("360dp/6 tabs meets 48dp",
        NavHitTest.targetsMeetMinimum(360f, 88f, tabs, 48f))
    check("288dp/6 tabs meets 48dp exactly",
        NavHitTest.targetsMeetMinimum(288f, 88f, tabs, 48f))
    check("240dp/6 tabs fails 48dp",
        !NavHitTest.targetsMeetMinimum(240f, 88f, tabs, 48f))
    check("short bar fails 48dp",
        !NavHitTest.targetsMeetMinimum(360f, 40f, tabs, 48f))

    println("NavHitTest: $passed passed, $failed failed")
    if (failed > 0) kotlin.system.exitProcess(1)
}
