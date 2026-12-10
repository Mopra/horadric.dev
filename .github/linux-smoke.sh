#!/bin/bash
# A Linux node run for real: `horadric node` with a shell in place of the
# agent, a fake session posted to its port, a shell session started
# through `horadric new`, both read over `horadric node --stdio`. Then the
# node is killed and started again, to see the session's host outlive it
# and the new node attach to it. Logs are left in $OUT.
set -u
BIN="${BIN:-target/debug/horadric}"
OUT="${OUT:-$PWD/linux-smoke}"
PORT=43118
export HORADRIC_DEV=1
export HORADRIC_AGENT=/bin/bash
rm -rf "$OUT" "$HOME/.local/state/Horadric-dev"
mkdir -p "$OUT"
failed=0
fail() { echo "FAIL: $*"; failed=1; }

up() {
  for _ in $(seq 1 100); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null; then return 0; fi
    sleep 0.2
  done
  return 1
}

start_node() {
  "$BIN" node >"$OUT/node-$1.log" 2>&1 &
  NODE=$!
  up || fail "the node did not listen on $PORT ($1)"
}

stop_all() {
  kill "$NODE" 2>/dev/null
  pkill -f "$BIN host" 2>/dev/null
}
trap stop_all EXIT

post() { # id event cwd [extra json]
  curl -s -m 3 -o /dev/null -X POST "http://127.0.0.1:$PORT/horadric/hook" \
    -H "X-Horadric-Session: $1" -H 'Content-Type: application/json' \
    -d "{\"session_id\":\"\",\"hook_event_name\":\"$2\",\"cwd\":\"$3\",\"name\":\"$1\"$4}"
}

start_node first
post fake HoradricRegister /tmp ''
post fake UserPromptSubmit /tmp ',"prompt":"fix the build"'
"$BIN" new --name shell --cwd "$PWD" -- --norc --noprofile -i \
  >"$OUT/new.log" 2>&1 || fail "horadric new: $(cat "$OUT/new.log")"

python3 .github/linux-smoke.py "$BIN" first >"$OUT/stdio-first.log" 2>&1 ||
  fail "over --stdio: $(tail -5 "$OUT/stdio-first.log")"

kill "$NODE"
wait "$NODE" 2>/dev/null
pgrep -f "$BIN host" >/dev/null || fail "the session's host did not outlive the node"
start_node again
# The fake session posts again; a node keeps no state across a restart.
post fake HoradricRegister /tmp ''
python3 .github/linux-smoke.py "$BIN" again >"$OUT/stdio-again.log" 2>&1 ||
  fail "over --stdio after a restart: $(tail -5 "$OUT/stdio-again.log")"

# The bot: a node told to be one takes a task, and the same press sent
# twice is one task with one session. The task is sent as a controller
# sends it, by `horadric node bot task` over the viewers' socket, and
# works in a repository in the home folder, which the node offers.
kill "$NODE"
wait "$NODE" 2>/dev/null
STATE="$HOME/.local/state/Horadric-dev"
REPO="$HOME/horadric-bot-smoke"
rm -rf "$REPO" "$REPO".bot-*
git init -q -b main "$REPO" &&
  git -C "$REPO" -c user.name=Smoke -c user.email=smoke@example.invalid \
    commit -q --allow-empty -m first || fail "could not make a repository for the bot"
"$BIN" node bot on --home "$OUT/me" >"$OUT/bot-on.log" 2>&1 ||
  fail "node bot on: $(cat "$OUT/bot-on.log")"
start_node bot
hosts_before=$(pgrep -f "$BIN host" | wc -l)
for n in 1 2; do
  "$BIN" node bot task --project "$REPO" --intent smoke-1 Fix the build \
    >"$OUT/task-$n.log" 2>&1 || fail "node bot task ($n): $(cat "$OUT/task-$n.log")"
  [ "$(grep -c '"t":"tasked"' "$OUT/task-$n.log")" = 1 ] ||
    fail "task $n was not answered tasked once: $(cat "$OUT/task-$n.log")"
  grep -q '"branch":"bot/fix-the-build"' "$OUT/task-$n.log" ||
    fail "task $n is not on bot/fix-the-build: $(cat "$OUT/task-$n.log")"
done
for _ in $(seq 1 150); do
  grep -q '"state": "working"' "$STATE/bot.json" 2>/dev/null && break
  sleep 0.2
done
cp "$STATE/bot.json" "$STATE/bot-audit.jsonl" "$OUT/" 2>/dev/null
grep -q '"state": "working"' "$STATE/bot.json" ||
  fail "the task did not get a session: $(cat "$STATE/bot.json")"
[ "$(grep -c '"intent"' "$STATE/bot.json")" = 1 ] ||
  fail "one intent became more than one task: $(cat "$STATE/bot.json")"
[ "$(grep -c '"outcome":"taken"' "$STATE/bot-audit.jsonl")" = 1 ] ||
  fail "the task was not taken exactly once: $(cat "$STATE/bot-audit.jsonl")"
hosts_after=$(pgrep -f "$BIN host" | wc -l)
[ "$hosts_after" = "$((hosts_before + 1))" ] ||
  fail "the task has $((hosts_after - hosts_before)) sessions, not one"
[ -d "$REPO.bot-fix-the-build" ] || fail "the task has no worktree"
[ "$(git -C "$REPO.bot-fix-the-build" branch --show-current)" = bot/fix-the-build ] ||
  fail "the task's worktree is not on its branch"
# A task that names a folder the node does not offer is refused.
"$BIN" node bot task --project /etc --intent smoke-2 Read the passwords \
  >"$OUT/task-etc.log" 2>&1 && fail "a task in /etc was taken"
grep -q "not one this node offers" "$OUT/task-etc.log" ||
  fail "a task in /etc was not refused as it should: $(cat "$OUT/task-etc.log")"

for f in "$OUT"/*.log; do
  echo "== $f"
  cat "$f"
done
if [ "$failed" = 0 ]; then echo "linux smoke: all passed"; fi
exit "$failed"
