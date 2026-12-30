#!/bin/sh
set -eu
cd "$(dirname "$0")"

url=https://github.com/tesseract-ocr/tessdata_fast/raw/4.1.0/eng.traineddata
sum=7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2
data="${XDG_DATA_HOME:-$HOME/.local/share}/glint/tessdata"
model="$data/eng.traineddata"

cargo build --release --locked --target-dir target --bin glint
install -Dm755 target/release/glint "$HOME/.local/bin/glint"

if ! echo "$sum  $model" | sha256sum --check --status 2>/dev/null; then
    mkdir -p "$data"
    part=$(mktemp "$data/eng.XXXXXX")
    trap 'rm -f "$part"' EXIT
    curl -fsSL -o "$part" "$url"
    echo "$sum  $part" | sha256sum --check --quiet
    chmod 644 "$part"
    mv "$part" "$model"
fi

echo "installed $HOME/.local/bin/glint"
