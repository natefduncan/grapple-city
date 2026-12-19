#!/usr/bin/env bash
# Play the last built game without building anything.
#
#   ./play.sh
#
# Copies the release exe and the assets into their own folder and runs them from there.
# That way a build going on in this folder (cargo build) can still replace the exe
# while you play, and half-finished model exports don't show up in your game.
# Any GRAPPLE_* environment variables you set are passed through to the game.
set -euo pipefail
cd "$(dirname "$0")"

EXE=target/release/grapple_city.exe
if [[ ! -f "$EXE" ]]; then
    echo "No build yet: run 'cargo build --release' first." >&2
    exit 1
fi

DEST="${TEMP:-/tmp}/grapple-play"
mkdir -p "$DEST"
if ! cp "$EXE" "$DEST/" 2>/dev/null; then
    echo "Couldn't replace $DEST/grapple_city.exe: is a game from play.sh still open?" >&2
    exit 1
fi
# -u: only what changed since last time.
cp -ru assets "$DEST/"

cd "$DEST"
exec ./grapple_city.exe "$@"
