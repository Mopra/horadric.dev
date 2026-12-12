#!/usr/bin/env bash
# Installs the bot's policy and its home template. Run as root on the box.
#
#   install-policy.sh "<the human's name>" <cdp port> <their mail address> <their mail domain>
#
# The address and domain decide which forwards go without a question.
# They are written to the box only, never to the repository.
#
# Safe to run again: it replaces the policy and the config, keeps the
# host lists once they hold anything, keeps what the human changed in
# the bot's home, and logs in to nothing.
#
# Optional, from the environment:
#   BOT_USER              the Linux user, default bot
#   BOT_WRITING_TO_HUMAN  how the human likes to be written to
#   BOT_LANGUAGE_RULES    which language the bot uses when

set -euo pipefail

usage() {
    echo "usage: $0 \"<the human's name>\" <cdp port> <their mail address> <their mail domain>" >&2
    exit 2
}

[ $# -eq 4 ] || usage
HUMAN_NAME=$1
CDP_PORT=$2
HUMAN_ADDRESS=$3
HUMAN_DOMAIN=${4#@}
case "$CDP_PORT" in
    '' | *[!0-9]*) echo "the cdp port must be a number" >&2; usage ;;
esac
[ -n "$HUMAN_NAME" ] || usage
case "$HUMAN_ADDRESS" in
    *@*.*) ;;
    *) echo "the mail address must look like name@domain" >&2; usage ;;
esac
case "$HUMAN_DOMAIN" in
    *.* ) ;;
    *) echo "the mail domain must look like example.com" >&2; usage ;;
esac
[ "$(id -u)" -eq 0 ] || { echo "run this as root" >&2; exit 1; }

BOT_USER=${BOT_USER:-bot}
WRITING_TO_HUMAN=${BOT_WRITING_TO_HUMAN:-Short and plain. The answer first, then what they need to know.}
LANGUAGE_RULES=${BOT_LANGUAGE_RULES:-Answer the human in the language they wrote in. Write to others in the language they wrote in.}

SRC=$(cd "$(dirname "$0")" && pwd)
POLICY_SRC=$SRC/policy
HOME_SRC=$SRC/home
POLICY_DST=/etc/claude-code
# Kept beside the policy, where the bot cannot change it: the sum of the
# CLAUDE.md this script last wrote, to tell an old template from a file
# the human edited.
SUM_FILE=$POLICY_DST/home-template.sha256

id "$BOT_USER" >/dev/null 2>&1 || { echo "there is no user $BOT_USER" >&2; exit 1; }
BOT_HOME=$(getent passwd "$BOT_USER" | cut -d: -f6)
BOT_GROUP=$(id -gn "$BOT_USER")
ME=$BOT_HOME/me

for tool in python3 git runuser sha256sum; do
    command -v "$tool" >/dev/null 2>&1 || { echo "$tool is missing" >&2; exit 1; }
done
for file in "$POLICY_SRC/managed-settings.json" "$POLICY_SRC/line.py" "$POLICY_SRC/README.md" \
    "$HOME_SRC/CLAUDE.md" "$HOME_SRC/PREFERENCES.md"; do
    [ -f "$file" ] || { echo "$file is missing" >&2; exit 1; }
done

# A broken policy file would leave the bot with no policy at all, so
# both are checked before anything is replaced.
python3 -m json.tool "$POLICY_SRC/managed-settings.json" >/dev/null
python3 -c 'import ast, sys; ast.parse(open(sys.argv[1], encoding="utf-8").read())' "$POLICY_SRC/line.py"

did() { echo "  $*"; }

# Root's own folder may be closed to the bot.
cd /

as_bot() {
    runuser -u "$BOT_USER" -- env HOME="$BOT_HOME" \
        PATH="$BOT_HOME/.local/bin:$BOT_HOME/.npm-global/bin:/usr/local/bin:/usr/bin:/bin" "$@"
}

