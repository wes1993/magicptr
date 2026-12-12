#!/bin/sh
# Build the magicptr program for the TV, helper included.
# Needs cargo with the armv7-unknown-linux-musleabihf target and the Android NDK (for the
# helper's aarch64 binary).
set -eu
cd "$(dirname "$0")"
helper-native/build.sh
cargo build --release
