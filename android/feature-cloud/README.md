# feature-cloud

Phase 4 Personal Cloud UI (overview, pairs CRUD, dry-run preview,
conflicts, history). Same boundary-marker pattern as feature-services:
the Android shell is a single app module built by the manual pipeline
(no Gradle/AndroidX — see `docs/ARCHITECTURE.md`), so the code lives in
`android/app/src/main/java/com/nodeva/app/` (`MainActivity.cloudScreen`
and friends, `CloudSupport.kt` for network-state + scheduler contract,
`EngineBridge.nativeCloud/nativeSetNetworkState`, `Prefs` cloud flag +
`data_dir`/`cloud.network_state` in the start config). When a Gradle
migration is justified, this screen maps 1:1 to this module.