# Everything in the bot's home is written as the bot. Root writing there
# would follow a link the bot had laid to a file of root's.
put() {
    as_bot sh -c 'cat >"$1" && chmod 0644 "$1"' sh "$2" <"$1"
}

echo "Policy"
install -d -o root -g root -m 0755 "$POLICY_DST"
# install -d leaves an existing folder as it was found.
chown root:root "$POLICY_DST"
chmod 0755 "$POLICY_DST"
install -o root -g root -m 0644 "$POLICY_SRC/managed-settings.json" "$POLICY_DST/managed-settings.json"
install -o root -g root -m 0755 "$POLICY_SRC/line.py" "$POLICY_DST/line.py"
install -o root -g root -m 0644 "$POLICY_SRC/README.md" "$POLICY_DST/README.md"
did "$POLICY_DST/managed-settings.json, line.py and README.md, owned by root"

# The hook runs as `python3 -I -S`. It must answer under those flags,
# or every call it should stop would pass.
grep -qF '/usr/bin/python3 -I -S /etc/claude-code/line.py' "$POLICY_DST/managed-settings.json" \
    || { echo "managed-settings.json does not run the hook with -I -S" >&2; exit 1; }
ANSWER=$(printf '{}' | HOME=/nonexistent HORADRIC_BOT_AUDIT=/dev/null/audit /usr/bin/python3 -I -S "$POLICY_DST/line.py" 2>/dev/null || true)
case "$ANSWER" in
    *'"permissionDecision": "ask"'*) did "the hook answers under python3 -I -S" ;;
    *) echo "the hook did not answer under python3 -I -S: $ANSWER" >&2; exit 1 ;;
esac

# The human's own address and domain. Replaced on every run.
python3 -I -S - "$POLICY_DST/line-config.json.new" "$HUMAN_ADDRESS" "$HUMAN_DOMAIN" <<'PY'
import json, sys

target, address, domain = sys.argv[1:4]
with open(target, "w", encoding="utf-8") as handle:
    json.dump({"human_address": address.strip().lower(), "human_domain": domain.strip().lower()}, handle, indent=2)
    handle.write("\n")
PY
chown root:root "$POLICY_DST/line-config.json.new"
chmod 0644 "$POLICY_DST/line-config.json.new"
mv -f "$POLICY_DST/line-config.json.new" "$POLICY_DST/line-config.json"
did "$POLICY_DST/line-config.json: forwards inside $HUMAN_DOMAIN go without a question"

# The named hosts of the human's own life. Written empty once, then the
# human's: a list that holds anything is never overwritten.
host_list() {
    local file=$1 what=$2
    if [ -s "$file" ]; then
        did "$file exists and is kept"
    else
        cat >"$file" <<EOF
# $what
# One host per line. A host matches itself and everything under it.
# Lines starting with # are ignored. Owned by root: the bot cannot change it.
# Filled by the human, or by the session that installs the bot, here on
# this box. Never in the repository.
EOF
        did "$file written empty, for the human to fill"
    fi
    chown root:root "$file"
    chmod 0644 "$file"
}
host_list "$POLICY_DST/hosts-ask.txt" "Sites that always ask first: the human's banks, payment pages, tax and public sites."
host_list "$POLICY_DST/hosts-deny.txt" "Sites never opened: where the human's passwords are kept."

echo "Home"
as_bot mkdir -p "$ME/out" "$BOT_HOME/.claude"

RENDERED=$(mktemp)
trap 'rm -f "$RENDERED"' EXIT
python3 - "$HOME_SRC/CLAUDE.md" "$RENDERED" "$HUMAN_NAME" "$WRITING_TO_HUMAN" "$LANGUAGE_RULES" <<'PY'
import sys

source, target, name, writing, languages = sys.argv[1:6]
text = open(source, encoding="utf-8").read()
for mark, value in (
    ("{{HUMAN_NAME}}", name),
    ("{{WRITING_TO_HUMAN}}", writing),
    ("{{LANGUAGE_RULES}}", languages),
):
    text = text.replace(mark, " ".join(value.split()))
