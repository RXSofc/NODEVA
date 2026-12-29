package com.nodeva.app

/**
 * VM unit tests for custom-view measure resolution — the rc.7
 * giant-empty-card regression (NodevaSwitch without onMeasure
 * measured itself as wide as the whole row). Pure Kotlin, no
 * Android runtime: compile with kotlinc and run main
 * (scripts/test-switch-measure.sh).
 */
private var passed = 0
private var failed = 0

private fun check(name: String, cond: Boolean) {
    if (cond) { passed++; println("PASS $name") }
    else { failed++; println("FAIL $name") }
}

fun main() {
    val desiredW = 192 // 64dp at density 3
    val desiredH = 144 // 48dp at density 3
    val rowW = 1080    // full phone row width px
    val hugeH = 8000   // AT_MOST height inside a scroll page

    // The rc.7 bug: AT_MOST with a huge spec must NOT stretch the
    // switch to the spec size — desired size wins.
    check("AT_MOST wide row keeps desired width",
        SwitchMeasure.resolve(desiredW, SwitchMeasure.AT_MOST, rowW) == desiredW)
    check("AT_MOST huge height keeps desired height",
        SwitchMeasure.resolve(desiredH, SwitchMeasure.AT_MOST, hugeH) == desiredH)

    // AT_MOST smaller than desired clamps (narrow screens).
    check("AT_MOST narrow clamps width",
        SwitchMeasure.resolve(desiredW, SwitchMeasure.AT_MOST, 120) == 120)
    check("AT_MOST short clamps height",
        SwitchMeasure.resolve(desiredH, SwitchMeasure.AT_MOST, 90) == 90)
    check("AT_MOST zero is zero",
        SwitchMeasure.resolve(desiredW, SwitchMeasure.AT_MOST, 0) == 0)

    // EXACTLY (explicit layoutParams) always wins, both ways.
    check("EXACTLY larger wins",
        SwitchMeasure.resolve(desiredW, SwitchMeasure.EXACTLY, 300) == 300)
    check("EXACTLY smaller wins",
        SwitchMeasure.resolve(desiredW, SwitchMeasure.EXACTLY, 100) == 100)

    // UNSPECIFIED (scroll axis) takes the desired size.
    check("UNSPECIFIED takes desired width",
        SwitchMeasure.resolve(desiredW, SwitchMeasure.UNSPECIFIED, 0) == desiredW)
    check("UNSPECIFIED takes desired height",
        SwitchMeasure.resolve(desiredH, SwitchMeasure.UNSPECIFIED, 0) == desiredH)

    // Mode constants must match AOSP MeasureSpec bit patterns,
    // otherwise getMode() values would never match the branches.
    check("EXACTLY mode bits", SwitchMeasure.EXACTLY == 1073741824)
    check("AT_MOST mode bits", SwitchMeasure.AT_MOST == Int.MIN_VALUE)
    check("UNSPECIFIED mode bits", SwitchMeasure.UNSPECIFIED == 0)

    println("SwitchMeasure: $passed passed, $failed failed")
    if (failed > 0) kotlin.system.exitProcess(1)
}
