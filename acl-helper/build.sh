#!/bin/sh
# Builds the accessibility helper APK (magicptr-acl.apk).
# Needs a JDK and the Android SDK: build-tools (aapt2, d8, zipalign, apksigner)
# and one platform (android.jar). ANDROID_HOME points at the SDK.
set -eu
cd "$(dirname "$0")"
SDK=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/tmp/android-sdk}}
BUILD_TOOLS=$(ls -d "$SDK"/build-tools/* 2>/dev/null | sort -V | tail -1)
PLATFORM=$(ls -d "$SDK"/platforms/android-* 2>/dev/null | sort -V | tail -1)
[ -n "$BUILD_TOOLS" ] || { echo "no build-tools under $SDK" >&2; exit 1; }
[ -n "$PLATFORM" ] || { echo "no platform under $SDK" >&2; exit 1; }
ANDROID_JAR=$PLATFORM/android.jar

rm -rf build
mkdir -p build/gen
"$BUILD_TOOLS/aapt2" compile --dir res -o build/res.zip
"$BUILD_TOOLS/aapt2" link -o build/base.apk -I "$ANDROID_JAR" \
    --manifest AndroidManifest.xml --java build/gen \
    --min-sdk-version 21 --target-sdk-version 30 build/res.zip
javac -source 8 -target 8 -Xlint:-options -cp "$ANDROID_JAR" -d build/classes \
    $(find src build/gen -name '*.java')
"$BUILD_TOOLS/d8" --min-api 21 --lib "$ANDROID_JAR" --output build \
    $(find build/classes -name '*.class')
cp build/base.apk build/unsigned.apk
(cd build && zip -q unsigned.apk classes.dex)
"$BUILD_TOOLS/zipalign" -f 4 build/unsigned.apk build/aligned.apk
keytool -genkeypair -keystore build/acl.keystore -storepass magicptr -keypass magicptr \
    -alias acl -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=MagicPtr ACL" 2>/dev/null
"$BUILD_TOOLS/apksigner" sign --ks build/acl.keystore --ks-pass pass:magicptr \
    --key-pass pass:magicptr --out magicptr-acl.apk build/aligned.apk
echo "built $(pwd)/magicptr-acl.apk"