open(target, "w", encoding="utf-8", newline="\n").write(text)
PY

sum_of() { sha256sum "$1" | cut -d' ' -f1; }
put_rules() {
    put "$RENDERED" "$ME/CLAUDE.md"
    sum_of "$RENDERED" >"$SUM_FILE"
    chmod 0644 "$SUM_FILE"
    as_bot rm -f "$ME/CLAUDE.md.new"
}

NEW_SUM=$(sum_of "$RENDERED")
LAST_SUM=$(cat "$SUM_FILE" 2>/dev/null || true)
if [ ! -e "$ME/CLAUDE.md" ]; then
    put_rules
    did "$ME/CLAUDE.md written"
elif [ "$(sum_of "$ME/CLAUDE.md")" = "$NEW_SUM" ]; then
    put_rules
    did "$ME/CLAUDE.md is already this version"
elif [ -n "$LAST_SUM" ] && [ "$(sum_of "$ME/CLAUDE.md")" = "$LAST_SUM" ]; then
    put_rules
    did "$ME/CLAUDE.md replaced, it was the previous template unchanged"
else
    put "$RENDERED" "$ME/CLAUDE.md.new"
    did "$ME/CLAUDE.md was changed by hand and is kept. The new one is beside it as CLAUDE.md.new"
fi

if [ -e "$ME/PREFERENCES.md" ]; then
    did "$ME/PREFERENCES.md exists and is kept"
else
    put "$HOME_SRC/PREFERENCES.md" "$ME/PREFERENCES.md"
    did "$ME/PREFERENCES.md written"
fi

# A session started in another folder, a code task in a worktree, never
# reads ~/me/CLAUDE.md by itself. The user level file is read everywhere.
USER_RULES=$BOT_HOME/.claude/CLAUDE.md
IMPORT_LINE='@~/me/CLAUDE.md'
if as_bot grep -qxF "$IMPORT_LINE" "$USER_RULES" 2>/dev/null; then
    did "$USER_RULES already brings in the rules"
else
    as_bot sh -c 'printf "%s\n" "$1" >>"$2"' sh "$IMPORT_LINE" "$USER_RULES"
    did "$USER_RULES brings in the rules for sessions in any folder"
fi

echo "Git"
cd "$ME"
if [ ! -d "$ME/.git" ]; then
    as_bot git -C "$ME" init -q -b main
    did "$ME is now a git repository, with no remote"
fi
as_bot git -C "$ME" config user.name "$BOT_USER"
as_bot git -C "$ME" config user.email "$BOT_USER@localhost"
as_bot git -C "$ME" add -A
if as_bot git -C "$ME" diff --cached --quiet; then
    did "nothing new to commit"
else
    as_bot git -C "$ME" commit -q -m "Install the home template"
    did "committed as $BOT_USER: $(as_bot git -C "$ME" log -1 --format=%h)"
fi

echo "Browser"
CDP_ENDPOINT=http://127.0.0.1:$CDP_PORT
cd "$BOT_HOME"
if as_bot sh -c 'command -v claude' >/dev/null 2>&1; then
    as_bot claude mcp remove --scope user playwright >/dev/null 2>&1 || true
    as_bot claude mcp add --scope user playwright -- \
        npx -y @playwright/mcp@latest --cdp-endpoint "$CDP_ENDPOINT"
    did "the Playwright MCP server is registered for $BOT_USER at $CDP_ENDPOINT"
    as_bot sh -c 'command -v npx' >/dev/null 2>&1 || did "npx is not on $BOT_USER's path yet: the server will not start until it is"
else
    did "claude is not on $BOT_USER's path, so nothing was registered. Once it is, run this script again."
fi

echo "Done. Nothing was logged in to."
echo "Still the human's: fill $POLICY_DST/hosts-ask.txt and hosts-deny.txt, log claude in as $BOT_USER, then check the list at the end of $POLICY_DST/README.md."
