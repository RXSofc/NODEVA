package com.nodeva.app

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * App configuration. The Argon2id password hash is additionally encrypted
 * with an Android Keystore AES-GCM key, so the stored value is useless
 * if the preferences file is copied off the device.
 */
/** One user-picked SAF shared folder (Phase 2). [treeUri] is the
 *  persistable-grant tree URI string; [id] is stable for that URI. */
data class SafRoot(
    val id: String,
    val name: String,
    val treeUri: String,
    val readOnly: Boolean
)

/** One hosted static website (Phase 3). kind "path" = real folder in the
 *  app sandbox; kind "saf" = user-picked tree served via the fd bridge.
 *  [public] sites are reachable without login at /sites/{slug}/ — that is
 *  the only unauthenticated content NODEVA serves, and only when the user
 *  explicitly flips it on per site. */
data class WebsiteDef(
    val id: String,
    val slug: String,
    val name: String,
    val kind: String, // "path" | "saf"
    val path: String,
    val treeUri: String,
    val enabled: Boolean,
    val public: Boolean
)

/** One media library root (Phase 3). Media roots are always served
 *  read-only; [readOnly] is kept in the contract for symmetry. */
data class MediaRoot(
    val id: String,
    val name: String,
    val kind: String, // "path" | "saf"
    val path: String,
    val treeUri: String,
    val readOnly: Boolean = true
)

object Prefs {
    private const val NAME = "nodeva"
    private const val KEY_ALIAS = "nodeva_config_key"

    // Cached once (application context only, so no Activity leak):
    // screens read many keys per render and must not re-resolve the
    // SharedPreferences object for every single one (Phase 5 audit).
    @Volatile private var cachedSp: android.content.SharedPreferences? = null

    private fun sp(ctx: Context): android.content.SharedPreferences =
        cachedSp ?: synchronized(this) {
            cachedSp ?: ctx.applicationContext
                .getSharedPreferences(NAME, Context.MODE_PRIVATE)
                .also { cachedSp = it }
        }

    fun isSetupDone(ctx: Context) = sp(ctx).getBoolean("setup_done", false)
    fun setSetupDone(ctx: Context, v: Boolean) = sp(ctx).edit().putBoolean("setup_done", v).apply()

    fun username(ctx: Context): String = sp(ctx).getString("username", "admin") ?: "admin"
    fun setUsername(ctx: Context, v: String) = sp(ctx).edit().putString("username", v).apply()

    fun passwordHash(ctx: Context): String {
        val enc = sp(ctx).getString("password_hash_enc", "") ?: ""
        if (enc.isEmpty()) return ""
        return try { decrypt(enc) } catch (e: Exception) { "" }
    }
    fun setPasswordHash(ctx: Context, hash: String) {
        sp(ctx).edit().putString("password_hash_enc", encrypt(hash)).apply()
    }

    fun port(ctx: Context): Int = sp(ctx).getInt("port", 8787)
    fun setPort(ctx: Context, v: Int) = sp(ctx).edit().putInt("port", v).apply()

    fun lanEnabled(ctx: Context): Boolean = sp(ctx).getBoolean("lan", false)
    fun setLanEnabled(ctx: Context, v: Boolean) = sp(ctx).edit().putBoolean("lan", v).apply()

    fun readOnly(ctx: Context): Boolean = sp(ctx).getBoolean("read_only", false)
    fun setReadOnly(ctx: Context, v: Boolean) = sp(ctx).edit().putBoolean("read_only", v).apply()

    fun darkTheme(ctx: Context): Boolean = sp(ctx).getBoolean("dark", true)
    fun setDarkTheme(ctx: Context, v: Boolean) = sp(ctx).edit().putBoolean("dark", v).apply()

    // --- Phase 3 services (all default enabled) ---
    // Ids are the engine contract: file_server, websites, media, api,
    // cloud (Phase 4), dashboard. Phase 2 keys (svc_files/svc_api) are read as fallback
    // and kept in sync so a downgrade does not lose the user's choice.
    val SERVICE_IDS = listOf("file_server", "websites", "media", "api", "cloud", "dashboard")

