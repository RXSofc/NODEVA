#!/usr/bin/env bash
# NODEVA release build — ONE universal APK (all ABIs in a single file).
#
# Same manual lightweight pipeline as scripts/build-apk.sh
# (cargo -> aapt2 -> kotlinc -> d8 -> zipalign -> apksigner), with
# three differences:
#   1. Release signing from environment variables. This script NEVER
#      generates a keystore, NEVER hardcodes a password, and NEVER
#      falls back to the debug key: missing env = hard failure.
#   2. Output goes to build/release/ and never touches the debug
#      APKs in build/.
#   3. Exactly one installable artifact: nodeva-<version>-universal.apk
#      containing arm64-v8a + armeabi-v7a + x86_64 native libraries.
#      There is no per-ABI APK to choose from (Ariiq, Phase 6).
#
# Required environment:
#   NODEVA_KEYSTORE   path to the release keystore (.jks/.keystore)
#   NODEVA_KS_PASS    keystore password
#   NODEVA_KEY_ALIAS  key alias inside the keystore
#   NODEVA_KEY_PASS   key password
# Optional:
#   NODEVA_NATIVE_API native (NDK) API level for the Rust engine.
#                     Default 23, matching manifest minSdk 23
#                     (Android 6.0). If the engine cannot link/run at
#                     API 23 yet, set this to 26 explicitly — the APK
#                     then installs on Android 6/7 but the engine will
#                     not load there; the script prints a loud warning
#                     in that case. Do not ship that silently.
#   ANDROID_SDK, NDK_BIN, KOTLINC, JAVA_HOME — toolchain overrides,
#                     same defaults as build-apk.sh.
#
# Idempotent: re-running rebuilds into build/release/ and replaces
# only its own outputs. Debug artifacts are never modified.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ANDROID_SDK="${ANDROID_SDK:-$HOME/android-sdk}"
NDK_BIN="${NDK_BIN:-$HOME/toolchains/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin}"
KOTLINC="${KOTLINC:-$HOME/toolchains/kotlinc/bin/kotlinc}"
export PATH="$HOME/.cargo/bin:$PATH"
BT="$ANDROID_SDK/build-tools/34.0.0"
ANDROID_JAR="$ANDROID_SDK/platforms/android-34/android.jar"
OUT="$ROOT/build/release"
MIN_SDK=23
NATIVE_API="${NODEVA_NATIVE_API:-23}"

# --- release signing env: fail hard, no debug fallback, ever ---
missing=()
[ -n "${NODEVA_KEYSTORE:-}" ] || missing+=(NODEVA_KEYSTORE)
[ -n "${NODEVA_KS_PASS:-}" ] || missing+=(NODEVA_KS_PASS)
[ -n "${NODEVA_KEY_ALIAS:-}" ] || missing+=(NODEVA_KEY_ALIAS)
[ -n "${NODEVA_KEY_PASS:-}" ] || missing+=(NODEVA_KEY_PASS)
if [ "${#missing[@]}" -gt 0 ]; then
  echo "ERROR: release signing env not set: ${missing[*]}" >&2
  echo "Set NODEVA_KEYSTORE, NODEVA_KS_PASS, NODEVA_KEY_ALIAS and" >&2
  echo "NODEVA_KEY_PASS. This script never generates a keystore and" >&2
  echo "never falls back to debug signing." >&2
  exit 1
fi
if [ ! -f "$NODEVA_KEYSTORE" ]; then
  echo "ERROR: NODEVA_KEYSTORE does not exist: $NODEVA_KEYSTORE" >&2
  exit 1
fi

# --- toolchain sanity ---
# The VM keeps its JDK under ~/toolchains; use it if java is absent.
if ! command -v java >/dev/null 2>&1; then
  for jdk in "$HOME"/toolchains/jdk17-root/usr/lib/jvm/java-17-openjdk-amd64; do
    if [ -x "$jdk/bin/java" ]; then
      export JAVA_HOME="$jdk"
      export PATH="$JAVA_HOME/bin:$PATH"
      break
    fi
  done
fi
for tool in java javac jar zip sha256sum; do
  command -v "$tool" >/dev/null 2>&1 || { echo "ERROR: $tool not found" >&2; exit 1; }
done
[ -x "$KOTLINC" ] || { echo "ERROR: kotlinc not found: $KOTLINC" >&2; exit 1; }
[ -f "$ANDROID_JAR" ] || { echo "ERROR: android.jar not found: $ANDROID_JAR" >&2; exit 1; }
for tool in aapt2 aapt d8 zipalign apksigner; do
  [ -x "$BT/$tool" ] || { echo "ERROR: $BT/$tool not found" >&2; exit 1; }
done
for clang in "aarch64-linux-android${NATIVE_API}-clang" \
             "armv7a-linux-androideabi${NATIVE_API}-clang" \
             "x86_64-linux-android${NATIVE_API}-clang"; do
  [ -x "$NDK_BIN/$clang" ] || {
    echo "ERROR: NDK clang not found: $NDK_BIN/$clang" >&2
    echo "NODEVA_NATIVE_API=$NATIVE_API may not exist in this NDK." >&2
    exit 1
  }
