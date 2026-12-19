#!/usr/bin/env bash
# Cross-compile Grapple City for Windows (ARM64) from WSL and launch it natively on
# Windows, where it gets the real GPU, proper mouse lock and display scaling.
#
#   ./run-windows.sh            build (dev profile) and run
#   ./run-windows.sh --release  build optimised and run
#
# Any GRAPPLE_* environment variables are forwarded to the Windows process
# (GRAPPLE_AUTOPILOT's path is translated to a Windows path).
set -euo pipefail
cd "$(dirname "$0")"
source "$HOME/.cargo/env"

TARGET=aarch64-pc-windows-msvc
PROFILE=debug
ARGS=()
if [[ "${1:-}" == "--release" ]]; then
    PROFILE=release
    ARGS+=(--release)
fi

# cargo-xwin downloads Microsoft's CRT and Windows SDK; the user accepted that licence.
XWIN_ACCEPT_LICENSE=1 cargo xwin build --target "$TARGET" "${ARGS[@]}"

# Run from a Windows folder rather than over \\wsl$, which is slow and confuses some tools.
WIN_HOME=$(wslpath "$(cmd.exe /c 'echo %USERPROFILE%' 2>/dev/null | tr -d '\r')")
DEST="$WIN_HOME/grapple-city"
# Automated test runs use their own copy, so they never clash with a game you have open.
if [[ -n "${GRAPPLE_AUTOPILOT:-}" ]]; then
    DEST="$WIN_HOME/grapple-city-test"
fi
mkdir -p "$DEST"
if ! cp "target/$TARGET/$PROFILE/grapple_city.exe" "$DEST/" 2>/dev/null; then
    echo "Couldn't replace $DEST/grapple_city.exe: is the game still open on Windows?" >&2
    echo "Close it and run this script again." >&2
    exit 1
fi
# The sky (and any other assets) are loaded from assets/ next to the exe.
# -u: only what changed (assets/piper is big; see fetch-piper.sh).
cp -ru assets "$DEST/"

# Forward GRAPPLE_* variables to Windows.
fwd=()
for v in $(compgen -e | grep '^GRAPPLE_' || true); do
    if [[ "$v" == GRAPPLE_AUTOPILOT ]]; then fwd+=("$v/p"); else fwd+=("$v"); fi
done
export WSLENV="${WSLENV:+$WSLENV:}$(IFS=:; echo "${fwd[*]}")"

cd "$DEST"
exec ./grapple_city.exe