    fun serviceEnabled(ctx: Context, id: String): Boolean {
        val prefs = sp(ctx)
        if (prefs.contains("svc_$id")) return prefs.getBoolean("svc_$id", true)
        return when (id) {
            "file_server" -> prefs.getBoolean("svc_files", true)
            "api" -> prefs.getBoolean("svc_api", true)
            else -> true
        }
    }

    fun setServiceEnabled(ctx: Context, id: String, v: Boolean) {
        val e = sp(ctx).edit().putBoolean("svc_$id", v)
        when (id) {
            "file_server" -> e.putBoolean("svc_files", v)
            "api" -> e.putBoolean("svc_api", v)
        }
        e.apply()
    }

    fun fileServer(ctx: Context): Boolean = serviceEnabled(ctx, "file_server")
    fun setFileServer(ctx: Context, v: Boolean) = setServiceEnabled(ctx, "file_server", v)

    fun api(ctx: Context): Boolean = serviceEnabled(ctx, "api")
    fun setApi(ctx: Context, v: Boolean) = setServiceEnabled(ctx, "api", v)

    // --- Phase 3 media / thumbnail settings ---
    // Thumbnails are OFF by default: decoding images costs CPU/RAM on a
    // 2 GB phone, so the user opts in. Cache is hard-bounded both ways.
    fun thumbnailsEnabled(ctx: Context): Boolean =
        sp(ctx).getBoolean("media_thumbnails", false)
    fun setThumbnailsEnabled(ctx: Context, v: Boolean) =
        sp(ctx).edit().putBoolean("media_thumbnails", v).apply()

    fun thumbnailCacheMaxItems(ctx: Context): Int =
        sp(ctx).getInt("media_thumb_cache_items", 128)
    fun setThumbnailCacheMaxItems(ctx: Context, v: Int) =
        sp(ctx).edit().putInt("media_thumb_cache_items", v.coerceIn(1, 10000)).apply()

    fun thumbnailCacheMaxBytes(ctx: Context): Long =
        sp(ctx).getLong("media_thumb_cache_bytes", 8L * 1024 * 1024)
    fun setThumbnailCacheMaxBytes(ctx: Context, v: Long) =
        sp(ctx).edit().putLong(
            "media_thumb_cache_bytes",
            v.coerceIn(256L * 1024, 512L * 1024 * 1024)
        ).apply()

    // --- Phase 5 Lite Mode ---
    // Persisted toggle; sent to the engine as perf.lite_mode on the
    // next server start (see engineConfigJson). Lite lowers concurrent
    // work and cache sizes engine-side, defers sync, logs warnings
    // only, and stretches diagnostics refresh to 15 s. No feature is
    // removed; everything still works, just with less parallelism.
    fun liteMode(ctx: Context): Boolean = sp(ctx).getBoolean("lite_mode", false)
    fun setLiteMode(ctx: Context, v: Boolean) =
        sp(ctx).edit().putBoolean("lite_mode", v).apply()

    /** Diagnostics refresh cadence: 5 s normal, 15 s in Lite Mode.
     *  Only ever applied while the diagnostics screen/tab is visible. */
    fun diagnosticsIntervalSecs(ctx: Context): Long =
        if (liteMode(ctx)) 15L else 5L

    fun wakeLock(ctx: Context): Boolean = sp(ctx).getBoolean("wakelock", false)
    fun setWakeLock(ctx: Context, v: Boolean) = sp(ctx).edit().putBoolean("wakelock", v).apply()

    // --- Always-on background server ---
    // Auto-start after boot is explicit opt-in, default OFF. The
    // desired-running flag is the persisted "was running" state: set
    // (committed, not applied) when the user starts the server,
    // cleared when the user stops it. If the process is killed while
    // it is set, sticky restart / boot recovery may resurrect the
    // server; a user-stopped server is never resurrected.
    fun autoStartAfterBoot(ctx: Context): Boolean =
        sp(ctx).getBoolean("auto_start_boot", false)
    fun setAutoStartAfterBoot(ctx: Context, v: Boolean) =
        sp(ctx).edit().putBoolean("auto_start_boot", v).apply()

