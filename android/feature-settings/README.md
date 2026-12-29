# android/feature-settings

Phase 3 keeps the Android shell in a single app module (manual toolchain, no Gradle/AndroidX). This module boundary is reserved for the Gradle migration when feature count justifies it; screens already map 1:1 (Overview=feature-server, Services/API/Dashboard=feature-services, Websites=feature-websites, Media=feature-media, Files=feature-files, Settings=feature-settings, shared UI/prefs=core).
