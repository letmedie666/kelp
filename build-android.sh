#!/usr/bin/env bash
# One-shot Android build: core (3 ABIs) -> APK -> dist/. Every step has a time limit,
# nothing reads stdin, progress is printed, a stale APK is never copied.
# usage: ./build-android.sh [version]   e.g. ./build-android.sh 0.5.3
set -u
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
# NDK and JDK: from the environment, or the usual Android Studio places on Windows.
[ -d "${ANDROID_NDK_HOME:-}" ] || ANDROID_NDK_HOME="${LOCALAPPDATA:-$HOME/AppData/Local}/Android/sdk/ndk/27.2.12479018"
export ANDROID_NDK_HOME
export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME"
export JAVA_HOME="${JAVA_HOME:-C:/Program Files/Android/Android Studio/jbr}"
GRADLE=apps/android/app/build.gradle
start=$(date +%s)
step() { echo "[$1] $2  ($(( $(date +%s) - start ))s)"; }
fail() { echo "FAILED: $1"; exit 1; }

if [ -n "${1:-}" ]; then
  code=$(grep -oE "versionCode [0-9]+" $GRADLE | grep -oE "[0-9]+")
  sed -i -E "s/versionCode [0-9]+/versionCode $((code + 1))/; s/versionName '[^']*'/versionName '$1'/" $GRADLE
fi
ver=$(grep -oE "versionName '[^']*'" $GRADLE | cut -d"'" -f2)

step 1/4 "core tests"
timeout 600 cargo test -q -p kelp-core </dev/null 2>&1 | grep -E "test result: ok. [1-9]|FAILED|panicked|^error" | head -3
[ "${PIPESTATUS[0]}" = 0 ] || fail "core tests (or timeout)"

step 2/4 "core for arm64, armv7, x86_64"
timeout 1200 cargo ndk -t x86_64 -t arm64-v8a -t armeabi-v7a -P 26 -o apps/android/app/src/main/jniLibs build --release -p kelp-android </dev/null 2>&1 | grep -E "^error" -A6 | head -20
[ "${PIPESTATUS[0]}" = 0 ] || fail "native build (or timeout)"
rm -f apps/android/app/src/main/jniLibs/*/libboringtun.so apps/android/app/src/main/jniLibs/*/libtun_rs.so

step 3/4 "app (gradle)"
marker=$(mktemp); 
( cd apps/android && timeout 900 ./gradlew.bat assembleRelease -q </dev/null 2>&1 | grep -E "^e:|FAIL|error:" -A3 | head -20 )
apk=apps/android/app/build/outputs/apk/release/app-arm64-v8a-release.apk
[ -f "$apk" ] && [ "$apk" -nt "$marker" ] || { rm -f "$marker"; fail "gradle build: APK not refreshed (build failed, or nothing changed)"; }
rm -f "$marker"

step 4/4 "copy to dist"
mkdir -p dist && rm -f dist/*.apk
cp "$apk" "dist/kelp-$ver-arm64.apk"
cp apps/android/app/build/outputs/apk/release/app-armeabi-v7a-release.apk "dist/kelp-$ver-armv7.apk"
ls -la dist/*.apk | awk '{print $5, $9}'
step done "kelp $ver"
