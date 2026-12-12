#!/usr/bin/env bash
#
# Verify the interactive editor end to end.
#
# Builds the release binary, generates the purpose-built test image, runs the
# Rust unit tests, then starts the server and drives it twice: once through the
# HTTP API (tools/editor_smoke.py) and once through a real browser
# (tools/editor_ui_test.js). The server is stopped again on exit.
#
# The browser test needs puppeteer. Point NODE_PATH at a directory that has it:
#
#   NODE_PATH=/path/to/node_modules tools/verify_editor.sh
#
# Override the interpreters if they are not on PATH:
#
#   PY=/path/to/python NODE=/path/to/node tools/verify_editor.sh
#
set -u
cd "$(dirname "$0")/.."

PORT=${PORT:-8791}
PY=${PY:-python}
NODE=${NODE:-node}

FAIL=0

# The toolchain lives outside the default PATH on this machine, and the browser
# test needs puppeteer from the managed node workspace. Both are exported here
# rather than documented as manual setup, so a fresh clone works with one
# command.
if ! command -v cargo >/dev/null 2>&1; then
  for d in "$HOME"/.workbuddy-ai/binaries/rustup/toolchains/*/bin; do
    [ -x "$d/cargo" ] && PATH="$d:$PATH" && break
  done
fi
export PATH
if [ -z "${NODE_PATH:-}" ] && [ -d "$HOME/.workbuddy-ai/binaries/node/workspace/node_modules" ]; then
  export NODE_PATH="$HOME/.workbuddy-ai/binaries/node/workspace/node_modules"
fi

echo "== build =="
cargo build --release || exit 1

echo
echo "== test image =="
"$PY" tools/gen_editor_image.py || exit 1

echo
echo "== rust unit tests =="
cargo test --release || FAIL=1

echo
echo "== start the editor on 127.0.0.1:$PORT =="
# Test the binary that will actually ship. Smart App Control on this machine can
# refuse a freshly built target/release/png2svg (see README §9), in which case
# the server never binds and every browser check fails for a reason that has
# nothing to do with the code. `BIN` lets a caller point at the installed copy,
# which tools/build-and-install.bat has already proved runnable.
BIN=${BIN:-./target/release/png2svg}
[ -x "$BIN" ] || BIN=./target/release/png2svg.exe
[ -x "$BIN" ] || { echo "no runnable binary at $BIN"; exit 1; }
"$BIN" serve testdata/editor/fragments.png --port "$PORT" --no-open &
SERVER=$!
trap 'kill "$SERVER" 2>/dev/null' EXIT

# Wait for the socket to answer before pointing tests at it.
READY=0
for _ in $(seq 1 60); do
  if "$PY" - "$PORT" <<'PYEOF'
import socket, sys
s = socket.socket()
s.settimeout(0.5)
try:
    s.connect(("127.0.0.1", int(sys.argv[1])))
except OSError:
    sys.exit(1)
finally:
    s.close()
PYEOF
  then
    READY=1
    break
  fi
  sleep 0.25
done
if [ "$READY" != "1" ]; then
  echo "server did not come up on port $PORT"
  exit 1
fi

echo
echo "== http api smoke test =="
"$PY" tools/editor_smoke.py "$PORT" || FAIL=1

echo
echo "== browser ui test =="
"$NODE" tools/editor_ui_test.js "$PORT" || FAIL=1

echo
if [ "$FAIL" != "0" ]; then
  echo "EDITOR VERIFICATION FAILED"
  exit 1
fi
echo "EDITOR VERIFICATION PASSED"
