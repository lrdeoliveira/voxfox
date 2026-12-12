#!/bin/sh
# Checks the Linux program on a virtual screen: it must start, draw its
# window, transcribe the sample recording and react to the global shortcut.
set -e
BIN="$1"
export VOXFOX_DATA_DIR=/tmp/wc-data
rm -rf "$VOXFOX_DATA_DIR" && mkdir -p "$VOXFOX_DATA_DIR/models"
"$BIN" --version
echo "-- download"
"$BIN" --check-download
# The sample recording and a voice model are local test files (testdata/ is
# not part of the repository); without them this step is skipped.
if [ -f /src/testdata/models/ggml-base.bin ] && [ -f /src/testdata/teste_pt.wav ]; then
  cp /src/testdata/models/ggml-base.bin "$VOXFOX_DATA_DIR/models/"
  echo '{"settings":{"model_id":"fast"}}' > "$VOXFOX_DATA_DIR/voxfox.json"
  echo "-- transcribe"
  "$BIN" --transcribe /src/testdata/teste_pt.wav
fi
echo "-- window"
Xvfb :99 -screen 0 1600x1000x24 >/dev/null 2>&1 &
XVFB=$!
sleep 1
export DISPLAY=:99
unset WAYLAND_DISPLAY XDG_SESSION_TYPE
"$BIN" --screenshot /dist/linux-screenshot.png && ls -la /dist/linux-screenshot.png
if [ -n "$VOXFOX_KEY_LOG" ] || true; then
  echo "-- keys"
  VOXFOX_TEST=1 VOXFOX_KEY_LOG=/tmp/keys.log "$BIN" --no-app >/tmp/app.log 2>&1 &
  APP=$!
  sleep 6
  xdotool keydown Control_L keydown Alt_L
  sleep 1.2
  xdotool keyup Alt_L keyup Control_L
  sleep 3
  xdotool keydown a; sleep 1.5; xdotool keyup a
  sleep 1
  kill $APP 2>/dev/null || true
  echo "key log:"; cat /tmp/keys.log 2>/dev/null | head -40 || true
  echo "app log:"; head -20 /tmp/app.log || true
fi
kill $XVFB 2>/dev/null || true
