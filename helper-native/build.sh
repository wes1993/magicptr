#!/bin/sh
# Build magicptr-helper, the aarch64 program that creates the virtual mouse and keyboard on the
# box. Needs the Android NDK (ANDROID_NDK_HOME or ANDROID_NDK_ROOT).
#
# Linked dynamically against the box's own bionic, so the program stays a few tens of kilobytes
# instead of the megabytes a static build costs, and is quick to push over ADB.
set -eu
cd "$(dirname "$0")"
NDK=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_NDK:-}}}
if [ -z "$NDK" ]; then
    NDK=$(ls -d "${ANDROID_HOME:-/usr/local/lib/android/sdk}"/ndk/* 2>/dev/null | sort -V | tail -1)
fi
if [ -z "$NDK" ] || [ ! -d "$NDK" ]; then
    echo "no Android NDK found; set ANDROID_NDK_HOME" >&2
    exit 1
fi
CC="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android21-clang"
"$CC" -Os -s -o magicptr-helper helper.c
ls -l magicptr-helper
