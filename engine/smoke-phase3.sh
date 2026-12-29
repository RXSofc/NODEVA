#!/usr/bin/env bash
# Phase 3 standalone smoke test: builds the release binary, starts it
# with --site/--media-root, and curls the service/site/media contract.
# Usage: ./smoke-phase3.sh [port]
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")"
PORT="${1:-18787}"
BASE="$(mktemp -d)"
mkdir -p "$BASE/shared" "$BASE/site" "$BASE/media/music"
echo "hello" > "$BASE/shared/hello.txt"
echo "<h1>Smoke Site</h1>" > "$BASE/site/index.html"
echo "body{}" > "$BASE/site/style.css"
printf 'ID3-smoke-mp3-bytes' > "$BASE/media/music/song.mp3"

cargo build --release --bin nodeva-engine || exit 1
NODEVA_ADMIN_PASSWORD=smoke-pass ./target/release/nodeva-engine \
  --root "$BASE/shared" --port "$PORT" \
  --site smoke="$BASE/site":public --media-root "$BASE/media" &
PID=$!
trap 'kill $PID 2>/dev/null; rm -rf "$BASE"' EXIT
sleep 1

FAIL=0
check() { # name expected_status actual_status
  if [ "$2" = "$3" ]; then echo "ok   $1 ($3)"; else echo "FAIL $1 expected $2 got $3"; FAIL=1; fi
}
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }

check "health unauth" 200 "$(code http://127.0.0.1:$PORT/api/v1/health)"
check "public site" 200 "$(code http://127.0.0.1:$PORT/sites/smoke/)"
TOKEN="$(curl -s -X POST http://127.0.0.1:$PORT/api/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"smoke-pass"}' | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')"
AUTH="Authorization: Bearer $TOKEN"
check "services list" 200 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services)"
curl -s -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services | grep -q '"id":"media"' \
  && echo "ok   services payload" || { echo "FAIL services payload"; FAIL=1; }
check "media list" 200 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/media)"
curl -s -H "$AUTH" http://127.0.0.1:$PORT/api/v1/media | grep -q 'song.mp3' \
  && echo "ok   media payload" || { echo "FAIL media payload"; FAIL=1; }
check "stop media" 200 "$(code -X POST -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services/media/stop)"
check "media gated" 503 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/media)"
check "start media" 200 "$(code -X POST -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services/media/start)"
check "media back" 200 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/media)"
check "stop api" 200 "$(code -X POST -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services/api/stop)"
check "api gated" 503 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/status)"
check "control reachable" 200 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services)"
check "start api" 200 "$(code -X POST -H "$AUTH" http://127.0.0.1:$PORT/api/v1/services/api/start)"
check "api back" 200 "$(code -H "$AUTH" http://127.0.0.1:$PORT/api/v1/status)"

if [ "$FAIL" = 0 ]; then echo "SMOKE PASS"; else echo "SMOKE FAIL"; fi
exit $FAIL
