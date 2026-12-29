package com.nodeva.app

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkRequest
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.StatFs
import android.provider.Settings
import android.provider.DocumentsContract
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.net.NetworkInterface
import java.security.SecureRandom
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/** A shared root as shown in the Files browser: sandbox path or SAF tree. */
private data class RootRef(
    val id: String,
    val name: String,
    val kind: String, // "path" | "saf"
    val path: File?,
    val treeUri: String?,
    val readOnly: Boolean
)

/** One breadcrumb step inside a root. */
private data class Crumb(val name: String, val file: File?, val docId: String?)

private data class FileEntry(
    val name: String,
    val isDir: Boolean,
    val size: Long,
    val modifiedMillis: Long,
    val mime: String,
    val file: File?,
    val docId: String?
)

private data class Transfer(
    val id: String,
    val kind: String,
    val name: String,
    val bytesDone: Long,
    val totalBytes: Long,
    val status: String
) {
    val isActive: Boolean
        get() = status.lowercase() !in setOf(
            "done", "completed", "complete", "failed", "error", "cancelled", "canceled"
        )
}

class MainActivity : Activity() {


    private lateinit var p: Palette
    private lateinit var content: FrameLayout
    private lateinit var statusLine: TextView
    private var screen = "overview"
    private var lastNavIndex = 0
    private var activityFilter = "all" // all | info | warn | error
    private val selectedFiles = mutableSetOf<String>()
    private var networkTrafficLabel: TextView? = null
    // rc.9: scroll position per screen. Rebuilding a screen (toggle,
    // theme change, IP refresh, returning from a service detail)
    // used to create a brand-new ScrollView at scrollY=0 — Ariiq:
    // "on/off salah satu card, selalu balik lagi ke atas".
    private val scrollMemory = mutableMapOf<String, Int>()
    private var currentScrollView: ScrollView? = null
    private var servicesCountLabel: TextView? = null
    private val handler = Handler(Looper.getMainLooper())
    private var polling = false

    // Phase 5 audit fixes: one cached status parse shared by every
    // screen (was: nativeStatus() re-crossed and re-parsed several
    // times per render), polling work on a background thread (was:
    // JNI + view rebuilds on the main thread every 2 s), and
    // signature checks so unchanged transfers/status do not rebuild
    // views. Diagnostics refresh is separate and low-frequency.
    @Volatile private var statusCache: JSONObject? = null
    @Volatile private var statusCacheAtMs = 0L
    @Volatile private var pollInFlight = false
    private var lastStatusLineText = ""
    private var transfersSignature = ""
    private var lastTransfers: List<Transfer> = emptyList()
    private var diagContainer: LinearLayout? = null
    @Volatile private var diagGeneration = 0
    @Volatile private var diagInFlight = false
    @Volatile private var lastDiagFetchAtMs = 0L
    private var thermalHeld = false
    private var lastThermalNoticeLevel = -1
    private val thermalUiListener: (Int) -> Unit = { level ->
        handler.post {
            if (level >= 3 && lastThermalNoticeLevel < 3 && polling) {
                toast("Thermal ${ThermalMonitor.label(level)}: concurrent work " +
                    "reduced, sync deferred, thumbnails paused. Server keeps running.")
            }
            lastThermalNoticeLevel = level
            if (screen == "diagnostics" && polling) refreshDiagnostics(force = true)
        }
    }

    // Files browser state (Phase 2). filesRoot == null shows the
    // shared-directories overview instead of a folder.
    private var filesRoot: RootRef? = null
    private val crumbs = mutableListOf<Crumb>()
    private var filesGrid = false
    private var filesSort = "name" // name | size | date
    private var filesSearch = ""
    private var entriesContainer: LinearLayout? = null
    private var entriesCacheKey: String? = null
    private var entriesCache: List<FileEntry> = emptyList()
    private var entriesLoadingKey: String? = null
    private var entriesError: String? = null
    private var transfersContainer: LinearLayout? = null

    // Live monitoring panel refs (Overview/Diagnostics, one at a time).
    private var cpuChart: DotChartView? = null
    private var ramChart: DotChartView? = null
    private var netChart: DotChartView? = null
    private var storageBar: DotBarView? = null
    private var cpuRing: DotRingView? = null
    private var ramRing: DotRingView? = null
    private var cpuDotNumber: DotNumberView? = null
    private var ramDotNumber: DotNumberView? = null
    private var storageDotNumber: DotNumberView? = null
    private var cpuValueLabel: TextView? = null
    private var ramValueLabel: TextView? = null
    private var netValueLabel: TextView? = null
    private var storageValueLabel: TextView? = null
    private var cpuScopeLabel: TextView? = null

