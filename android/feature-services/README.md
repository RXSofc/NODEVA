# android/feature-services

Phase 3 service manager UI (Services screen + API/Dashboard screens).
Adaptation note: NODEVA's Android shell is still a single app module
built by the manual pipeline (`cargo → kotlinc → aapt2 → d8 →
zipalign → apksigner`, no Gradle/AndroidX — see
`docs/ARCHITECTURE.md`). Splitting real Gradle modules now would add
build weight for zero functional gain on the target phones, so this
directory is a boundary marker, not an empty duplicate module: the
code lives in `android/app/src/main/java/com/nodeva/app/`
(`MainActivity.servicesScreen/apiScreen/dashboardScreen`,
`Prefs` service flags, `EngineBridge.nativeServices/
nativeServiceAction`, `ServerService` notification refresh). When a
Gradle migration is justified, this screen maps 1:1 to this module.
