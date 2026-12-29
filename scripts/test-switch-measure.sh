#!/usr/bin/env bash
# VM unit tests for custom-view measure resolution (rc.7 regression:
# NodevaSwitch without onMeasure stretched to the full row width,
# crushing the text column and ballooning the card).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KOTLINC="${KOTLINC:-$HOME/toolchains/kotlinc/bin/kotlinc}"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT
"$KOTLINC" -include-runtime -d "$OUT/switchtest.jar" \
  "$ROOT/android/app/src/main/java/com/nodeva/app/SwitchMeasure.kt" \
  "$ROOT/android/tests/SwitchMeasureTest.kt"
java -jar "$OUT/switchtest.jar"
