#!/usr/bin/env bash
# Downloads Piper, the local text-to-speech engine the pedestrians talk with (see
# src/voices.rs), and its voice into assets/piper/. They're too big for the repository.
#
#   ./fetch-piper.sh
#
# Fetches Piper for this Linux machine (x86_64 or aarch64) and for Windows (x86-64,
# which also runs on ARM64 Windows), so run-windows.sh builds have it too. The voice
# is en_US libritts_r (medium): one model with 904 different speakers, about 75 MB.
# Piper is MIT licensed (the 2023.11.14-2 release); the voice is CC BY 4.0.
set -euo pipefail
cd "$(dirname "$0")"

DEST=assets/piper
RELEASE=https://github.com/rhasspy/piper/releases/download/2023.11.14-2
VOICE=https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/libritts_r/medium/en_US-libritts_r-medium

mkdir -p "$DEST"
fetch() { # url file
    if [[ ! -s "$2" ]]; then
        echo "Downloading $(basename "$1")"
        curl -fL --progress-bar -o "$2.part" "$1"
        mv "$2.part" "$2"
    fi
}

fetch "$VOICE.onnx" "$DEST/voice.onnx"
fetch "$VOICE.onnx.json" "$DEST/voice.onnx.json"

if [[ "$(uname -s)" == Linux ]]; then
    case "$(uname -m)" in
        x86_64) linux=piper_linux_x86_64.tar.gz ;;
        aarch64 | arm64) linux=piper_linux_aarch64.tar.gz ;;
        *) linux= ; echo "No Piper build for $(uname -m) Linux; skipping it." ;;
    esac
    if [[ -n "$linux" && ! -x "$DEST/linux/piper/piper" ]]; then
        fetch "$RELEASE/$linux" "$DEST/$linux"
        mkdir -p "$DEST/linux"
        tar xzf "$DEST/$linux" -C "$DEST/linux"
        rm "$DEST/$linux"
    fi
fi

if [[ ! -f "$DEST/windows/piper/piper.exe" ]]; then
    fetch "$RELEASE/piper_windows_amd64.zip" "$DEST/piper_windows_amd64.zip"
    mkdir -p "$DEST/windows"
    unzip -q -o "$DEST/piper_windows_amd64.zip" -d "$DEST/windows"
    rm "$DEST/piper_windows_amd64.zip"
fi

echo "Piper is in $DEST."