    fun desiredRunning(ctx: Context): Boolean =
        sp(ctx).getBoolean("desired_running", false)
    fun setDesiredRunning(ctx: Context, v: Boolean) {
        // commit(): must survive an immediate process kill.
        sp(ctx).edit().putBoolean("desired_running", v).commit()
    }

    fun lastBackgroundError(ctx: Context): String =
        sp(ctx).getString("last_bg_error", "") ?: ""
    fun setLastBackgroundError(ctx: Context, v: String) =
        sp(ctx).edit().putString("last_bg_error", v).apply()

    // --- Phase 2 transfer settings ---
    fun maxConcurrentTransfers(ctx: Context): Int =
        sp(ctx).getInt("max_concurrent_transfers", 4)
    fun setMaxConcurrentTransfers(ctx: Context, v: Int) =
        sp(ctx).edit().putInt("max_concurrent_transfers", v.coerceIn(1, 32)).apply()

    fun maxUploadMb(ctx: Context): Int = sp(ctx).getInt("max_upload_mb", 2048)
    fun setMaxUploadMb(ctx: Context, v: Int) =
        sp(ctx).edit().putInt("max_upload_mb", v.coerceIn(1, 1024 * 1024)).apply()

    fun transferTimeoutSecs(ctx: Context): Int =
        sp(ctx).getInt("transfer_timeout_secs", 120)
    fun setTransferTimeoutSecs(ctx: Context, v: Int) =
        sp(ctx).edit().putInt("transfer_timeout_secs", v.coerceIn(5, 86400)).apply()

    // --- Phase 2 SAF shared roots (persisted as a JSONArray string) ---