done
if [ "$NATIVE_API" -gt "$MIN_SDK" ]; then
  echo "WARNING: NODEVA_NATIVE_API=$NATIVE_API > manifest minSdk $MIN_SDK." >&2
  echo "WARNING: the APK will install on Android 6/7 but the native" >&2
  echo "WARNING: engine will not load there. Effective minimum is" >&2
  echo "WARNING: API $NATIVE_API until the engine links at $MIN_SDK." >&2
fi

VERSION="$(sed -n 's/.*android:versionName="\([^"]*\)".*/\1/p' \
  "$ROOT/android/app/src/main/AndroidManifest.xml" | head -1)"
[ -n "$VERSION" ] || { echo "ERROR: versionName not found in manifest" >&2; exit 1; }
APK_NAME="nodeva-${VERSION}-universal.apk"

mkdir -p "$OUT/gen" "$OUT/rclasses" \
  "$OUT/lib/arm64-v8a" "$OUT/lib/armeabi-v7a" "$OUT/lib/x86_64"

echo "== Rust engine (arm64-v8a, armeabi-v7a, x86_64; native API $NATIVE_API) =="
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android${NATIVE_API}-clang"
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="$NDK_BIN/armv7a-linux-androideabi${NATIVE_API}-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$NDK_BIN/x86_64-linux-android${NATIVE_API}-clang"
export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android${NATIVE_API}-clang"
export CC_armv7_linux_androideabi="$NDK_BIN/armv7a-linux-androideabi${NATIVE_API}-clang"
export CC_x86_64_linux_android="$NDK_BIN/x86_64-linux-android${NATIVE_API}-clang"
export AR_aarch64_linux_android="$NDK_BIN/llvm-ar"
export AR_armv7_linux_androideabi="$NDK_BIN/llvm-ar"
export AR_x86_64_linux_android="$NDK_BIN/llvm-ar"
cd "$ROOT/engine"
for t in aarch64-linux-android armv7-linux-androideabi x86_64-linux-android; do
  cargo build --release --lib --target "$t"
done

echo "== Resources + manifest (aapt2) =="
cd "$ROOT"
"$BT/aapt2" compile --dir android/app/src/main/res -o "$OUT/res.zip"
"$BT/aapt2" link -o "$OUT/nodeva-unsigned.apk" \
  -I "$ANDROID_JAR" --manifest android/app/src/main/AndroidManifest.xml \
  --java "$OUT/gen" "$OUT/res.zip"
javac -classpath "$ANDROID_JAR" -d "$OUT/rclasses" "$OUT/gen/com/nodeva/app/R.java"
(cd "$OUT/rclasses" && jar cf "$OUT/r.jar" .)

echo "== Kotlin app =="
"$KOTLINC" -classpath "$ANDROID_JAR:$OUT/r.jar" -include-runtime \
  -d "$OUT/app.jar" \
  android/app/src/main/java/com/nodeva/app/*.kt

echo "== Dex (d8, min-api $MIN_SDK) =="
"$BT/d8" --lib "$ANDROID_JAR" --min-api "$MIN_SDK" \
  --output "$OUT" "$OUT/app.jar" "$OUT/r.jar"

echo "== Package ONE universal APK (all ABIs) =="
cp "$ROOT/engine/target/aarch64-linux-android/release/libnodeva_engine.so" \
  "$OUT/lib/arm64-v8a/"
cp "$ROOT/engine/target/armv7-linux-androideabi/release/libnodeva_engine.so" \
  "$OUT/lib/armeabi-v7a/"
cp "$ROOT/engine/target/x86_64-linux-android/release/libnodeva_engine.so" \
  "$OUT/lib/x86_64/"
cp "$OUT/nodeva-unsigned.apk" "$OUT/nodeva-packaged.apk"
(cd "$OUT" && zip -q nodeva-packaged.apk classes.dex \
  lib/arm64-v8a/libnodeva_engine.so \
  lib/armeabi-v7a/libnodeva_engine.so \
  lib/x86_64/libnodeva_engine.so)

echo "== Align + release sign =="
"$BT/zipalign" -f 4 "$OUT/nodeva-packaged.apk" "$OUT/nodeva-aligned.apk"
# Passwords go through env: so they never appear in the process list
# as literal arguments from this script's own command line text.
export NODEVA_KS_PASS NODEVA_KEY_PASS
"$BT/apksigner" sign \
  --ks "$NODEVA_KEYSTORE" \
  --ks-pass env:NODEVA_KS_PASS \
  --ks-key-alias "$NODEVA_KEY_ALIAS" \
  --key-pass env:NODEVA_KEY_PASS \
  --out "$OUT/$APK_NAME" \
  "$OUT/nodeva-aligned.apk"

echo "== Verify =="
"$BT/apksigner" verify --verbose --print-certs "$OUT/$APK_NAME"
"$BT/aapt" dump badging "$OUT/$APK_NAME" | head -30
echo "Native libraries in the universal APK:"
unzip -l "$OUT/$APK_NAME" | grep -E 'lib/[^/]+/libnodeva_engine\.so' || {
  echo "ERROR: native libraries missing from APK" >&2; exit 1;
}
ls -lh "$OUT/$APK_NAME"
(cd "$OUT" && sha256sum "$APK_NAME" | tee "$APK_NAME.sha256")
echo "Done: $OUT/$APK_NAME (release-signed, universal, minSdk $MIN_SDK, native API $NATIVE_API)"
echo "Note: users with the debug-signed build installed must uninstall"
echo "it first — Android refuses updates across different signatures."
