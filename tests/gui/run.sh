#!/bin/sh
# Drive Depot's real window in a throwaway Ubuntu 24.04 container.
#   tests/gui/run.sh            run every journey
#   tests/gui/run.sh NAME...    run only the journeys whose names contain NAME
# Needs Docker. Builds Depot here first (release), then mounts it into the container.
set -eu
cd "$(dirname "$0")/../.."
cargo build --release --locked
docker build -q -t depot-gui-test:ubuntu24 tests/gui >/dev/null
out="${DEPOT_GUI_OUT:-target/gui-tests}"
mkdir -p "$out"
# the container's test user may have another user id than the one running this (CI does)
chmod a+rwx "$out"
docker run --rm --network none \
    -v "$PWD/target/release:/opt/depot:ro" \
    -v "$PWD/tests/gui:/tests:ro" \
    -v "$PWD/$out:/out" \
    depot-gui-test:ubuntu24 \
    sh -c 'sudo install -m755 /opt/depot/depot-helper /usr/libexec/depot/depot-helper \
        && exec dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" python3 -u /tests/journeys.py "$@"' \
    journeys "$@"
