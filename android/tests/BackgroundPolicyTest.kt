package com.nodeva.app

/**
 * VM unit tests for the always-on state machine. No Android types,
 * no test framework dependency: compile with kotlinc and run main.
 * scripts/test-background-policy.sh does exactly that.
 */
private var passed = 0
private var failed = 0

private fun check(name: String, cond: Boolean) {
    if (cond) { passed++; println("PASS $name") }
    else { failed++; println("FAIL $name") }
}

fun main() {
    val S = BackgroundPolicy.State.values()
    fun d(a: BackgroundPolicy.Action, s: BackgroundPolicy.State) =
        BackgroundPolicy.decide(a, s)

    // Duplicate-start guard: START is a no-op unless stopped/error.
    check("start from stopped", d(BackgroundPolicy.Action.START, S[0]) ==
        BackgroundPolicy.Decision.START_ENGINE)
    check("start while starting is no-op", d(BackgroundPolicy.Action.START, S[1]) ==
        BackgroundPolicy.Decision.NO_OP)
    check("start while running is no-op (duplicate guard)",
        d(BackgroundPolicy.Action.START, S[2]) == BackgroundPolicy.Decision.NO_OP)
    check("start while restarting is no-op", d(BackgroundPolicy.Action.START, S[4]) ==
        BackgroundPolicy.Decision.NO_OP)
    check("start after error retries", d(BackgroundPolicy.Action.START, S[5]) ==
        BackgroundPolicy.Decision.START_ENGINE)

    // Stop / restart semantics.
    check("stop while running", d(BackgroundPolicy.Action.STOP, S[2]) ==
        BackgroundPolicy.Decision.STOP_ENGINE)
    check("stop while stopped is no-op", d(BackgroundPolicy.Action.STOP, S[0]) ==
        BackgroundPolicy.Decision.NO_OP)
    check("stop during starting cancels", d(BackgroundPolicy.Action.STOP, S[1]) ==
        BackgroundPolicy.Decision.STOP_ENGINE)
    check("restart while running", d(BackgroundPolicy.Action.RESTART, S[2]) ==
        BackgroundPolicy.Decision.RESTART_ENGINE)
    check("restart while stopped = start", d(BackgroundPolicy.Action.RESTART, S[0]) ==
        BackgroundPolicy.Decision.START_ENGINE)
    check("restart while stopping is no-op", d(BackgroundPolicy.Action.RESTART, S[3]) ==
        BackgroundPolicy.Decision.NO_OP)
    check("refresh only when running", d(BackgroundPolicy.Action.REFRESH, S[2]) ==
        BackgroundPolicy.Decision.REFRESH_ONLY &&
        d(BackgroundPolicy.Action.REFRESH, S[0]) == BackgroundPolicy.Decision.NO_OP)

    // Boot decision: default off, setup gate, FGS-refusal fallback.
    check("boot toggle off = skip", BackgroundPolicy.bootDecision(false, true, true) ==
        BackgroundPolicy.BootDecision.SKIP_DISABLED)
    check("boot setup incomplete = skip", BackgroundPolicy.bootDecision(true, false, true) ==
        BackgroundPolicy.BootDecision.SKIP_SETUP_INCOMPLETE)
    check("boot allowed = start", BackgroundPolicy.bootDecision(true, true, true) ==
        BackgroundPolicy.BootDecision.START)
    check("boot FGS refused = tap-to-start fallback",
        BackgroundPolicy.bootDecision(true, true, false) ==
            BackgroundPolicy.BootDecision.TAP_TO_START_FALLBACK)

    // Recovery: only a was-running server resurrects.
    check("recover was-running", BackgroundPolicy.shouldRecover(true, true))
    check("no recover after user stop", !BackgroundPolicy.shouldRecover(false, true))
    check("no recover before setup", !BackgroundPolicy.shouldRecover(true, false))

    // Bounded backoff: 5s/15s/45s then give up, never a loop.
    check("backoff sequence", BackgroundPolicy.retryDelayMs(1) == 5_000L &&
        BackgroundPolicy.retryDelayMs(2) == 15_000L &&
        BackgroundPolicy.retryDelayMs(3) == 45_000L &&
        BackgroundPolicy.retryDelayMs(4) == null &&
        BackgroundPolicy.retryDelayMs(0) == null)

    // Uptime + notification content builder.
    check("uptime format", BackgroundPolicy.formatUptime(0) == "0s" &&
        BackgroundPolicy.formatUptime(90) == "1m 30s" &&
        BackgroundPolicy.formatUptime(3725) == "1h 2m" &&
        BackgroundPolicy.formatUptime(90061) == "1d 1h 1m" &&
        BackgroundPolicy.formatUptime(-5) == "0s")
    val n = BackgroundPolicy.notificationText(
        running = true, accessUrl = "http://192.168.1.20:8787/",
        activeServices = "Active: File Server, Dashboard", uptimeSecs = 3725)
    check("notification has status/IP/services/uptime",
        n.title.contains("running") && n.line.contains("192.168.1.20") &&
            n.detail.contains("File Server") && n.detail.contains("Uptime 1h 2m"))

    println("BackgroundPolicyTest: $passed passed, $failed failed")
    if (failed > 0) kotlin.system.exitProcess(1)
}
