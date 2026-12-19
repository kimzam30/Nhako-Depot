#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)
ARCH=$(uname -m)
OUT_DIR="target/appimage"
APPDIR="${OUT_DIR}/Depot.AppDir"
OUT_FILE="${OUT_DIR}/Depot-${VERSION}-${ARCH}.AppImage"

if [ ! -x target/release/depot ]; then
    cargo build --release --locked
fi

rm -rf "$APPDIR"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
    "$APPDIR/usr/share/metainfo" \
    "$OUT_DIR"

install -Dm755 target/release/depot "$APPDIR/usr/bin/depot"
install -Dm644 data/dev.kimzam.Depot.desktop "$APPDIR/usr/share/applications/dev.kimzam.Depot.desktop"
install -Dm644 data/icons/hicolor/scalable/apps/dev.kimzam.Depot.svg \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps/dev.kimzam.Depot.svg"
install -Dm644 data/dev.kimzam.Depot.metainfo.xml "$APPDIR/usr/share/metainfo/dev.kimzam.Depot.metainfo.xml"

ln -sf usr/share/applications/dev.kimzam.Depot.desktop "$APPDIR/dev.kimzam.Depot.desktop"
ln -sf usr/share/icons/hicolor/scalable/apps/dev.kimzam.Depot.svg "$APPDIR/dev.kimzam.Depot.svg"
ln -sf usr/share/icons/hicolor/scalable/apps/dev.kimzam.Depot.svg "$APPDIR/.DirIcon"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env sh
set -eu
HERE="$(dirname "$(readlink -f "$0")")"
export XDG_DATA_DIRS="$HERE/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
exec "$HERE/usr/bin/depot" "$@"
EOF
chmod 755 "$APPDIR/AppRun"

TOOL="${APPIMAGETOOL:-}"
if [ -z "$TOOL" ]; then
    if command -v appimagetool >/dev/null 2>&1; then
        TOOL="appimagetool"
    else
        TOOL="${OUT_DIR}/appimagetool-${ARCH}.AppImage"
        if [ ! -x "$TOOL" ]; then
            curl -fsSL -o "$TOOL" \
                "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage"
            chmod 755 "$TOOL"
        fi
    fi
fi

ARCH="$ARCH" APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream "$APPDIR" "$OUT_FILE"
rm -rf "$APPDIR"
echo "Built $OUT_FILE"
