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
<key>CFBundleName</key><string>GavrikDic</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --deep --sign - "$app"
hdiutil create -ov -volname GavrikDic -srcfolder "$app" dist/GavrikDic-arm64.dmg
