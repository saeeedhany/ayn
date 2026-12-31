#!/bin/sh
set -eu
cd "$(dirname "$0")"

prefix="${PREFIX:-$HOME/.local}"
if [ "$prefix" = "$HOME/.local" ]; then
    share="${XDG_DATA_HOME:-$prefix/share}/ayn"
else
    share="$prefix/share/ayn"
fi
manual="$prefix/share/man/man1/ayn.1"
url=https://github.com/tesseract-ocr/tessdata_fast/raw/4.1.0/eng.traineddata
sum=7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2
model="$share/tessdata/eng.traineddata"

case "${1:-install}" in
install) ;;
uninstall)
    rm -f "$prefix/bin/ayn" "$manual" "$share/config.example" "$model"
    rmdir "$share/tessdata" "$share" 2>/dev/null || true
    echo "removed ayn from $prefix, your config was kept"
    exit 0
    ;;
*)
    echo "usage: ./install.sh [install|uninstall]" >&2
    exit 2
    ;;
esac

cargo build --release --locked --target-dir target --bin ayn
install -Dm755 target/release/ayn "$prefix/bin/ayn"
install -Dm644 ayn.1 "$manual"
install -Dm644 config.example "$share/config.example"

if ! echo "$sum  $model" | sha256sum --check --status 2>/dev/null; then
    mkdir -p "$share/tessdata"
    part=$(mktemp "$share/tessdata/eng.XXXXXX")
    trap 'rm -f "$part"' EXIT
    curl -fsSL -o "$part" "$url"
    echo "$sum  $part" | sha256sum --check --quiet
    chmod 644 "$part"
    mv "$part" "$model"
fi

echo "installed $prefix/bin/ayn"
