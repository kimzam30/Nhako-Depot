#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)
ARCH=$(uname -m)
OUT_DIR="target/flatpak"
BUILD_DIR="${OUT_DIR}/build"
REPO_DIR="${OUT_DIR}/repo"
OUT_FILE="${OUT_DIR}/Depot-${VERSION}-${ARCH}.flatpak"

mkdir -p "$OUT_DIR"
rm -rf "$BUILD_DIR" "$REPO_DIR"

flatpak-builder \
    --force-clean \
    --repo="$REPO_DIR" \
    "$BUILD_DIR" \
    packaging/flatpak/dev.kimzam.Depot.yml

flatpak build-bundle \
    "$REPO_DIR" \
    "$OUT_FILE" \
    dev.kimzam.Depot

echo "Built $OUT_FILE"
