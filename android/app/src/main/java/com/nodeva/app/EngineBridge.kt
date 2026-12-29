package com.nodeva.app

/**
 * JNI boundary to the Rust engine (libnodeva_engine.so).
 * Intentionally tiny: config JSON in, status JSON out. No per-request
 * crossings; the server runs entirely inside the Rust runtime thread.
 * Phase 2 adds transfer listing/cancel, Phase 3 the service manager; SAF file access goes the other
 * way (Rust calls SafBridge static methods via JNI).
 */
object EngineBridge {
    init {
        System.loadLibrary("nodeva_engine")
    }

    @JvmStatic external fun nativeStart(configJson: String): String
    @JvmStatic external fun nativeStop(): String
    @JvmStatic external fun nativeStatus(): String
    @JvmStatic external fun nativeLogs(): String
    @JvmStatic external fun nativeHashPassword(password: String): String
    @JvmStatic external fun nativeTransfers(): String
    @JvmStatic external fun nativeCancelTransfer(id: String): String

    // Phase 3 service manager. nativeServices() returns
    // {"services":[{id,name,description,enabled,status,health,
    // active_connections,error,config}]}; nativeServiceAction(id,
    // "start"|"stop") returns the same shape (or {ok,error}).
    @JvmStatic external fun nativeServices(): String
    @JvmStatic external fun nativeServiceAction(id: String, action: String): String

    // Phase 4 Personal Cloud. nativeCloud(action, payloadJson) mirrors
    // the /api/v1/cloud + /api/v1/sync payloads (docs/SYNC-PROTOCOL.md):
    // status|pairs|create_pair|patch_pair|delete_pair|start|cancel|
    // conflicts|resolve|history|pause|resume|manifest. Owner-local via
    // JNI (no HTTP session), same pattern as nativeServices.
    // nativeSetNetworkState pushes ConnectivityManager state live:
    // wifi|unmetered|metered|offline|unknown.
    @JvmStatic external fun nativeCloud(action: String, payloadJson: String): String
    @JvmStatic external fun nativeSetNetworkState(state: String): String

    // Phase 5 thermal awareness. level is the Android
    // PowerManager thermal status (0 none .. 6 shutdown). Implemented
    // by the Rust engine; callers must only call while the server is
    // running and must catch UnsatisfiedLinkError so an older .so
    // without this symbol cannot crash the app (see ThermalMonitor).
    @JvmStatic external fun nativeSetThermalLevel(level: Int): String
}
