#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)
ARCH=$(uname -m)
NAME="depot-v${VERSION}-${ARCH}-linux"
OUT_DIR="target/tarball"
STAGE="${OUT_DIR}/${NAME}"

if [ ! -x target/release/depot ]; then
    cargo build --release --locked
fi

rm -rf "$STAGE"
mkdir -p "$STAGE/data/icons/hicolor/scalable/apps" "$OUT_DIR"

install -Dm755 target/release/depot "$STAGE/depot"
install -Dm644 data/dev.kimzam.Depot.desktop "$STAGE/data/dev.kimzam.Depot.desktop"
install -Dm644 data/dev.kimzam.Depot.metainfo.xml "$STAGE/data/dev.kimzam.Depot.metainfo.xml"
install -Dm644 data/icons/hicolor/scalable/apps/dev.kimzam.Depot.svg \
    "$STAGE/data/icons/hicolor/scalable/apps/dev.kimzam.Depot.svg"
install -Dm644 README.md "$STAGE/README.md"
install -Dm644 LICENSE "$STAGE/LICENSE"
install -Dm644 NOTICE.md "$STAGE/NOTICE.md"

cat > "$STAGE/install.sh" <<'EOF'
#!/usr/bin/env sh
# Install prebuilt Depot for the current user (no password or Rust toolchain needed).
set -eu

APP_ID=dev.kimzam.Depot
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/depot"
APPS="$PREFIX/share/applications"
ICONS="$PREFIX/share/icons/hicolor"
METAINFO="$PREFIX/share/metainfo"

cd "$(dirname "$0")"

refresh_menus() {
    update-desktop-database -q "$APPS" 2>/dev/null || true
    gtk-update-icon-cache -q -t "$ICONS" 2>/dev/null || true
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN" "$APPS/$APP_ID.desktop" "$ICONS/scalable/apps/$APP_ID.svg" "$METAINFO/$APP_ID.metainfo.xml"
    refresh_menus
    echo "Depot has been removed."
    exit 0
fi

install -Dm755 depot "$BIN"
install -Dm644 "data/icons/hicolor/scalable/apps/$APP_ID.svg" "$ICONS/scalable/apps/$APP_ID.svg"
install -Dm644 "data/$APP_ID.metainfo.xml" "$METAINFO/$APP_ID.metainfo.xml"
mkdir -p "$APPS"

case "$BIN" in
    *" "*) EXEC="\"$BIN\"" ;;
    *) EXEC="$BIN" ;;
esac
EXEC_SED=$(printf '%s' "$EXEC" | sed 's/[\\&|]/\\&/g')
sed -e "s|^Exec=depot |Exec=$EXEC_SED |" -e "s|^Exec=depot\$|Exec=$EXEC_SED|" \
    "data/$APP_ID.desktop" > "$APPS/$APP_ID.desktop"
refresh_menus

echo "Depot is installed. Open it from your app menu or run: $BIN"
EOF
chmod 755 "$STAGE/install.sh"

tar -C "$OUT_DIR" -czf "${OUT_DIR}/${NAME}.tar.gz" "$NAME"
rm -rf "$STAGE"
echo "Built ${OUT_DIR}/${NAME}.tar.gz"