    fun safRoots(ctx: Context): List<SafRoot> {
        val raw = sp(ctx).getString("saf_roots", "[]") ?: "[]"
        val out = mutableListOf<SafRoot>()
        try {
            val arr = JSONArray(raw)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                out.add(
                    SafRoot(
                        id = o.optString("id"),
                        name = o.optString("name"),
                        treeUri = o.optString("tree_uri"),
                        readOnly = o.optBoolean("read_only", false)
                    )
                )
            }
        } catch (e: Exception) { /* corrupted prefs read as no roots */ }
        return out.filter { it.id.isNotEmpty() && it.treeUri.isNotEmpty() }
    }

    private fun saveSafRoots(ctx: Context, roots: List<SafRoot>) {
        val arr = JSONArray()
        for (r in roots) arr.put(JSONObject().apply {
            put("id", r.id)
            put("name", r.name)
            put("tree_uri", r.treeUri)
            put("read_only", r.readOnly)
        })
        sp(ctx).edit().putString("saf_roots", arr.toString()).apply()
    }

    /** Stable id for a tree URI: same folder re-picked keeps its id. */
    fun safRootId(treeUri: String): String {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest(treeUri.toByteArray(Charsets.UTF_8))
        return "saf-" + digest.take(6).joinToString("") { "%02x".format(it) }
    }

    /** Adds a root, or refreshes name/read-only if that tree is already
     *  shared. Returns the stored root. */
    fun addSafRoot(ctx: Context, name: String, treeUri: String, readOnly: Boolean = false): SafRoot {
        val root = SafRoot(safRootId(treeUri), name, treeUri, readOnly)
        val roots = safRoots(ctx).filter { it.treeUri != treeUri } + root
        saveSafRoots(ctx, roots)
        return root
    }

    fun removeSafRoot(ctx: Context, id: String) =
        saveSafRoots(ctx, safRoots(ctx).filter { it.id != id })

    fun updateSafRoot(ctx: Context, id: String, name: String? = null, readOnly: Boolean? = null) {
        saveSafRoots(ctx, safRoots(ctx).map {
            if (it.id != id) it
            else it.copy(name = name ?: it.name, readOnly = readOnly ?: it.readOnly)
        })
    }

    // --- Phase 3 websites (persisted as a JSONArray string) ---

    private val SLUG_RE = Regex("^[a-z0-9][a-z0-9-]{0,62}$")
    private val RESERVED_SLUGS = setOf("api", "sites", "assets", "admin", "health")

    /** Slug rules shared with the engine/web form: lowercase letters,
     *  digits, inner hyphens; never a reserved route name. */
    fun isValidSlug(slug: String): Boolean =
        SLUG_RE.matches(slug) && slug !in RESERVED_SLUGS && !slug.endsWith("-")

    /** Derives a free slug from a display/folder name ("My Site!" ->
     *  "my-site", then "my-site-2", ... if taken). */
    fun suggestSlug(ctx: Context, base: String): String {
        var slug = base.lowercase()
            .replace(Regex("[^a-z0-9]+"), "-").trim('-').take(48).trim('-')
        if (slug.isEmpty() || slug in RESERVED_SLUGS) slug = "site"
        val taken = websites(ctx).map { it.slug }.toSet()
        if (slug !in taken) return slug
        var n = 2
        while ("$slug-$n" in taken) n++
        return "$slug-$n"
    }

    fun websites(ctx: Context): List<WebsiteDef> {
        val raw = sp(ctx).getString("websites", "[]") ?: "[]"
        val out = mutableListOf<WebsiteDef>()
        try {
            val arr = JSONArray(raw)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                out.add(WebsiteDef(
                    id = o.optString("id"),
                    slug = o.optString("slug"),
                    name = o.optString("name"),
                    kind = o.optString("kind", "saf"),
                    path = o.optString("path"),
                    treeUri = o.optString("tree_uri"),
                    enabled = o.optBoolean("enabled", true),
                    public = o.optBoolean("public", false)
                ))
            }
        } catch (e: Exception) { /* corrupted prefs read as no sites */ }
        return out.filter { it.id.isNotEmpty() && isValidSlug(it.slug) }
    }

    private fun saveWebsites(ctx: Context, sites: List<WebsiteDef>) {
        val arr = JSONArray()
        for (w in sites) arr.put(JSONObject().apply {
            put("id", w.id); put("slug", w.slug); put("name", w.name)
            put("kind", w.kind); put("path", w.path); put("tree_uri", w.treeUri)
            put("enabled", w.enabled); put("public", w.public)
        })
        sp(ctx).edit().putString("websites", arr.toString()).apply()
    }

    fun websiteId(kind: String, locator: String): String {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest("$kind:$locator".toByteArray(Charsets.UTF_8))
        return "site-" + digest.take(6).joinToString("") { "%02x".format(it) }
    }

    /** Adds a site, or refreshes the existing definition for the same
     *  folder. Caller must have validated the slug + uniqueness. */
    fun addWebsite(ctx: Context, site: WebsiteDef): WebsiteDef {
        saveWebsites(ctx, websites(ctx).filter { it.id != site.id } + site)
        return site
    }

    fun updateWebsite(ctx: Context, site: WebsiteDef) =
        saveWebsites(ctx, websites(ctx).map { if (it.id == site.id) site else it })

    fun removeWebsite(ctx: Context, id: String) =
        saveWebsites(ctx, websites(ctx).filter { it.id != id })

    // --- Phase 3 media roots (persisted as a JSONArray string) ---

    fun mediaRoots(ctx: Context): List<MediaRoot> {
        val raw = sp(ctx).getString("media_roots", "[]") ?: "[]"
        val out = mutableListOf<MediaRoot>()
        try {
            val arr = JSONArray(raw)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                out.add(MediaRoot(
                    id = o.optString("id"),
                    name = o.optString("name"),
                    kind = o.optString("kind", "saf"),
                    path = o.optString("path"),
                    treeUri = o.optString("tree_uri"),
                    readOnly = o.optBoolean("read_only", true)
                ))
            }
        } catch (e: Exception) { /* corrupted prefs read as no roots */ }
        return out.filter { it.id.isNotEmpty() }
    }

    private fun saveMediaRoots(ctx: Context, roots: List<MediaRoot>) {
        val arr = JSONArray()
        for (r in roots) arr.put(JSONObject().apply {
            put("id", r.id); put("name", r.name); put("kind", r.kind)
            put("path", r.path); put("tree_uri", r.treeUri)
            put("read_only", r.readOnly)
        })
        sp(ctx).edit().putString("media_roots", arr.toString()).apply()
    }

    fun mediaRootId(treeUri: String): String {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest("media:$treeUri".toByteArray(Charsets.UTF_8))
        return "media-" + digest.take(6).joinToString("") { "%02x".format(it) }
    }

    fun addMediaRoot(ctx: Context, name: String, treeUri: String): MediaRoot {
        val root = MediaRoot(mediaRootId(treeUri), name, "saf", "", treeUri, true)
        saveMediaRoots(ctx, mediaRoots(ctx).filter { it.treeUri != treeUri } + root)
        return root
    }

    fun removeMediaRoot(ctx: Context, id: String) =
        saveMediaRoots(ctx, mediaRoots(ctx).filter { it.id != id })

    /** Sandbox shared root: app-specific external dir (visible over USB /
     *  Files, no storage permission needed). Always shared root #1;
     *  SAF folders the user picks are added after it. */
    fun rootDir(ctx: Context): File {
        val base = ctx.getExternalFilesDir(null) ?: ctx.filesDir
        val dir = File(base, "shared")
        if (!dir.exists()) dir.mkdirs()
        return dir
    }

    /** Config handed to the Rust engine at start. Phase 2/3 contract:
     *  shared_roots[0] is always the sandbox path root; SAF roots follow
     *  with kind "saf" and their tree_uri. Changes apply on next start. */
    fun engineConfigJson(ctx: Context): String {
        // Snapshot every value once: this used to re-read prefs and
        // re-resolve rootDir() (with its mkdirs check) many times.
        val root = rootDir(ctx)
        val lite = liteMode(ctx)
        val svc = SERVICE_IDS.associateWith { serviceEnabled(ctx, it) }
        val mediaOn = svc["media"] == true
        return JSONObject().apply {
        put("port", port(ctx))
        put("lan_enabled", lanEnabled(ctx))
        put("root_dir", root.absolutePath)
        put("shared_roots", JSONArray().apply {
            put(JSONObject().apply {
                put("id", "shared")
                put("name", "NODEVA shared")
                put("kind", "path")
                put("path", root.absolutePath)
                put("tree_uri", "")
                put("read_only", false)
            })
            for (r in safRoots(ctx)) put(JSONObject().apply {
                put("id", r.id)
                put("name", r.name)
                put("kind", "saf")
                put("path", "")
                put("tree_uri", r.treeUri)
                put("read_only", r.readOnly)
            })
        })
        put("admin_username", username(ctx))
        put("admin_password_hash", passwordHash(ctx))
        put("read_only", readOnly(ctx))
        put("max_connections", 32)
        put("session_ttl_secs", 12 * 3600)
        put("max_upload_bytes", maxUploadMb(ctx).toLong() * 1024L * 1024L)
        put("max_concurrent_transfers", maxConcurrentTransfers(ctx))
        put("transfer_timeout_secs", transferTimeoutSecs(ctx))
        put("file_server_enabled", svc["file_server"])
        put("api_enabled", svc["api"])
        // Phase 3 contract (shared with the Rust service manager).
        put("services", JSONObject().apply {
            put("file_server", JSONObject().put("enabled", svc["file_server"]))
            put("websites", JSONObject().put("enabled", svc["websites"]))
            put("media", JSONObject().put("enabled", svc["media"]))
            put("api", JSONObject().put("enabled", svc["api"]))
            put("cloud", JSONObject().put("enabled", svc["cloud"]))
            put("dashboard", JSONObject().put("enabled", svc["dashboard"]))
        })
        put("websites", JSONArray().apply {
            for (w in websites(ctx)) put(JSONObject().apply {
                put("id", w.id); put("slug", w.slug); put("name", w.name)
                put("kind", w.kind); put("path", w.path); put("tree_uri", w.treeUri)
                put("enabled", w.enabled); put("public", w.public)
            })
        })
        put("media_roots", JSONArray().apply {
            // The sandbox shared folder is always a media root so media
            // uploaded/copied there is browsable without extra setup;
            // picked SAF folders follow. All media access is read-only.
            put(JSONObject().apply {
                put("id", "shared"); put("name", "NODEVA shared")
                put("kind", "path"); put("path", root.absolutePath)
                put("tree_uri", ""); put("read_only", true)
            })
            for (r in mediaRoots(ctx)) put(JSONObject().apply {
                put("id", r.id); put("name", r.name); put("kind", r.kind)
                put("path", r.path); put("tree_uri", r.treeUri)
                put("read_only", true)
            })
        })
        // Phase 4: app-private data dir for cloud/state.json +
        // per-pair manifests (never in the shared sandbox), plus the
        // live network state Android supplies (engine cannot see the
        // radio). Pairs themselves persist engine-side; sync_pairs
        // here would only seed the first run, so none are sent.
        put("data_dir", ctx.filesDir.absolutePath)
        put("cloud", JSONObject().apply {
            put("network_state", NetworkState.current(ctx))
            put("require_nonce", false)
        })
        put("thumbnail_cache_dir", java.io.File(ctx.cacheDir, "nodeva-thumbnails").absolutePath)
        put("media", JSONObject().apply {
            put("enabled", mediaOn)
            put("thumbnails_enabled", thumbnailsEnabled(ctx))
            put("thumbnail_cache_max_items", thumbnailCacheMaxItems(ctx))
            put("thumbnail_cache_max_bytes", thumbnailCacheMaxBytes(ctx))
        })
        // Phase 5 perf contract (all optional engine-side; 0 = engine
        // default). Lite Mode is the only user-facing knob here.
        put("perf", JSONObject().apply {
            put("lite_mode", lite)
            put("worker_threads", 0)
            put("transfer_buffer_kib", 0)
            put("diagnostics_interval_secs", if (lite) 15 else 5)
            put("log_level", if (lite) "warn" else "info")
        })
        }.toString()
    }

    /** Non-sensitive export: no password hash, no tokens. Shared roots
     *  are exported by name only, not by tree URI. */
    fun exportJson(ctx: Context): String = JSONObject().apply {
        put("app", "NODEVA")
        put("username", username(ctx))
        put("port", port(ctx))
        put("lan_enabled", lanEnabled(ctx))
        put("read_only", readOnly(ctx))
        put("dark_theme", darkTheme(ctx))
        put("lite_mode", liteMode(ctx))
        put("diagnostics_interval_secs", diagnosticsIntervalSecs(ctx))
        put("shared_root_names", JSONArray().apply {
            put("NODEVA shared")
            for (r in safRoots(ctx)) put(r.name)
        })
        put("max_concurrent_transfers", maxConcurrentTransfers(ctx))
        put("max_upload_mb", maxUploadMb(ctx))
        put("transfer_timeout_secs", transferTimeoutSecs(ctx))
        put("services", JSONObject().apply {
            for (id in SERVICE_IDS) put(id, serviceEnabled(ctx, id))
        })
        // Sites exported by slug/name/flags only — no paths or tree URIs.
        put("websites", JSONArray().apply {
            for (w in websites(ctx)) put(JSONObject().apply {
                put("slug", w.slug); put("name", w.name); put("kind", w.kind)
                put("enabled", w.enabled); put("public", w.public)
            })
        })
        put("media_root_names", JSONArray().apply {
            put("NODEVA shared")
            for (r in mediaRoots(ctx)) put(r.name)
        })
        put("media", JSONObject().apply {
            put("thumbnails_enabled", thumbnailsEnabled(ctx))
            put("thumbnail_cache_max_items", thumbnailCacheMaxItems(ctx))
            put("thumbnail_cache_max_bytes", thumbnailCacheMaxBytes(ctx))
        })
    }.toString(2)

    // --- Android Keystore AES-GCM ---
    private fun key(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        gen.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build()
        )
        return gen.generateKey()
    }

    private fun encrypt(plain: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        val ct = cipher.doFinal(plain.toByteArray(Charsets.UTF_8))
        return Base64.encodeToString(cipher.iv, Base64.NO_WRAP) + ":" +
            Base64.encodeToString(ct, Base64.NO_WRAP)
    }

    private fun decrypt(stored: String): String {
        val (ivB64, ctB64) = stored.split(":", limit = 2)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.DECRYPT_MODE, key(),
            GCMParameterSpec(128, Base64.decode(ivB64, Base64.NO_WRAP))
        )
        return String(cipher.doFinal(Base64.decode(ctB64, Base64.NO_WRAP)), Charsets.UTF_8)
    }
}
