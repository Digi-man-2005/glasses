#!/bin/sh
# Build glasses-<version>-linux-x86_64.tar.gz (needs libpipewire-0.3-dev, libudev-dev, clang for the portal capture).
#   FEATURES   extra cargo features for the compositor (default: linux-capture)
set -eu
cd "$(dirname "$0")/../.."
OUT=${OUT:-dist/linux}
FEATURES=${FEATURES:-linux-capture}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(uname -m)
cargo build --release -p glassesd -p glassesctl -p glasses-sim
cargo build --release -p glasses-compositor --features "$FEATURES"
STAGE="$OUT/glasses-$VERSION-linux-$ARCH"
rm -rf "$STAGE"; mkdir -p "$STAGE/bin"
for b in glasses-compositor glassesd glassesd-guard glassesctl glasses-sim; do cp "target/release/$b" "$STAGE/bin/"; done
cp packaging/linux/99-glasses.rules packaging/linux/glassesd.service packaging/linux/install.sh "$STAGE/"
cp glassesd.example.toml "$STAGE/"
mkdir -p "$STAGE/docs"; cp docs/*.md "$STAGE/docs/"
tar -C "$OUT" -czf "$STAGE.tar.gz" "$(basename "$STAGE")"
echo "built $STAGE.tar.gz"
