#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
test "$(uname -s)" = Darwin
test "$(uname -m)" = arm64
: "${FFMPEG_BIN:?Set FFMPEG_BIN to the folder containing standalone arm64 ffmpeg and ffprobe}"
cargo build --release --locked
app=dist/mac/GavrikDic.app
mkdir -p "$app/Contents/MacOS"
cp target/release/gavrikdic "$app/Contents/MacOS/GavrikDic"
vad=assets/silero-vad-v6.2-F32.gguf
if [ ! -f "$vad" ]; then
  curl -fL 'https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/a9b2d61c20ae4ddf3644edb34969e8185a485448/silero-vad-v6.2-F32.gguf' -o "$vad"
fi
echo "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6  $vad" | shasum -a 256 -c -
cp "$vad" "$app/Contents/MacOS/"
mkdir -p "$app/Contents/Resources"
icons=target/GavrikDic.iconset
mkdir -p "$icons"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" assets/GavrikDic.png --out "$icons/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" assets/GavrikDic.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/GavrikDic.icns"
cp assets/SILERO-*.txt "$app/Contents/Resources/"
for tool in ffmpeg ffprobe; do
  bin="$FFMPEG_BIN/$tool"
  lipo -verify_arch arm64 "$bin"
  if otool -L "$bin" | tail -n +2 | grep -Ev '^[[:space:]]+(/System/Library/|/usr/lib/)'; then
    echo "External dependency in $tool" >&2
    exit 1
  fi
  cp "$bin" "$app/Contents/MacOS/"
done
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>GavrikDic</string>
<key>CFBundleIdentifier</key><string>local.gavrikdic.desktop</string>
<key>CFBundleIconFile</key><string>GavrikDic.icns</string>
<key>CFBundleName</key><string>GavrikDic</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --deep --sign - "$app"
hdiutil create -ov -volname GavrikDic -srcfolder "$app" dist/GavrikDic-arm64.dmg