    // Network-change handling (Phase 3): refresh the shown IP/URLs when
    // Wi-Fi comes/goes, using the already-granted ACCESS_NETWORK_STATE.
    private var lastLanIp: String? = null
    private var connectivityCallback: ConnectivityManager.NetworkCallback? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        SafBridge.init(this)
        p = Palette(Prefs.darkTheme(this))
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        buildShell()
        registerConnectivityCallback()
        lastLanIp = ServerService.lanIp()
        if (!Prefs.isSetupDone(this)) {
            showSetup()
        } else {
            showScreen("overview")
            // Tap-to-start fallback after reboot: this tap is a
            // user-initiated foreground start, which Android allows
            // even where the boot receiver was refused.
            if (intent?.getBooleanExtra(EXTRA_START_ON_OPEN, false) == true &&
                !ServerService.engineRunning
            ) {
                val err = ServerService.startFromUi(this)
                toast(err ?: "Starting NODEVA server…")
                handler.postDelayed({ showScreen("overview") }, 900)
            }
        }
    }

    override fun onResume() {
        super.onResume()
        polling = true
        if (!thermalHeld) {
            thermalHeld = true
            ThermalMonitor.acquire(this)
            ThermalMonitor.addUiListener(thermalUiListener)
        }
        schedulePoll(0)
        if (::content.isInitialized) content.restartPulses()
        // The phone's IP may have changed while we were away; re-render
        // screens that display URLs so they never show a stale address.
        val ip = ServerService.lanIp()
        if (ip != lastLanIp) {
            lastLanIp = ip
            ServerService.refresh(this)
            if (Prefs.isSetupDone(this) && screen in URL_SCREENS) showScreen(screen)
        }
    }

    override fun onDestroy() {
        polling = false
        diagGeneration++
        handler.removeCallbacksAndMessages(null)
        ThermalMonitor.removeUiListener(thermalUiListener)
        if (thermalHeld) {
            thermalHeld = false
            ThermalMonitor.release()
        }
        connectivityCallback?.let { cb ->
            try {
                (getSystemService(CONNECTIVITY_SERVICE) as ConnectivityManager)
                    .unregisterNetworkCallback(cb)
            } catch (e: Exception) { /* already unregistered */ }
        }
        connectivityCallback = null
        super.onDestroy()
    }

    private fun registerConnectivityCallback() {
        try {
            val cm = getSystemService(CONNECTIVITY_SERVICE) as ConnectivityManager
            val cb = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) = onNetworkChanged()
                override fun onLost(network: Network) = onNetworkChanged()
                override fun onCapabilitiesChanged(
                    network: Network,
                    caps: android.net.NetworkCapabilities
                ) = onNetworkChanged()
            }
            connectivityCallback = cb
            if (android.os.Build.VERSION.SDK_INT >= 24) {
                cm.registerDefaultNetworkCallback(cb)
            } else {
                // API 23: no default-network callback; an empty
                // request reports every network, which is enough
                // for the IP-refresh purpose here.
                cm.registerNetworkCallback(NetworkRequest.Builder().build(), cb)
            }
        } catch (e: Exception) {
            // No callback: onResume IP refresh still covers the common case.
            connectivityCallback = null
        }
    }

    private fun onNetworkChanged() {
        // Phase 4: cloud scheduler needs the radio state live, even
        // when the LAN IP itself did not change.
        val appCtx = applicationContext
        Thread { NetworkState.pushToEngine(appCtx) }.start()
        handler.post {
            if (!polling) return@post // background: no UI work, no polling
            val ip = ServerService.lanIp()
            if (ip == lastLanIp) return@post
            lastLanIp = ip
            ServerService.refresh(this)
            if (Prefs.isSetupDone(this) && screen in URL_SCREENS) showScreen(screen)
        }
    }

    override fun onPause() {
        polling = false
        diagGeneration++ // discard any in-flight diagnostics result
        handler.removeCallbacksAndMessages(null)
        ThermalMonitor.removeUiListener(thermalUiListener)
        if (thermalHeld) {
            thermalHeld = false
            ThermalMonitor.release()
        }
        super.onPause()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (screen == "files" && filesRoot != null) {
            goUp()
        } else if (screen in SERVICE_SUBSCREENS) {
            closeServiceFolder()
        } else if (screen == "diagnostics") {
            showScreen("overview")
        } else {
            @Suppress("DEPRECATION")
            super.onBackPressed()
        }
    }

    private fun pollIntervalMs(): Long =
        if (Prefs.liteMode(this)) 5000L else 2000L

    private fun schedulePoll(delayMs: Long) {
        handler.removeCallbacks(pollRunnable)
        if (polling) handler.postDelayed(pollRunnable, delayMs)
    }

    private val pollRunnable = Runnable { pollTick() }

    /**
     * One batched poll: a single nativeStatus parse on a background
     * thread, plus transfers/cloud only when that screen is showing.
     * The main thread only applies diffs. Runs only while resumed
     * (onPause removes callbacks; nothing polls in the background).
     * Diagnostics piggybacks at its own 5 s / 15 s (Lite) cadence and
     * only while the diagnostics screen is visible.
     */
    private fun pollTick() {
        if (!polling || pollInFlight) {
            if (polling) schedulePoll(pollIntervalMs())
            return
        }
        pollInFlight = true
        val scr = screen
        Thread {
            try {
                val status = fetchStatusFresh()
                val transfers = if (scr == "overview" || scr == "files")
                    fetchTransfers() else null
                // Live monitoring: sample real telemetry only while a
                // monitoring screen is visible; rides the existing
                // poll (2 s, 5 s Lite), pauses with onPause.
                val telemetry = if (scr == "overview" || scr == "diagnostics" || scr == "network")
                    Telemetry.sample(applicationContext) else null
                var cloudSig: String? = null
                if (scr == "cloud" && status.optBoolean("running")) {
                    val st = cloudCall("status")
                    val runs = st.optJSONArray("active_runs")
                    cloudSig = "${runs?.length() ?: 0}|${st.optInt("pending_conflicts")}|" +
                        "${st.optBoolean("paused")}|" +
                        (0 until (runs?.length() ?: 0)).joinToString(",") {
                            val r = runs!!.getJSONObject(it)
                            "${r.optInt("files_done")}/${r.optInt("files_total")}"
                        }
                }
                handler.post {
                    if (!polling || isDestroyed) return@post
                    updateStatusLine(status)
                    if (transfers != null && scr == screen) {
                        lastTransfers = transfers
                        val sig = transfers.joinToString(",") {
                            "${it.id}:${it.bytesDone}:${it.status}"
                        }
                        if (sig != transfersSignature) {
                            transfersSignature = sig
                            transfersContainer?.let { fillTransfers(it, transfers) }
                        }
                    }
                    if (cloudSig != null && cloudSig != cloudSignature &&
                        screen == "cloud") fillCloud()
                    if (telemetry != null && scr == screen) updateMonitorPanel(telemetry)
                    if (screen == "diagnostics") refreshDiagnostics()
                }
            } catch (e: Throwable) {
                // Engine mid-restart: next tick retries.
            } finally {
                pollInFlight = false
                handler.post { if (polling) schedulePoll(pollIntervalMs()) }
            }
        }.start()
    }

    // ---------- shell ----------

    private fun buildShell() {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(p.bg)
        }
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), dp(16), dp(20), dp(8))
        }
        // Brand mark (rc.10): phone-node hub, same geometry as the
        // launcher icon — not a plain "N" any more.
        header.addView(BrandMarkView(this, p).apply {
            layoutParams = LinearLayout.LayoutParams(dp(40), dp(40))
                .apply { marginEnd = dp(12) }
            contentDescription = "NODEVA"
        })
        val brand = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        brand.addView(tv(p, "NODEVA", 20f, p.ink, bold = true, spacing = 0.22f))
        brand.addView(tv(p, "YOUR OLD PHONE. YOUR OWN INFRASTRUCTURE.", 8.5f, p.dim, spacing = 0.16f))
        header.addView(brand, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        statusLine = tv(p, "", 11.5f, p.dim, bold = true, mono = true).apply {
            background = box(p, p.inset, p.line, radiusDp = 999)
            setPadding(dp(12), dp(7), dp(12), dp(7))
            contentDescription = "Server status"
        }
        lastStatusLineText = "" // fresh view: dedupe must not blank it
        header.addView(statusLine)
        root.addView(header)

        // Screen context strip (rc.7): the header now says where
        // you are, not just the brand on every screen.
        val contextRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), dp(2), dp(20), dp(6))
        }
        contextRow.addView(View(this).apply {
            background = android.graphics.drawable.GradientDrawable().apply {
                shape = android.graphics.drawable.GradientDrawable.OVAL
                setColor(p.sage)
            }
            layoutParams = LinearLayout.LayoutParams(dp(7), dp(7))
                .apply { marginEnd = dp(8) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        contextRow.addView(tv(p, screenContextLabel(), 11f, p.dim,
            bold = true, spacing = 0.14f).apply {
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
        })
        root.addView(contextRow)

        content = FrameLayout(this)
        root.addView(content, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f
        ))

        // Bottom nav: organic bump bar (rc.3, Ariiq's reference).
        // The hill + lifted circle glide to the active tab with
        // spring easing; lastNavIndex survives shell rebuilds so
        // the glide starts from the previous tab, never jumps.
        val tabs = listOf(
            NavTab("overview", "Overview", R.drawable.ic_dashboard),
            NavTab("services", "Services", R.drawable.ic_server),
            NavTab("files", "Files", R.drawable.ic_folder),
            NavTab("network", "Network", R.drawable.ic_globe),
            NavTab("activity", "Activity", R.drawable.ic_activity),
            NavTab("settings", "Settings", R.drawable.ic_settings)
        )
        val activeIndex = tabs.indexOfFirst {
            it.id == screen || (it.id == "services" && screen in SERVICE_SUBSCREENS)
        }.coerceAtLeast(0)
        val nav = BumpNavView(this, p, tabs, lastNavIndex) { index ->
            if (Prefs.isSetupDone(this)) showScreen(tabs[index].id)
        }.apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                marginStart = dp(14); marginEnd = dp(14)
                topMargin = dp(2); bottomMargin = dp(14)
            }
        }
        if (activeIndex != lastNavIndex) {
            nav.post { nav.setActive(activeIndex, animate = true) }
        } else {
            nav.setActive(activeIndex, animate = false)
        }
        lastNavIndex = activeIndex
        root.addView(nav)
        setContentView(root)
        refreshStatusLine()
    }

    private fun scrollPage(build: LinearLayout.() -> Unit): View {
        val page = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(8), dp(20), dp(32))
        }
        page.build()
        return ScrollView(this).apply { addView(page) }
    }

    private fun screenContextLabel(): String = when (screen) {
        "services" -> "SERVICES · SERVICE MANAGER"
        "websites" -> "SERVICES · WEBSITES"
        "media" -> "SERVICES · MEDIA"
        "api" -> "SERVICES · REST API"
        "cloud" -> "SERVICES · PERSONAL CLOUD"
        "dashboard" -> "SERVICES · DASHBOARD"
        "files" -> "FILES · SHARED FOLDERS"
        "network" -> "NETWORK · ACCESS & INTERFACES"
        "activity" -> "ACTIVITY · ENGINE LOG"
        "settings" -> "SETTINGS · SERVER & APP"
        "diagnostics" -> "OVERVIEW · DIAGNOSTICS"
        else -> "OVERVIEW · LIVE INFRASTRUCTURE"
    }

    private fun navOrder(id: String): Int = when (id) {
        "overview", "diagnostics" -> 0
        "services", "websites", "media", "api", "cloud", "dashboard" -> 1
        "files" -> 2
        "network" -> 3
        "activity" -> 4
        "settings" -> 5
        else -> 0
    }

    private fun showScreen(id: String, suppressEntrance: Boolean = false) {
        // rc.9: remember where this screen was scrolled to before
        // the shell/content are rebuilt underneath it.
        currentScrollView?.let { scrollMemory[screen] = it.scrollY }
        val sameScreen = id == screen
        // Direction of travel drives the entrance slide (rc.7).
        val direction = when {
            id == screen -> 0
            id in SERVICE_SUBSCREENS && screen == "services" -> 1
            screen in SERVICE_SUBSCREENS && id == "services" -> -1
            id == "diagnostics" -> 1
            screen == "diagnostics" -> -1
            else -> navOrder(id).compareTo(navOrder(screen))
        }
        screen = id
        entriesContainer = null
        transfersContainer = null
        if (id != "diagnostics") {
            diagContainer = null
            diagGeneration++ // leaving diagnostics cancels its refresh
        }
        buildShell()
        content.removeAllViews()
        val screenView = when (id) {
            "services" -> servicesScreen()
            "websites" -> websitesScreen()
            "media" -> mediaScreen()
            "api" -> apiScreen()
            "dashboard" -> dashboardScreen()
            "cloud" -> cloudScreen()
            "files" -> filesScreen()
            "network" -> networkScreen()
            "diagnostics" -> diagnosticsScreen()
            "activity" -> activityScreen()
            "settings" -> settingsScreen()
            else -> overviewScreen()
        }
        content.addView(screenView)
        currentScrollView = screenView as? ScrollView
        val restoreY = scrollMemory[id] ?: 0
        if (restoreY > 0) {
            // Post: the new page has no height until first layout;
            // scrollTo clamps if the content got shorter.
            currentScrollView?.post { currentScrollView?.scrollTo(0, restoreY) }
        }
        // rc.9: a same-screen rebuild (toggle/theme/IP refresh) and
        // the folder morph must not replay the entrance animation —
        // that replay was half of the visible "jump".
        if (!suppressEntrance && !sameScreen) {
            screenView.animateScreenIn(direction)
            if (restoreY == 0) {
                val page = (screenView as? ScrollView)?.getChildAt(0) as? LinearLayout
                page?.animateChildrenIn()
            }
        }
        refreshStatusLine()
    }

    /** Fresh status: one JNI crossing, one parse, cached for reuse. */
    private fun fetchStatusFresh(): JSONObject {
        val s = try {
            JSONObject(EngineBridge.nativeStatus())
        } catch (e: Throwable) {
            JSONObject().put("running", false)
        }
        statusCache = s
        statusCacheAtMs = System.currentTimeMillis()
        return s
    }

    /** Cached status (max 1.5 s old). Screens used to each call
     *  nativeStatus() again; now they share the poll's parse. */
    private fun engineStatus(): JSONObject {
        val cached = statusCache
        if (cached != null &&
            System.currentTimeMillis() - statusCacheAtMs < 1500) return cached
        return fetchStatusFresh()
    }

    private fun refreshStatusLine() {
        if (!::statusLine.isInitialized) return
        updateStatusLine(engineStatus())
    }

    private fun updateStatusLine(s: JSONObject) {
        if (!::statusLine.isInitialized) return
        val running = s.optBoolean("running")
        val lite = s.optJSONObject("perf")?.optBoolean("lite_mode", false) == true ||
            s.optBoolean("lite_mode", false)
        val text = if (running) {
            "● RUNNING :${s.optInt("port")}" + if (lite) " · LITE" else ""
        } else "○ STOPPED"
        if (text == lastStatusLineText) return
        lastStatusLineText = text
        statusLine.setTextColor(if (running) p.green else p.dim)
        statusLine.background = box(
            p, if (running) p.sageTint else p.inset,
            if (running) p.sageTint else p.line, radiusDp = 999
        )
        statusLine.text = text
        if (motionEnabled()) {
            statusLine.scaleX = 0.96f
            statusLine.scaleY = 0.96f
            statusLine.animate().scaleX(1f).scaleY(1f)
                .setDuration(340)
                .setInterpolator(
                    android.view.animation.DecelerateInterpolator())
                .start()
        }
    }

    // ---------- setup ----------

    private fun showSetup() {
        content.removeAllViews()
        val usernameField = nodevaInput(
            p, "Username", hint = "Username", initial = "admin")
        val usernameInput = usernameField.edit
        val passwordField = nodevaInput(
            p, "Password", hint = "Minimum 8 characters",
            helper = "Hashed with Argon2id, encrypted with Android Keystore.",
            password = true)
        val passwordInput = passwordField.edit
        val generatedLabel = tv(p, "", 13f, p.amber, mono = true)
        val lanSwitch = NodevaSwitch(this, p).apply {
            // rc.8: explicit size — never rely on default measure.
            layoutParams = LinearLayout.LayoutParams(dp(64), dp(48))
            isChecked = false
            contentDescription = "Allow access from my local network (LAN)"
        }
        val lanRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = dp(56)
            addView(tv(p, "Allow access from my local network (LAN)",
                15f, p.ink).apply {
                layoutParams = LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            addView(lanSwitch)
        }
        content.addView(scrollPage {
            addView(tv(p, "Set up your home server", 22f, p.ink, bold = true).apply {
                setPadding(0, dp(16), 0, dp(8))
            })
            addView(tv(p,
                "NODEVA turns this phone into a small personal server: files, " +
                "a web admin panel, and a REST API, served by a native Rust engine " +
                "inside the app. No cloud account, no mandatory internet.",
                15f, p.dim))
            addView(sectionLabel(p, "Security first"))
            addView(tv(p,
                "• The server binds to this phone only (127.0.0.1) until you explicitly enable LAN access.\n" +
                "• Every request needs the admin login below. Passwords are hashed with Argon2id; " +
                "the hash is encrypted with the Android Keystore.\n" +
                "• Files are served only from folders you explicitly share: the NODEVA sandbox " +
                "folder, plus any folder you later add yourself through Android's folder picker. " +
                "Nothing else on the phone is reachable, and NODEVA asks for no storage permission.\n" +
                "• Never expose this server directly to the internet.",
                14f, p.dim))
            addView(sectionLabel(p, "Admin account"))
            addView(usernameField.view)
            addView(passwordField.view)
            addView(nodevaButton(p, "Generate a strong password").apply {
                setOnClickListener {
                    val pw = generatePassword()
                    passwordInput.setText(pw)
                    generatedLabel.text = "Write this down now, it is shown once:\n$pw"
                }
            })
            addView(generatedLabel)
            addView(sectionLabel(p, "Network"))
            addView(lanRow)
            addView(tv(p,
                "Off: only this phone can reach the server. On: other devices on your " +
                "Wi-Fi can sign in at the address shown on the Overview screen.",
                13f, p.dim))
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(20)) })
            addView(nodevaButton(p, "Create account and finish setup", primary = true).apply {
                setOnClickListener {
                    val user = usernameInput.text.toString().trim()
                    val pass = passwordInput.text.toString()
                    var valid = true
                    if (user.isEmpty()) {
                        usernameField.setError("Username is required"); valid = false
                    } else usernameField.setError(null)
                    if (pass.length < 8) {
                        passwordField.setError("Use at least 8 characters"); valid = false
                    } else passwordField.setError(null)
                    if (!valid) return@setOnClickListener
                    Thread {
                        val hash = EngineBridge.nativeHashPassword(pass)
                        runOnUiThread {
                            if (hash.isEmpty()) { toast("Password hashing failed"); return@runOnUiThread }
                            Prefs.setUsername(this@MainActivity, user)
                            Prefs.setPasswordHash(this@MainActivity, hash)
                            Prefs.setLanEnabled(this@MainActivity, lanSwitch.isChecked)
                            Prefs.setSetupDone(this@MainActivity, true)
                            toast("Setup complete")
                            showScreen("overview")
                        }
                    }.start()
                }
            })
        })
    }

    private fun generatePassword(): String {
        val alphabet = "abcdefghjkmnpqrstuvwxyzABCDEFGHJKMNPQRSTUVWXYZ23456789"
        val rnd = SecureRandom()
        return (1..16).map { alphabet[rnd.nextInt(alphabet.length)] }.joinToString("")
    }

    // ---------- overview ----------


    // ---------- rc.6 metric cards (anti "teks surat") ----------
    // Overview/Network/Activity/Settings/Diagnostics used to stack
    // flat label/value rows + long paragraphs. These components are
    // the shared replacement: soft-layered cards, 2-column metric
    // grids (icon + small label + big readable value), semantic
    // status chips, copy chips for long mono values, and long
    // explanations folded into infoDisclosure. Data stays real;
    // unknown values render as an explicit dash / n/a.

    private enum class Tone { GOOD, MUTED, WARN, BAD }

    private data class Metric(
        val icon: Int, val label: String, val value: String,
        val sub: String? = null, val tone: Tone = Tone.MUTED,
        val monoValue: Boolean = false,
        /** Animate a plain numeric value up from 0 on entry. */
        val countUp: Boolean = false
    )

    private fun toneColor(tone: Tone): Int = when (tone) {
        Tone.GOOD -> p.green
        Tone.WARN -> p.amber
        Tone.BAD -> p.red
        Tone.MUTED -> p.dim
    }

    private fun toneTint(tone: Tone): Int = when (tone) {
        Tone.GOOD -> p.sageTint
        Tone.WARN -> p.sandTint
        Tone.BAD -> p.redTint
        Tone.MUTED -> p.inset
    }

    /** Semantic status pill: dot + short text, never a paragraph. */
    private fun statusChip(
        text: String, tone: Tone, pulse: Boolean = false
    ): TextView =
        tv(p, (if (tone == Tone.GOOD) "● " else "○ ") + text,
            11f, toneColor(tone), bold = true, spacing = 0.06f).apply {
            background = box(p, toneTint(tone), toneTint(tone), radiusDp = 999)
            setPadding(dp(11), dp(6), dp(11), dp(6))
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
            contentDescription = text
            if (pulse) startPulse(minAlpha = 0.55f)
        }

    private fun metricCell(m: Metric): View {
        val cell = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = box(p, p.inset, p.line, radiusDp = 18)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            minimumHeight = dp(82)
            contentDescription = "${m.label}: ${m.value}" +
                (m.sub?.let { ", $it" } ?: "")
        }
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        head.addView(ImageView(this).apply {
            setImageResource(m.icon)
            setColorFilter(toneColor(m.tone))
            layoutParams = LinearLayout.LayoutParams(dp(17), dp(17))
                .apply { marginEnd = dp(7) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        head.addView(tv(p, m.label.uppercase(), 9.5f, p.dim,
            bold = true, spacing = 0.12f).apply {
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
        })
        cell.addView(head)
        cell.addView(tv(p, m.value, 17f, p.ink, bold = true,
            mono = m.monoValue).apply {
            maxLines = 2
            ellipsize = android.text.TextUtils.TruncateAt.END
            setPadding(0, dp(5), 0, 0)
            val numeric = m.value.replace(",", "").toDoubleOrNull()
            if (m.countUp && numeric != null) {
                val decimals = m.value.substringAfter(".", "")
                    .takeWhile { it.isDigit() }.length
                countUpTo(numeric) { v ->
                    if (decimals > 0) String.format(Locale.US, "%.${decimals}f", v)
                    else v.toLong().toString()
                }
            }
        })
        if (!m.sub.isNullOrBlank()) {
            cell.addView(tv(p, m.sub, 11.5f, p.dim).apply {
                maxLines = 2
                ellipsize = android.text.TextUtils.TruncateAt.END
            })
        }
        return cell
    }

    /** 2-column metric grid; an odd last cell spans via a spacer so
     *  columns stay aligned. Cells are display-only (no touch
     *  blockers); interactive cards are built separately. */
    private fun metricGrid(metrics: List<Metric>): View {
        val wrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        metrics.chunked(2).forEach { pair ->
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(10) }
            }
            pair.forEachIndexed { i, m ->
                row.addView(metricCell(m), LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f
                ).apply { if (i == 0 && pair.size > 1) marginEnd = dp(10) })
            }
            if (pair.size == 1) row.addView(View(this),
                LinearLayout.LayoutParams(0, 1, 1f))
            wrap.addView(row)
        }
        wrap.animateChildrenIn()
        return wrap
    }

    /** Long mono value (URL/path) as a chip with a real Copy action
     *  instead of a wrapped paragraph. Copy target is >= 48dp. */
    private fun copyChip(label: String, value: String): View {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = box(p, p.inset, p.line, radiusDp = 18)
            setPadding(dp(14), dp(8), dp(8), dp(8))
            minimumHeight = dp(56)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(10) }
        }
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        texts.addView(tv(p, label.uppercase(), 9.5f, p.dim,
            bold = true, spacing = 0.12f))
        texts.addView(tv(p, value, 12.5f, p.ink, mono = true).apply {
            maxLines = 2
            ellipsize = android.text.TextUtils.TruncateAt.MIDDLE
        })
        row.addView(texts, LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        row.addView(tv(p, "Copy", 13f, p.green, bold = true).apply {
            background = box(p, p.sageTint, p.sageTint, radiusDp = 999)
            gravity = Gravity.CENTER
            minWidth = dp(64)
            minimumHeight = dp(48)
            setPadding(dp(14), dp(10), dp(14), dp(10))
            isClickable = true
            isFocusable = true
            contentDescription = "Copy $label"
            addPressFeedback()
            setOnClickListener {
                try {
                    (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager)
                        .setPrimaryClip(ClipData.newPlainText(label, value))
                    toast("$label copied")
                } catch (e: Exception) {
                    toast("Copy failed")
                }
            }
        })
        return row
    }

    /** One engine log event as a card row (Activity + Diagnostics):
     *  level dot, service, time, message. Display-only. */
    private fun logCard(l: JSONObject): View {
        val level = l.optString("level").ifEmpty { "info" }
        val tone = when (level) {
            "warn" -> Tone.WARN; "error" -> Tone.BAD; else -> Tone.MUTED
        }
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            background = box(p, p.inset, p.line, radiusDp = 16)
            setPadding(dp(14), dp(11), dp(14), dp(11))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(8) }
        }
        row.addView(View(this).apply {
            background = android.graphics.drawable.GradientDrawable().apply {
                shape = android.graphics.drawable.GradientDrawable.OVAL
                setColor(toneColor(tone))
            }
            layoutParams = LinearLayout.LayoutParams(dp(9), dp(9))
                .apply { marginEnd = dp(11); topMargin = dp(5) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        head.addView(tv(p, l.optString("service").ifEmpty { "engine" },
            13.5f, p.ink, bold = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
        })
        head.addView(statusChip(level.uppercase(), tone))
        texts.addView(head)
        texts.addView(tv(p, l.optString("message"), 13f, p.dim).apply {
            setPadding(0, dp(3), 0, 0)
        })
        texts.addView(tv(p, fmtDate(l.optLong("ts_unix") * 1000),
            11f, p.dim, mono = true))
        row.addView(texts, LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        return row
    }

    private fun overviewScreen(): View {
        val s = engineStatus()
        val running = s.optBoolean("running")
        val root = Prefs.rootDir(this)
        val safCount = Prefs.safRoots(this).size
        val sites = Prefs.websites(this)
        val mediaRootCount = Prefs.mediaRoots(this).size
        val transfers = fetchTransfers()
        lastTransfers = transfers
        val activeTransfers = transfers.count { it.isActive }
        return scrollPage {
            // Server-status hero (rc.7): state, address and the
            // primary actions in one strong card.
            val hero = card(p).apply {
                background = box(p, p.surface, p.line, radiusDp = 20)
                setPadding(dp(18), dp(16), dp(18), dp(14))
            }
            val heroHead = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            heroHead.addView(tv(p,
                if (running) "Server running" else "Server stopped",
                24f, if (running) p.green else p.ink, bold = true).apply {
                layoutParams = LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            heroHead.addView(statusChip(
                if (running) "LIVE" else "OFFLINE",
                if (running) Tone.GOOD else Tone.MUTED, pulse = running))
            hero.addView(heroHead)
            hero.addView(tv(p,
                if (running) ServerService.accessUrl(this@MainActivity)
                else "Start the server to serve files from this phone.",
                15f, p.dim, mono = running).apply {
                setPadding(0, dp(4), 0, dp(10))
            })
            val heroActions = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            heroActions.addView(nodevaButton(p,
                if (running) "Stop server" else "Start server",
                primary = !running).apply {
                contentDescription =
                    if (running) "Stop server" else "Start server"
                setOnClickListener {
                    if (running) ServerService.stop(this@MainActivity)
                    else ServerService.startFromUi(this@MainActivity)
                        ?.let { toast(it) }
                    handler.postDelayed({ showScreen("overview") }, 700)
                }
            })
            if (running) {
                heroActions.addView(nodevaButton(p, "Restart").apply {
                    contentDescription = "Restart server"
                    setOnClickListener {
                        ServerService.restart(this@MainActivity)
                            ?.let { toast(it) }
                        handler.postDelayed({ showScreen("overview") }, 1200)
                    }
                })
                heroActions.addView(nodevaButton(p, "Copy URL").apply {
                    contentDescription = "Copy access URL"
                    setOnClickListener {
                        try {
                            (getSystemService(CLIPBOARD_SERVICE)
                                as ClipboardManager).setPrimaryClip(
                                ClipData.newPlainText("Access URL",
                                    ServerService.accessUrl(
                                        this@MainActivity)))
                            toast("Access URL copied")
                        } catch (e: Exception) { toast("Copy failed") }
                    }
                })
            }
            hero.addView(heroActions)
            addView(hero)
            addView(sectionLabel(p, "Live monitoring"))
            addView(monitorPanel())
            addView(backgroundSection(running))

            // ---- Status: metric grid, not a letter ----
            addView(sectionLabel(p, "Status"))
            addView(metricGrid(listOf(
                Metric(R.drawable.ic_globe, "Access",
                    if (Prefs.lanEnabled(this@MainActivity)) "LAN" else "This phone",
                    if (Prefs.lanEnabled(this@MainActivity)) "login required" else "loopback only",
                    if (Prefs.lanEnabled(this@MainActivity)) Tone.GOOD else Tone.MUTED),
                Metric(R.drawable.ic_server, "Port",
                    Prefs.port(this@MainActivity).toString(),
                    if (running) "listening" else "on next start",
                    if (running) Tone.GOOD else Tone.MUTED, monoValue = true),
                Metric(R.drawable.ic_activity, "Uptime",
                    if (running) fmtUptime(s.optLong("uptime_secs")) else "—",
                    if (running) "since server start" else "server stopped",
                    if (running) Tone.GOOD else Tone.MUTED),
                Metric(R.drawable.ic_cloud, "Sessions",
                    if (running) s.optInt("active_sessions").toString() else "—",
                    "signed-in clients",
                    if (running) Tone.GOOD else Tone.MUTED, countUp = running),
                Metric(R.drawable.ic_api, "Requests",
                    if (running) s.optInt("total_requests").toString() else "—",
                    "served this run",
                    if (running) Tone.GOOD else Tone.MUTED, countUp = running),
                Metric(R.drawable.ic_activity, "Thermal",
                    if (ThermalMonitor.supported)
                        ThermalMonitor.label(ThermalMonitor.level) else "n/a",
                    if (ThermalMonitor.supported)
                        "level ${ThermalMonitor.level}" else "Android < 10",
                    when {
                        !ThermalMonitor.supported -> Tone.MUTED
                        ThermalMonitor.level >= 3 -> Tone.BAD
                        ThermalMonitor.level >= 2 -> Tone.WARN
                        else -> Tone.GOOD
                    }),
                Metric(R.drawable.ic_dashboard, "Lite Mode",
                    if (Prefs.liteMode(this@MainActivity)) "On" else "Off",
                    if (Prefs.liteMode(this@MainActivity))
                        "applies on server start" else "full performance",
                    if (Prefs.liteMode(this@MainActivity)) Tone.GOOD else Tone.MUTED),
                Metric(R.drawable.ic_lock, "Read-only",
                    if (Prefs.readOnly(this@MainActivity)) "On" else "Off",
                    if (Prefs.readOnly(this@MainActivity))
                        "uploads blocked" else "read / write",
                    if (Prefs.readOnly(this@MainActivity)) Tone.WARN else Tone.MUTED)
            )))

            // ---- Services: mini folder chips with live dots ----
            val services = fetchServices(s)
            addView(sectionLabel(p,
                "Services · ${services.count { it.enabled }} of ${services.size} enabled"))
            val svcCard = card(p)
            services.chunked(3).forEach { trio ->
                val row = LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.HORIZONTAL
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(10) }
                }
                trio.forEachIndexed { i, svc ->
                    val on = if (running) svc.isActive else svc.enabled
                    val stateText = when {
                        running && svc.status.isNotEmpty() -> svc.status
                        svc.enabled -> "enabled"
                        else -> "disabled"
                    } + if (svc.activeConnections > 0)
                        " · ${svc.activeConnections}" else ""
                    val cell = LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.VERTICAL
                        gravity = Gravity.CENTER_HORIZONTAL
                        background = box(p, p.inset, p.line, radiusDp = 18)
                        setPadding(dp(8), dp(13), dp(8), dp(11))
                        minimumHeight = dp(96)
                        isClickable = true
                        isFocusable = true
                        contentDescription = "${svc.name}, $stateText. Open."
                        addPressFeedback()
                        setOnClickListener {
                            serviceTarget(svc.id)?.let { showScreen(it) }
                        }
                    }
                    cell.addView(FrameLayout(this@MainActivity).apply {
                        background = box(p,
                            if (on) serviceAccent(svc.id) else p.steel,
                            if (on) serviceAccent(svc.id) else p.steel,
                            radiusDp = 13)
                        layoutParams = LinearLayout.LayoutParams(dp(42), dp(42))
                        addView(ImageView(this@MainActivity).apply {
                            setImageResource(serviceIcon(svc.id))
                            setColorFilter(
                                p.onAccent)
                            layoutParams = FrameLayout.LayoutParams(
                                dp(24), dp(24), Gravity.CENTER)
                            importantForAccessibility =
                                View.IMPORTANT_FOR_ACCESSIBILITY_NO
                        })
                    })
                    cell.addView(tv(p, svc.name, 12.5f, p.ink, bold = true)
                        .apply {
                            gravity = Gravity.CENTER
                            maxLines = 1
                            ellipsize = android.text.TextUtils.TruncateAt.END
                            setPadding(0, dp(8), 0, 0)
                        })
                    val stateRow = LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.HORIZONTAL
                        gravity = Gravity.CENTER
                    }
                    stateRow.addView(View(this@MainActivity).apply {
                        background =
                            android.graphics.drawable.GradientDrawable().apply {
                                shape = android.graphics.drawable
                                    .GradientDrawable.OVAL
                                setColor(if (on) p.green else p.dim)
                            }
                        layoutParams = LinearLayout.LayoutParams(dp(7), dp(7))
                            .apply { marginEnd = dp(5) }
                        importantForAccessibility =
                            View.IMPORTANT_FOR_ACCESSIBILITY_NO
                        if (running && on) startPulse()
                    })
                    stateRow.addView(tv(p, stateText, 10.5f,
                        if (on) p.green else p.dim, bold = true).apply {
                        maxLines = 1
                        ellipsize = android.text.TextUtils.TruncateAt.END
                    })
                    cell.addView(stateRow)
                    row.addView(cell, LinearLayout.LayoutParams(
                        0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f
                    ).apply { if (i < trio.size - 1) marginEnd = dp(10) })
                }
                repeat(3 - trio.size) {
                    row.addView(View(this@MainActivity),
                        LinearLayout.LayoutParams(0, 1, 1f)
                            .apply { marginStart = dp(10) })
                }
                svcCard.addView(row)
            }
            svcCard.addView(metricGrid(listOf(
                Metric(R.drawable.ic_globe, "Websites",
                    sites.count { it.enabled }.toString(),
                    "enabled · ${sites.count { it.public }} public",
                    Tone.MUTED, countUp = true),
                Metric(R.drawable.ic_media, "Media folders",
                    (1 + mediaRootCount).toString(),
                    "sandbox + picked", Tone.MUTED, countUp = true)
            )))
            addView(svcCard)

            // ---- Storage: big free number + animated dot bar ----
            addView(sectionLabel(p, "Storage"))
            val storageCard = card(p)
            val totalSpace = root.totalSpace
            val usedPct = if (totalSpace > 0)
                ((totalSpace - root.freeSpace).toFloat() / totalSpace * 100f)
                else null
            val storageHead = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            val storageTexts = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
            }
            storageTexts.addView(tv(p, "FREE ON SANDBOX VOLUME", 9.5f,
                p.dim, bold = true, spacing = 0.12f))
            storageTexts.addView(tv(p, fmtBytes(root.freeSpace), 27f,
                p.ink, bold = true).apply {
                val gb = root.freeSpace / 1_000_000_000.0
                if (gb >= 0.1) countUpTo(gb) { v ->
                    String.format(Locale.US, "%.1f GB", v)
                }
            })
            storageHead.addView(storageTexts, LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
            storageHead.addView(statusChip(
                usedPct?.let { "${it.toInt()}% used" } ?: "n/a",
                when {
                    usedPct == null -> Tone.MUTED
                    usedPct >= 90f -> Tone.BAD
                    usedPct >= 75f -> Tone.WARN
                    else -> Tone.GOOD
                }))
            storageCard.addView(storageHead)
            storageCard.addView(DotBarView(this@MainActivity, p).apply {
                contentDescription = "Storage used " +
                    (usedPct?.let { "${it.toInt()} percent" } ?: "unknown")
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, dp(30)
                ).apply { topMargin = dp(10); bottomMargin = dp(12) }
                animateTo(usedPct)
            })
            storageCard.addView(metricGrid(listOf(
                Metric(R.drawable.ic_folder, "Shared roots",
                    (1 + safCount).toString(),
                    "1 sandbox + $safCount picked", Tone.MUTED,
                    countUp = true),
                Metric(R.drawable.ic_cloud, "Active transfers",
                    activeTransfers.toString(),
                    if (activeTransfers > 0) "moving now" else "idle",
                    if (activeTransfers > 0) Tone.GOOD else Tone.MUTED,
                    countUp = true)
            )))
            storageCard.addView(copyChip("Sandbox folder", root.absolutePath))
            storageCard.addView(infoDisclosure(
                "Shared folders & restart",
                "The sandbox folder above is reachable over USB / the " +
                    "Files app. Manage shared folders in Files; root " +
                    "changes apply to the web/API after a server restart."))
            addView(storageCard)

            // ---- Performance: tappable diagnostics card ----
            addView(sectionLabel(p, "Performance"))
            val perfCard = card(p).apply {
                isClickable = true
                isFocusable = true
                contentDescription = "Open diagnostics"
                addPressFeedback()
                setOnClickListener { showScreen("diagnostics") }
            }
            val perfHead = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, dp(6), 0, dp(4))
            }
            perfHead.addView(FrameLayout(this@MainActivity).apply {
                background = box(p, p.sageTint, p.sageTint, radiusDp = 14)
                layoutParams = LinearLayout.LayoutParams(dp(46), dp(46))
                    .apply { marginEnd = dp(13) }
                addView(ImageView(this@MainActivity).apply {
                    setImageResource(R.drawable.ic_activity)
                    setColorFilter(p.green)
                    layoutParams = FrameLayout.LayoutParams(
                        dp(26), dp(26), Gravity.CENTER)
                    importantForAccessibility =
                        View.IMPORTANT_FOR_ACCESSIBILITY_NO
                })
            })
            val perfTexts = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
            }
            perfTexts.addView(tv(p, "Diagnostics", 17f, p.ink, bold = true))
            perfTexts.addView(tv(p,
                "Engine + app memory · thermal · cache · sync queue",
                12.5f, p.dim))
            perfHead.addView(perfTexts, LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
            perfHead.addView(tv(p, "›", 22f, p.dim, bold = true).apply {
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
            perfCard.addView(perfHead)
            perfCard.addView(metricGrid(listOf(
                Metric(R.drawable.ic_activity, "Thermal",
                    if (ThermalMonitor.supported)
                        ThermalMonitor.label(ThermalMonitor.level) else "n/a",
                    if (ThermalMonitor.supported)
                        "level ${ThermalMonitor.level}" else "Android < 10",
                    when {
                        !ThermalMonitor.supported -> Tone.MUTED
                        ThermalMonitor.level >= 3 -> Tone.BAD
                        ThermalMonitor.level >= 2 -> Tone.WARN
                        else -> Tone.GOOD
                    }),
                Metric(R.drawable.ic_dashboard, "Lite Mode",
                    if (Prefs.liteMode(this@MainActivity)) "On" else "Off",
                    "refresh ${Prefs.diagnosticsIntervalSecs(this@MainActivity)} s " +
                        "while open",
                    if (Prefs.liteMode(this@MainActivity)) Tone.GOOD
                    else Tone.MUTED)
            )))
            addView(perfCard)

            addView(transfersSection(transfers))
        }
    }

    // ---------- always-on background ----------

    private fun batteryExempt(): Boolean = try {
        (getSystemService(POWER_SERVICE) as PowerManager)
            .isIgnoringBatteryOptimizations(packageName)
    } catch (e: Exception) { false }

    private fun openBatterySettings() {
        // Official system settings page; NODEVA never changes the
        // exemption itself and never forces the user. The direct
        // request dialog needs a sensitive permission, so we open
        // the list and let the user decide there.
        val intents = listOf(
            Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS),
            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.parse("package:$packageName"))
        )
        for (i in intents) {
            try { startActivity(i); return } catch (e: Exception) { /* try next */ }
        }
        toast("Open system Settings > Apps > NODEVA > Battery manually")
    }

    private fun backgroundSection(running: Boolean): View {
        val wrap = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        wrap.addView(sectionLabel(p, "Background operation"))
        val exempt = batteryExempt()
        val bgCard = card(p)
        // Headline state + semantic chips instead of five flat rows.
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(6), 0, dp(12))
        }
        val headTexts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        headTexts.addView(tv(p,
            if (running) "Serving in background" else "Background idle",
            17f, p.ink, bold = true))
        headTexts.addView(tv(p,
            if (running) "Foreground service · notification shown"
            else "Foreground service stopped",
            12.5f, p.dim))
        head.addView(headTexts, LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        head.addView(statusChip(
            if (running) "RUNNING" else "STOPPED",
            if (running) Tone.GOOD else Tone.MUTED, pulse = running))
        bgCard.addView(head)
        bgCard.addView(metricGrid(listOf(
            Metric(R.drawable.ic_server, "Server state",
                ServerService.state.name.lowercase(),
                if (running) "engine live" else "engine off",
                if (running) Tone.GOOD else Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_battery, "Battery",
                if (exempt) "Unrestricted" else "Optimized",
                if (exempt) "exempt from Doze kills"
                else "may be killed screen-off",
                if (exempt) Tone.GOOD else Tone.WARN),
            Metric(R.drawable.ic_add, "Auto-start",
                if (Prefs.autoStartAfterBoot(this)) "On" else "Off",
                "after reboot + unlock",
                if (Prefs.autoStartAfterBoot(this)) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_activity, "Keep CPU awake",
                if (Prefs.wakeLock(this)) "On" else "Off",
                if (Prefs.wakeLock(this)) "opt-in wake lock"
                else "no wake lock held",
                if (Prefs.wakeLock(this)) Tone.WARN else Tone.MUTED)
        )))
        val lastErr = Prefs.lastBackgroundError(this)
        if (lastErr.isNotEmpty()) {
            bgCard.addView(LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = box(p, p.sandTint, p.sandTint, radiusDp = 16)
                setPadding(dp(14), dp(11), dp(14), dp(11))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(10) }
                addView(tv(p, "Last background error", 13f, p.amber,
                    bold = true).apply {
                    layoutParams = LinearLayout.LayoutParams(
                        0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                })
                addView(tv(p, lastErr, 12.5f, p.dim, mono = true).apply {
                    maxLines = 2
                    ellipsize = android.text.TextUtils.TruncateAt.END
                })
            })
        }
        bgCard.addView(switchRow("Start automatically after boot",
            "Off by default · after reboot + unlock",
            Prefs.autoStartAfterBoot(this), R.drawable.ic_server) { v ->
            Prefs.setAutoStartAfterBoot(this, v)
            toast("Auto-start after boot ${if (v) "on" else "off"}")
            showScreen("overview")
        })
        if (!exempt) {
            bgCard.addView(actionRow(
                R.drawable.ic_battery, "Battery optimization settings",
                "Exempt NODEVA so the server survives screen-off"
            ) { openBatterySettings() })
        }
        bgCard.addView(infoDisclosure(
            "Why it can still be killed",
            "The server runs in a foreground service, independent of " +
                "this screen: minimize, lock the screen, or close the " +
                "dashboard and it keeps serving.\n\n" +
                "Android or the manufacturer's battery manager can " +
                "still kill it; NODEVA recovers when allowed, but " +
                "uninterrupted operation is not promised on every " +
                "device.\n\n" +
                "With optimization on, Doze and OEM battery savers may " +
                "freeze or kill the server while the screen is off. " +
                "Setting NODEVA to Unrestricted improves reliability " +
                "at some battery cost. Your choice — NODEVA does not " +
                "change it.\n\n" +
                "Auto-start: after reboot + unlock the server starts " +
                "without opening NODEVA; if Android blocks the " +
                "background start, you get a tap-to-start notification " +
                "instead."))
        wrap.addView(bgCard)
        return wrap
    }

    // ---------- transfers ----------

    private fun fetchTransfers(): List<Transfer> {
        return try {
            val arr = JSONObject(EngineBridge.nativeTransfers()).optJSONArray("transfers")
                ?: return emptyList()
            (0 until arr.length()).map { i ->
                val o = arr.getJSONObject(i)
                Transfer(
                    id = o.optString("id"),
                    kind = o.optString("kind"),
                    name = o.optString("name"),
                    bytesDone = o.optLong("bytes_done"),
                    totalBytes = o.optLong("total_bytes"),
                    status = o.optString("status", "active")
                )
            }
        } catch (e: Throwable) {
            // Engine stopped, or an older .so without the Phase 2 symbols.
            emptyList()
        }
    }

    /** Transfers block with its own container so the 2s poll can refresh
     *  just this block while Overview/Files is on screen. */
    private var refreshIcon: ImageView? = null

    private fun transfersSection(known: List<Transfer> = lastTransfers): View {
        val wrap = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        head.addView(sectionLabel(p, "Transfers").apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        // Custom refresh chip: icon spins while the fetch runs
        // (no stock spinner), 48dp target, press feedback.
        val refresh = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = box(p, p.inset, p.line, radiusDp = 999)
            setPadding(dp(14), dp(6), dp(16), dp(6))
            minimumHeight = dp(48)
            isClickable = true
            isFocusable = true
            contentDescription = "Refresh transfers"
            addPressFeedback()
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(16) }
            setOnClickListener { refreshTransfersUi() }
        }
        refreshIcon = ImageView(this).apply {
            setImageResource(R.drawable.ic_activity)
            setColorFilter(p.green)
            layoutParams = LinearLayout.LayoutParams(dp(18), dp(18))
                .apply { marginEnd = dp(8) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        refresh.addView(refreshIcon)
        refresh.addView(tv(p, "Refresh", 13.5f, p.ink, bold = true))
        head.addView(refresh)
        wrap.addView(head)
        val container = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        transfersContainer = container
        wrap.addView(container)
        fillTransfers(container, known)
        return wrap
    }

    private fun refreshTransfersUi() {
        val container = transfersContainer ?: return
        if (container.parent == null) return
        val icon = refreshIcon
        if (motionEnabled()) {
            icon?.animate()?.rotationBy(360f)?.setDuration(650)
                ?.setInterpolator(android.view.animation.DecelerateInterpolator())
                ?.start()
        }
        Thread {
            val transfers = fetchTransfers()
            handler.post {
                if (!polling || isDestroyed) return@post
                lastTransfers = transfers
                transfersSignature = transfers.joinToString(",") {
                    "${it.id}:${it.bytesDone}:${it.status}"
                }
                transfersContainer?.let { fillTransfers(it, transfers) }
            }
        }.start()
    }

    private fun fillTransfers(container: LinearLayout, transfers: List<Transfer>) {
        container.removeAllViews()
        if (transfers.isEmpty()) {
            // Visual empty state: bobbing icon tile, one helper line.
            container.addView(LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER_HORIZONTAL
                background = box(p, p.inset, p.line, radiusDp = 20)
                setPadding(dp(20), dp(22), dp(20), dp(20))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(8) }
                addView(FrameLayout(this@MainActivity).apply {
                    background = box(p, p.raised, p.line, radiusDp = 16)
                    layoutParams = LinearLayout.LayoutParams(dp(54), dp(54))
                    addView(ImageView(this@MainActivity).apply {
                        setImageResource(R.drawable.ic_cloud)
                        setColorFilter(p.steel)
                        layoutParams = FrameLayout.LayoutParams(
                            dp(28), dp(28), Gravity.CENTER)
                        importantForAccessibility =
                            View.IMPORTANT_FOR_ACCESSIBILITY_NO
                        startBob()
                    })
                })
                addView(tv(p, "No transfers yet", 16f, p.ink, bold = true)
                    .apply {
                        gravity = Gravity.CENTER
                        setPadding(0, dp(12), 0, dp(3))
                    })
                addView(tv(p,
                    "Uploads and downloads in progress will appear here.",
                    13f, p.dim).apply { gravity = Gravity.CENTER })
            })
            return
        }
        for (t in transfers) {
            val pct = if (t.totalBytes > 0)
                ((t.bytesDone * 100) / t.totalBytes).coerceIn(0, 100).toInt() else -1
            val tone = when {
                t.isActive -> Tone.GOOD
                t.status.lowercase() in setOf("failed", "error") -> Tone.BAD
                t.status.lowercase() in setOf("cancelled", "canceled") -> Tone.WARN
                else -> Tone.MUTED
            }
            val cardView = card(p)
            val head = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, dp(4), 0, dp(2))
            }
            head.addView(FrameLayout(this).apply {
                background = box(p, p.sageTint, p.sageTint, radiusDp = 13)
                layoutParams = LinearLayout.LayoutParams(dp(42), dp(42))
                    .apply { marginEnd = dp(12) }
                addView(ImageView(this@MainActivity).apply {
                    setImageResource(
                        if (t.kind.contains("up", ignoreCase = true))
                            R.drawable.ic_add else R.drawable.ic_file)
                    setColorFilter(p.green)
                    layoutParams = FrameLayout.LayoutParams(
                        dp(23), dp(23), Gravity.CENTER)
                    importantForAccessibility =
                        View.IMPORTANT_FOR_ACCESSIBILITY_NO
                })
            })
            val texts = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
            }
            texts.addView(tv(p, t.name.ifEmpty { t.id }, 15f, p.ink,
                bold = true).apply {
                maxLines = 1
                ellipsize = android.text.TextUtils.TruncateAt.END
            })
            texts.addView(tv(p,
                "${t.kind} · ${fmtBytes(t.bytesDone)}" +
                    (if (t.totalBytes > 0) " / ${fmtBytes(t.totalBytes)}" else "") +
                    (if (pct >= 0) " · $pct%" else ""),
                12f, p.dim, mono = true))
            head.addView(texts, LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
            head.addView(statusChip(t.status.uppercase(), tone,
                pulse = t.isActive))
            cardView.addView(head)
            cardView.addView(NodevaProgressView(this, p).apply {
                progress01 = if (pct >= 0) pct / 100f else 0f
                indeterminate = pct < 0 && t.isActive
                contentDescription = "Transfer progress" +
                    if (pct >= 0) " $pct percent" else ""
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, dp(7)
                ).apply { topMargin = dp(10); bottomMargin = dp(6) }
            })
            if (t.isActive) {
                cardView.addView(tv(p, "Cancel transfer", 13.5f, p.red,
                    bold = true).apply {
                    background = box(p, p.sandTint, p.sandTint, radiusDp = 999)
                    gravity = Gravity.CENTER
                    minimumHeight = dp(48)
                    setPadding(dp(18), dp(10), dp(18), dp(10))
                    isClickable = true
                    isFocusable = true
                    contentDescription = "Cancel transfer ${t.name}"
                    addPressFeedback()
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { topMargin = dp(4); bottomMargin = dp(4) }
                    setOnClickListener { cancelTransfer(t) }
                })
            }
            container.addView(cardView)
        }
        container.animateChildrenIn()
    }

    private fun cancelTransfer(t: Transfer) {
        Thread {
            val msg = try {
                val r = JSONObject(EngineBridge.nativeCancelTransfer(t.id))
                if (r.optBoolean("ok", true)) "Cancel requested: ${t.name}"
                else r.optString("message", "Cancel failed")
            } catch (e: Throwable) {
                "Cancel failed: ${e.message ?: "engine error"}"
            }
            runOnUiThread {
                toast(msg)
                refreshTransfersUi()
            }
        }.start()
    }

    // ---------- services (Phase 3) ----------

    /** One service as shown on the Services screen: live engine state
     *  when running, persisted enabled flags when stopped. */
    private data class ServiceInfo(
        val id: String,
        val name: String,
        val description: String,
        val enabled: Boolean,
        val status: String,
        val health: String,
        val activeConnections: Int,
        val error: String,
        val configSummary: String
    ) {
        val isActive: Boolean
            get() = status.lowercase() in setOf("running", "active", "ok", "healthy")
    }

    private fun serviceIcon(id: String): Int = when (id) {
        "websites" -> R.drawable.ic_globe
        "media" -> R.drawable.ic_media
        "api" -> R.drawable.ic_api
        "cloud" -> R.drawable.ic_cloud
        "dashboard" -> R.drawable.ic_dashboard
        "file_server" -> R.drawable.ic_folder
        else -> R.drawable.ic_server
    }

    private fun localServiceDefaults(): List<ServiceInfo> {
        val sites = Prefs.websites(this)
        return listOf(
        ServiceInfo("file_server", "File Server",
            "Browse, upload, download with Range streaming across the sandbox folder and SAF folders you explicitly share",
            Prefs.serviceEnabled(this, "file_server"), "", "", -1, "",
            "${allRoots().size} shared folders"),
        ServiceInfo("websites", "Websites",
            "Static sites from folders you choose, served at /sites/{slug}/",
            Prefs.serviceEnabled(this, "websites"), "", "", -1, "",
            "${sites.count { it.enabled }} of ${sites.size} sites enabled"),
        ServiceInfo("media", "Media",
            "Direct-play audio/video/image library from media folders (read-only, no transcoding)",
            Prefs.serviceEnabled(this, "media"), "", "", -1, "",
            "thumbnails ${if (Prefs.thumbnailsEnabled(this)) "on" else "off"}"),
        ServiceInfo("api", "REST API",
            "Versioned /api/v1/* JSON API: status, files, transfers, services, sites, media, logs",
            Prefs.serviceEnabled(this, "api"), "", "", -1, "", "/api/v1"),
        ServiceInfo("cloud", "Personal Cloud",
            "Sync pairs between shared folders on this phone: dry-run preview, conflict policies, no silent overwrites or deletions",
            Prefs.serviceEnabled(this, "cloud"), "", "", -1, "", ""),
        ServiceInfo("dashboard", "Dashboard",
            "Web admin panel served from this phone (login required)",
            Prefs.serviceEnabled(this, "dashboard"), "", "", -1, "", "login required")
        )
    }

    /** Live services from the engine (nativeServices, falling back to the
     *  services array in nativeStatus), merged over local defaults so a
     *  partial reply still renders every service. */
    private fun fetchServices(knownStatus: JSONObject? = null): List<ServiceInfo> {
        val defaults = localServiceDefaults()
        val status = knownStatus ?: engineStatus()
        if (!status.optBoolean("running")) return defaults
        val arr = try {
            status.optJSONArray("services")
                ?: JSONObject(EngineBridge.nativeServices()).optJSONArray("services")
        } catch (e: Throwable) { null } ?: return defaults
        val byId = mutableMapOf<String, ServiceInfo>()
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            val id = o.optString("id")
            if (id.isEmpty()) continue
            val base = defaults.firstOrNull { it.id == id }
            val config = o.optJSONObject("config")
            val configSummary = when {
                config == null -> base?.configSummary ?: ""
                config.length() == 0 -> base?.configSummary ?: ""
                else -> (0 until config.length()).joinToString(", ") { k ->
                    val key = config.names()?.optString(k) ?: ""
                    "$key=${config.opt(key)}"
                }
            }
            byId[id] = ServiceInfo(
                id = id,
                name = o.optString("name").ifEmpty { base?.name ?: id },
                description = o.optString("description").ifEmpty { base?.description ?: "" },
                enabled = o.optBoolean("enabled", base?.enabled ?: true),
                status = o.optString("status"),
                health = o.optString("health"),
                activeConnections = o.optInt("active_connections", -1),
                error = o.optString("error"),
                configSummary = configSummary
            )
        }
        return defaults.map { byId[it.id] ?: it } +
            byId.values.filter { info -> defaults.none { it.id == info.id } }
    }

    /** Live refs to one folder card so a toggle can update that
     *  card in place (rc.9) instead of rebuilding the whole
     *  Services screen and resetting its scroll position. */
    private class ServiceCardRefs(
        var svc: ServiceInfo,
        var on: Boolean,
        var tabColor: Int,
        val outer: View,
        val cardBody: LinearLayout,
        val tab: View,
        val tile: View,
        val stateLabel: TextView,
        val nameLabel: TextView,
        val footLabel: TextView,
        val switch: NodevaSwitch
    )
    private val serviceCardRefs = mutableMapOf<String, ServiceCardRefs>()

    private fun servicesScreen(): View {
        serviceCardRefs.clear()
        val status = engineStatus()
        val running = status.optBoolean("running")
        val services = fetchServices(status)
        return scrollPage {
            addView(tv(p, "Your services.\nYour rules.", 30f, p.ink, bold = true).apply {
                setPadding(0, dp(18), 0, dp(6))
                setLineSpacing(0f, 1.12f)
            })
            addView(tv(p,
                if (running) "Live from the engine — tap a folder to configure, flip its switch to start or stop."
                else "Server stopped — switches save the enabled flag for next start. Disabled services consume nothing.",
                14f, p.dim))
            val countRow = sectionLabel(p, "Service manager · ${services.count { it.enabled }} of ${services.size} enabled")
            servicesCountLabel =
                (countRow as? LinearLayout)?.getChildAt(1) as? TextView
            addView(countRow)
            // 2-column folder grid.
            services.chunked(2).forEach { pair ->
                val row = LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.HORIZONTAL
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(14) }
                }
                pair.forEachIndexed { i, svc ->
                    row.addView(serviceFolderCard(svc, running),
                        LinearLayout.LayoutParams(
                            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f
                        ).apply { if (i == 0) marginEnd = dp(12) })
                }
                if (pair.size == 1) {
                    row.addView(View(this@MainActivity),
                        LinearLayout.LayoutParams(0, 1, 1f))
                }
                addView(row)
            }
            addView(infoDisclosure(
                "About Personal Cloud scheduling",
                "Personal Cloud pairs sync shared folders on this phone; " +
                    "scheduled sync runs while the server is up."
            ))
        }
    }

    /** Folder-tab accent per service — Holst derivatives only, and
     *  ONLY on the folder tab + icon tile (Ariiq's clarification):
     *  card surface, text and the rest of the palette stay Holst. */
    private fun serviceAccent(id: String): Int = p.serviceAccent(id)

    private fun serviceTarget(id: String): String? = when (id) {
        "websites" -> "websites"
        "media" -> "media"
        "api" -> "api"
        "cloud" -> "cloud"
        "dashboard" -> "dashboard"
        "file_server" -> "files"
        else -> null
    }

    /**
     * Neo-brutalist folder card translated to Holst: coloured folder
     * tab peeking above the card, solid icon tile, real status
     * metadata beside it, bold name, thick border + hard offset
     * shadow that shrinks on press. Tap opens configure; the switch
     * starts/stops (live) or enables/disables (server stopped).
     */
    private fun serviceFolderCard(svc: ServiceInfo, serverRunning: Boolean): View {
        val accent = serviceAccent(svc.id)
        val on = if (serverRunning) svc.isActive else svc.enabled
        val tabColor = if (on) accent else p.steel
        val target = serviceTarget(svc.id)

        val outer = FrameLayout(this).apply {
            tag = "serviceCard:${svc.id}"
            contentDescription = "${svc.name}, " +
                if (on) "enabled" else "disabled"
            // Room for the tab above and the hard shadow below/right.
            setPadding(0, dp(10), dp(5), dp(5))
        }
        // Hard shadow layer.
        val shadow = View(this).apply {
            background = box(p, p.folderShadow,
                android.graphics.Color.TRANSPARENT, radiusDp = 18)
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            ).apply { leftMargin = dp(5); topMargin = dp(15) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        outer.addView(shadow)
        // Folder tab.
        val tab = View(this).apply {
            background = GradientDrawableTopOnly(tabColor, dp(10).toFloat())
            layoutParams = FrameLayout.LayoutParams(dp(74), dp(14)).apply {
                leftMargin = dp(14)
            }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        outer.addView(tab)

        val cardBody = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = box(p, p.raised,
                p.folderStroke,
                radiusDp = 18).apply { setStroke(dp(2), p.folderStroke) }
            setPadding(dp(14), dp(14), dp(14), dp(12))
            minimumHeight = dp(196)
            alpha = if (on) 1f else 0.78f
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(10) }
            isClickable = target != null
            isFocusable = target != null
            contentDescription = "Configure ${svc.name}"
        }
        // Icon tile + metadata.
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val tile = FrameLayout(this).apply {
            background = box(p, tabColor, tabColor, radiusDp = 12)
            layoutParams = LinearLayout.LayoutParams(dp(46), dp(46)).apply {
                marginEnd = dp(10)
            }
            addView(ImageView(this@MainActivity).apply {
                setImageResource(serviceIcon(svc.id))
                setColorFilter(p.onAccent)
                layoutParams = FrameLayout.LayoutParams(dp(26), dp(26), Gravity.CENTER)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
        }
        head.addView(tile)
        val meta = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val stateLabel = when {
            serverRunning && svc.status.isNotEmpty() -> svc.status.uppercase()
            svc.enabled -> "ENABLED"
            else -> "DISABLED"
        }
        val stateText = tv(p, stateLabel, 10.5f,
            if (on) p.green else p.dim, bold = true, spacing = 0.12f)
        meta.addView(stateText)
        val metaLine = when {
            svc.activeConnections > 0 -> "${svc.activeConnections} connections"
            svc.configSummary.isNotEmpty() -> svc.configSummary
            else -> svc.description.substringBefore(".").take(42)
        }
        meta.addView(tv(p, metaLine, 11.5f, p.dim, mono = true).apply {
            maxLines = 2
        })
        head.addView(meta, LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        cardBody.addView(head)
        // Bold name + short description.
        val nameText = tv(p, svc.name, 19f,
            if (on) p.ink else p.dim, bold = true).apply {
            setPadding(0, dp(14), 0, dp(2))
            maxLines = 2
        }
        cardBody.addView(nameText)
        cardBody.addView(tv(p, svc.description, 12.5f, p.dim).apply {
            maxLines = 3
        })
        if (svc.error.isNotEmpty() && svc.error != "null") {
            cardBody.addView(tv(p, "Error: ${svc.error}", 12f, p.red).apply {
                setPadding(0, dp(6), 0, 0)
                maxLines = 2
            })
        }
        // Switch row pinned to the bottom via spacer weight.
        cardBody.addView(View(this).apply {
            layoutParams = LinearLayout.LayoutParams(1, 0, 1f)
        })
        val foot = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(10), 0, 0)
        }
        val footText = tv(p,
            when {
                serverRunning && on -> "Running"
                serverRunning -> "Stopped"
                on -> "On next start"
                else -> "Off"
            },
            12.5f, if (on) p.green else p.dim, bold = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        foot.addView(footText)
        val switch = NodevaSwitch(this, p).apply {
            // rc.8: explicit size — never rely on default measure.
            layoutParams = LinearLayout.LayoutParams(dp(64), dp(48))
            isChecked = on
            contentDescription = "${svc.name} " +
                if (serverRunning) "running" else "enabled"
            // rc.9: use the switch's own new value — the svc
            // snapshot goes stale after an in-place toggle.
            setOnCheckedChangeListener { _, v ->
                toggleService(svc.id, serverRunning, v)
            }
        }
        foot.addView(switch)
        serviceCardRefs[svc.id] = ServiceCardRefs(
            svc, on, tabColor, outer, cardBody, tab, tile,
            stateText, nameText, footText, switch)
        cardBody.addView(foot)
        outer.addView(cardBody)

        if (target != null) {
            cardBody.setOnClickListener {
                openServiceFolder(svc.id, outer, cardBody, target)
            }
        }
        // Brutalist press: card slides into its hard shadow
        // (rc.8 softened easing, see Motion.addShadowPressFeedback).
        cardBody.addShadowPressFeedback()
        return outer
    }

    /** Folder tab shape: rounded top corners only. */
    private fun GradientDrawableTopOnly(
        color: Int, radius: Float
    ): android.graphics.drawable.GradientDrawable =
        android.graphics.drawable.GradientDrawable().apply {
            shape = android.graphics.drawable.GradientDrawable.RECTANGLE
            cornerRadii = floatArrayOf(
                radius, radius, radius, radius, 0f, 0f, 0f, 0f
            )
            setColor(color)
        }

    /** rc.9: toggle updates ONLY this card, in place. The old code
     *  called showScreen("services") after every flip, rebuilding
     *  the shell + a fresh ScrollView at scrollY=0 (and replaying
     *  the entrance animation) — the scroll jump Ariiq reported. */
    private fun toggleService(id: String, serverRunning: Boolean, start: Boolean) {
        val refs = serviceCardRefs[id] ?: return
        val svc = refs.svc
        // Persist first: the enabled flag is what the next server
        // start reads, whether or not the live action succeeds.
        Prefs.setServiceEnabled(this, id, start)
        // Optimistic in-place state transition on this card only.
        applyServiceCardState(refs, start, serverRunning, animate = true)
        if (!serverRunning) {
            toast("${svc.name} ${if (start) "enabled" else "disabled"}. Applies on next server start.")
            return
        }
        Thread {
            var failure: String? = null
            val msg = try {
                val r = JSONObject(
                    EngineBridge.nativeServiceAction(id, if (start) "start" else "stop")
                )
                val err = r.optString("error")
                if (err.isNotEmpty() && err != "null" && !r.has("services")) {
                    failure = err
                    "${svc.name}: $err"
                } else {
                    "${svc.name} ${if (start) "started" else "stopped"}"
                }
            } catch (e: Throwable) {
                failure = e.message ?: "engine error"
                "${svc.name} flag saved; live action failed ($failure). Restart the server to apply."
            }
            runOnUiThread {
                toast(msg)
                ServerService.refresh(this)
                if (screen != "services") return@runOnUiThread
                // Reconcile this one card with the engine's truth —
                // still in place, scroll untouched. On failure the
                // card (and switch) revert to the real state.
                statusCache = null
                val fresh = fetchServices().firstOrNull { it.id == id }
                if (fresh != null) {
                    refs.svc = fresh
                    applyServiceCardState(
                        refs, fresh.isActive, serverRunning = true,
                        animate = true)
                } else if (failure != null) {
                    applyServiceCardState(
                        refs, !start, serverRunning = true,
                        animate = true)
                }
            }
        }.start()
    }

    /** Paint one folder card for [on] with a soft colour/alpha
     *  transition. Tab + tile desaturate to steel when off (accent
     *  colour lives only there, per Ariiq); labels crossfade via
     *  text colour; the switch is set programmatically, which does
     *  not re-fire its listener. */
    private fun applyServiceCardState(
        refs: ServiceCardRefs, on: Boolean,
        serverRunning: Boolean, animate: Boolean
    ) {
        refs.on = on
        val svc = refs.svc
        val accent = serviceAccent(svc.id)
        val targetTab = if (on) accent else p.steel
        refs.stateLabel.text = when {
            serverRunning -> if (on) "RUNNING" else "STOPPED"
            on -> "ENABLED"
            else -> "DISABLED"
        }
        refs.stateLabel.setTextColor(if (on) p.green else p.dim)
        refs.footLabel.text = when {
            serverRunning && on -> "Running"
            serverRunning -> "Stopped"
            on -> "On next start"
            else -> "Off"
        }
        refs.footLabel.setTextColor(if (on) p.green else p.dim)
        refs.nameLabel.setTextColor(if (on) p.ink else p.dim)
        refs.outer.contentDescription =
            "${svc.name}, " + if (on) "enabled" else "disabled"
        if (refs.switch.isChecked != on) refs.switch.isChecked = on
        val targetAlpha = if (on) 1f else 0.78f
        if (animate && motionEnabled()) {
            refs.cardBody.animate().cancel()
            refs.cardBody.animate().alpha(targetAlpha)
                .setDuration(300)
                .setInterpolator(
                    android.view.animation.DecelerateInterpolator())
                .start()
            val from = refs.tabColor
            if (from != targetTab) {
                android.animation.ValueAnimator.ofObject(
                    android.animation.ArgbEvaluator(), from, targetTab
                ).apply {
                    duration = 300
                    interpolator =
                        android.view.animation.DecelerateInterpolator()
                    addUpdateListener { va ->
                        val c = va.animatedValue as Int
                        (refs.tab.background as?
                            android.graphics.drawable.GradientDrawable)
                            ?.setColor(c)
                        (refs.tile.background as?
                            android.graphics.drawable.GradientDrawable)
                            ?.setColor(c)
                    }
                    start()
                }
            }
        } else {
            refs.cardBody.alpha = targetAlpha
            (refs.tab.background as?
                android.graphics.drawable.GradientDrawable)
                ?.setColor(targetTab)
            (refs.tile.background as?
                android.graphics.drawable.GradientDrawable)
                ?.setColor(targetTab)
        }
        refs.tabColor = targetTab
        // Header count follows the cards, no rebuild needed.
        val total = serviceCardRefs.size
        if (total > 0) {
            val enabled = serviceCardRefs.values.count {
                Prefs.serviceEnabled(this, it.svc.id)
            }
            servicesCountLabel?.text =
                "SERVICE MANAGER · $enabled OF $total ENABLED"
        }
    }


    // ---------- service detail hero + folder-open transition ----------
    // rc.5 ghost was a different, simpler layout than the card, was
    // resized via layoutParams every frame (relayout + text rewrap),
    // faded out over the grid, and only THEN swapped screens and
    // replayed the entrance animation — Ariiq: "jelek, kaku, aneh".
    // rc.9: snapshot the real card (tab, shadow, switch and all),
    // build the real detail underneath first, then morph the
    // snapshot with pure transforms (translation + scale, no
    // relayout) into the real hero's measured rect, crossfading
    // into it at the end. One continuous motion, press included.

    private var folderAnimating = false

    private fun snapshotOf(v: View): android.graphics.Bitmap? {
        if (v.width <= 0 || v.height <= 0) return null
        return try {
            val bmp = android.graphics.Bitmap.createBitmap(
                v.width, v.height, android.graphics.Bitmap.Config.ARGB_8888)
            v.draw(android.graphics.Canvas(bmp))
            bmp
        } catch (e: Throwable) { null }
    }

    private fun rectInWindow(v: View): IntArray {
        val loc = IntArray(2)
        v.getLocationInWindow(loc)
        return intArrayOf(loc[0], loc[1], v.width, v.height)
    }

    /**
     * Morph [bmp] from [from] to [to] (window coords) over the
     * already-built destination screen. [dest] (hero or card) starts
     * invisible and crossfades in over the last 45% while the
     * snapshot fades out, so there is no snap at either end. The
     * snapshot is decorative only: not clickable/focusable, touches
     * fall through, always removed (rc.3 nav lesson).
     */
    private fun morphSnapshot(
        bmp: android.graphics.Bitmap, from: IntArray, to: IntArray,
        dest: View?, done: () -> Unit
    ) {
        val decor = window.decorView as FrameLayout
        val ghost = ImageView(this).apply {
            setImageBitmap(bmp)
            scaleType = ImageView.ScaleType.FIT_XY
            pivotX = 0f; pivotY = 0f
            isClickable = false
            isFocusable = false
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            layoutParams = FrameLayout.LayoutParams(from[2], from[3]).apply {
                leftMargin = from[0]; topMargin = from[1]
            }
        }
        decor.addView(ghost)
        dest?.alpha = 0f
        val scaleX = to[2].toFloat() / from[2].coerceAtLeast(1)
        val scaleY = to[3].toFloat() / from[3].coerceAtLeast(1)
        var finished = false
        fun finish() {
            if (finished) return
            finished = true
            decor.removeView(ghost)
            bmp.recycle()
            dest?.alpha = 1f
            folderAnimating = false
            done()
        }
        android.animation.ValueAnimator.ofFloat(0f, 1f).apply {
            duration = 430
            // Emphasised decelerate: quick lift-off, long soft
            // landing — no overshoot, no snap.
            interpolator = android.view.animation.PathInterpolator(
                0.2f, 0f, 0f, 1f)
            addUpdateListener { va ->
                val t = va.animatedValue as Float
                ghost.translationX = (to[0] - from[0]) * t
                ghost.translationY = (to[1] - from[1]) * t
                ghost.scaleX = 1f + (scaleX - 1f) * t
                ghost.scaleY = 1f + (scaleY - 1f) * t
                // Crossfade only once the snapshot is nearly home.
                val fade = ((t - 0.55f) / 0.45f).coerceIn(0f, 1f)
                ghost.alpha = 1f - fade
                dest?.alpha = fade
            }
            addListener(object : android.animation.AnimatorListenerAdapter() {
                override fun onAnimationEnd(a: android.animation.Animator) = finish()
                override fun onAnimationCancel(a: android.animation.Animator) = finish()
            })
            start()
        }
    }

    /** Tap a service folder: the real card morphs into the hero. */
    private fun openServiceFolder(
        id: String, outer: View, cardBody: View, target: String
    ) {
        if (!motionEnabled() || folderAnimating || outer.width == 0) {
            showScreen(target); return
        }
        val bmp = snapshotOf(outer)
        if (bmp == null) { showScreen(target); return }
        folderAnimating = true
        // Press continuity: freeze the card where the press left it
        // (shadow-press translation included in the window rect)
        // instead of letting the release spring fight the morph.
        cardBody.animate().cancel()
        val from = rectInWindow(outer)
        // Build the real detail underneath first, entrance suppressed;
        // Services scroll is remembered by showScreen for the return.
        showScreen(target, suppressEntrance = true)
        val hero = content.findViewWithTag<View>("serviceHero:$id")
        hero?.alpha = 0f
        // Content below the hero staggers in gently mid-morph.
        val page = (currentScrollView)?.getChildAt(0) as? LinearLayout
        handler.postDelayed({ page?.animateChildrenIn() }, 150)
        content.post {
            val to = hero?.let { rectInWindow(it) }
            if (to == null || to[2] == 0) {
                hero?.alpha = 1f
                folderAnimating = false
                bmp.recycle()
                return@post
            }
            morphSnapshot(bmp, from, to, hero) { }
        }
    }

    /** Back to Services: hero morphs back into its exact card,
     *  at the scroll position the grid was left at. */
    private fun closeServiceFolder() {
        val id = fetchServices().firstOrNull {
            serviceTarget(it.id) == screen
        }?.id
        val hero = id?.let {
            content.findViewWithTag<View>("serviceHero:$it")
        }
        if (!motionEnabled() || folderAnimating || id == null ||
            hero == null || hero.width == 0
        ) {
            showScreen("services"); return
        }
        val bmp = snapshotOf(hero)
        if (bmp == null) { showScreen("services"); return }
        folderAnimating = true
        val from = rectInWindow(hero)
        showScreen("services", suppressEntrance = true)
        // Grid settles in under the morph instead of popping.
        currentScrollView?.apply {
            alpha = 0.35f
            animate().alpha(1f).setDuration(320)
                .setInterpolator(
                    android.view.animation.DecelerateInterpolator())
                .start()
        }
        val card = content.findViewWithTag<View>("serviceCard:$id")
        card?.alpha = 0f
        content.post {
            val to = card?.let { rectInWindow(it) }
            if (to == null || to[2] == 0) {
                card?.alpha = 1f
                folderAnimating = false
                bmp.recycle()
                return@post
            }
            morphSnapshot(bmp, from, to, card) { }
        }
    }

    /**
     * Detail hero shared by all six services: folder tab + icon tile
     * carry the service accent (colour only there, per Ariiq), the
     * rest stays Holst. Real status pill + real metric cards, so no
     * detail screen is a flat label/value list over empty space.
     */
    private fun serviceHero(
        id: String, metrics: List<Pair<String, String>>
    ): View {
        val svc = fetchServices().firstOrNull { it.id == id }
            ?: localServiceDefaults().first { it.id == id }
        val running = engineStatus().optBoolean("running")
        val on = if (running) svc.isActive else svc.enabled
        val accent = serviceAccent(id)
        val outer = FrameLayout(this).apply {
            tag = "serviceHero:$id"
            setPadding(0, dp(14), dp(5), dp(5))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(14) }
        }
        outer.addView(View(this).apply {
            background = box(p,
                p.folderShadow,
                android.graphics.Color.TRANSPARENT, radiusDp = 22)
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            ).apply { leftMargin = dp(5); topMargin = dp(19) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        outer.addView(View(this).apply {
            background = GradientDrawableTopOnly(
                if (on) accent else p.steel, dp(10).toFloat())
            layoutParams = FrameLayout.LayoutParams(dp(92), dp(16)).apply {
                leftMargin = dp(16); topMargin = dp(2)
            }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        val body = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = box(p, p.raised,
                p.folderStroke,
                radiusDp = 22).apply { setStroke(dp(2),
                    p.folderStroke) }
            setPadding(dp(18), dp(18), dp(18), dp(16))
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(14) }
        }
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        head.addView(FrameLayout(this).apply {
            background = box(p, if (on) accent else p.steel,
                if (on) accent else p.steel, radiusDp = 16)
            layoutParams = LinearLayout.LayoutParams(dp(58), dp(58)).apply {
                marginEnd = dp(14)
            }
            addView(ImageView(this@MainActivity).apply {
                setImageResource(serviceIcon(id))
                setColorFilter(p.onAccent)
                layoutParams = FrameLayout.LayoutParams(dp(32), dp(32), Gravity.CENTER)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
        })
        val titles = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        titles.addView(tv(p, svc.name, 25f, p.ink, bold = true))
        titles.addView(tv(p,
            when {
                running && svc.status.isNotEmpty() -> svc.status.uppercase()
                svc.enabled -> "ENABLED · ON NEXT START"
                else -> "DISABLED"
            },
            10.5f, if (on) p.green else p.dim, bold = true, spacing = 0.12f))
        head.addView(titles, LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        head.addView(badge(
            if (running) "● LIVE" else "○ STOPPED",
            if (running) p.green else p.dim))
        body.addView(head)
        body.addView(tv(p, svc.description, 13.5f, p.dim).apply {
            setPadding(0, dp(12), 0, 0)
        })
        if (svc.error.isNotEmpty() && svc.error != "null") {
            body.addView(tv(p, "Error: ${svc.error}", 12.5f, p.red).apply {
                setPadding(0, dp(8), 0, 0)
            })
        }
        // Real metric cards, two per row, dot-accented.
        val all = metrics + listOf(
            "Connections" to
                if (svc.activeConnections >= 0) svc.activeConnections.toString() else "—",
            "Health" to svc.health.ifEmpty { if (running) "—" else "server stopped" }
        )
        all.chunked(2).forEach { pair ->
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(12) }
            }
            pair.forEachIndexed { i, (label, value) ->
                val cell = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    background = box(p, p.inset, p.line, radiusDp = 16)
                    setPadding(dp(14), dp(11), dp(14), dp(11))
                    minimumHeight = dp(58)
                }
                cell.addView(tv(p, "●  " + label.uppercase(), 9.5f,
                    p.dim, bold = true, spacing = 0.12f))
                cell.addView(tv(p, value, 15f, p.ink, bold = true).apply {
                    maxLines = 2
                    setPadding(0, dp(3), 0, 0)
                })
                row.addView(cell, LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f
                ).apply { if (i == 0 && pair.size > 1) marginEnd = dp(10) })
            }
            if (pair.size == 1) row.addView(View(this),
                LinearLayout.LayoutParams(0, 1, 1f))
            body.addView(row)
        }
        outer.addView(body)
        return outer
    }

    /** Friendly empty state instead of bare text over blank space. */
    private fun emptyState(iconRes: Int, title: String, body: String): View =
        LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            background = box(p, p.inset, p.line, radiusDp = 20)
            setPadding(dp(20), dp(22), dp(20), dp(22))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(8); bottomMargin = dp(8) }
            addView(FrameLayout(this@MainActivity).apply {
                background = box(p, p.raised, p.line, radiusDp = 16)
                layoutParams = LinearLayout.LayoutParams(dp(54), dp(54))
                addView(ImageView(this@MainActivity).apply {
                    setImageResource(iconRes)
                    setColorFilter(p.steel)
                    layoutParams = FrameLayout.LayoutParams(
                        dp(28), dp(28), Gravity.CENTER)
                    importantForAccessibility =
                        View.IMPORTANT_FOR_ACCESSIBILITY_NO
                })
            })
            addView(tv(p, title, 16f, p.ink, bold = true).apply {
                gravity = Gravity.CENTER
                setPadding(0, dp(12), 0, dp(4))
            })
            addView(tv(p, body, 13f, p.dim).apply {
                gravity = Gravity.CENTER
            })
        }

    private fun backToServicesRow(): View =
        nodevaButton(p, "‹  Back to Services").apply {
            setOnClickListener { closeServiceFolder() }
        }

    // ---------- personal cloud (Phase 4) ----------
    // Owner-local JNI (nativeCloud) mirroring /api/v1/cloud + /api/v1/sync
    // payloads; same pattern as Phase 3 services. Sync pairs live
    // engine-side in <data_dir>/cloud/state.json — Android never keeps a
    // second copy that could disagree.

    private var cloudContainer: LinearLayout? = null
    private var cloudSignature: String = ""

    private fun cloudCall(action: String, payload: JSONObject = JSONObject()): JSONObject =
        try {
            JSONObject(EngineBridge.nativeCloud(action, payload.toString()))
        } catch (e: Throwable) {
            JSONObject().put("error", JSONObject()
                .put("code", "internal")
                .put("message", e.message ?: "engine error"))
        }

    private fun cloudError(r: JSONObject): String? {
        val e = r.optJSONObject("error") ?: return null
        return e.optString("message").ifEmpty { e.optString("code", "cloud error") }
    }

    /** Run a cloud mutation off the UI thread, toast, refresh screen. */
    private fun cloudAsync(action: String, payload: JSONObject, okMsg: String,
                           after: ((JSONObject) -> Unit)? = null) {
        Thread {
            val r = cloudCall(action, payload)
            runOnUiThread {
                val err = cloudError(r)
                if (err != null) toast("Cloud: $err") else if (okMsg.isNotEmpty()) toast(okMsg)
                if (screen == "cloud") fillCloud()
                after?.invoke(r)
            }
        }.start()
    }

    private fun rootName(id: String): String =
        allRoots().firstOrNull { it.id == id }?.name ?: id

    private fun cloudScreen(): View = scrollPage {
        addView(serviceHero("cloud", listOf(
            "Sync mode" to "Manual + scheduled",
            "Conflicts" to "Never overwritten"
        )))
        addView(tv(p,
            "Sync pairs between folders already shared with NODEVA on this " +
                "phone. Deletions never happen without a dry-run preview " +
                "and your explicit confirmation.",
            14f, p.dim))
        val container = LinearLayout(this@MainActivity).apply {
            orientation = LinearLayout.VERTICAL
        }
        cloudContainer = container
        addView(container)
        fillCloud()
        addView(View(this@MainActivity).apply {
            layoutParams = LinearLayout.LayoutParams(1, dp(10))
        })
        addView(backToServicesRow())
    }

    private fun fillCloud() {
        val container = cloudContainer ?: return
        if (container.parent == null) return
        container.removeAllViews()
        val running = engineStatus().optBoolean("running")
        if (!running) {
            container.addView(sectionLabel(p, "Status"))
            container.addView(tv(p,
                "Server is stopped. Start it to see pairs, run a sync, or " +
                    "resolve conflicts. Pair definitions and history are " +
                    "kept by the engine and survive restarts.",
                14f, p.dim).apply { setPadding(0, dp(10), 0, dp(10)) })
            container.addView(nodevaButton(p, "Start server", primary = true).apply {
                setOnClickListener {
                    ServerService.start(this@MainActivity)
                    handler.postDelayed({ if (screen == "cloud") fillCloud() }, 900)
                }
            })
            return
        }
        val status = cloudCall("status")
        val pairs = cloudCall("pairs").optJSONArray("pairs")
        val conflicts = cloudCall("conflicts").optJSONArray("conflicts")
        val history = cloudCall("history").optJSONArray("history")
        val pairCount = pairs?.length() ?: 0
        val conflictCount = conflicts?.length() ?: 0
        val paused = status.optBoolean("paused")
        val serviceRunning = status.optBoolean("running")
        val activeRuns = status.optJSONArray("active_runs")
        var lastSync = 0L
        if (pairs != null) for (i in 0 until pairs.length()) {
            lastSync = maxOf(lastSync, pairs.getJSONObject(i).optLong("last_sync_at"))
        }
        cloudSignature = "${activeRuns?.length() ?: 0}|$conflictCount|$paused|" +
            (0 until (activeRuns?.length() ?: 0)).joinToString(",") {
                val r = activeRuns!!.getJSONObject(it)
                "${r.optInt("files_done")}/${r.optInt("files_total")}"
            }

        container.addView(sectionLabel(p, "Overview"))
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_cloud, "Cloud service", when {
                !Prefs.serviceEnabled(this, "cloud") -> "Disabled"
                serviceRunning -> "Running"
                else -> "Stopped"
            }, when {
                !Prefs.serviceEnabled(this, "cloud") -> "enable in Services"
                serviceRunning -> "engine live"
                else -> "server stopped"
            }, if (serviceRunning) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_activity, "Sync state",
                if (paused) "Paused" else "Active",
                if (paused) "all pairs held" else "pairs can sync",
                if (paused) Tone.WARN else Tone.GOOD),
            Metric(R.drawable.ic_folder, "Pairs", pairCount.toString(),
                "configured", Tone.MUTED, countUp = true),
            Metric(R.drawable.ic_info, "Conflicts",
                conflictCount.toString(), "pending review",
                if (conflictCount > 0) Tone.WARN else Tone.GOOD,
                countUp = true),
            Metric(R.drawable.ic_activity, "Last sync",
                if (lastSync > 0) fmtDate(lastSync * 1000) else "Never",
                "most recent pair", Tone.MUTED, monoValue = lastSync > 0),
            Metric(R.drawable.ic_globe, "Network",
                NetworkState.current(this),
                "engine: ${status.optString("network_state", "unknown")}",
                Tone.MUTED),
            Metric(R.drawable.ic_folder, "Free space",
                fmtBytes(Prefs.rootDir(this).freeSpace),
                "sandbox volume · picked folders n/a", Tone.MUTED,
                monoValue = true)
        )))
        status.optString("load_error").takeIf { it.isNotEmpty() && it != "null" }?.let {
            container.addView(tv(p, "Cloud state error: $it", 13f, p.red)
                .apply { setPadding(0, dp(8), 0, 0) })
        }
        container.addView(tv(p, CloudScheduler.describe(this), 12.5f, p.dim)
            .apply { setPadding(0, dp(10), 0, dp(6)) })
        val pauseRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        pauseRow.addView(nodevaButton(p, if (paused) "Resume all sync" else "Pause all sync")
            .apply {
                setOnClickListener {
                    cloudAsync(if (paused) "resume" else "pause", JSONObject(),
                        if (paused) "Sync resumed" else "Sync paused; active runs cancelled")
                }
            })
        pauseRow.addView(spacer())
        pauseRow.addView(nodevaButton(p, "Refresh").apply {
            setOnClickListener { fillCloud() }
        })
        container.addView(pauseRow)

        // Active runs + progress + cancel.
        if (activeRuns != null && activeRuns.length() > 0) {
            container.addView(sectionLabel(p, "Syncing now"))
            for (i in 0 until activeRuns.length()) {
                val r = activeRuns.getJSONObject(i)
                val pairId = r.optString("pair_id")
                val total = r.optInt("files_total")
                val done = r.optInt("files_done")
                container.addView(tv(p,
                    "${pairName(pairs, pairId)} · ${r.optString("phase")} · " +
                        "$done/$total files · ${fmtBytes(r.optLong("bytes_done"))}" +
                        (if (r.optLong("bytes_total") > 0)
                            " / ${fmtBytes(r.optLong("bytes_total"))}" else "") +
                        (r.optString("current_file").takeIf { it.isNotEmpty() && it != "null" }
                            ?.let { "\n$it" } ?: ""),
                    13f, p.ink, mono = true).apply { setPadding(0, dp(8), 0, dp(4)) })
                container.addView(NodevaProgressView(this, p).apply {
                    progress01 = if (total > 0)
                        (done.toFloat() / total).coerceIn(0f, 1f) else 0f
                    indeterminate = total <= 0
                    contentDescription = "Sync progress $done of $total files"
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT, dp(6))
                        .apply { bottomMargin = dp(6) }
                })
                container.addView(tv(p, "Cancel this sync", 13f, p.red, bold = true).apply {
                    setPadding(0, dp(4), 0, dp(8))
                    setOnClickListener {
                        cloudAsync("cancel", JSONObject().put("id", pairId),
                            "Cancel requested")
                    }
                })
            }
        }

        // Pairs.
        container.addView(sectionLabel(p, "Sync pairs ($pairCount)"))
        if (pairCount == 0) {
            container.addView(tv(p,
                "No pairs yet. A pair syncs two shared folders: for example " +
                    "a picked Photos folder into NODEVA shared as a backup.",
                14f, p.dim).apply { setPadding(0, dp(10), 0, dp(10)) })
        }
        if (pairs != null) for (i in 0 until pairs.length()) {
            container.addView(pairRow(pairs.getJSONObject(i), activeRuns))
        }
        container.addView(View(this).apply {
            layoutParams = LinearLayout.LayoutParams(1, dp(12))
        })
        container.addView(nodevaButton(p, "New sync pair", primary = true).apply {
            setOnClickListener { editPair(null) }
        })
        container.addView(spacer())
        container.addView(nodevaButton(p, "Add shared folder (picker)").apply {
            setOnClickListener { pickTree(REQ_PICK_CLOUD_ROOT, write = true) }
        })
        container.addView(tv(p,
            "A newly picked folder becomes a shared root after a server " +
                "restart; pairs can only use roots the engine already knows.",
            12f, p.dim).apply { setPadding(0, dp(8), 0, 0) })

        // Conflicts, side by side.
        container.addView(sectionLabel(p, "Conflicts ($conflictCount)"))
        if (conflictCount == 0) {
            container.addView(tv(p, "No pending conflicts.", 14f, p.dim)
                .apply { setPadding(0, dp(10), 0, dp(10)) })
        }
        if (conflicts != null) for (i in 0 until conflicts.length()) {
            container.addView(conflictRow(conflicts.getJSONObject(i), pairs))
        }

        // History / activity.
        container.addView(sectionLabel(p, "Activity"))
        val histCount = history?.length() ?: 0
        if (histCount == 0) {
            container.addView(tv(p, "No sync runs yet.", 14f, p.dim)
                .apply { setPadding(0, dp(10), 0, dp(10)) })
        }
        if (history != null) for (i in histCount - 1 downTo maxOf(0, histCount - 15)) {
            val h = history.getJSONObject(i)
            container.addView(tv(p,
                "${fmtDate(h.optLong("finished_at") * 1000)} · " +
                    "${pairName(pairs, h.optString("pair_id"))} · ${h.optString("status")}\n" +
                    "+${h.optInt("added")} added · ${h.optInt("updated")} updated · " +
                    "${h.optInt("deleted")} deleted · ${h.optInt("moved")} moved · " +
                    "${h.optInt("skipped")} skipped · ${h.optInt("conflicts")} conflicts · " +
                    "${h.optInt("errors")} errors · ${fmtBytes(h.optLong("bytes"))}",
                12.5f, p.dim, mono = true).apply { setPadding(0, dp(8), 0, dp(8)) })
            container.addView(divider(p))
        }
    }

    private fun pairName(pairs: org.json.JSONArray?, pairId: String): String {
        if (pairs != null) for (i in 0 until pairs.length()) {
            val pair = pairs.getJSONObject(i)
            if (pair.optString("id") == pairId) return pair.optString("name", pairId)
        }
        return pairId.take(8)
    }

    private fun directionLabel(direction: String, source: String, dest: String): String =
        when (direction) {
            "from_nodeva" -> "$dest → $source"
            "two_way" -> "$source ⇄ $dest (two-way)"
            else -> "$source → $dest"
        }

    private fun pairRow(pair: JSONObject, activeRuns: org.json.JSONArray?): View {
        val wrap = card(p)
        val id = pair.optString("id")
        val source = rootName(pair.optString("source_root_id"))
        val dest = rootName(pair.optString("dest_root_id"))
        val syncing = activeRuns != null && (0 until activeRuns.length()).any {
            activeRuns.getJSONObject(it).optString("pair_id") == id
        }
        val titleRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(12), 0, dp(2))
        }
        titleRow.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_cloud)
            setColorFilter(if (pair.optBoolean("enabled", true)) p.green else p.steel)
            layoutParams = LinearLayout.LayoutParams(dp(24), dp(24)).apply { marginEnd = dp(10) }
        })
        titleRow.addView(tv(p, pair.optString("name"), 16f, p.ink, bold = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        titleRow.addView(badge(
            if (syncing) "SYNCING" else pair.optString("last_status", "never_run").uppercase(),
            if (syncing) p.amber else p.steel))
        wrap.addView(titleRow)
        wrap.addView(tv(p,
            directionLabel(pair.optString("direction"), source, dest) + "\n" +
                "conflicts: ${pair.optString("conflict_policy")} · " +
                "deletions: ${pair.optString("deletion_policy")} · " +
                "network: ${pair.optString("network_requirement")} · " +
                "schedule: ${pair.optString("schedule")}" +
                (if (pair.optLong("last_sync_at") > 0)
                    "\nlast sync ${fmtDate(pair.optLong("last_sync_at") * 1000)}" else ""),
            12.5f, p.dim, mono = true).apply { setPadding(dp(34), 0, 0, dp(6)) })
        val actions = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; setPadding(dp(34), 0, 0, dp(10))
        }
        actions.addView(nodevaButton(p, if (syncing) "Syncing…" else "Sync now",
            primary = !syncing).apply {
            isEnabled = !syncing && pair.optBoolean("enabled", true)
            setOnClickListener { dryRunThenSync(pair) }
        })
        actions.addView(spacer())
        actions.addView(nodevaButton(p, "Edit").apply {
            setOnClickListener { editPair(pair) }
        })
        actions.addView(spacer())
        actions.addView(nodevaButton(p,
            if (pair.optBoolean("enabled", true)) "Disable" else "Enable").apply {
            setOnClickListener {
                cloudAsync("patch_pair", JSONObject()
                    .put("id", id)
                    .put("enabled", !pair.optBoolean("enabled", true)),
                    "Pair ${if (pair.optBoolean("enabled", true)) "disabled" else "enabled"}")
            }
        })
        actions.addView(spacer())
        actions.addView(tv(p, "Remove", 13f, p.red).apply {
            setPadding(dp(8), dp(12), dp(2), dp(12))
            gravity = Gravity.CENTER
            minimumHeight = dp(48)
            isClickable = true; isFocusable = true
            addPressFeedback()
            setOnClickListener { confirmRemovePair(pair) }
        })
        wrap.addView(actions)
        return wrap
    }

    private fun confirmRemovePair(pair: JSONObject) {
        confirmSheet(
            p,
            "Remove pair '${pair.optString("name")}'?",
            "Only the pair definition and its sync baseline are " +
                "removed. Files in both folders are NOT deleted. " +
                "History is kept.",
            positiveLabel = "Remove pair",
            destructive = true
        ) {
            cloudAsync("delete_pair",
                JSONObject().put("id", pair.optString("id")),
                "Pair removed; files untouched")
        }
    }

    /** Manual sync always previews first: dry-run plan, then an
     *  explicit confirmation (deletions need their own checkbox). */
    private fun dryRunThenSync(pair: JSONObject) {
        val id = pair.optString("id")
        toast("Scanning both folders (dry-run)…")
        Thread {
            val r = cloudCall("start", JSONObject().put("id", id).put("dry_run", true))
            runOnUiThread {
                val err = cloudError(r)
                if (err != null) { toast("Cloud: $err"); return@runOnUiThread }
                val plan = r.optJSONObject("plan") ?: JSONObject()
                fun count(key: String) = plan.optJSONArray(key)?.length() ?: 0
                val deletes = count("delete")
                val sample = StringBuilder()
                for (key in listOf("delete", "conflict")) {
                    val arr = plan.optJSONArray(key) ?: continue
                    for (i in 0 until minOf(5, arr.length())) {
                        sample.append("\n").append(key).append(": ")
                            .append(arr.getJSONObject(i).optString("path"))
                    }
                    if (arr.length() > 5) sample.append("\n… and ${arr.length() - 5} more $key")
                }
                val body = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                }
                // Plan summary as stat rows, not a mono wall of text.
                fun stat(label: String, value: Int, danger: Boolean = false) {
                    val row = LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.HORIZONTAL
                        gravity = Gravity.CENTER_VERTICAL
                        background = box(p, p.inset, p.line, radiusDp = 14)
                        setPadding(dp(14), dp(10), dp(14), dp(10))
                        layoutParams = LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.MATCH_PARENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT
                        ).apply { bottomMargin = dp(6) }
                    }
                    row.addView(tv(p, label, 14f, p.dim).apply {
                        layoutParams = LinearLayout.LayoutParams(
                            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    })
                    row.addView(tv(p, value.toString(), 15f,
                        if (danger && value > 0) p.red else p.ink,
                        bold = true, mono = true))
                    body.addView(row)
                }
                stat("Add", count("add"))
                stat("Update", count("update"))
                stat("Delete", deletes, danger = true)
                stat("Conflict", count("conflict"), danger = true)
                stat("Move", count("moves"))
                stat("Skip", count("skip"))
                if (plan.optBoolean("truncated")) {
                    body.addView(tv(p,
                        "Scan hit its cap — sync will refuse rather than guess.",
                        13f, p.amber).apply { setPadding(dp(4), dp(6), dp(4), 0) })
                }
                if (sample.isNotEmpty()) {
                    body.addView(tv(p, sample.toString().trim(), 12.5f, p.dim,
                        mono = true).apply { setPadding(dp(4), dp(8), dp(4), 0) })
                }
                var deletionsConfirmed = false
                lateinit var sheet: NodevaSheet
                if (deletes > 0) {
                    body.addView(nodevaCheckRow(p,
                        "I understand $deletes file(s) will be deleted",
                        checked = false) { checked ->
                        deletionsConfirmed = checked
                        sheet.setActionEnabled("positive", checked)
                    })
                }
                sheet = showNodevaSheet(
                    p,
                    "Sync '${pair.optString("name")}'?",
                    "Dry-run preview — nothing has changed yet.",
                    content = body,
                    actions = listOf(
                        SheetAction("positive", "Sync now",
                            if (deletes > 0) SheetActionKind.DESTRUCTIVE
                            else SheetActionKind.PRIMARY,
                            enabled = deletes == 0) {
                            cloudAsync("start", JSONObject()
                                .put("id", id)
                                .put("dry_run", false)
                                .put("confirm_deletions",
                                    deletes > 0 && deletionsConfirmed),
                                "Sync started")
                            true
                        },
                        SheetAction("negative", "Cancel",
                            SheetActionKind.GHOST) { true }
                    ),
                    cancellable = deletes == 0
                )
            }
        }.start()
    }

    private fun conflictRow(conflict: JSONObject, pairs: org.json.JSONArray?): View {
        val wrap = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val pairId = conflict.optString("pair_id")
        var source = "Side A (local)"; var dest = "Side B (remote)"
        if (pairs != null) for (i in 0 until pairs.length()) {
            val pair = pairs.getJSONObject(i)
            if (pair.optString("id") == pairId) {
                source = rootName(pair.optString("source_root_id"))
                dest = rootName(pair.optString("dest_root_id"))
            }
        }
        wrap.addView(tv(p, conflict.optString("path"), 14.5f, p.ink, bold = true)
            .apply { setPadding(0, dp(12), 0, dp(2)) })
        wrap.addView(tv(p,
            "${pairName(pairs, pairId)} · ${conflict.optString("reason")} · " +
                "detected ${fmtDate(conflict.optLong("detected_at") * 1000)}",
            12f, p.amber, mono = true))
        fun side(label: String, size: Long, mtime: Long, present: Boolean): View {
            val col = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                background = box(p, p.surface)
                setPadding(dp(10), dp(8), dp(10), dp(8))
                layoutParams = LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    .apply { marginEnd = dp(6) }
            }
            col.addView(tv(p, label, 12f, p.dim, bold = true, spacing = 0.08f))
            col.addView(tv(p,
                if (present) "${fmtBytes(size)}\n${fmtDate(mtime * 1000)}" else "deleted / absent",
                13f, p.ink, mono = true))
            return col
        }
        val sides = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; setPadding(0, dp(8), 0, dp(6))
        }
        sides.addView(side(source, conflict.optLong("a_size"),
            conflict.optLong("a_mtime"), !conflict.isNull("a_size")))
        sides.addView(side(dest, conflict.optLong("b_size"),
            conflict.optLong("b_mtime"), !conflict.isNull("b_size")))
        wrap.addView(sides)
        val actions = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        for ((label, resolution) in listOf(
            "Keep $source" to "keep_local",
            "Keep $dest" to "keep_remote",
            "Keep both" to "keep_both"
        )) {
            actions.addView(nodevaButton(p, label).apply {
                setOnClickListener {
                    cloudAsync("resolve", JSONObject()
                        .put("id", conflict.optString("id"))
                        .put("resolution", resolution),
                        "Conflict resolved: $label")
                }
            })
            actions.addView(spacer())
        }
        wrap.addView(actions)
        wrap.addView(View(this).apply {
            layoutParams = LinearLayout.LayoutParams(1, dp(10))
        })
        wrap.addView(divider(p))
        return wrap
    }

    /** Create/edit pair form. Choice fields open a single-choice list;
     *  deletion_policy=propagate shows a destructive warning inline. */
    private fun editPair(existing: JSONObject?) {
        val roots = allRoots()
        if (roots.size < 2) {
            toast("Add a shared folder first — a pair needs two different folders")
            return
        }
        var sourceId = existing?.optString("source_root_id") ?: roots[0].id
        var destId = existing?.optString("dest_root_id") ?: roots[1].id
        var direction = existing?.optString("direction") ?: "to_nodeva"
        var conflictPolicy = existing?.optString("conflict_policy") ?: "ask"
        var deletionPolicy = existing?.optString("deletion_policy") ?: "never"
        var networkReq = existing?.optString("network_requirement") ?: "unmetered"
        var schedule = existing?.optString("schedule") ?: "manual"
        var enabled = existing?.optBoolean("enabled", true) ?: true

        val form = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val nameField = nodevaInput(
            p, "Pair name", hint = "e.g. Photos backup",
            initial = existing?.optString("name") ?: ""
        )
        val nameInput = nameField.edit
        form.addView(nameField.view)

        fun choiceRow(label: String, current: () -> String,
                      options: List<Pair<String, String>>,
                      onPick: (String) -> Unit) {
            val value = tv(p, "", 14f, p.green, bold = true).apply {
                gravity = Gravity.END
            }
            fun render() {
                value.text = options.firstOrNull { it.first == current() }?.second
                    ?: current()
            }
            render()
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
                background = box(p, p.inset, p.line, radiusDp = 16)
                setPadding(dp(16), dp(13), dp(16), dp(13))
                minimumHeight = dp(52)
                isClickable = true
                isFocusable = true
                contentDescription = label
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(8) }
            }
            row.addView(tv(p, label, 14f, p.dim).apply {
                layoutParams = LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            row.addView(value)
            row.addView(tv(p, "›", 18f, p.dim, bold = true).apply {
                setPadding(dp(8), 0, 0, 0)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
            row.setOnClickListener {
                val labels = options.map { it.second }
                val checked = options.indexOfFirst { it.first == current() }
                choiceSheet(p, label, labels, checked) { which ->
                    onPick(options[which].first); render()
                    row.contentDescription = "$label: ${options[which].second}"
                }
            }
            form.addView(row)
        }

        val rootOptions = roots.map {
            it.id to (it.name + if (it.readOnly) " (read-only)" else "")
        }
        choiceRow("Source folder (A)", { sourceId }, rootOptions) { sourceId = it }
        choiceRow("Destination folder (B)", { destId }, rootOptions) { destId = it }
        choiceRow("Direction", { direction }, listOf(
            "to_nodeva" to "A → B",
            "from_nodeva" to "B → A",
            "two_way" to "Two-way"
        )) { direction = it }
        choiceRow("On conflict", { conflictPolicy }, listOf(
            "ask" to "Ask me (default)",
            "keep_local" to "Keep A",
            "keep_remote" to "Keep B",
            "keep_both" to "Keep both copies",
            "newest" to "Newest wins"
        )) { conflictPolicy = it }
        val deletionWarning = tv(p,
            "Warning: with deletion propagation, files deleted on one " +
                "side are deleted on the other during a confirmed sync. " +
                "Scheduled syncs never delete.",
            13f, p.red).apply {
            setPadding(0, dp(6), 0, dp(6))
            visibility = if (deletionPolicy == "propagate") View.VISIBLE else View.GONE
        }
        choiceRow("Deletions", { deletionPolicy }, listOf(
            "never" to "Never delete (default)",
            "propagate" to "Propagate deletions"
        )) {
            deletionPolicy = it
            deletionWarning.visibility =
                if (it == "propagate") View.VISIBLE else View.GONE
        }
        form.addView(deletionWarning)
        choiceRow("Network", { networkReq }, listOf(
            "wifi_only" to "Wi-Fi only",
            "unmetered" to "Unmetered only",
            "any" to "Any network",
            "local_only" to "Local only (no network needed)"
        )) { networkReq = it }
        choiceRow("Schedule", { schedule }, listOf(
            "manual" to "Manual only",
            "30m" to "Every 30 minutes",
            "1h" to "Every hour",
            "6h" to "Every 6 hours",
            "daily" to "Daily"
        )) { schedule = it }
        form.addView(serviceRow("Enabled", "Disabled pairs never sync", enabled) {
            enabled = it
        })

        showNodevaSheet(
            p,
            if (existing == null) "New sync pair" else "Edit sync pair",
            "Two shared folders, one direction, your conflict rules.",
            content = form,
            actions = listOf(
                SheetAction("positive",
                    if (existing == null) "Create pair" else "Save changes",
                    SheetActionKind.PRIMARY) {
                    val name = nameInput.text.toString().trim()
                    when {
                        name.isEmpty() -> {
                            nameField.setError("Pair name is required")
                            false
                        }
                        sourceId == destId -> {
                            nameField.setError(
                                "Source and destination must be different folders")
                            false
                        }
                        else -> {
                            val payload = JSONObject()
                                .put("name", name)
                                .put("source_root_id", sourceId)
                                .put("dest_root_id", destId)
                                .put("direction", direction)
                                .put("conflict_policy", conflictPolicy)
                                .put("deletion_policy", deletionPolicy)
                                .put("network_requirement", networkReq)
                                .put("schedule", schedule)
                                .put("enabled", enabled)
                            if (existing == null) {
                                cloudAsync("create_pair", payload, "Pair created")
                            } else {
                                payload.put("id", existing.optString("id"))
                                cloudAsync("patch_pair", payload, "Pair saved")
                            }
                            true
                        }
                    }
                },
                SheetAction("negative", "Cancel", SheetActionKind.GHOST) { true }
            ),
            cancellable = true
        )
    }

    // ---------- websites ----------

    private fun siteUrl(slug: String): String =
        ServerService.accessUrl(this) + "sites/$slug/"

    private fun websitesScreen(): View {
        val sites = Prefs.websites(this)
        val running = engineStatus().optBoolean("running")
        return scrollPage {
            addView(serviceHero("websites", listOf(
                "Sites" to "${sites.count { it.enabled }} of ${sites.size} enabled",
                "Route" to "/sites/{slug}/"
            )))
            addView(tv(p,
                "A site needs login unless you mark it Public — public sites " +
                    "are the only content NODEVA serves without login, so only " +
                    "publish what you mean to share on this network." +
                    if (running) "" else " Changes apply on next server start.",
                14f, p.dim))
            addView(sectionLabel(p, "Sites (${sites.size})"))
            if (sites.isEmpty()) {
                addView(emptyState(R.drawable.ic_globe, "No sites yet",
                    "Add a folder containing index.html and its assets " +
                        "through Android's picker, or create the sandbox " +
                        "site folder below."))
            }
            for (site in sites) addView(websiteRow(site))
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(14)) })
            addView(nodevaButton(p, "Add site folder", primary = true).apply {
                setOnClickListener { pickTree(REQ_PICK_WEBSITE, write = false) }
            })
            addView(spacer())
            addView(nodevaButton(p, "Create sandbox site (shared/www)").apply {
                setOnClickListener { createSandboxSite() }
            })
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(10)) })
            addView(backToServicesRow())
        }
    }

    private fun websiteRow(site: WebsiteDef): View {
        val wrap = card(p)
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(12), 0, dp(4))
        }
        row.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_globe)
            setColorFilter(if (site.enabled) p.green else p.steel)
            layoutParams = LinearLayout.LayoutParams(dp(26), dp(26)).apply { marginEnd = dp(12) }
        })
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val titleRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
        }
        titleRow.addView(tv(p, site.name, 16f, p.ink, bold = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginEnd = dp(8) }
        })
        titleRow.addView(badge(if (site.kind == "path") "SANDBOX" else "PICKED FOLDER", p.steel))
        if (site.public) {
            titleRow.addView(badge("PUBLIC", p.amber).apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { marginStart = dp(6) }
            })
        }
        if (!site.enabled) {
            titleRow.addView(badge("DISABLED", p.red).apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { marginStart = dp(6) }
            })
        }
        texts.addView(titleRow)
        texts.addView(tv(p, siteUrl(site.slug), 12.5f, p.green, mono = true))
        row.addView(texts, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        wrap.addView(row)

        val controls = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(38), 0, 0, dp(4))
        }
        controls.addView(tv(p, "Enabled", 13f, p.dim))
        controls.addView(NodevaSwitch(this, p).apply {
            // rc.8: explicit size — never rely on default measure.
            layoutParams = LinearLayout.LayoutParams(dp(64), dp(48))
            isChecked = site.enabled
            setOnCheckedChangeListener { _, v ->
                Prefs.updateWebsite(this@MainActivity, site.copy(enabled = v))
                toast("Site ${if (v) "enabled" else "disabled"}. Restart server if it does not apply live.")
                showScreen("websites")
            }
        })
        controls.addView(tv(p, "Public", 13f, p.dim).apply { setPadding(dp(12), 0, 0, 0) })
        controls.addView(NodevaSwitch(this, p).apply {
            // rc.8: explicit size — never rely on default measure.
            layoutParams = LinearLayout.LayoutParams(dp(64), dp(48))
            isChecked = site.public
            setOnCheckedChangeListener { _, v ->
                if (v) confirmPublicSite(site) else {
                    Prefs.updateWebsite(this@MainActivity, site.copy(public = false))
                    toast("Site now requires login.")
                    showScreen("websites")
                }
            }
        })
        wrap.addView(controls)

        val actions = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; setPadding(dp(38), 0, 0, dp(12))
        }
        actions.addView(tv(p, "Edit", 13f, p.green, bold = true).apply {
            setPadding(0, dp(12), dp(14), dp(12))
            gravity = Gravity.CENTER
            minimumHeight = dp(48)
            isClickable = true; isFocusable = true
            addPressFeedback()
            setOnClickListener { editWebsite(site) }
        })
        actions.addView(tv(p, "Open", 13f, p.dim).apply {
            setPadding(0, dp(12), dp(14), dp(12))
            gravity = Gravity.CENTER
            minimumHeight = dp(48)
            isClickable = true; isFocusable = true
            addPressFeedback()
            setOnClickListener { openUrl(siteUrl(site.slug)) }
        })
        actions.addView(tv(p, "Remove", 13f, p.red).apply {
            setPadding(0, dp(12), dp(2), dp(12))
            gravity = Gravity.CENTER
            minimumHeight = dp(48)
            isClickable = true; isFocusable = true
            addPressFeedback()
            setOnClickListener { confirmRemoveWebsite(site) }
        })
        wrap.addView(actions)
        return wrap
    }

    private fun confirmPublicSite(site: WebsiteDef) {
        confirmSheet(
            p,
            "Make '${site.name}' public?",
            "Anyone who can reach this phone on the network will be able to " +
                "open ${siteUrl(site.slug)} without login. The rest of NODEVA " +
                "(files, media, API, dashboard) still requires the admin password. " +
                "Never port-forward this server to the internet.",
            positiveLabel = "Make public",
            destructive = true,
            onNegative = { showScreen("websites") }
        ) {
            Prefs.updateWebsite(this, site.copy(public = true))
            toast("Site is public on this network.")
            showScreen("websites")
        }
    }

    private fun editWebsite(site: WebsiteDef) {
        val nameField = nodevaInput(
            p, "Site name", hint = "Site name", initial = site.name
        )
        val slugField = nodevaInput(
            p, "Slug", hint = "a-z, 0-9, hyphens",
            helper = "The /sites/{slug}/ address on this network.",
            initial = site.slug, mono = true
        )
        val preview = tv(p, "Preview: ${siteUrl(site.slug)}", 12.5f, p.green,
            mono = true).apply { setPadding(dp(4), dp(10), dp(4), 0) }
        slugField.edit.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(c: CharSequence?, a: Int, b: Int, d: Int) {}
            override fun onTextChanged(c: CharSequence?, a: Int, b: Int, d: Int) {}
            override fun afterTextChanged(c: Editable?) {
                val slug = c?.toString()?.trim()?.lowercase().orEmpty()
                preview.text = "Preview: " +
                    if (slug.isEmpty()) siteUrl(site.slug) else siteUrl(slug)
                slugField.setError(null)
            }
        })
        val form = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(nameField.view)
            addView(slugField.view)
            addView(preview)
        }
        showNodevaSheet(
            p, "Edit site", null, content = form,
            actions = listOf(
                SheetAction("positive", "Save changes",
                    SheetActionKind.PRIMARY) {
                    val name = nameField.edit.text.toString().trim()
                    val slug = slugField.edit.text.toString().trim().lowercase()
                    when {
                        name.isEmpty() -> {
                            nameField.setError("Name is required"); false
                        }
                        !Prefs.isValidSlug(slug) -> {
                            slugField.setError(
                                "Use a-z, 0-9 and hyphens; not a reserved " +
                                    "name (api, sites, assets, admin, health)")
                            false
                        }
                        Prefs.websites(this).any { it.id != site.id && it.slug == slug } -> {
                            slugField.setError(
                                "Slug '$slug' is already used by another site")
                            false
                        }
                        else -> {
                            Prefs.updateWebsite(this, site.copy(name = name, slug = slug))
                            toast("Saved. Site address: ${siteUrl(slug)}")
                            showScreen("websites")
                            true
                        }
                    }
                },
                SheetAction("negative", "Cancel", SheetActionKind.GHOST) { true }
            ),
            cancellable = true,
            focusView = nameField.edit
        )
    }

    private fun createSandboxSite() {
        val dir = File(Prefs.rootDir(this), "www")
        if (!dir.exists()) dir.mkdirs()
        val index = File(dir, "index.html")
        if (!index.exists()) {
            index.writeText(
                "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">" +
                    "<title>My NODEVA site</title></head><body>" +
                    "<h1>Served from my old phone</h1>" +
                    "<p>Edit shared/www/index.html to make this yours.</p>" +
                    "</body></html>\n"
            )
        }
        val slug = Prefs.suggestSlug(this, "www")
        Prefs.addWebsite(this, WebsiteDef(
            id = Prefs.websiteId("path", dir.absolutePath),
            slug = slug, name = "Sandbox site", kind = "path",
            path = dir.absolutePath, treeUri = "", enabled = true, public = false
        ))
        toast("Sandbox site created at ${siteUrl(slug)} (login required until marked public)")
        showScreen("websites")
    }

    private fun confirmRemoveWebsite(site: WebsiteDef) {
        confirmSheet(
            p,
            "Remove '${site.name}'?",
            "NODEVA stops serving this site" +
                if (site.kind == "saf") " and releases its Android permission grant " +
                    "(unless the same folder is still shared elsewhere). The folder " +
                    "and its contents are NOT deleted."
                else ". The folder and its contents are NOT deleted.",
            positiveLabel = "Remove site",
            destructive = true
        ) {
            Prefs.removeWebsite(this, site.id)
            if (site.kind == "saf" && site.treeUri.isNotEmpty() &&
                !treeUriStillUsed(site.treeUri)
            ) {
                try {
                    contentResolver.releasePersistableUriPermission(
                        Uri.parse(site.treeUri),
                        Intent.FLAG_GRANT_READ_URI_PERMISSION or
                            Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    )
                } catch (e: SecurityException) { /* grant already gone */ }
            }
            toast("Removed '${site.name}'. Restart the server to apply.")
            showScreen("websites")
        }
    }

    /** A picked tree can back a shared root, a site, and a media root at
     *  once; only release the grant when nothing references it. */
    private fun treeUriStillUsed(treeUri: String): Boolean =
        Prefs.safRoots(this).any { it.treeUri == treeUri } ||
            Prefs.websites(this).any { it.treeUri == treeUri } ||
            Prefs.mediaRoots(this).any { it.treeUri == treeUri }

    // ---------- media ----------

    private fun mediaScreen(): View {
        val roots = Prefs.mediaRoots(this)
        val running = engineStatus().optBoolean("running")
        val sandboxCount = countSandboxMedia()
        return scrollPage {
            addView(serviceHero("media", listOf(
                "Folders" to "${roots.size + 1} incl. sandbox",
                "Thumbnails" to if (Prefs.thumbnailsEnabled(this@MainActivity)) "On" else "Off"
            )))
            addView(tv(p,
                "Audio, video and images stream as-is with Range seeking — " +
                    "no transcoding, so a file only plays if the browser/TV " +
                    "supports its codec. Access is always read-only." +
                    if (running) "" else " Changes apply on next server start.",
                14f, p.dim))
            addView(copyChip("Browse / play · Media tab, login required",
                ServerService.accessUrl(this@MainActivity)))

            addView(sectionLabel(p, "Media folders"))
            addView(mediaRootRow("NODEVA shared", "SANDBOX · always included · " +
                if (sandboxCount >= 0) "$sandboxCount media files (scan capped)" else "count unavailable",
                removable = null))
            for (root in roots) {
                addView(mediaRootRow(root.name, "PICKED FOLDER · read-only", removable = root))
            }
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(12)) })
            addView(nodevaButton(p, "Add media folder", primary = true).apply {
                setOnClickListener { pickTree(REQ_PICK_MEDIA, write = false) }
            })

            addView(sectionLabel(p, "Thumbnails"))
            addView(switchRow("Generate thumbnails",
                "Off by default to save CPU/RAM. When off, the dashboard shows a vector placeholder instead.",
                Prefs.thumbnailsEnabled(this@MainActivity)) { v ->
                Prefs.setThumbnailsEnabled(this@MainActivity, v)
                toast("Thumbnails ${if (v) "on" else "off"}. Restart server to apply.")
            })
            val itemsField = numberField(
                "Thumbnail cache max items",
                Prefs.thumbnailCacheMaxItems(this@MainActivity), helper = "1–10000")
            addView(itemsField.view)
            val mibField = numberField(
                "Thumbnail cache max size (MiB)",
                (Prefs.thumbnailCacheMaxBytes(this@MainActivity) / (1024 * 1024)).toInt(),
                helper = "1–512")
            addView(mibField.view)
            addView(nodevaButton(p, "Save thumbnail cache limits").apply {
                setOnClickListener {
                    val items = itemsField.edit.text.toString().toIntOrNull()
                    val mib = mibField.edit.text.toString().toIntOrNull()
                    var ok = true
                    if (items == null || items !in 1..10000) {
                        itemsField.setError("Enter 1–10000"); ok = false
                    } else itemsField.setError(null)
                    if (mib == null || mib !in 1..512) {
                        mibField.setError("Enter 1–512 MiB"); ok = false
                    } else mibField.setError(null)
                    if (!ok) return@setOnClickListener
                    Prefs.setThumbnailCacheMaxItems(this@MainActivity, items!!)
                    Prefs.setThumbnailCacheMaxBytes(
                        this@MainActivity, mib!!.toLong() * 1024 * 1024
                    )
                    toast("Cache limits saved: $items items / $mib MiB. Restart server to apply.")
                }
            })
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(16)) })
            addView(backToServicesRow())
        }
    }

    private fun mediaRootRow(name: String, meta: String, removable: MediaRoot?): View {
        val wrap = card(p)
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(12), 0, dp(12))
        }
        row.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_media)
            setColorFilter(p.green)
            layoutParams = LinearLayout.LayoutParams(dp(26), dp(26)).apply { marginEnd = dp(12) }
        })
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        texts.addView(tv(p, name, 16f, p.ink, bold = true))
        texts.addView(tv(p, meta, 12f, p.dim, mono = true))
        row.addView(texts, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        if (removable != null) {
            row.addView(tv(p, "Remove", 13f, p.red).apply {
                setPadding(dp(10), dp(12), dp(2), dp(12))
                gravity = Gravity.CENTER
                minimumHeight = dp(48)
                isClickable = true; isFocusable = true
                addPressFeedback()
                setOnClickListener { confirmRemoveMediaRoot(removable) }
            })
        }
        wrap.addView(row)
        return wrap
    }

    private fun confirmRemoveMediaRoot(root: MediaRoot) {
        confirmSheet(
            p,
            "Remove '${root.name}' from Media?",
            "NODEVA stops listing/streaming media from this folder. The folder " +
                "and its contents are NOT deleted.",
            positiveLabel = "Remove folder",
            destructive = true
        ) {
            Prefs.removeMediaRoot(this, root.id)
            if (root.treeUri.isNotEmpty() && !treeUriStillUsed(root.treeUri)) {
                try {
                    contentResolver.releasePersistableUriPermission(
                        Uri.parse(root.treeUri),
                        Intent.FLAG_GRANT_READ_URI_PERMISSION or
                            Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    )
                } catch (e: SecurityException) { /* grant already gone */ }
            }
            toast("Removed '${root.name}'. Restart the server to apply.")
            showScreen("media")
        }
    }

    /** Cheap, capped sandbox media count for the Media screen. SAF roots
     *  are not scanned here — listing a big tree just to show a number
     *  would burn exactly the CPU this app tries to save. */
    private fun countSandboxMedia(): Int {
        val exts = setOf(
            "mp3", "m4a", "aac", "ogg", "opus", "wav", "flac",
            "mp4", "m4v", "webm", "mkv", "mov", "avi",
            "jpg", "jpeg", "png", "gif", "webp", "bmp", "avif"
        )
        return try {
            var count = 0
            val stack = mutableListOf(Prefs.rootDir(this))
            while (stack.isNotEmpty() && count < 5000) {
                val dir = stack.removeAt(stack.size - 1)
                for (f in dir.listFiles() ?: emptyArray()) {
                    if (f.isDirectory) stack.add(f)
                    else if (f.extension.lowercase() in exts) count++
                    if (count >= 5000) break
                }
            }
            count
        } catch (e: Exception) { -1 }
    }

    // ---------- api / dashboard ----------

    private fun apiScreen(): View {
        val s = engineStatus()
        val running = s.optBoolean("running")
        val base = ServerService.accessUrl(this)
        return scrollPage {
            addView(serviceHero("api", listOf(
                "Base URL" to base + "api/v1/",
                "Sessions" to if (running) s.optInt("active_sessions").toString() else "—"
            )))
            addView(tv(p,
                "Versioned JSON API for scripts and apps. Cookie sessions need the " +
                    "X-CSRF-Token header on mutations; Bearer tokens do not.",
                14f, p.dim))
            addView(sectionLabel(p, "Endpoints"))
            for ((method, path, desc) in listOf(
                Triple("GET", "/api/v1/health", "Liveness (no auth)"),
                Triple("GET", "/api/v1/status", "Server status incl. services"),
                Triple("GET", "/api/v1/services", "Service manager list"),
                Triple("POST", "/api/v1/services/{id}/start|stop", "Start/stop a service"),
                Triple("GET", "/api/v1/roots", "Shared storage roots"),
                Triple("GET", "/api/v1/files", "List/search/sort files (opaque ids)"),
                Triple("POST", "/api/v1/upload", "Streaming upload"),
                Triple("GET", "/api/v1/download/{id}", "Range download"),
                Triple("GET", "/api/v1/transfers", "Transfer manager"),
                Triple("GET", "/api/v1/sites", "Hosted websites"),
                Triple("POST/PATCH/DELETE", "/api/v1/sites[/{id}]", "Website CRUD"),
                Triple("GET", "/sites/{slug}/", "Serve a website (public or login)"),
                Triple("GET", "/api/v1/media", "Media library browse/search"),
                Triple("GET", "/api/v1/media/{id}/stream", "Range media stream"),
                Triple("GET", "/api/v1/media/{id}/thumbnail", "Thumbnail if enabled"),
                Triple("GET", "/api/v1/logs", "Activity log"),
                Triple("GET", "/api/v1/backup/export", "Config backup (no secrets)"),
                Triple("POST", "/api/v1/backup/import", "Restore config backup")
            )) {
                addView(LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = box(p, p.inset, p.line, radiusDp = 16)
                    setPadding(dp(12), dp(10), dp(14), dp(10))
                    minimumHeight = dp(52)
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(8) }
                    addView(statusChip(method,
                        if (method.startsWith("GET")) Tone.GOOD else Tone.WARN)
                        .apply {
                            layoutParams = LinearLayout.LayoutParams(
                                LinearLayout.LayoutParams.WRAP_CONTENT,
                                LinearLayout.LayoutParams.WRAP_CONTENT
                            ).apply { marginEnd = dp(12) }
                        })
                    val texts = LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.VERTICAL
                    }
                    texts.addView(tv(p, path, 13.5f, p.ink, bold = true,
                        mono = true).apply {
                        maxLines = 1
                        ellipsize = android.text.TextUtils.TruncateAt.END
                    })
                    texts.addView(tv(p, desc, 12f, p.dim))
                    addView(texts, LinearLayout.LayoutParams(
                        0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
                })
            }
            addView(tv(p, "Full contract: docs/API.md in the project.", 12f, p.dim)
                .apply { setPadding(0, dp(12), 0, 0) })
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(12)) })
            addView(backToServicesRow())
        }
    }

    private fun dashboardScreen(): View {
        val running = engineStatus().optBoolean("running")
        val url = ServerService.accessUrl(this)
        return scrollPage {
            addView(serviceHero("dashboard", listOf(
                "URL" to url,
                "Access" to if (Prefs.lanEnabled(this@MainActivity))
                    "LAN · login" else "This phone only"
            )))
            addView(sectionLabel(p, "Open the panel"))
            addView(tv(p,
                "Overview, files, services, websites and media in your " +
                    "browser — served straight from this phone, no internet " +
                    "needed. Sign in with your NODEVA admin account.",
                14f, p.dim))
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(14)) })
            addView(nodevaButton(p, "Open dashboard in browser", primary = true).apply {
                isEnabled = running
                alpha = if (running) 1f else 0.4f
                setOnClickListener { openUrl(url) }
            })
            if (!running) {
                addView(tv(p, "Start the server from Overview first.", 13f, p.dim)
                    .apply { setPadding(0, dp(10), 0, 0) })
            }
            addView(sectionLabel(p, "Inside the panel"))
            for ((name, desc, icon) in listOf(
                Triple("Overview",
                    "Live status, services and activity at a glance",
                    R.drawable.ic_dashboard),
                Triple("Files",
                    "Browse, upload and download shared folders",
                    R.drawable.ic_folder),
                Triple("Services",
                    "Start, stop and configure every module",
                    R.drawable.ic_server),
                Triple("Websites",
                    "Hosted static sites and their routes",
                    R.drawable.ic_globe),
                Triple("Media",
                    "Play audio and video straight in the browser",
                    R.drawable.ic_media)
            )) {
                addView(LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = box(p, p.inset, p.line, radiusDp = 16)
                    setPadding(dp(14), dp(11), dp(14), dp(11))
                    minimumHeight = dp(56)
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(8) }
                    addView(FrameLayout(this@MainActivity).apply {
                        background = box(p, p.sageTint, p.sageTint,
                            radiusDp = 12)
                        layoutParams = LinearLayout.LayoutParams(dp(40), dp(40))
                            .apply { marginEnd = dp(12) }
                        addView(ImageView(this@MainActivity).apply {
                            setImageResource(icon)
                            setColorFilter(p.green)
                            layoutParams = FrameLayout.LayoutParams(
                                dp(22), dp(22), Gravity.CENTER)
                            importantForAccessibility =
                                View.IMPORTANT_FOR_ACCESSIBILITY_NO
                        })
                    })
                    val texts = LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.VERTICAL
                    }
                    texts.addView(tv(p, name, 15f, p.ink, bold = true))
                    texts.addView(tv(p, desc, 12.5f, p.dim))
                    addView(texts, LinearLayout.LayoutParams(
                        0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
                })
            }
            addView(infoDisclosure(
                "Works without internet",
                "The panel is served by the Rust engine on this phone. " +
                    "On your Wi-Fi it keeps working with the internet " +
                    "down; nothing is loaded from a CDN."
            ))
            addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(10)) })
            addView(backToServicesRow())
        }
    }

    private fun openUrl(url: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
        } catch (e: Exception) {
            toast("No browser found for $url")
        }
    }

    private fun serviceRow(
        name: String, desc: String, checked: Boolean,
        iconRes: Int? = null, onChange: (Boolean) -> Unit
    ): View {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            background = box(p, p.inset, p.line, radiusDp = 18)
            setPadding(dp(16), dp(13), dp(12), dp(13))
            minimumHeight = dp(56)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(8) }
        }
        if (iconRes != null) {
            row.addView(ImageView(this).apply {
                setImageResource(iconRes)
                setColorFilter(p.green)
                layoutParams = LinearLayout.LayoutParams(dp(24), dp(24)).apply {
                    marginEnd = dp(13)
                }
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
        }
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        texts.addView(tv(p, name, 15.5f, p.ink, bold = true))
        if (desc.isNotBlank()) texts.addView(tv(p, desc, 13f, p.dim))
        row.addView(texts, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        row.addView(NodevaSwitch(this, p).apply {
            // rc.8: explicit size — never rely on default measure.
            layoutParams = LinearLayout.LayoutParams(dp(64), dp(48))
            isChecked = checked
            contentDescription = name
            setOnCheckedChangeListener { _, v -> onChange(v) }
        })
        return row
    }

    /** Collapsible info: one-line summary, tap to expand the detail.
     *  Keeps long explanations out of the default reading path. */
    private fun infoDisclosure(title: String, body: String): View {
        val wrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = box(p, p.inset, p.line, radiusDp = 18)
            setPadding(dp(16), dp(6), dp(16), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(8) }
        }
        val detail = tv(p, body, 13.5f, p.dim).apply {
            setPadding(dp(37), 0, dp(4), dp(12))
            visibility = View.GONE
        }
        val chevron = tv(p, "›", 20f, p.dim, bold = true).apply {
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = dp(52)
            isClickable = true
            isFocusable = true
            contentDescription = "$title, collapsed"
        }
        head.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_info)
            setColorFilter(p.green)
            layoutParams = LinearLayout.LayoutParams(dp(24), dp(24)).apply {
                marginEnd = dp(13)
            }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        head.addView(tv(p, title, 15f, p.ink, bold = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        head.addView(chevron)
        head.setOnClickListener {
            val open = detail.visibility != View.VISIBLE
            head.contentDescription = "$title, ${if (open) "expanded" else "collapsed"}"
            if (!motionEnabled()) {
                detail.visibility = if (open) View.VISIBLE else View.GONE
                chevron.rotation = if (open) 90f else 0f
                return@setOnClickListener
            }
            chevron.animate().rotation(if (open) 90f else 0f)
                .setDuration(220).start()
            // Smooth height expand/collapse; the detail view itself
            // is display-only and never blocks the header tap.
            val widthSpec = View.MeasureSpec.makeMeasureSpec(
                (wrap.width - wrap.paddingLeft - wrap.paddingRight)
                    .coerceAtLeast(0), View.MeasureSpec.EXACTLY)
            detail.measure(widthSpec,
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED))
            val full = detail.measuredHeight
            if (open) {
                detail.layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, 0)
                detail.alpha = 0f
                detail.visibility = View.VISIBLE
                android.animation.ValueAnimator.ofInt(0, full).apply {
                    duration = 260
                    interpolator =
                        android.view.animation.DecelerateInterpolator()
                    addUpdateListener {
                        detail.layoutParams.height = it.animatedValue as Int
                        detail.alpha = it.animatedFraction
                        detail.requestLayout()
                    }
                    addListener(object :
                        android.animation.AnimatorListenerAdapter() {
                        override fun onAnimationEnd(
                            a: android.animation.Animator) {
                            detail.layoutParams.height =
                                LinearLayout.LayoutParams.WRAP_CONTENT
                            detail.alpha = 1f
                        }
                    })
                    start()
                }
            } else {
                val from = detail.height
                android.animation.ValueAnimator.ofInt(from, 0).apply {
                    duration = 220
                    interpolator =
                        android.view.animation.DecelerateInterpolator()
                    addUpdateListener {
                        detail.layoutParams.height = it.animatedValue as Int
                        detail.alpha = 1f - it.animatedFraction
                        detail.requestLayout()
                    }
                    addListener(object :
                        android.animation.AnimatorListenerAdapter() {
                        override fun onAnimationEnd(
                            a: android.animation.Animator) {
                            detail.visibility = View.GONE
                            detail.layoutParams.height =
                                LinearLayout.LayoutParams.WRAP_CONTENT
                            detail.alpha = 1f
                        }
                    })
                    start()
                }
            }
        }
        wrap.addView(head)
        wrap.addView(detail)
        return wrap
    }

    /** Tappable settings/action row: icon, title, subtitle, chevron. */
    private fun actionRow(
        iconRes: Int, title: String, desc: String, onClick: () -> Unit
    ): View {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = box(p, p.inset, p.line, radiusDp = 18)
            setPadding(dp(16), dp(13), dp(16), dp(13))
            minimumHeight = dp(56)
            isClickable = true
            isFocusable = true
            contentDescription = title
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(8) }
        }
        row.addView(ImageView(this).apply {
            setImageResource(iconRes)
            setColorFilter(p.green)
            layoutParams = LinearLayout.LayoutParams(dp(24), dp(24)).apply {
                marginEnd = dp(13)
            }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        texts.addView(tv(p, title, 15.5f, p.ink, bold = true))
        if (desc.isNotBlank()) texts.addView(tv(p, desc, 13f, p.dim))
        row.addView(texts, LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        row.addView(tv(p, "›", 20f, p.dim, bold = true).apply {
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        row.setOnClickListener { onClick() }
        return row
    }


    // ---------- files: shared roots ----------

    private fun allRoots(): List<RootRef> {
        val sandbox = RootRef(
            id = "shared", name = "NODEVA shared", kind = "path",
            path = Prefs.rootDir(this), treeUri = null, readOnly = false
        )
        return listOf(sandbox) + Prefs.safRoots(this).map {
            RootRef(it.id, it.name, "saf", null, it.treeUri, it.readOnly)
        }
    }

    private fun filesScreen(): View =
        if (filesRoot == null) rootsScreen() else browserScreen()

    private fun rootsScreen(): View = scrollPage {
        addView(serviceHero("file_server", listOf(
            "Shared" to "${allRoots().size} folders",
            "Access" to if (Prefs.readOnly(this@MainActivity)) "Read-only" else "Read / write"
        )))
        addView(tv(p,
            "Only the folders listed here are served. Add a folder through " +
                "Android's picker to share it; NODEVA never scans the whole phone.",
            13f, p.dim))
        addView(transfersSection())
        addView(sectionLabel(p, "Shared directories"))
        for (root in allRoots()) addView(rootRow(root))
        addView(View(this@MainActivity).apply { layoutParams = LinearLayout.LayoutParams(1, dp(14)) })
        addView(nodevaButton(p, "Add shared folder", primary = true).apply {
            setOnClickListener { pickSharedFolder() }
        })
        addView(tv(p,
            "Adding, removing, or changing a root applies to the web/API " +
                "after you restart the server. Browsing here works immediately.",
            12f, p.dim).apply { setPadding(0, dp(10), 0, 0) })
    }

    private fun badge(text: String, color: Int): TextView =
        tv(p, text, 10f, color, bold = true, spacing = 0.12f).apply {
            background = box(p, p.inset, color, radiusDp = 999)
            setPadding(dp(10), dp(4), dp(10), dp(4))
            contentDescription = text
        }

    private fun rootRow(root: RootRef): View {
        val wrap = card(p)
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(12), 0, dp(12))
        }
        row.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_folder)
            setColorFilter(p.green)
            layoutParams = LinearLayout.LayoutParams(dp(26), dp(26)).apply { marginEnd = dp(12) }
        })
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val titleRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
        }
        titleRow.addView(tv(p, root.name, 16f, p.ink, bold = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginEnd = dp(8) }
        })
        titleRow.addView(badge(if (root.kind == "path") "SANDBOX" else "PICKED FOLDER", p.steel))
        if (root.readOnly || Prefs.readOnly(this)) {
            titleRow.addView(badge("READ-ONLY", p.amber).apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { marginStart = dp(6) }
            })
        }
        texts.addView(titleRow)
        texts.addView(tv(p, rootStorageInfo(root), 12f, p.dim, mono = true))
        row.addView(texts, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        row.addView(tv(p, "Open", 13f, p.green, bold = true).apply {
            setPadding(dp(10), dp(12), dp(2), dp(12))
            gravity = Gravity.CENTER
            minimumHeight = dp(48)
            // Decorative: the whole row is the tap target.
            importantForAccessibility =
                View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        row.setOnClickListener { enterRoot(root) }
        wrap.addView(row)
        if (root.kind == "saf") {
            val controls = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(38), 0, 0, dp(10))
            }
            controls.addView(tv(p, "Read-only", 13f, p.dim).apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            controls.addView(NodevaSwitch(this, p).apply {
                // rc.8: explicit size — never rely on default measure.
                layoutParams = LinearLayout.LayoutParams(dp(64), dp(48))
                isChecked = root.readOnly
                setOnCheckedChangeListener { _, v ->
                    Prefs.updateSafRoot(this@MainActivity, root.id, readOnly = v)
                    toast("Root ${if (v) "set read-only" else "writable"}. Restart server to apply.")
                    showScreen("files")
                }
            })
            controls.addView(tv(p, "Remove", 13f, p.red).apply {
                setPadding(dp(14), dp(12), dp(2), dp(12))
                gravity = Gravity.CENTER
                minimumHeight = dp(48)
                isClickable = true; isFocusable = true
                addPressFeedback()
                setOnClickListener { confirmRemoveRoot(root) }
            })
            wrap.addView(controls)
        }
        return wrap
    }

    private fun rootStorageInfo(root: RootRef): String =
        if (root.kind == "path" && root.path != null) {
            val items = root.path.listFiles()?.size ?: 0
            "$items items · ${fmtBytes(root.path.freeSpace)} free\n${root.path.absolutePath}"
        } else {
            val uri = Uri.parse(root.treeUri ?: "")
            val provider = uri.authority ?: "unknown provider"
            val tail = Uri.decode(uri.lastPathSegment ?: "")
            "$provider · ${if (tail.length > 48) "…" + tail.takeLast(47) else tail}"
        }

    private fun pickSharedFolder() = pickTree(REQ_PICK_TREE, write = true)

    /** SAF tree picker with a persistable grant. Websites/media are
     *  read-only consumers, so they never ask for write access. */
    private fun pickTree(requestCode: Int, write: Boolean) {
        var flags = Intent.FLAG_GRANT_READ_URI_PERMISSION or
            Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION or
            Intent.FLAG_GRANT_PREFIX_URI_PERMISSION
        if (write) flags = flags or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply { addFlags(flags) }
        @Suppress("DEPRECATION")
        startActivityForResult(intent, requestCode)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_BACKUP_EXPORT || requestCode == REQ_BACKUP_IMPORT) {
            val uri = data?.data
            if (resultCode == RESULT_OK && uri != null) {
                if (requestCode == REQ_BACKUP_EXPORT) writeBackupTo(uri)
                else readBackupFrom(uri)
            } else if (requestCode == REQ_BACKUP_EXPORT) {
                pendingBackupExport = null
            }
            return
        }
        if (requestCode !in setOf(REQ_PICK_TREE, REQ_PICK_WEBSITE, REQ_PICK_MEDIA, REQ_PICK_CLOUD_ROOT) ||
            resultCode != RESULT_OK
        ) return
        val uri = data?.data ?: return
        val takeFlags = (data.flags and
            (Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION))
        try {
            contentResolver.takePersistableUriPermission(uri, takeFlags)
        } catch (e: SecurityException) {
            toast("Could not keep permission for that folder")
            return
        }
        val name = treeDisplayName(uri)
        when (requestCode) {
            REQ_PICK_TREE -> {
                Prefs.addSafRoot(this, name, uri.toString(), readOnly = false)
                filesRoot = null
                crumbs.clear()
                toast("Shared '$name'. Restart the server to serve it on web/API.")
                showScreen("files")
            }
            REQ_PICK_WEBSITE -> {
                val slug = Prefs.suggestSlug(this, name)
                Prefs.addWebsite(this, WebsiteDef(
                    id = Prefs.websiteId("saf", uri.toString()),
                    slug = slug, name = name, kind = "saf",
                    path = "", treeUri = uri.toString(),
                    enabled = true, public = false
                ))
                toast("Site '$name' added at ${siteUrl(slug)} (login required; Edit to rename/re-slug)")
                showScreen("websites")
            }
            REQ_PICK_CLOUD_ROOT -> {
                Prefs.addSafRoot(this, name, uri.toString(), readOnly = false)
                toast("Shared '$name'. Restart the server, then create a pair using it.")
                showScreen("cloud")
            }
            REQ_PICK_MEDIA -> {
                Prefs.addMediaRoot(this, name, uri.toString())
                toast("Media folder '$name' added (read-only). Restart the server to browse it.")
                showScreen("media")
            }
        }
    }

    private fun treeDisplayName(treeUri: Uri): String {
        return try {
            val docUri = DocumentsContract.buildDocumentUriUsingTree(
                treeUri, DocumentsContract.getTreeDocumentId(treeUri)
            )
            contentResolver.query(
                docUri,
                arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
                null, null, null
            )?.use { c ->
                if (c.moveToFirst()) {
                    val i = c.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                    if (i >= 0) c.getString(i)?.takeIf { it.isNotBlank() }?.let { return it }
                }
            }
            Uri.decode(treeUri.lastPathSegment ?: "Shared folder")
                .substringAfterLast(':').ifBlank { "Shared folder" }
        } catch (e: Exception) {
            "Shared folder"
        }
    }

    private fun confirmRemoveRoot(root: RootRef) {
        confirmSheet(
            p,
            "Remove '${root.name}'?",
            "NODEVA stops serving this folder and releases its Android " +
                "permission grant. The folder and its contents are NOT deleted.",
            positiveLabel = "Remove folder",
            destructive = true
        ) {
            try {
                contentResolver.releasePersistableUriPermission(
                    Uri.parse(root.treeUri),
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                )
            } catch (e: SecurityException) { /* grant already gone */ }
            Prefs.removeSafRoot(this, root.id)
            toast("Removed '${root.name}'. Restart the server to apply.")
            showScreen("files")
        }
    }

    // ---------- files: browser ----------

    private fun enterRoot(root: RootRef) {
        filesRoot = root
        crumbs.clear()
        filesSearch = ""
        entriesCacheKey = null
        entriesError = null
        if (root.kind == "path") {
            crumbs.add(Crumb(root.name, root.path, null))
        } else {
            val docId = try {
                DocumentsContract.getTreeDocumentId(Uri.parse(root.treeUri))
            } catch (e: Exception) { "" }
            crumbs.add(Crumb(root.name, null, docId))
        }
        showScreen("files")
    }

    private fun goUp() {
        if (crumbs.size > 1) {
            crumbs.removeAt(crumbs.size - 1)
            entriesCacheKey = null
        } else {
            filesRoot = null
            crumbs.clear()
        }
        showScreen("files")
    }

    private fun effectiveReadOnly(root: RootRef): Boolean =
        Prefs.readOnly(this) || root.readOnly

    private fun readOnlyReason(root: RootRef): String = when {
        Prefs.readOnly(this) && root.readOnly ->
            "Read-only: global read-only mode is on and this root is read-only. " +
                "Rename, delete, and new folder are disabled."
        Prefs.readOnly(this) ->
            "Read-only: global read-only mode is on (Settings). " +
                "Rename, delete, and new folder are disabled."
        else ->
            "Read-only root: rename, delete, and new folder are disabled for this folder."
    }

    private fun browserScreen(): View {
        val root = filesRoot ?: return rootsScreen()
        val readOnly = effectiveReadOnly(root)
        return scrollPage {
            addView(tv(p, root.name, 22f, p.ink, bold = true).apply { setPadding(0, dp(16), 0, dp(2)) })
            addView(tv(p, crumbs.joinToString("  ›  ") { it.name }, 13f, p.dim, mono = true).apply {
                background = box(p, p.inset, p.line, radiusDp = 999)
                setPadding(dp(14), dp(8), dp(14), dp(8))
                contentDescription = "Breadcrumb: " + crumbs.joinToString(", ") { it.name }
            })
            if (readOnly) {
                addView(tv(p, readOnlyReason(root), 13f, p.amber).apply {
                    setPadding(0, dp(8), 0, 0)
                })
            }
            val actions = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL; setPadding(0, dp(12), 0, dp(4))
            }
            actions.addView(nodevaButton(p, if (crumbs.size > 1) "Up" else "Roots").apply {
                setOnClickListener { goUp() }
            })
            actions.addView(spacer())
            actions.addView(nodevaButton(p, "New folder").apply {
                isEnabled = !readOnly
                alpha = if (readOnly) 0.4f else 1f
                setOnClickListener { promptNewFolder(root) }
            })
            actions.addView(spacer())
            actions.addView(nodevaButton(p, "Refresh").apply {
                setOnClickListener { entriesCacheKey = null; showScreen("files") }
            })
            addView(actions)

            val viewActions = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL; setPadding(0, dp(4), 0, dp(4))
            }
            viewActions.addView(nodevaButton(p, if (filesGrid) "List view" else "Grid view").apply {
                setOnClickListener { filesGrid = !filesGrid; showScreen("files") }
            })
            viewActions.addView(spacer())
            viewActions.addView(nodevaButton(p, "Sort: ${filesSort.replaceFirstChar { it.uppercase() }}").apply {
                setOnClickListener {
                    filesSort = when (filesSort) {
                        "name" -> "size"; "size" -> "date"; else -> "name"
                    }
                    renderEntries()
                    text = "Sort: ${filesSort.replaceFirstChar { it.uppercase() }}"
                }
            })
            addView(viewActions)

            val searchInput = EditText(this@MainActivity).apply {
                hint = "Filter this folder by name"
                setText(filesSearch)
                setSelection(filesSearch.length)
                maxLines = 1
                setTextColor(p.ink)
                setHintTextColor(p.dim)
                background = box(p, p.inset, p.line, radiusDp = 16)
                setPadding(dp(16), dp(14), dp(16), dp(14))
                minHeight = dp(52)
                addTextChangedListener(object : TextWatcher {
                    override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                    override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                    override fun afterTextChanged(s: Editable?) {
                        filesSearch = s?.toString() ?: ""
                        renderEntries()
                    }
                })
            }
            addView(searchInput)

            val container = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
            }
            entriesContainer = container
            addView(container)
            renderEntries()
        }
    }

    private fun spacer(): View = View(this).apply {
        layoutParams = LinearLayout.LayoutParams(dp(8), 1)
    }

    private fun currentKey(root: RootRef): String {
        val crumb = crumbs.lastOrNull()
        return root.id + "|" + (crumb?.file?.absolutePath ?: crumb?.docId ?: "")
    }

    /** Entries for the current folder, or null while a SAF listing is
     *  loading on a background thread (DocumentsContract query via
     *  SafBridge, the same path the Rust engine uses). */
    private fun currentEntries(root: RootRef): List<FileEntry>? {
        val crumb = crumbs.lastOrNull() ?: return emptyList()
        if (root.kind == "path") {
            val dir = crumb.file ?: root.path ?: return emptyList()
            return (dir.listFiles()?.toList() ?: emptyList()).map {
                FileEntry(
                    name = it.name,
                    isDir = it.isDirectory,
                    size = if (it.isDirectory) -1 else it.length(),
                    modifiedMillis = it.lastModified(),
                    mime = if (it.isDirectory) DocumentsContract.Document.MIME_TYPE_DIR else "",
                    file = it,
                    docId = null
                )
            }
        }
        val key = currentKey(root)
        if (entriesCacheKey == key) return entriesCache
        if (entriesLoadingKey != key) {
            entriesLoadingKey = key
            val treeUri = root.treeUri ?: ""
            val parentDocId = crumb.docId ?: ""
            Thread {
                var error: String? = null
                val loaded = try {
                    val r = JSONObject(SafBridge.listChildren(treeUri, parentDocId))
                    if (!r.optBoolean("ok")) {
                        error = r.optString("message", "Could not list folder") +
                            " (" + r.optString("code", "io_error") + ")"
                        emptyList()
                    } else {
                        val arr = r.optJSONArray("entries")
                        if (arr == null) emptyList() else (0 until arr.length()).map { i ->
                            val o = arr.getJSONObject(i)
                            FileEntry(
                                name = o.optString("name"),
                                isDir = o.optBoolean("is_dir"),
                                size = o.optLong("size", -1),
                                modifiedMillis = o.optLong("modified_unix") * 1000,
                                mime = o.optString("mime"),
                                file = null,
                                docId = o.optString("doc_id")
                            )
                        }
                    }
                } catch (e: Exception) {
                    error = e.message ?: "Could not list folder"
                    emptyList()
                }
                runOnUiThread {
                    entriesCache = loaded
                    entriesCacheKey = key
                    entriesError = error
                    if (entriesLoadingKey == key) entriesLoadingKey = null
                    if (screen == "files" && filesRoot?.id == root.id &&
                        currentKey(root) == key
                    ) renderEntries()
                }
            }.start()
        }
        return null
    }

    private fun renderEntries() {
        val container = entriesContainer ?: return
        val root = filesRoot ?: return
        if (container.parent == null) return
        container.removeAllViews()
        val entries = currentEntries(root)
        if (entries == null) {
            container.addView(skeletonRows(p, 4).apply {
                setPadding(0, dp(12), 0, 0)
            })
            return
        }
        entriesError?.let {
            container.addView(tv(p, it, 14f, p.red).apply { setPadding(0, dp(16), 0, 0) })
            return
        }
        val filtered = entries
            .filter { filesSearch.isBlank() || it.name.contains(filesSearch, ignoreCase = true) }
            .sortedWith(
                compareByDescending<FileEntry> { it.isDir }.thenComparator { a, b ->
                    when (filesSort) {
                        "size" -> b.size.compareTo(a.size)
                        "date" -> b.modifiedMillis.compareTo(a.modifiedMillis)
                        else -> a.name.lowercase().compareTo(b.name.lowercase())
                    }
                }
            )
        container.addView(sectionLabel(p,
            "${filtered.size} items" +
                if (filesSearch.isNotBlank()) " matching \"${filesSearch}\"" else ""))
        if (selectedFiles.isNotEmpty()) {
            // Selection bar (rc.7): long-press selects, tap toggles
            // while selecting, actions stay explicit.
            val bar = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = box(p, p.sageTint, p.sageTint, radiusDp = 16)
                setPadding(dp(16), dp(6), dp(8), dp(6))
                minimumHeight = dp(56)
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(10) }
            }
            bar.addView(tv(p, "${selectedFiles.size} selected", 15f,
                p.ink, bold = true).apply {
                layoutParams = LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            if (selectedFiles.size == 1) {
                bar.addView(tv(p, "Details", 13f, p.green,
                    bold = true).apply {
                    gravity = Gravity.CENTER
                    minimumHeight = dp(48)
                    setPadding(dp(12), dp(10), dp(12), dp(10))
                    isClickable = true; isFocusable = true
                    contentDescription = "Selected item details"
                    addPressFeedback()
                    setOnClickListener {
                        filtered.firstOrNull {
                            it.name in selectedFiles
                        }?.let { showDetails(root, it) }
                    }
                })
            }
            bar.addView(tv(p, "Clear", 13f, p.dim, bold = true).apply {
                gravity = Gravity.CENTER
                minimumHeight = dp(48)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                isClickable = true; isFocusable = true
                contentDescription = "Clear selection"
                addPressFeedback()
                setOnClickListener {
                    selectedFiles.clear()
                    renderEntries()
                }
            })
            container.addView(bar)
        }
        if (filtered.isEmpty()) {
            container.addView(emptyState(R.drawable.ic_folder,
                if (filesSearch.isNotBlank()) "Nothing matches"
                else "Empty folder",
                if (filesSearch.isNotBlank())
                    "Nothing here matches the filter."
                else "Upload from the web admin, or copy files in " +
                    "with a file manager."))
            return
        }
        if (filesGrid) {
            for (chunk in filtered.chunked(3)) {
                val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
                for (item in chunk) row.addView(gridCell(root, item),
                    LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
                repeat(3 - chunk.size) {
                    row.addView(View(this),
                        LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
                }
                container.addView(row)
            }
        } else {
            for (item in filtered) container.addView(entryRow(root, item))
        }
    }

    private fun entryMeta(item: FileEntry): String =
        if (item.isDir) "Folder"
        else "${if (item.size >= 0) fmtBytes(item.size) else "size unknown"} · " +
            fmtDate(item.modifiedMillis)

    private fun toggleFileSelection(item: FileEntry) {
        if (!selectedFiles.remove(item.name)) selectedFiles.add(item.name)
        renderEntries()
    }

    private fun entryRow(root: RootRef, item: FileEntry): View {
        val readOnly = effectiveReadOnly(root)
        val selected = item.name in selectedFiles
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(10), 0, dp(10))
            minimumHeight = dp(56)
            isClickable = true
            isFocusable = true
            contentDescription = item.name +
                if (selected) ", selected" else ""
            addPressFeedback()
        }
        if (selected) {
            row.addView(tv(p, "✓", 15f, p.onGreen, bold = true).apply {
                gravity = Gravity.CENTER
                background = box(p, p.greenDeep, p.greenDeep, radiusDp = 999)
                layoutParams = LinearLayout.LayoutParams(dp(28), dp(28))
                    .apply { marginEnd = dp(12) }
                importantForAccessibility =
                    View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
        }
        row.addView(ImageView(this).apply {
            setImageResource(if (item.isDir) R.drawable.ic_folder else R.drawable.ic_file)
            setColorFilter(if (item.isDir) p.green else p.steel)
            layoutParams = LinearLayout.LayoutParams(dp(24), dp(24)).apply { marginEnd = dp(12) }
        })
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        texts.addView(tv(p, if (item.isDir) item.name + "/" else item.name,
            15f, p.ink, bold = item.isDir))
        texts.addView(tv(p, entryMeta(item), 12f, p.dim, mono = true))
        row.addView(texts, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        if (!readOnly) {
            row.addView(tv(p, "Rename", 13f, p.dim).apply {
                gravity = Gravity.CENTER
                minimumHeight = dp(48)
                setPadding(dp(10), dp(12), dp(6), dp(12))
                isClickable = true; isFocusable = true
                contentDescription = "Rename ${item.name}"
                addPressFeedback()
                setOnClickListener { promptRename(root, item) }
            })
            row.addView(tv(p, "Delete", 13f, p.red).apply {
                gravity = Gravity.CENTER
                minimumHeight = dp(48)
                setPadding(dp(6), dp(12), dp(6), dp(12))
                isClickable = true; isFocusable = true
                contentDescription = "Delete ${item.name}"
                addPressFeedback()
                setOnClickListener { confirmDelete(root, item) }
            })
        }
        row.setOnClickListener {
            when {
                selectedFiles.isNotEmpty() -> toggleFileSelection(item)
                item.isDir -> openFolder(item)
                else -> showDetails(root, item)
            }
        }
        row.setOnLongClickListener { toggleFileSelection(item); true }
        val wrap = card(p).apply {
            if (selected) background = box(p, p.sageTint, p.sage, radiusDp = 20)
        }
        wrap.addView(row)
        return wrap
    }

    private fun gridCell(root: RootRef, item: FileEntry): View {
        val selected = item.name in selectedFiles
        val cell = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            background = box(p,
                if (selected) p.sageTint else p.raised,
                if (selected) p.sage else p.line, radiusDp = 16)
            setPadding(dp(6), dp(14), dp(6), dp(14))
            minimumHeight = dp(48)
            isClickable = true
            isFocusable = true
            contentDescription = item.name +
                if (selected) ", selected" else ""
            addPressFeedback()
        }
        if (selected) {
            cell.addView(tv(p, "✓ selected", 11f, p.green,
                bold = true).apply {
                gravity = Gravity.CENTER
                setPadding(0, 0, 0, dp(6))
            })
        }
        cell.addView(ImageView(this).apply {
            setImageResource(if (item.isDir) R.drawable.ic_folder else R.drawable.ic_file)
            setColorFilter(if (item.isDir) p.green else p.steel)
            layoutParams = LinearLayout.LayoutParams(dp(36), dp(36))
        })
        cell.addView(tv(p, item.name, 12.5f, p.ink, bold = item.isDir).apply {
            gravity = Gravity.CENTER
            maxLines = 2
        })
        cell.addView(tv(p, entryMeta(item), 10.5f, p.dim, mono = true).apply {
            gravity = Gravity.CENTER
            maxLines = 1
        })
        cell.setOnClickListener {
            when {
                selectedFiles.isNotEmpty() -> toggleFileSelection(item)
                item.isDir -> openFolder(item)
                else -> showDetails(root, item)
            }
        }
        cell.setOnLongClickListener { toggleFileSelection(item); true }
        return cell
    }

    private fun openFolder(item: FileEntry) {
        selectedFiles.clear()
        crumbs.add(Crumb(item.name, item.file, item.docId))
        filesSearch = ""
        entriesCacheKey = null
        entriesError = null
        showScreen("files")
    }

    private fun showDetails(root: RootRef, item: FileEntry) {
        val readOnly = effectiveReadOnly(root)
        val type = when {
            item.isDir -> "Folder"
            item.mime.isNotBlank() -> item.mime
            item.name.contains('.') -> item.name.substringAfterLast('.').uppercase() + " file"
            else -> "File"
        }
        val body = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        body.addView(metricGrid(listOfNotNull(
            Metric(if (item.isDir) R.drawable.ic_folder else R.drawable.ic_file,
                "Type", type, null, Tone.MUTED),
            if (!item.isDir) Metric(R.drawable.ic_file, "Size",
                if (item.size >= 0) fmtBytes(item.size) else "unknown",
                null, Tone.MUTED, monoValue = true) else null,
            Metric(R.drawable.ic_activity, "Modified",
                fmtDate(item.modifiedMillis), null, Tone.MUTED,
                monoValue = true),
            Metric(R.drawable.ic_folder, "Shared root", root.name,
                if (root.kind == "path") "sandbox" else "picked folder",
                Tone.MUTED)
        )))
        if (readOnly) {
            body.addView(tv(p, readOnlyReason(root), 13f, p.amber).apply {
                setPadding(dp(4), dp(10), dp(4), 0)
            })
        }
        val actions = mutableListOf<SheetAction>()
        if (!readOnly) {
            actions.add(SheetAction("rename", "Rename",
                SheetActionKind.PRIMARY) { promptRename(root, item); true })
            actions.add(SheetAction("delete", "Delete",
                SheetActionKind.DESTRUCTIVE) { confirmDelete(root, item); true })
        }
        actions.add(SheetAction("close", "Close",
            if (readOnly) SheetActionKind.PRIMARY else SheetActionKind.GHOST) { true })
        showNodevaSheet(
            p, item.name, null, content = body,
            actions = actions, cancellable = true
        )
    }

    // ---------- files: mutations (path + SAF, read-only respected) ----------

    /** Runs [op] off the UI thread; op returns null on success or an
     *  error message. Refreshes the browser afterwards. */
    private fun runFileOp(successMsg: String, op: () -> String?) {
        Thread {
            val error = try { op() } catch (e: Exception) { e.message ?: "Operation failed" }
            runOnUiThread {
                toast(error ?: successMsg)
                entriesCacheKey = null
                entriesError = null
                if (screen == "files") showScreen("files")
            }
        }.start()
    }

    private fun safResult(json: String): String? {
        val r = try { JSONObject(json) } catch (e: Exception) { return "Unexpected provider reply" }
        return if (r.optBoolean("ok")) null
        else r.optString("message", "Operation failed") +
            " (" + r.optString("code", "io_error") + ")"
    }

    private fun promptNewFolder(root: RootRef) {
        if (effectiveReadOnly(root)) { toast(readOnlyReason(root)); return }
        promptText(
            "New folder", label = "Folder name",
            positiveLabel = "Create folder",
            validator = {
                when {
                    it.isBlank() -> "Folder name is required"
                    it.contains('/') -> "Name cannot contain /"
                    else -> null
                }
            }
        ) { name ->
            val crumb = crumbs.lastOrNull()
            runFileOp("Folder created: $name") {
                if (root.kind == "path") {
                    val dir = crumb?.file ?: root.path
                    if (dir != null && File(dir, name).mkdir()) null
                    else "Could not create folder (name may already exist)"
                } else {
                    safResult(SafBridge.createDocument(
                        root.treeUri ?: "", crumb?.docId ?: "",
                        DocumentsContract.Document.MIME_TYPE_DIR, name
                    ))
                }
            }
        }
    }

    private fun promptRename(root: RootRef, item: FileEntry) {
        if (effectiveReadOnly(root)) { toast(readOnlyReason(root)); return }
        promptText(
            "Rename", label = "New name", initial = item.name,
            positiveLabel = "Rename",
            validator = {
                when {
                    it.isBlank() -> "Name is required"
                    it.contains('/') -> "Name cannot contain /"
                    else -> null
                }
            }
        ) { name ->
            if (name == item.name) return@promptText
            runFileOp("Renamed to $name") {
                if (root.kind == "path") {
                    val src = item.file
                    val dst = src?.parentFile?.let { File(it, name) }
                    when {
                        src == null || dst == null -> "Could not rename"
                        dst.exists() -> "A file with that name already exists"
                        src.renameTo(dst) -> null
                        else -> "Could not rename"
                    }
                } else {
                    safResult(SafBridge.renameDocument(
                        root.treeUri ?: "", item.docId ?: "", name
                    ))
                }
            }
        }
    }

    private fun confirmDelete(root: RootRef, item: FileEntry) {
        if (effectiveReadOnly(root)) { toast(readOnlyReason(root)); return }
        confirmSheet(
            p,
            "Delete ${item.name}?",
            if (item.isDir) "The folder and everything inside it will be deleted. This cannot be undone."
            else "This file will be deleted. This cannot be undone.",
            positiveLabel = "Delete",
            destructive = true
        ) {
            runFileOp("Deleted ${item.name}") {
                if (root.kind == "path") {
                    val file = item.file
                    if (file != null && file.deleteRecursively()) null
                    else "Could not delete"
                } else {
                    safResult(SafBridge.deleteDocument(
                        root.treeUri ?: "", item.docId ?: ""
                    ))
                }
            }
        }
    }

    // ---------- network ----------

    private fun networkScreen(): View {
        val s = engineStatus()
        val running = s.optBoolean("running")
        val lan = Prefs.lanEnabled(this)
        return scrollPage {
            addView(tv(p, "Network", 24f, p.ink, bold = true)
                .apply { setPadding(0, dp(16), 0, dp(4)) })
            addView(tv(p,
                if (lan) "Reachable on your Wi-Fi — login required."
                else "Loopback only — this phone can reach NODEVA.",
                13.5f, p.dim))
            addView(sectionLabel(p, "Access"))
            val accessCard = card(p)
            accessCard.addView(copyChip("Access URL",
                ServerService.accessUrl(this@MainActivity)))
            accessCard.addView(metricGrid(listOf(
                Metric(R.drawable.ic_globe, "LAN IP",
                    ServerService.lanIp() ?: "—",
                    if (ServerService.lanIp() != null) "current address"
                    else "not connected",
                    if (ServerService.lanIp() != null) Tone.GOOD else Tone.WARN,
                    monoValue = true),
                Metric(R.drawable.ic_server, "Port",
                    Prefs.port(this@MainActivity).toString(),
                    if (running) "listening" else "on next start",
                    if (running) Tone.GOOD else Tone.MUTED, monoValue = true),
                Metric(R.drawable.ic_lock, "Bind mode",
                    if (lan) "LAN" else "Loopback",
                    if (lan) "0.0.0.0 · login required" else "127.0.0.1 only",
                    if (lan) Tone.WARN else Tone.GOOD),
                Metric(R.drawable.ic_cloud, "Sessions",
                    if (running) s.optInt("active_sessions").toString() else "—",
                    "signed-in clients",
                    if (running) Tone.GOOD else Tone.MUTED, countUp = running)
            )))
            accessCard.addView(actionRow(
                R.drawable.ic_activity, "Refresh network info",
                "Re-read the current IP and interfaces"
            ) {
                lastLanIp = ServerService.lanIp()
                ServerService.refresh(this@MainActivity)
                showScreen("network")
            })
            // Live traffic from the same real telemetry poll.
            val trafficCard = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
                background = box(p, p.inset, p.line, radiusDp = 16)
                setPadding(dp(16), dp(13), dp(16), dp(13))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(4); bottomMargin = dp(10) }
            }
            trafficCard.addView(tv(p, "LIVE TRAFFIC", 11f, p.dim,
                bold = true, spacing = 0.14f))
            networkTrafficLabel = tv(p, "Measuring…", 17f, p.ink,
                bold = true, mono = true).apply {
                setPadding(0, dp(6), 0, dp(2))
                contentDescription = "Live network traffic"
            }
            trafficCard.addView(networkTrafficLabel)
            trafficCard.addView(tv(p,
                "Download / upload on this phone, sampled while " +
                    "this screen is open.",
                12f, p.dim))
            Telemetry.last?.let { updateMonitorPanel(it) }
            accessCard.addView(trafficCard)
            addView(accessCard)

            addView(sectionLabel(p, "Interfaces"))
            val ifaceCard = card(p)
            var ifaceCount = 0
            try {
                val ifaces = NetworkInterface.getNetworkInterfaces()
                while (ifaces.hasMoreElements()) {
                    val iface = ifaces.nextElement()
                    if (!iface.isUp) continue
                    val addrs = iface.inetAddresses.toList()
                        .mapNotNull { it.hostAddress }
                        .filter { !it.contains(':') }
                    if (addrs.isEmpty()) continue
                    ifaceCount++
                    ifaceCard.addView(LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.HORIZONTAL
                        gravity = Gravity.CENTER_VERTICAL
                        background = box(p, p.inset, p.line, radiusDp = 16)
                        setPadding(dp(14), dp(11), dp(14), dp(11))
                        minimumHeight = dp(52)
                        layoutParams = LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.MATCH_PARENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT
                        ).apply { bottomMargin = dp(8) }
                        addView(ImageView(this@MainActivity).apply {
                            setImageResource(R.drawable.ic_globe)
                            setColorFilter(p.green)
                            layoutParams = LinearLayout.LayoutParams(
                                dp(22), dp(22)).apply { marginEnd = dp(12) }
                            importantForAccessibility =
                                View.IMPORTANT_FOR_ACCESSIBILITY_NO
                        })
                        addView(tv(p, iface.name, 14.5f, p.ink, bold = true)
                            .apply {
                                layoutParams = LinearLayout.LayoutParams(
                                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                            })
                        addView(statusChip(addrs.joinToString(", "),
                            Tone.GOOD))
                    })
                }
            } catch (e: Exception) {
                // fall through to the empty state below
            }
            if (ifaceCount == 0) {
                ifaceCard.addView(emptyState(R.drawable.ic_globe,
                    "No interfaces up",
                    "Connect to Wi-Fi, then refresh."))
            }
            addView(ifaceCard)

            addView(sectionLabel(p, "Diagnostics"))
            addView(infoDisclosure(
                "Can't connect from another device?",
                "• Check both devices are on the same Wi-Fi, LAN " +
                    "access is on (Settings), and the server is running.\n" +
                    "• Some routers isolate clients (AP isolation) — " +
                    "disable it for this network.\n" +
                    "• The phone's IP can change when Wi-Fi reconnects; " +
                    "the URL above always shows the current one. A DHCP " +
                    "reservation on the router keeps it stable."))
        }
    }


    // ---------- diagnostics (Phase 5) ----------


    // ---------- live monitoring panel ----------

    /** CPU/RAM/network charts + storage bar from real telemetry.
     *  Values update from the existing poll while this screen is
     *  visible; history lives in [Telemetry] so re-renders keep it. */
    private fun monitorPanel(): View {
        // Dot-matrix monitoring (rc.3): numbered premium cards,
        // spherical dots, ring gauges, dot-matrix numerals — Holst
        // palette, real telemetry only.
        val wrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        fun numberedHead(num: String, title: String): LinearLayout {
            val head = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            head.addView(tv(p, num, 11f, p.amber, bold = true, mono = true))
            head.addView(tv(p, "  $title", 11.5f, p.dim, bold = true, mono = true).apply {
                letterSpacing = 0.12f
            })
            return head
        }
        fun ringCard(
            num: String, title: String, accent: Int,
            chart: DotChartView
        ): Triple<LinearLayout, DotRingView, DotNumberView> {
            val cardView = card(p).apply {
                layoutParams = LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
            cardView.addView(numberedHead(num, title))
            val ring = DotRingView(this, p, accent)
            val number = DotNumberView(this, p, p.ink, 3.4f)
            val stage = FrameLayout(this).apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, dp(132))
            }
            ring.layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT)
            stage.addView(ring)
            number.layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER)
            stage.addView(number)
            cardView.addView(stage)
            val well = insetWell(p)
            chart.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, dp(56))
            well.addView(chart)
            cardView.addView(well)
            return Triple(cardView, ring, number)
        }

        val cpu = DotChartView(this, p, 100f, wave = false) { "%.0f%%".format(it) }
        val ram = DotChartView(this, p, 100f, wave = false) { "%.0f%%".format(it) }
        val net = DotChartView(this, p, null, wave = true) { fmtRate(it) }
        cpuChart = cpu; ramChart = ram; netChart = net
        cpu.contentDescription = "CPU usage dot chart, last ${Telemetry.HISTORY} samples"
        ram.contentDescription = "RAM usage dot chart, last ${Telemetry.HISTORY} samples"
        net.contentDescription = "Network throughput dot waveform, download above, upload below"

        val (cpuCard, cpuRingView, cpuNumber) =
            ringCard("01", "CPU", p.sage, cpu)
        cpuRing = cpuRingView; cpuDotNumber = cpuNumber
        cpuRingView.contentDescription = "CPU usage ring gauge"
        val (ramCard, ramRingView, ramNumber) =
            ringCard("02", "RAM", p.sand, ram)
        ramRing = ramRingView; ramDotNumber = ramNumber
        ramRingView.contentDescription = "RAM usage ring gauge"
        ramCard.layoutParams = LinearLayout.LayoutParams(
            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f
        ).apply { marginStart = dp(10) }
        val topRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
        }
        topRow.addView(cpuCard)
        topRow.addView(ramCard)
        wrap.addView(topRow)

        cpuScopeLabel = tv(p, "Measuring…", 11.5f, p.dim).apply {
            setPadding(dp(2), dp(6), 0, 0)
        }
        wrap.addView(cpuScopeLabel)
        ramValueLabel = tv(p, "n/a", 11.5f, p.dim, mono = true).apply {
            setPadding(dp(2), dp(2), 0, 0)
        }
        wrap.addView(ramValueLabel)

        // 03 Network waveform
        val netCard = card(p).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(10) }
        }
        val netHead = numberedHead("03", "NETWORK")
        netValueLabel = tv(p, "n/a", 12f, p.green, bold = true, mono = true)
        netHead.addView(View(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        netHead.addView(netValueLabel)
        netCard.addView(netHead)
        netCard.addView(tv(p, "↓ download above · ↑ upload below",
            11f, p.dim).apply { setPadding(0, dp(2), 0, dp(4)) })
        val netWell = insetWell(p)
        net.layoutParams = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT, dp(96))
        netWell.addView(net)
        netCard.addView(netWell)
        wrap.addView(netCard)

        // 04 Storage dots
        val storageCard = card(p).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(10) }
        }
        val storageHead = numberedHead("04", "STORAGE")
        storageHead.addView(View(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        storageDotNumber = DotNumberView(this, p, p.ink, 2.6f)
        storageHead.addView(storageDotNumber)
        storageCard.addView(storageHead)
        storageBar = DotBarView(this, p).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, dp(26)
            ).apply { topMargin = dp(8) }
            contentDescription = "Storage usage dot bar"
        }
        storageCard.addView(storageBar)
        storageValueLabel = tv(p, "n/a", 11.5f, p.dim, mono = true).apply {
            setPadding(0, dp(6), 0, 0)
        }
        storageCard.addView(storageValueLabel)
        wrap.addView(storageCard)

        wrap.addView(tv(p,
            "Real device telemetry, sampled only while this screen is " +
            "open. Unreadable metrics show n/a.",
            11.5f, p.dim).apply { setPadding(dp(2), dp(8), 0, 0) })

        Telemetry.last?.let { updateMonitorPanel(it) }
        return wrap
    }

    private fun fmtRate(bytesPerSec: Float): String = when {
        bytesPerSec < 1024f -> "%.0f B/s".format(bytesPerSec)
        bytesPerSec < 1024f * 1024f -> "%.1f KB/s".format(bytesPerSec / 1024f)
        else -> "%.2f MB/s".format(bytesPerSec / (1024f * 1024f))
    }

    private fun updateMonitorPanel(s: TelemetrySample) {
        val period = pollIntervalMs()
        cpuChart?.setSeries(
            listOf(p.green to Telemetry.cpuHistory.toList()), period)
        ramChart?.setSeries(listOf(
            p.sand.let { if (p.dark) it else p.amber } to
                Telemetry.ramHistory.toList()), period)
        netChart?.setSeries(listOf(
            p.green to Telemetry.rxHistory.toList(),
            p.steel to Telemetry.txHistory.toList()
        ), period)
        cpuValueLabel?.text = s.cpuPct?.let { "%.0f%%".format(it) } ?: "n/a"
        cpuRing?.valuePct = s.cpuPct
        ramRing?.valuePct = s.ramUsedPct
        cpuDotNumber?.text = s.cpuPct?.let { "%.0f%%".format(it) } ?: "n/a"
        ramDotNumber?.text = s.ramUsedPct?.let { "%.0f%%".format(it) } ?: "n/a"
        storageDotNumber?.text =
            s.storageUsedPct?.let { "%.0f%%".format(it) } ?: "n/a"
        cpuScopeLabel?.text = s.cpuScope
        ramValueLabel?.text = if (s.ramUsedPct != null && s.ramTotalBytes > 0)
            "%.0f%% · %s free of %s · app PSS %s".format(
                s.ramUsedPct, fmtBytes(s.ramAvailBytes),
                fmtBytes(s.ramTotalBytes),
                if (s.appPssKb >= 0) fmtBytes(s.appPssKb.toLong() * 1024) else "n/a")
        else "n/a"
        netValueLabel?.text = if (s.rxBytesPerSec != null && s.txBytesPerSec != null)
            "↓ ${fmtRate(s.rxBytesPerSec)} · ↑ ${fmtRate(s.txBytesPerSec)}"
        else "n/a"
        storageBar?.usedPct = s.storageUsedPct
        storageValueLabel?.text = if (s.storageUsedPct != null && s.storageTotalBytes > 0)
            "%.0f%% used · %s free".format(s.storageUsedPct, fmtBytes(s.storageFreeBytes))
        else "n/a"
        cpuChart?.contentDescription =
            "CPU chart. Current " +
                (s.cpuPct?.let { "%.0f percent".format(it) }
                    ?: "not available") + ". " + s.cpuScope
        ramChart?.contentDescription =
            "RAM chart. Current " +
                (s.ramUsedPct?.let { "%.0f percent used".format(it) }
                    ?: "not available")
        netChart?.contentDescription =
            "Network waveform. " + (netValueLabel?.text ?: "n/a")
        cpuRing?.contentDescription =
            "CPU ring gauge, " +
                (s.cpuPct?.let { "%.0f percent".format(it) }
                    ?: "not available")
        ramRing?.contentDescription =
            "RAM ring gauge, " +
                (s.ramUsedPct?.let { "%.0f percent used".format(it) }
                    ?: "not available")
        storageBar?.contentDescription =
            "Storage dot bar, " +
                (s.storageUsedPct?.let { "%.0f percent used".format(it) }
                    ?: "not available")
        networkTrafficLabel?.text =
            if (s.rxBytesPerSec != null && s.txBytesPerSec != null)
                "↓ ${fmtRate(s.rxBytesPerSec)}   ↑ ${fmtRate(s.txBytesPerSec)}"
            else "n/a"
        networkTrafficLabel?.contentDescription =
            "Live traffic, download " +
                (s.rxBytesPerSec?.let { fmtRate(it) } ?: "not available") +
                ", upload " +
                (s.txBytesPerSec?.let { fmtRate(it) } ?: "not available")
    }

    private fun diagnosticsScreen(): View = scrollPage {
        addView(tv(p, "Diagnostics", 22f, p.ink, bold = true)
            .apply { setPadding(0, dp(16), 0, dp(4)) })
        addView(tv(p,
            "Measured values only. Anything the engine or Android cannot " +
            "measure shows as n/a instead of an invented number. Refreshes " +
            "every ${Prefs.diagnosticsIntervalSecs(this@MainActivity)} s " +
            "while this screen is open" +
            (if (Prefs.liteMode(this@MainActivity)) " (Lite Mode)." else ".") +
            " Nothing polls in the background.",
            13f, p.dim))
        val container = LinearLayout(this@MainActivity)
            .apply { orientation = LinearLayout.VERTICAL }
        diagContainer = container
        addView(container)
        addView(nodevaButton(p, "Refresh now").apply {
            setOnClickListener { refreshDiagnostics(force = true) }
        })
        // First fill immediately (background fetch), then the poll
        // tick re-checks at the diagnostics cadence.
        lastDiagFetchAtMs = 0L
        refreshDiagnostics(force = true)
    }

    /** Fetch + render diagnostics off the main thread. No-op unless
     *  the diagnostics screen is visible and the cadence elapsed
     *  (or [force]). Stale results are dropped via generation. */
    private fun refreshDiagnostics(force: Boolean = false) {
        if (screen != "diagnostics" || !polling || diagInFlight) return
        val now = System.currentTimeMillis()
        val intervalMs = Prefs.diagnosticsIntervalSecs(this) * 1000
        if (!force && now - lastDiagFetchAtMs < intervalMs) return
        diagInFlight = true
        lastDiagFetchAtMs = now
        val generation = diagGeneration
        val appCtx = applicationContext
        Thread {
            try {
                val status = fetchStatusFresh()
                val result = DiagnosticsClient.fetch(appCtx, status)
                val memory = MemoryProbe.snapshot(appCtx)
                // Recent logs + storage, also off the main thread.
                val logs = try {
                    JSONObject(EngineBridge.nativeLogs()).optJSONArray("logs")
                } catch (e: Throwable) { null }
                val rootDir = Prefs.rootDir(appCtx)
                val stat = try { StatFs(rootDir.absolutePath) } catch (e: Exception) { null }
                val sandboxFree = stat?.availableBytes ?: -1L
                val sandboxTotal = stat?.totalBytes ?: -1L
                var cacheBytes = 0L
                var cacheFiles = 0
                try {
                    appCtx.cacheDir.walkTopDown().forEach { f ->
                        if (f.isFile && cacheFiles < 2000) {
                            cacheBytes += f.length(); cacheFiles++
                        }
                    }
                } catch (e: Exception) { /* cache size stays partial */ }
                handler.post {
                    if (!polling || isDestroyed || screen != "diagnostics" ||
                        generation != diagGeneration) return@post
                    updateStatusLine(status)
                    diagContainer?.let {
                        renderDiagnostics(it, status, result, memory, logs,
                            sandboxFree, sandboxTotal, cacheBytes, cacheFiles)
                    }
                }
            } catch (e: Throwable) {
                // Next cadence tick retries; screen keeps last values.
            } finally {
                diagInFlight = false
            }
        }.start()
    }

    private fun diagText(json: JSONObject?, key: String): String {
        if (json == null || !json.has(key) || json.isNull(key))
            return "n/a (not measurable)"
        val v = json.opt(key)
        return when (v) {
            is org.json.JSONArray -> v.length().toString()
            is JSONObject -> {
                val n = when {
                    v.has("pending") -> v.optInt("pending", -1)
                    v.has("depth") -> v.optInt("depth", -1)
                    v.has("queue") -> v.optInt("queue", -1)
                    v.has("count") -> v.optInt("count", -1)
                    else -> -1
                }
                if (n >= 0) n.toString() else "n/a (not measurable)"
            }
            else -> v.toString()
        }
    }

    private fun diagBytes(json: JSONObject?, key: String): String {
        if (json == null || !json.has(key) || json.isNull(key))
            return "n/a (not measurable)"
        val n = json.optLong(key, -1)
        return if (n < 0) "n/a (not measurable)" else fmtBytes(n)
    }

    private fun renderDiagnostics(
        container: LinearLayout,
        status: JSONObject,
        result: DiagResult,
        memory: MemorySnapshot,
        logs: org.json.JSONArray?,
        sandboxFree: Long,
        sandboxTotal: Long,
        cacheBytes: Long,
        cacheFiles: Int
    ) {
        container.removeAllViews()
        container.addView(sectionLabel(p, "Live monitoring"))
        container.addView(monitorPanel())
        Telemetry.last?.let { updateMonitorPanel(it) }
        val d = result.json
        val running = status.optBoolean("running")
        val lite = d?.optBoolean("lite_mode", false) == true ||
            Prefs.liteMode(this)
        container.addView(sectionLabel(p, "Engine — measured"))
        if (result.error != null) {
            container.addView(tv(p,
                "Engine diagnostics unavailable: ${result.error}. " +
                "Values below that need the engine show n/a; app memory " +
                "and thermal state are still measured locally.",
                13f, p.amber).apply { setPadding(0, dp(10), 0, dp(4)) })
        }
        val eff = d?.optJSONObject("effective")
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_server, "State",
                if (d != null && d.has("engine_state") && !d.isNull("engine_state"))
                    d.optString("engine_state")
                else if (running) "running" else "stopped",
                "engine lifecycle",
                if (running) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_activity, "Uptime",
                if (d != null && d.has("uptime_secs") && !d.isNull("uptime_secs"))
                    fmtUptime(d.optLong("uptime_secs"))
                else if (running) fmtUptime(status.optLong("uptime_secs"))
                else "—",
                "this run", if (running) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_dashboard, "Lite Mode",
                if (lite) "On" else "Off",
                if (lite) "reduced concurrency · small cache · deferred sync"
                else "full performance",
                if (lite) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_settings, "Worker threads",
                diagText(eff, "worker_threads"), "effective",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_cloud, "Transfer buffer",
                diagBytes(eff, "transfer_buffer_bytes"), "effective",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_cloud, "Max concurrent",
                diagText(eff, "max_concurrent_transfers"),
                "transfers, effective", Tone.MUTED, monoValue = true)
        )))

        container.addView(sectionLabel(p, "Load — measured"))
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_globe, "Connections",
                diagText(d, "active_connections"), "active now",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_cloud, "Transfers",
                diagText(d, "active_transfers"), "active now",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_server, "Services",
                diagText(d, "active_services"), "active now",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_cloud, "Sync queue",
                diagText(d, "sync_queue"), "pending",
                Tone.MUTED, monoValue = true)
        )))

        container.addView(sectionLabel(p, "Health & clients — measured"))
        val healthText = when {
            d != null && d.has("health") && !d.isNull("health") ->
                d.optString("health")
            running -> "running (no separate health field from engine)"
            else -> "stopped"
        }
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_activity, "Health", healthText,
                "engine reported",
                if (running) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_cloud, "Clients",
                if (running) status.optInt("active_sessions").toString()
                else "—",
                "connected sessions",
                if (running) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_globe, "Connections",
                diagText(d, "active_connections"), "active now",
                Tone.MUTED, monoValue = true)
        )))
        val svcNames = mutableListOf<String>()
        val svcArr = status.optJSONArray("services")
        if (svcArr != null) {
            for (i in 0 until svcArr.length()) {
                val svc = svcArr.optJSONObject(i) ?: continue
                val st = svc.optString("status").lowercase()
                if (st in setOf("running", "active", "ok", "healthy")) {
                    svcNames.add(svc.optString("name", svc.optString("id")))
                }
            }
        }
        if (svcNames.isNotEmpty()) {
            val chipRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(10) }
            }
            svcNames.take(4).forEach { name ->
                chipRow.addView(statusChip(name, Tone.GOOD, pulse = true)
                    .apply {
                        layoutParams = LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.WRAP_CONTENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT
                        ).apply { marginEnd = dp(8) }
                    })
            }
            container.addView(chipRow)
        } else {
            container.addView(tv(p,
                if (running) "Active service names: n/a (engine did not list them)"
                else "No active services — server stopped.",
                12.5f, p.dim).apply { setPadding(0, dp(2), 0, dp(8)) })
        }

        container.addView(sectionLabel(p, "Network — measured"))
        container.addView(copyChip("Access URL", ServerService.accessUrl(this)))
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_globe, "LAN IP",
                ServerService.lanIp() ?: "—",
                if (ServerService.lanIp() != null) "current address"
                else "not connected",
                if (ServerService.lanIp() != null) Tone.GOOD else Tone.WARN,
                monoValue = true),
            Metric(R.drawable.ic_lock, "Bind mode",
                if (Prefs.lanEnabled(this)) "LAN" else "Loopback",
                if (Prefs.lanEnabled(this)) "0.0.0.0"
                else "127.0.0.1 only",
                if (Prefs.lanEnabled(this)) Tone.WARN else Tone.GOOD),
            Metric(R.drawable.ic_server, "Port",
                Prefs.port(this).toString(), "listening port",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_activity, "Network state",
                NetworkState.current(this), "radio / metered",
                Tone.MUTED)
        )))

        container.addView(sectionLabel(p, "Storage — measured"))
        val storageCard = card(p)
        val usedPct = if (sandboxFree >= 0 && sandboxTotal > 0)
            ((sandboxTotal - sandboxFree).toFloat() / sandboxTotal * 100f)
            else null
        storageCard.addView(tv(p,
            if (sandboxFree >= 0 && sandboxTotal > 0)
                "${fmtBytes(sandboxFree)} free"
            else "n/a (not measurable)",
            24f, p.ink, bold = true))
        storageCard.addView(tv(p,
            if (sandboxTotal > 0) "of ${fmtBytes(sandboxTotal)} sandbox volume"
            else "sandbox volume",
            12.5f, p.dim))
        storageCard.addView(DotBarView(this, p).apply {
            contentDescription = "Storage used " +
                (usedPct?.let { "${it.toInt()} percent" } ?: "unknown")
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, dp(30)
            ).apply { topMargin = dp(10); bottomMargin = dp(12) }
            animateTo(usedPct)
        })
        storageCard.addView(metricGrid(listOf(
            Metric(R.drawable.ic_folder, "App cache",
                fmtBytes(cacheBytes),
                "$cacheFiles files" +
                    (if (cacheFiles >= 2000) " · capped count" else ""),
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_folder, "Used",
                usedPct?.let { "${it.toInt()}%" } ?: "n/a",
                "sandbox volume",
                when {
                    usedPct == null -> Tone.MUTED
                    usedPct >= 90f -> Tone.BAD
                    usedPct >= 75f -> Tone.WARN
                    else -> Tone.GOOD
                })
        )))
        container.addView(storageCard)

        container.addView(sectionLabel(p, "Engine process — measured"))
        val cache = d?.optJSONObject("cache")
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_dashboard, "RSS",
                diagBytes(d, "rss_bytes"), "engine resident",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_settings, "Threads",
                diagText(d, "thread_count"), "engine process",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_file, "Open FDs",
                diagText(d, "open_fds"), "file descriptors",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_media, "Thumb cache",
                diagText(cache, "thumbnail_items"), "items",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_media, "Thumb size",
                diagBytes(cache, "thumbnail_bytes"), "cached",
                Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_media, "Thumb limit",
                diagBytes(cache, "thumbnail_max_bytes"), "cap",
                Tone.MUTED, monoValue = true)
        )))
        container.addView(infoDisclosure(
            "Why no per-service RAM?",
            "Services share one engine process, so splitting RSS " +
                "per service would be a guess, not a measurement."))

        container.addView(sectionLabel(p, "Thermal — measured"))
        if (ThermalMonitor.supported) {
            val level = ThermalMonitor.level
            container.addView(metricGrid(listOf(
                Metric(R.drawable.ic_activity, "Thermal (Android)",
                    ThermalMonitor.label(level), "level $level",
                    when {
                        level >= 3 -> Tone.BAD
                        level >= 2 -> Tone.WARN
                        else -> Tone.GOOD
                    }),
                Metric(R.drawable.ic_server, "Thermal (engine)",
                    if (d != null && d.has("thermal_level") &&
                        !d.isNull("thermal_level"))
                        diagText(d, "thermal_level") else "n/a",
                    "engine reported", Tone.MUTED, monoValue = true)
            )))
            if (level >= 3) {
                container.addView(tv(p,
                    "Warning: device is hot. Policy: concurrent work is " +
                    "reduced, sync is deferred, thumbnail generation " +
                    "pauses. The server is NOT shut down automatically.",
                    13.5f, p.amber).apply { setPadding(0, dp(10), 0, 0) })
            } else {
                container.addView(tv(p,
                    "Policy at severe (level 3) or above: concurrent work " +
                    "reduced, sync deferred, thumbnails paused. No " +
                    "automatic shutdown.",
                    12.5f, p.dim).apply { setPadding(0, dp(8), 0, 0) })
            }
        } else {
            container.addView(metricGrid(listOf(
                Metric(R.drawable.ic_activity, "Thermal", "n/a",
                    "not measurable, Android < 10", Tone.MUTED)
            )))
        }

        container.addView(sectionLabel(p, "App memory — measured (Android PSS)"))
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_dashboard, "Total PSS",
                fmtBytes(memory.pssTotalKb.toLong() * 1024),
                "app footprint", Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_dashboard, "Native PSS",
                fmtBytes(memory.pssNativeKb.toLong() * 1024),
                "incl. engine", Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_dashboard, "Dalvik PSS",
                fmtBytes(memory.pssDalvikKb.toLong() * 1024),
                "JVM side", Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_dashboard, "Other PSS",
                fmtBytes(memory.pssOtherKb.toLong() * 1024),
                "remaining", Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_dashboard, "RAM available",
                fmtBytes(memory.deviceAvailBytes),
                "of ${fmtBytes(memory.deviceTotalBytes)}",
                if (memory.deviceLowMemory) Tone.WARN else Tone.GOOD,
                monoValue = true),
            Metric(R.drawable.ic_info, "Low memory",
                if (memory.deviceLowMemory) "Yes" else "No",
                "Android flag",
                if (memory.deviceLowMemory) Tone.WARN else Tone.GOOD)
        )))

        container.addView(sectionLabel(p, "Error diagnostics"))
        val errors = mutableListOf<String>()
        result.error?.let { errors.add("Diagnostics fetch: $it") }
        val bgError = Prefs.lastBackgroundError(this)
        if (bgError.isNotEmpty()) errors.add("Last background error: $bgError")
        val statusError = status.optString("error", "")
        if (statusError.isNotEmpty()) errors.add("Engine status error: $statusError")
        if (d != null) {
            for (k in listOf("error", "last_error", "health_error")) {
                val v = d.optString(k, "")
                if (v.isNotEmpty()) errors.add("Engine $k: $v")
            }
        }
        if (errors.isEmpty()) {
            container.addView(metricGrid(listOf(
                Metric(R.drawable.ic_info, "Errors", "None",
                    "none recorded", Tone.GOOD)
            )))
        } else {
            for (e in errors) {
                container.addView(LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = box(p, p.sandTint, p.sandTint, radiusDp = 16)
                    setPadding(dp(14), dp(11), dp(14), dp(11))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(8) }
                    addView(statusChip("ERROR", Tone.BAD).apply {
                        layoutParams = LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.WRAP_CONTENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT
                        ).apply { marginEnd = dp(10) }
                    })
                    addView(tv(p, e, 13f, p.ink).apply {
                        layoutParams = LinearLayout.LayoutParams(
                            0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    })
                })
            }
        }

        container.addView(sectionLabel(p, "Recent logs"))
        if (logs == null || logs.length() == 0) {
            container.addView(emptyState(R.drawable.ic_activity,
                "No log events yet",
                "Start the server and events will appear here."))
        } else {
            for (i in logs.length() - 1 downTo maxOf(0, logs.length() - 8)) {
                val l = logs.optJSONObject(i) ?: continue
                container.addView(logCard(l))
            }
            container.addView(tv(p, "Full log: Activity tab.", 12.5f, p.dim)
                .apply { setPadding(0, dp(6), 0, 0) })
        }

        container.addView(sectionLabel(p, "Estimate"))
        container.addView(metricGrid(listOf(
            Metric(R.drawable.ic_dashboard, "JVM heap (est.)",
                fmtBytes(memory.heapUsedBytesEstimate),
                "of ${fmtBytes(memory.heapMaxBytes)} max · estimate",
                Tone.WARN, monoValue = true)
        )))
        container.addView(tv(p,
            "Heap-in-use is an estimate of live JVM objects only; the " +
            "PSS figures above are the measured footprint. Source: " +
            "${result.source}. Updated ${fmtDate(System.currentTimeMillis())}.",
            12.5f, p.dim).apply { setPadding(0, dp(10), 0, dp(12)) })
    }

    // ---------- activity ----------

    private fun activityScreen(): View {
        val logs = try {
            JSONObject(EngineBridge.nativeLogs()).optJSONArray("logs")
        } catch (e: Throwable) { null }
        val total = logs?.length() ?: 0
        var warns = 0
        var errors = 0
        if (logs != null) {
            for (i in 0 until total) {
                when (logs.optJSONObject(i)?.optString("level")) {
                    "warn" -> warns++
                    "error" -> errors++
                }
            }
        }
        return scrollPage {
            addView(tv(p, "Activity", 24f, p.ink, bold = true)
                .apply { setPadding(0, dp(16), 0, dp(4)) })
            addView(tv(p, "Engine log — passwords and tokens are never logged.",
                13f, p.dim))
            addView(sectionLabel(p, "Recent events"))
            addView(metricGrid(listOf(
                Metric(R.drawable.ic_activity, "Events",
                    total.toString(), "in the log ring",
                    Tone.MUTED, countUp = true),
                Metric(R.drawable.ic_info, "Warnings",
                    warns.toString(),
                    if (warns > 0) "worth a look" else "all clear",
                    if (warns > 0) Tone.WARN else Tone.GOOD,
                    countUp = true),
                Metric(R.drawable.ic_lock, "Errors",
                    errors.toString(),
                    if (errors > 0) "needs attention" else "none recorded",
                    if (errors > 0) Tone.BAD else Tone.GOOD,
                    countUp = true),
                Metric(R.drawable.ic_server, "Server",
                    if (engineStatus().optBoolean("running")) "Running"
                    else "Stopped",
                    "engine state",
                    if (engineStatus().optBoolean("running")) Tone.GOOD
                    else Tone.MUTED)
            )))
            addView(actionRow(
                R.drawable.ic_activity, "Refresh log",
                "Re-read the latest engine events"
            ) { showScreen("activity") })
            // Severity filter chips (rc.7): counts are real, the
            // list below only shows the chosen level.
            val infos = total - warns - errors
            val filterRow = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(6); bottomMargin = dp(12) }
            }
            listOf(
                "all" to "All $total", "info" to "Info $infos",
                "warn" to "Warnings $warns", "error" to "Errors $errors"
            ).forEach { (id, label) ->
                val active = activityFilter == id
                filterRow.addView(tv(p, label, 13f,
                    if (active) p.onGreen else p.dim, bold = true).apply {
                    background = box(p,
                        if (active) p.greenDeep else p.inset,
                        if (active) p.greenDeep else p.line,
                        radiusDp = 999)
                    gravity = Gravity.CENTER
                    minimumHeight = dp(48)
                    setPadding(dp(10), dp(10), dp(10), dp(10))
                    isClickable = true
                    isFocusable = true
                    contentDescription = "Filter $label" +
                        if (active) ", selected" else ""
                    addPressFeedback()
                    layoutParams = LinearLayout.LayoutParams(
                        0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f
                    ).apply { marginEnd = dp(8) }
                    setOnClickListener {
                        activityFilter = id
                        showScreen("activity")
                    }
                })
            }
            addView(filterRow)
            val visible = mutableListOf<JSONObject>()
            if (logs != null) {
                for (i in total - 1 downTo 0) {
                    val entry = logs.optJSONObject(i) ?: continue
                    val level = entry.optString("level").ifEmpty { "info" }
                    if (activityFilter == "all" || level == activityFilter) {
                        visible.add(entry)
                        if (visible.size >= 60) break
                    }
                }
            }
            if (visible.isEmpty()) {
                addView(emptyState(R.drawable.ic_activity,
                    if (total == 0) "No events yet"
                    else "No ${activityFilter} events",
                    if (total == 0)
                        "Start the server and activity will appear here."
                    else "Try another severity filter above."))
            } else {
                val list = LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.VERTICAL
                }
                visible.forEach { list.addView(logCard(it)) }
                addView(list)
                list.animateChildrenIn()
            }
        }
    }


    // ---------- backup & restore (Phase 6) ----------
    //
    // Contract with the engine lane: GET /api/v1/backup/export and
    // POST /api/v1/backup/import on loopback (owner-local, same
    // pattern as diagnostics). The app holds no web session, so if
    // the engine requires auth there, export falls back to the
    // non-sensitive Android Prefs snapshot and import reports the
    // engine's error verbatim instead of guessing.
    //
    // Secrets rule: password hashes / tokens / secrets are stripped
    // recursively before a backup is written AND before an import is
    // sent, encrypted or not. A backup therefore never restores the
    // admin password; on a new phone you set it during setup.

    private var pendingBackupExport: String? = null

    private fun backupHttp(
        method: String, path: String, body: String?
    ): Pair<Int, String> {
        val port = Prefs.port(this)
        var conn: HttpURLConnection? = null
        try {
            conn = (URL("http://127.0.0.1:$port$path")
                .openConnection() as HttpURLConnection).apply {
                connectTimeout = 5000
                readTimeout = 15000
                requestMethod = method
                if (body != null) {
                    doOutput = true
                    setRequestProperty("Content-Type", "application/json")
                }
            }
            if (body != null) {
                conn.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
            }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val text = stream?.bufferedReader()?.use { it.readText() } ?: ""
            return code to text
        } finally {
            conn?.disconnect()
        }
    }

    /** Remove secret-looking keys at any depth. Returns count removed. */
    private fun stripSecrets(value: Any?): Int {
        var removed = 0
        when (value) {
            is JSONObject -> {
                val keys = value.keys().asSequence().toList()
                for (k in keys) {
                    val lk = k.lowercase()
                    if (lk.contains("password") || lk.contains("passwd") ||
                        lk.contains("secret") || lk.contains("token") ||
                        lk.contains("hash") || lk.contains("credential") ||
                        lk.contains("private_key")
                    ) {
                        value.remove(k); removed++
                    } else {
                        removed += stripSecrets(value.opt(k))
                    }
                }
            }
            is org.json.JSONArray -> {
                for (i in 0 until value.length()) removed += stripSecrets(value.opt(i))
            }
        }
        return removed
    }

    /** Engine export first when running; Prefs snapshot fallback.
     *  Returns (backupJson, human-readable source). Background only. */
    private fun fetchBackupJson(): Pair<String, String> {
        val running = try {
            JSONObject(EngineBridge.nativeStatus()).optBoolean("running")
        } catch (e: Throwable) { false }
        var engineNote = "server stopped"
        if (running) {
            try {
                val (code, text) = backupHttp("GET", "/api/v1/backup/export", null)
                if (code == 200) {
                    val json = JSONObject(text)
                    val removed = stripSecrets(json)
                    return json.toString(2) to
                        "Engine backup (GET /api/v1/backup/export)" +
                        if (removed > 0) "; $removed secret field(s) stripped" else ""
                }
                engineNote = "engine export answered HTTP $code"
            } catch (e: Exception) {
                engineNote = "engine export failed: ${e.message ?: e.javaClass.simpleName}"
            }
        }
        val fallback = JSONObject(Prefs.exportJson(this)).apply {
            put("format", "nodeva-backup")
            put("version", 1)
            put("source", "android-prefs-fallback")
            put("exported_at_unix", System.currentTimeMillis() / 1000)
        }
        stripSecrets(fallback)
        return fallback.toString(2) to
            "Android settings snapshot ($engineNote). Start the server " +
            "for a full engine backup."
    }

    private fun startBackupExport() {
        toast("Preparing backup…")
        Thread {
            val (json, source) = fetchBackupJson()
            runOnUiThread {
                if (!isDestroyed) promptExportOptions(json, source)
            }
        }.start()
    }

    private fun promptExportOptions(json: String, source: String) {
        val layout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        layout.addView(tv(p, source, 13f, p.green, bold = true).apply {
            background = box(p, p.sageTint, p.sageTint, radiusDp = 14)
            setPadding(dp(14), dp(11), dp(14), dp(11))
        })
        layout.addView(tv(p,
            "No password hash or token is included, encrypted or not. " +
                "Encryption is recommended: anyone with the plain file " +
                "can read your configuration.",
            13.5f, p.dim).apply { setPadding(dp(4), dp(12), dp(4), dp(4)) })
        val pwField = nodevaInput(
            p, "Backup password", hint = "Minimum 8 characters",
            helper = "AES-256-GCM, key derived with PBKDF2-HMAC-SHA256.",
            password = true
        )
        val pw2Field = nodevaInput(
            p, "Repeat password", hint = "Repeat backup password",
            password = true
        )
        layout.addView(pwField.view)
        layout.addView(pw2Field.view)
        showNodevaSheet(
            p, "Export backup", null, content = layout,
            actions = listOf(
                SheetAction("positive", "Encrypt & save",
                    SheetActionKind.PRIMARY) {
                    val a = pwField.edit.text.toString()
                    val b = pw2Field.edit.text.toString()
                    when {
                        a.length < 8 -> {
                            pwField.setError("Use at least 8 characters"); false
                        }
                        a != b -> {
                            pw2Field.setError("Passwords do not match"); false
                        }
                        else -> {
                            Thread {
                                val sealed = BackupCrypto.encrypt(json, a.toCharArray())
                                runOnUiThread {
                                    launchCreateBackup(sealed, encrypted = true)
                                }
                            }.start()
                            true
                        }
                    }
                },
                SheetAction("plain", "Save plain",
                    SheetActionKind.SECONDARY) {
                    confirmSheet(
                        p,
                        "Save unencrypted backup?",
                        "The file will be readable JSON. It contains " +
                            "no password hash or token, but it does describe your " +
                            "folders, websites and settings.",
                        positiveLabel = "Save plain",
                        destructive = true
                    ) { launchCreateBackup(json, encrypted = false) }
                    true
                },
                SheetAction("negative", "Cancel", SheetActionKind.GHOST) { true }
            ),
            cancellable = true,
            focusView = pwField.edit
        )
    }

    private fun launchCreateBackup(content: String, encrypted: Boolean) {
        pendingBackupExport = content
        val stamp = SimpleDateFormat("yyyyMMdd-HHmm", Locale.US).format(Date())
        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/json"
            putExtra(
                Intent.EXTRA_TITLE,
                "nodeva-backup-$stamp" + if (encrypted) ".encrypted.json" else ".json"
            )
        }
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(intent, REQ_BACKUP_EXPORT)
        } catch (e: Exception) {
            pendingBackupExport = null
            toast("No file picker available: ${e.message ?: e.javaClass.simpleName}")
        }
    }

    private fun writeBackupTo(uri: Uri) {
        val content = pendingBackupExport
        pendingBackupExport = null
        if (content == null) { toast("Nothing to write"); return }
        Thread {
            val error = try {
                contentResolver.openOutputStream(uri, "wt")?.use {
                    it.write(content.toByteArray(Charsets.UTF_8))
                } ?: throw IllegalStateException("provider returned no stream")
                null
            } catch (e: Exception) {
                e.message ?: e.javaClass.simpleName
            }
            runOnUiThread {
                toast(if (error == null) "Backup saved" else "Backup failed: $error")
            }
        }.start()
    }

    private fun startBackupImport() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            putExtra(Intent.EXTRA_MIME_TYPES,
                arrayOf("application/json", "text/plain"))
        }
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(intent, REQ_BACKUP_IMPORT)
        } catch (e: Exception) {
            toast("No file picker available: ${e.message ?: e.javaClass.simpleName}")
        }
    }

    private fun readBackupFrom(uri: Uri) {
        Thread {
            val text = try {
                contentResolver.openInputStream(uri)?.use { input ->
                    val bytes = input.readBytes()
                    if (bytes.size > 5 * 1024 * 1024) {
                        throw IllegalStateException("backup file larger than 5 MB")
                    }
                    String(bytes, Charsets.UTF_8)
                } ?: throw IllegalStateException("provider returned no stream")
            } catch (e: Exception) {
                runOnUiThread {
                    toast("Could not read backup: ${e.message ?: e.javaClass.simpleName}")
                }
                return@Thread
            }
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                if (BackupCrypto.isEncrypted(text)) {
                    promptBackupPassword { password ->
                        Thread {
                            try {
                                val plain = BackupCrypto.decrypt(text, password)
                                runOnUiThread { validateAndConfirmImport(plain) }
                            } catch (e: BackupCrypto.BackupCryptoException) {
                                runOnUiThread {
                                    infoSheet(p, "Cannot open backup",
                                        e.message ?: "Wrong password or damaged file.")
                                }
                            }
                        }.start()
                    }
                } else {
                    validateAndConfirmImport(text)
                }
            }
        }.start()
    }

    private fun promptBackupPassword(onOk: (CharArray) -> Unit) {
        promptSheet(
            p,
            title = "Encrypted backup",
            label = "Backup password",
            helper = "Enter the password this backup was encrypted with.",
            hint = "Backup password",
            password = true,
            positiveLabel = "Open backup",
            validator = { if (it.isEmpty()) "Password is required" else null }
        ) { password -> onOk(password.toCharArray()) }
    }

    private fun validateAndConfirmImport(text: String) {
        val json = try {
            JSONObject(text)
        } catch (e: Exception) {
            toast("Not a NODEVA backup: file is not valid JSON")
            return
        }
        val format = json.optString("format", "")
        if (format.isNotEmpty() && !format.lowercase().contains("nodeva")) {
            toast("Not a NODEVA backup (format: $format)")
            return
        }
        val version = if (json.has("version")) json.optInt("version", -1) else -1
        if (version > 1) {
            toast("Backup version $version is newer than this app supports (1)")
            return
        }
        val removed = stripSecrets(json)
        val keys = json.keys().asSequence().toList()
        val body = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        body.addView(metricGrid(listOfNotNull(
            Metric(R.drawable.ic_file, "Format",
                format.ifEmpty { "(unmarked JSON)" }, null, Tone.MUTED),
            Metric(R.drawable.ic_info, "Version",
                if (version >= 0) version.toString() else "—",
                null, Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_cloud, "Source",
                json.optString("source", "engine"), null, Tone.MUTED),
            Metric(R.drawable.ic_lock, "Secrets stripped",
                removed.toString(), "never restored",
                if (removed > 0) Tone.WARN else Tone.GOOD,
                monoValue = true)
        )))
        body.addView(tv(p,
            "Fields (${keys.size}): " + keys.take(12).joinToString(", ") +
                if (keys.size > 12) ", …" else "",
            12.5f, p.dim, mono = true).apply {
            setPadding(dp(4), dp(2), dp(4), 0)
        })
        body.addView(tv(p,
            "This replaces the current configuration through the engine. " +
                "The admin password is not in the backup and stays as it is " +
                "on this phone. The server must be running; restart it " +
                "afterwards if the result says so.",
            13.5f, p.dim).apply { setPadding(dp(4), dp(12), dp(4), 0) })
        showNodevaSheet(
            p, "Restore this backup?", null, content = body,
            actions = listOf(
                SheetAction("positive", "Restore configuration",
                    SheetActionKind.DESTRUCTIVE) {
                    applyBackupImport(json.toString()); true
                },
                SheetAction("negative", "Cancel", SheetActionKind.GHOST) { true }
            ),
            cancellable = false
        )
    }

    private fun applyBackupImport(jsonText: String) {
        val running = engineStatus().optBoolean("running")
        if (!running) {
            infoSheet(p, "Start the server first",
                "Restore goes through the engine, so the server " +
                    "must be running. Start it from Overview, then import again.")
            return
        }
        toast("Restoring backup…")
        Thread {
            val result = try {
                val (code, text) = backupHttp("POST", "/api/v1/backup/import", jsonText)
                "HTTP $code\n\n${text.take(2000).ifEmpty { "(empty response)" }}"
            } catch (e: Exception) {
                "Import request failed: ${e.message ?: e.javaClass.simpleName}\n\n" +
                    "Nothing was applied by the app; check the server is " +
                    "still running and try again."
            }
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                infoSheet(p, "Restore result", result,
                    buttonLabel = "Done") { showScreen("settings") }
            }
        }.start()
    }

    // ---------- settings ----------

    /** Numeric field in the design system (label + inset input). */
    private fun numberField(label: String, value: Int, helper: String? = null): NodevaInput =
        nodevaInput(
            p, label, hint = value.toString(), helper = helper,
            initial = value.toString(), numeric = true, mono = true
        )

    private fun settingsScreen(): View = scrollPage {
        addView(tv(p, "Settings", 24f, p.ink, bold = true).apply {
            setPadding(0, dp(16), 0, dp(4))
        })
        addView(tv(p, "Server changes apply on next start.", 13.5f, p.dim))

        // ---- Server ----
        addView(sectionLabel(p, "Server"))
        val serverCard = card(p)
        serverCard.addView(switchRow(
            "LAN access", "Other devices on your Wi-Fi can sign in",
            Prefs.lanEnabled(this@MainActivity), R.drawable.ic_globe
        ) { v ->
            if (v) {
                confirmSheet(
                    p,
                    "Enable LAN access?",
                    "Anyone on your local network will be able to reach the login page. " +
                        "Files still require your admin password. Never port-forward this server to the internet.",
                    positiveLabel = "Enable LAN access",
                    destructive = true,
                    onNegative = { showScreen("settings") }
                ) {
                    Prefs.setLanEnabled(this@MainActivity, true)
                    showScreen("settings")
                }
            } else {
                Prefs.setLanEnabled(this@MainActivity, false)
            }
        })
        serverCard.addView(switchRow(
            "Read-only mode", "Block uploads, rename and delete",
            Prefs.readOnly(this@MainActivity), R.drawable.ic_lock
        ) { Prefs.setReadOnly(this@MainActivity, it) })
        serverCard.addView(switchRow(
            "Keep CPU awake", "Wake lock while serving (more battery)",
            Prefs.wakeLock(this@MainActivity), R.drawable.ic_battery
        ) { Prefs.setWakeLock(this@MainActivity, it) })
        val portField = numberField("Port", Prefs.port(this@MainActivity),
            helper = "1024–65535")
        serverCard.addView(portField.view)
        serverCard.addView(nodevaButton(p, "Save port", primary = true).apply {
            setOnClickListener {
                val v = portField.edit.text.toString().toIntOrNull()
                if (v != null && v in 1024..65535) {
                    portField.setError(null)
                    Prefs.setPort(this@MainActivity, v); toast("Port saved: $v")
                } else portField.setError("Enter a port between 1024 and 65535")
            }
        })
        addView(serverCard)

        // ---- Performance ----
        addView(sectionLabel(p, "Performance"))
        val serverRunning = engineStatus().optBoolean("running")
        val perfCard = card(p)
        perfCard.addView(switchRow(
            "Lite Mode", "For old / low-RAM phones. No feature removed.",
            Prefs.liteMode(this@MainActivity), R.drawable.ic_dashboard
        ) { v ->
            Prefs.setLiteMode(this@MainActivity, v)
            toast(if (serverRunning)
                "Lite Mode ${if (v) "on" else "off"} — restart the server to apply."
            else
                "Lite Mode ${if (v) "on" else "off"} — applies on next server start.")
            showScreen("settings")
        })
        perfCard.addView(infoDisclosure(
            "How Lite Mode and heat policy work",
            "Lite Mode applies when the server (re)starts, because worker " +
                "threads, buffers and cache limits are set at engine start." +
                (if (serverRunning)
                    " The server is running now, so restart it to apply this change."
                else "") +
                "\n\nThermal policy: if Android reports severe heat (level 3+), " +
                "concurrent work is reduced, sync is deferred and thumbnails " +
                "pause — the server is never shut down automatically."
        ))
        perfCard.addView(actionRow(
            R.drawable.ic_dashboard, "Diagnostics",
            "Live CPU, RAM, network and storage"
        ) { showScreen("diagnostics") })
        addView(perfCard)

        // ---- Transfers ----
        addView(sectionLabel(p, "Transfers"))
        val transferCard = card(p)
        val concurrentField = numberField(
            "Max concurrent transfers",
            Prefs.maxConcurrentTransfers(this@MainActivity), helper = "1–32")
        val uploadField = numberField(
            "Max upload size (MB)", Prefs.maxUploadMb(this@MainActivity))
        val timeoutField = numberField(
            "Transfer timeout (seconds)",
            Prefs.transferTimeoutSecs(this@MainActivity), helper = "5–86400")
        transferCard.addView(concurrentField.view)
        transferCard.addView(uploadField.view)
        transferCard.addView(timeoutField.view)
        transferCard.addView(nodevaButton(p, "Save transfer settings", primary = true).apply {
            setOnClickListener {
                val concurrent = concurrentField.edit.text.toString().toIntOrNull()
                val uploadMb = uploadField.edit.text.toString().toIntOrNull()
                val timeout = timeoutField.edit.text.toString().toIntOrNull()
                var ok = true
                if (concurrent == null || concurrent !in 1..32) {
                    concurrentField.setError("Enter 1–32"); ok = false
                } else concurrentField.setError(null)
                if (uploadMb == null || uploadMb < 1) {
                    uploadField.setError("Enter at least 1 MB"); ok = false
                } else uploadField.setError(null)
                if (timeout == null || timeout !in 5..86400) {
                    timeoutField.setError("Enter 5–86400 seconds"); ok = false
                } else timeoutField.setError(null)
                if (!ok) return@setOnClickListener
                Prefs.setMaxConcurrentTransfers(this@MainActivity, concurrent!!)
                Prefs.setMaxUploadMb(this@MainActivity, uploadMb!!)
                Prefs.setTransferTimeoutSecs(this@MainActivity, timeout!!)
                toast("Transfer settings saved. Restart server to apply.")
            }
        })
        addView(transferCard)

        // ---- Services ----
        addView(sectionLabel(p, "Services"))
        val servicesCard = card(p)
        for ((id, label, desc, icon) in listOf(
            listOf("file_server", "File Server", "Files over web/API"),
            listOf("websites", "Websites", "Static sites at /sites/{slug}/"),
            listOf("media", "Media", "Direct-play library (read-only)"),
            listOf("api", "REST API", "/api/v1/* JSON API"),
            listOf("cloud", "Personal Cloud", "Sync pairs between folders"),
            listOf("dashboard", "Dashboard", "Web admin panel")
        ).map { (id, label, desc) ->
            ServiceToggle(id, label, desc, when (id) {
                "file_server" -> R.drawable.ic_file
                "websites" -> R.drawable.ic_globe
                "media" -> R.drawable.ic_media
                "api" -> R.drawable.ic_api
                "cloud" -> R.drawable.ic_cloud
                else -> R.drawable.ic_dashboard
            })
        }) {
            servicesCard.addView(switchRow(
                label, desc,
                Prefs.serviceEnabled(this@MainActivity, id), icon
            ) { v ->
                Prefs.setServiceEnabled(this@MainActivity, id, v)
                toast("$label ${if (v) "enabled" else "disabled"}. " +
                    "Use Services for live start/stop, or restart the server.")
            })
        }
        addView(servicesCard)

        // ---- Media cache ----
        addView(sectionLabel(p, "Media cache"))
        val mediaCard = card(p)
        mediaCard.addView(switchRow(
            "Thumbnails", "Off saves CPU and RAM",
            Prefs.thumbnailsEnabled(this@MainActivity), R.drawable.ic_media
        ) { v -> Prefs.setThumbnailsEnabled(this@MainActivity, v) })
        val thumbItemsField = numberField(
            "Cache max items",
            Prefs.thumbnailCacheMaxItems(this@MainActivity), helper = "1–10000")
        val thumbMibField = numberField(
            "Cache max size (MiB)",
            (Prefs.thumbnailCacheMaxBytes(this@MainActivity) / (1024 * 1024)).toInt(),
            helper = "1–512")
        mediaCard.addView(thumbItemsField.view)
        mediaCard.addView(thumbMibField.view)
        mediaCard.addView(nodevaButton(p, "Save media cache", primary = true).apply {
            setOnClickListener {
                val items = thumbItemsField.edit.text.toString().toIntOrNull()
                val mib = thumbMibField.edit.text.toString().toIntOrNull()
                var ok = true
                if (items == null || items !in 1..10000) {
                    thumbItemsField.setError("Enter 1–10000"); ok = false
                } else thumbItemsField.setError(null)
                if (mib == null || mib !in 1..512) {
                    thumbMibField.setError("Enter 1–512 MiB"); ok = false
                } else thumbMibField.setError(null)
                if (!ok) return@setOnClickListener
                Prefs.setThumbnailCacheMaxItems(this@MainActivity, items!!)
                Prefs.setThumbnailCacheMaxBytes(
                    this@MainActivity, mib!!.toLong() * 1024 * 1024)
                toast("Media cache saved. Restart server to apply.")
            }
        })
        addView(mediaCard)

        // ---- Background & battery ----
        addView(sectionLabel(p, "Background & battery"))
        val bgCard = card(p)
        bgCard.addView(switchRow(
            "Start automatically after boot",
            "After reboot + unlock; tap-to-start if Android blocks it",
            Prefs.autoStartAfterBoot(this@MainActivity), R.drawable.ic_server
        ) { v ->
            Prefs.setAutoStartAfterBoot(this@MainActivity, v)
            toast("Auto-start after boot ${if (v) "on" else "off"}")
        })
        bgCard.addView(metricGrid(listOf(
            Metric(R.drawable.ic_server, "Foreground service",
                if (ServerService.engineRunning) "Running" else "Stopped",
                if (ServerService.engineRunning) "notification shown"
                else "starts with the server",
                if (ServerService.engineRunning) Tone.GOOD else Tone.MUTED),
            Metric(R.drawable.ic_battery, "Battery",
                if (batteryExempt()) "Unrestricted" else "Optimized",
                if (batteryExempt()) "exempt from Doze kills"
                else "may be killed screen-off",
                if (batteryExempt()) Tone.GOOD else Tone.WARN)
        )))
        if (!batteryExempt()) {
            bgCard.addView(actionRow(
                R.drawable.ic_battery, "Battery optimization settings",
                "Exempt NODEVA so the server survives screen-off"
            ) { openBatterySettings() })
        }
        bgCard.addView(infoDisclosure(
            "How background operation works",
            "• The foreground service (and its notification) exists only " +
                "while you have the server enabled; stopping the server stops it.\n" +
                "• No wake lock is held unless you turn on \"Keep CPU awake\" " +
                "above, and even then it is bounded to 24 h per start.\n" +
                "• Nothing polls in the background: status, transfers and " +
                "diagnostics refresh only while this app is open on that screen.\n" +
                "• Some manufacturers kill background servers when the screen " +
                "is off. If that happens, exempt NODEVA yourself in system " +
                "Settings > Apps > NODEVA > Battery > Unrestricted. NODEVA " +
                "does not change that setting for you.\n" +
                "• Scheduled sync runs inside the engine while the server is " +
                "on, so a stopped server does not wake itself to sync."
        ))
        addView(bgCard)

        // ---- Connection ----
        addView(sectionLabel(p, "Connection"))
        val connCard = card(p)
        connCard.addView(copyChip("Access URL",
            ServerService.accessUrl(this@MainActivity)))
        connCard.addView(metricGrid(listOf(
            Metric(R.drawable.ic_globe, "LAN IP",
                ServerService.lanIp() ?: "—",
                if (ServerService.lanIp() != null) "current address"
                else "not connected",
                if (ServerService.lanIp() != null) Tone.GOOD else Tone.WARN,
                monoValue = true),
            Metric(R.drawable.ic_lock, "Access",
                if (Prefs.lanEnabled(this@MainActivity)) "LAN" else "This phone",
                if (Prefs.lanEnabled(this@MainActivity)) "login required"
                else "loopback only",
                if (Prefs.lanEnabled(this@MainActivity)) Tone.WARN
                else Tone.GOOD)
        )))
        connCard.addView(infoDisclosure(
            "Why the IP can change",
            "The IP is refreshed automatically when Wi-Fi changes or the app " +
                "resumes. If the address changes, other devices must use the new URL; " +
                "a DHCP reservation on the router keeps it stable."
        ))
        addView(connCard)

        // ---- Security & appearance ----
        addView(sectionLabel(p, "Security"))
        val securityCard = card(p)
        securityCard.addView(metricGrid(listOf(
            Metric(R.drawable.ic_lock, "Admin user",
                Prefs.username(this@MainActivity),
                "signs in to the web panel", Tone.MUTED),
            Metric(R.drawable.ic_server, "Port",
                Prefs.port(this@MainActivity).toString(),
                "applies on next start", Tone.MUTED, monoValue = true)
        )))
        securityCard.addView(actionRow(
            R.drawable.ic_lock, "Change password",
            "Minimum 8 characters · applies after restart"
        ) {
            promptText(
                "Change password", label = "New password",
                helper = "Minimum 8 characters. Applies after a server restart.",
                hint = "New password", password = true,
                positiveLabel = "Change password",
                validator = {
                    if (it.length < 8) "Use at least 8 characters" else null
                }
            ) { pass ->
                Thread {
                    val hash = EngineBridge.nativeHashPassword(pass)
                    runOnUiThread {
                        if (hash.isNotEmpty()) {
                            Prefs.setPasswordHash(this@MainActivity, hash)
                            toast("Password changed. Restart server to apply.")
                        } else toast("Hashing failed")
                    }
                }.start()
            }
        })
        addView(securityCard)

        addView(sectionLabel(p, "Appearance"))
        val appearanceCard = card(p)
        appearanceCard.addView(switchRow(
            "Dark theme", "Holst deep navy · off = cream light",
            Prefs.darkTheme(this@MainActivity), R.drawable.ic_moon
        ) { v ->
            Prefs.setDarkTheme(this@MainActivity, v)
            p = Palette(v)
            showScreen("settings")
        })
        addView(appearanceCard)

        // ---- Backup ----
        addView(sectionLabel(p, "Backup & restore"))
        val backupCard = card(p)
        backupCard.addView(tv(p,
            "Configuration only — password hashes and tokens are never included.",
            13.5f, p.dim).apply { setPadding(dp(4), dp(8), dp(4), dp(10)) })
        backupCard.addView(actionRow(
            R.drawable.ic_cloud, "Export backup",
            "JSON file, optionally password-encrypted"
        ) { startBackupExport() })
        backupCard.addView(actionRow(
            R.drawable.ic_cloud, "Import / restore backup",
            "Restore configuration through the engine"
        ) { startBackupImport() })
        addView(backupCard)

        // ---- Permissions & about ----
        addView(sectionLabel(p, "Permissions"))
        addView(infoDisclosure(
            "The seven permissions NODEVA asks for",
            "• Internet — serve on your local network (LAN only if you enable it).\n" +
                "• Network state — show the current IP and Wi-Fi/metered state.\n" +
                "• Foreground service (+ data-sync type) — keep the server " +
                "running with a visible notification and Stop action.\n" +
                "• Notifications — that persistent server notification " +
                "(Android 13+ asks you; older versions grant at install).\n" +
                "• Wake lock — only if you turn on \"Keep CPU awake\" above.\n" +
                "• Boot completed — only for opt-in auto-start after reboot.\n\n" +
                "No storage, contacts, location, camera or microphone " +
                "permission. Folders are shared one by one through the " +
                "system folder picker, and you can revoke them there."
        ))

        addView(sectionLabel(p, "About"))
        val aboutCard = card(p)
        aboutCard.addView(metricGrid(listOf(
            Metric(R.drawable.ic_info, "Version", "1.0.0-rc.9",
                "release candidate", Tone.MUTED, monoValue = true),
            Metric(R.drawable.ic_dashboard, "Android", "6.0+",
                "API 23+ · one universal APK", Tone.MUTED)
        )))
        aboutCard.addView(infoDisclosure(
            "Release-candidate notes",
            "Not yet tested on every phone. Android may stop background " +
                "work on some manufacturers' battery savers; if the server " +
                "dies when the screen is off, exempt NODEVA from battery " +
                "optimization in system settings. 24/7 uptime is not " +
                "promised on every device. Full guide: docs/USER-GUIDE.md " +
                "in the project."
        ))
        addView(aboutCard)
    }

    private data class ServiceToggle(
        val id: String, val label: String, val desc: String, val icon: Int
    )

    private fun switchRow(
        name: String, desc: String, checked: Boolean,
        iconRes: Int? = null, onChange: (Boolean) -> Unit
    ): View = serviceRow(name, desc, checked, iconRes, onChange)

    // ---------- helpers ----------

    private fun promptText(
        title: String,
        password: Boolean = false,
        initial: String = "",
        label: String = title,
        helper: String? = null,
        hint: String = label,
        positiveLabel: String = "Save",
        validator: ((String) -> String?)? = null,
        onOk: (String) -> Unit
    ) {
        promptSheet(
            p, title = title, label = label, helper = helper, hint = hint,
            initial = initial, password = password,
            positiveLabel = positiveLabel, validator = validator,
            onOk = onOk
        )
    }

    /** Custom pill snackbar — no stock Toast anywhere. */
    private fun toast(msg: String) {
        if (isDestroyed) return
        showNodevaSnackbar(p, msg)
    }

    private fun fmtBytes(n: Long): String {
        if (n <= 0) return "0 B"
        val units = arrayOf("B", "KB", "MB", "GB", "TB")
        var v = n.toDouble(); var i = 0
        while (v >= 1024 && i < units.size - 1) { v /= 1024; i++ }
        return if (i == 0) "$n B" else String.format(Locale.US, "%.1f %s", v, units[i])
    }

    private fun fmtUptime(secs: Long): String {
        val h = secs / 3600; val m = (secs % 3600) / 60; val s = secs % 60
        return if (h > 0) "${h}h ${m}m" else if (m > 0) "${m}m ${s}s" else "${s}s"
    }

    private fun fmtDate(millis: Long): String =
        if (millis <= 0) "—"
        else SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.US).format(Date(millis))

    companion object {
        /** Set by BootReceiver tap-to-start fallback. */
        const val EXTRA_START_ON_OPEN = "com.nodeva.app.START_ON_OPEN"
        private const val REQ_PICK_TREE = 42
        private const val REQ_PICK_WEBSITE = 43
        private const val REQ_PICK_MEDIA = 44
        private const val REQ_PICK_CLOUD_ROOT = 45
        private const val REQ_BACKUP_EXPORT = 46
        private const val REQ_BACKUP_IMPORT = 47
        private val SERVICE_SUBSCREENS = setOf("websites", "media", "api", "cloud", "dashboard")
        private val URL_SCREENS = setOf(
            "overview", "network", "websites", "media", "api", "cloud", "dashboard", "settings"
        )
    }
}
