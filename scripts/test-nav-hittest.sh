#!/usr/bin/env bash
# VM unit tests for bottom-nav hit-test geometry (rc.3 regression:
# unmeasured child targets laid out 0x0, tabs unpressable).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KOTLINC="${KOTLINC:-$HOME/toolchains/kotlinc/bin/kotlinc}"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT
"$KOTLINC" -include-runtime -d "$OUT/navtest.jar" \
  "$ROOT/android/app/src/main/java/com/nodeva/app/NavHitTest.kt" \
  "$ROOT/android/tests/NavHitTestTest.kt"
java -jar "$OUT/navtest.jar"
