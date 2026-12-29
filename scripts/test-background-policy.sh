#!/usr/bin/env bash
# VM unit tests for the always-on state machine (pure Kotlin, no
# Android runtime needed). Exit non-zero on any failure.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KOTLINC="${KOTLINC:-$HOME/toolchains/kotlinc/bin/kotlinc}"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT
"$KOTLINC" -include-runtime -d "$OUT/bgtest.jar" \
  "$ROOT/android/app/src/main/java/com/nodeva/app/BackgroundPolicy.kt" \
  "$ROOT/android/tests/BackgroundPolicyTest.kt"
java -jar "$OUT/bgtest.jar"
