#!/usr/bin/env bash
# Sets up the base for the bot on a Linux machine (Ubuntu 24.04): the user,
# its limits, the wall to local services, its tools, the Claude Code CLI and
# a browser it can be watched in. See README.md beside this file.
#
# Run as root from a copy of the whole bot/ folder:  sudo bash setup.sh
# Safe to run twice: every step looks before it acts and says what it did.
#
# The machine may be running other people's production, so this script
# never upgrades or removes a package, never restarts a service it did not
# create, and never touches a firewall table but its own.

set -euo pipefail

BOT=bot
BOT_HOME=/home/bot
PORT_FIRST=43100
PORT_LAST=43199
PORT_DEBUG=43110
PORT_VNC=43120
PORT_NOVNC=43121
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

did()  { printf '  did   %s\n' "$*"; }
ok()   { printf '  ok    %s\n' "$*"; }
step() { printf '\n== %s\n' "$*"; }
die()  { printf '\nSTOPPED: %s\n' "$*" >&2; exit 1; }

FAILED=0
pass() { printf '  pass  %s\n' "$*"; }
fail() { printf '  FAIL  %s\n' "$*"; FAILED=1; }

[ "$(id -u)" -eq 0 ] || die "run as root"
for f in units/horadric-bot-wall.nft units/horadric-bot-wall.service \
         units/bot-xvfb.service units/bot-browser.service \
         units/bot-vnc.service units/bot-novnc.service \
         apparmor/horadric-bot-chromium; do
  [ -f "$HERE/$f" ] || die "missing $HERE/$f, copy the whole bot/ folder"
done
# Commands for the bot run from a folder it can read.
cd /

# Copies a file into place only when it differs. Returns 0 when it wrote.
put() { # src dst mode owner
  if [ -f "$2" ] && cmp -s "$1" "$2"; then
    return 1
  fi
  install -D -m "$3" -o "$4" -g "$4" "$1" "$2"
  return 0
}

# A package is installed only if the plan adds packages and nothing else.
# An upgrade or a removal could restart or break a service that is running,
# and that is the human's call, not this script's.
apt_add() {
  local missing=() p plan
  for p in "$@"; do
    dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'install ok installed' || missing+=("$p")
  done
  if [ ${#missing[@]} -eq 0 ]; then
    ok "packages already there"
    return
  fi
  if [ -z "${APT_UPDATED:-}" ]; then
    apt-get update -qq
    APT_UPDATED=1
  fi
  plan="$(apt-get install --dry-run --no-install-recommends "${missing[@]}")"
  if grep -qE '^Remv ' <<<"$plan"; then
    grep -E '^Remv ' <<<"$plan" >&2
    die "apt would remove packages, nothing was installed"
  fi
  if grep -qE '^Inst [^ ]+ \[' <<<"$plan"; then
    grep -E '^Inst [^ ]+ \[' <<<"$plan" >&2
    die "apt would upgrade packages, nothing was installed"
  fi
  DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=l NEEDRESTART_SUSPEND=1 \
    apt-get install -y -qq --no-install-recommends -o DPkg::Lock::Timeout=300 "${missing[@]}" >/dev/null
  did "installed: $(grep -E '^Inst ' <<<"$plan" | awk '{print $2}' | tr '\n' ' ')"
}

# ---------------------------------------------------------------- 1. user
step "1. The user"
if id "$BOT" >/dev/null 2>&1; then
  ok "user $BOT exists"
else
  useradd --system --create-home --home-dir "$BOT_HOME" --shell /bin/bash --user-group "$BOT"
  did "created system user $BOT"
fi
BOT_UID="$(id -u "$BOT")"
[ "$(getent passwd "$BOT" | cut -d: -f6)" = "$BOT_HOME" ] || die "$BOT has another home than $BOT_HOME"
if [ "$(stat -c %a "$BOT_HOME")" != 700 ]; then
  chmod 700 "$BOT_HOME"
  did "home set to 0700"
fi
case "$(passwd -S "$BOT" | awk '{print $2}')" in
  L) ok "password is locked" ;;
  *) passwd -l "$BOT" >/dev/null; did "locked the password" ;;
esac
if [ "$(id -Gn "$BOT")" != "$BOT" ]; then
  die "$BOT is in other groups than its own: $(id -Gn "$BOT")"
fi
ok "uid $BOT_UID, in no group but its own"

as_bot() {
  runuser -u "$BOT" -- env HOME="$BOT_HOME" USER="$BOT" LOGNAME="$BOT" \
    XDG_RUNTIME_DIR="/run/user/$BOT_UID" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$BOT_UID/bus" \
    PATH="$BOT_HOME/.local/bin:/usr/local/bin:/usr/bin:/bin" "$@"
}

# -------------------------------------------------------------- 2. limits
step "2. Limits on everything the user runs"
SLICE="user-$BOT_UID.slice"
LIMITS="$(mktemp)"
cat >"$LIMITS" <<'EOF'
# Written by the Horadric bot's setup.sh. The bot shares its machine, so
# whatever it starts can never take the memory or the CPU from the rest.
[Slice]
MemoryMax=3G
MemoryHigh=2500M
CPUQuota=150%
TasksMax=768
EOF
if put "$LIMITS" "/etc/systemd/system/$SLICE.d/limits.conf" 644 root; then
  systemctl daemon-reload
  did "wrote /etc/systemd/system/$SLICE.d/limits.conf"
else
  ok "limits file already there"
fi
rm -f "$LIMITS"

if [ -e "/var/lib/systemd/linger/$BOT" ]; then
  ok "linger is on"
else
  loginctl enable-linger "$BOT"
  did "linger on, so its services run without a login"
fi
for _ in $(seq 50); do
  [ -S "/run/user/$BOT_UID/bus" ] && break
  sleep 0.2
done
[ -S "/run/user/$BOT_UID/bus" ] || die "the user manager of $BOT did not start"

# ---------------------------------------------------------------- 3. wall
step "3. The wall to local services"
command -v nft >/dev/null || die "nft is not installed"
WALL_CHANGED=0
put "$HERE/units/horadric-bot-wall.nft" /etc/horadric-bot/wall.nft 644 root && WALL_CHANGED=1
if put "$HERE/units/horadric-bot-wall.service" /etc/systemd/system/horadric-bot-wall.service 644 root; then
  systemctl daemon-reload
  WALL_CHANGED=1
fi
systemctl is-enabled -q horadric-bot-wall.service 2>/dev/null || systemctl enable -q horadric-bot-wall.service
if ! systemctl is-active -q horadric-bot-wall.service; then
  systemctl start horadric-bot-wall.service
  did "wall loaded (table inet horadric_bot)"
elif [ "$WALL_CHANGED" = 1 ]; then
  systemctl reload horadric-bot-wall.service
  did "wall reloaded with the new rules"
else
  ok "wall is up"
fi
nft list table inet horadric_bot >/dev/null || die "the wall's table is missing"

# --------------------------------------------------------------- 4. tools
step "4. Tools"
apt_add git curl ca-certificates xvfb xauth x11vnc novnc websockify tmux jq unzip \
  fonts-liberation fonts-noto-color-emoji
if command -v node >/dev/null; then
  NODE_MAJOR="$(node --version | sed 's/^v\([0-9]*\).*/\1/')"
  [ "$NODE_MAJOR" -ge 20 ] || die "the system Node is $(node --version); the bot needs 20 or newer. Put one under $BOT_HOME/.local/node, never system wide."
  ok "system Node $(node --version) is new enough, left as it is"
else
  die "no Node on this machine. Put one under $BOT_HOME/.local/node for the bot, then run again."
fi

# -------------------------------------------------------------- 5. claude
step "5. Claude Code for $BOT"
if [ -x "$BOT_HOME/.local/bin/claude" ]; then
  ok "claude is installed"
else
  runuser -l "$BOT" -c 'curl -fsSL https://claude.ai/install.sh | bash' >/dev/null 2>&1 \
    || die "the Claude Code installer failed"
  did "installed claude with the native installer (not logged in)"
fi

# ------------------------------------------------------------- 6. browser
step "6. The browser"
chrome_path() {
  ls -d "$BOT_HOME"/.cache/ms-playwright/chromium-*/chrome-linux*/chrome 2>/dev/null | sort -V | tail -n 1
}
if [ -n "$(chrome_path)" ]; then
  ok "Chromium is at $(chrome_path)"
else
  runuser -l "$BOT" -c 'cd ~ && npx -y playwright@latest install --no-shell chromium' >/dev/null 2>&1 \
    || die "Playwright could not fetch Chromium"
  [ -n "$(chrome_path)" ] || die "Chromium is not where Playwright should have put it"
  did "fetched Chromium to $(chrome_path)"
fi

# Playwright knows which system libraries its Chromium needs. It is asked
# for the list only, and the packages go through the same guard as above.
# It also lists packages that are installed but have an update waiting;
# apt_add skips those, so nothing that is already there is upgraded.
DEPS_OUT="$(runuser -l "$BOT" -c 'cd ~ && npx -y playwright@latest install-deps --dry-run chromium' 2>&1 || true)"
# It exits with an error when something is missing, so that says nothing.
# Newer Playwright prints one package a line, older ones an apt command.
DEPS="$(grep -E '^  [a-z0-9][a-z0-9+.-]*$' <<<"$DEPS_OUT" | tr -d ' ' | tr '\n' ' ' || true)"
if [ -z "$DEPS" ]; then
  DEPS="$(grep -o 'no-install-recommends [^"]*' <<<"$DEPS_OUT" | head -n 1 | sed 's/^no-install-recommends //' || true)"
fi
if [ -n "$DEPS" ]; then
  # shellcheck disable=SC2086
  apt_add $DEPS
else
  ok "Playwright names no missing library"
fi

if put "$HERE/apparmor/horadric-bot-chromium" /etc/apparmor.d/horadric-bot-chromium 644 root \
   || ! grep -q '^horadric-bot-chromium ' /sys/kernel/security/apparmor/profiles; then
  apparmor_parser -r /etc/apparmor.d/horadric-bot-chromium
  did "loaded the AppArmor profile horadric-bot-chromium"
else
  ok "AppArmor profile is loaded"
fi

# ------------------------------------------------------- 7. user services
step "7. The browser and its view, as services of $BOT"
VIEW="$BOT_HOME/.config/bot-view"
as_bot mkdir -p "$VIEW" "$BOT_HOME/.config/systemd/user" "$BOT_HOME/.local/share/bot-browser"
chmod 700 "$VIEW" "$BOT_HOME/.local/share/bot-browser"
if [ -s "$VIEW/vnc-password" ]; then
  ok "VNC password exists"
else
  # VNC reads eight characters and no more.
  (umask 077; head -c 64 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 8 >"$VIEW/vnc-password")
  chown "$BOT:$BOT" "$VIEW/vnc-password"
  did "made a VNC password (in $VIEW/vnc-password, not shown)"
fi
chmod 600 "$VIEW/vnc-password"
if [ -s "$VIEW/Xauthority" ]; then
  ok "display cookie exists"
else
  as_bot bash -c "umask 077; echo \"add :99 . \$(mcookie)\" | xauth -q -f '$VIEW/Xauthority' source -" 2>/dev/null
  [ -s "$VIEW/Xauthority" ] || die "could not make the display cookie"
  did "made a display cookie"
fi

UNITS="bot-xvfb.service bot-browser.service bot-vnc.service bot-novnc.service"
CHANGED_UNITS=""
for u in $UNITS; do
  if put "$HERE/units/$u" "$BOT_HOME/.config/systemd/user/$u" 644 "$BOT"; then
    CHANGED_UNITS="$CHANGED_UNITS $u"
  fi
done
if [ -n "$CHANGED_UNITS" ]; then
  as_bot systemctl --user daemon-reload
  did "installed units:$CHANGED_UNITS"
fi
for u in $UNITS; do
  as_bot systemctl --user is-enabled -q "$u" 2>/dev/null || as_bot systemctl --user enable -q "$u"
  if ! as_bot systemctl --user is-active -q "$u"; then
    as_bot systemctl --user start "$u"
    did "started $u"
  elif [[ " $CHANGED_UNITS " == *" $u "* ]]; then
    as_bot systemctl --user restart "$u"
    did "restarted $u with its new unit"
  else
    ok "$u is running"
  fi
done

# ----------------------------------------------------------------- 8. git
step "8. Git identity"
if [ "$(as_bot git config --global --get user.name || true)" = "Horadric bot" ]; then
  ok "user.name is Horadric bot"
else
  as_bot git config --global user.name "Horadric bot"
  did "set user.name to Horadric bot (email and credentials are left unset)"
fi

# -------------------------------------------------------------- the proof
step "Checks"
show="$(systemctl show "$SLICE" -p MemoryMax -p MemoryHigh -p CPUQuotaPerSecUSec -p TasksMax | tr '\n' ' ')"
if [ "$show" = "MemoryHigh=2621440000 MemoryMax=3221225472 CPUQuotaPerSecUSec=1.500000s TasksMax=768 " ] \
   || { grep -q 'MemoryMax=3221225472' <<<"$show" && grep -q 'MemoryHigh=2621440000' <<<"$show" \
        && grep -q 'CPUQuotaPerSecUSec=1.5' <<<"$show" && grep -q 'TasksMax=768' <<<"$show"; }; then
  pass "limits in force: $show"
else
  fail "limits not in force: $show"
fi

# Every TCP port something else listens on, on loopback or on all
# addresses, must be shut to the bot and still open to everyone else.
probe() { timeout 3 bash -c "exec 3<>/dev/tcp/127.0.0.1/$1" 2>/dev/null; }
OTHERS="$(ss -Htln | awk '{print $4}' | grep -E '^(127\.0\.0\.1|0\.0\.0\.0|\*):' | sed 's/.*://' | sort -un \
  | awk -v a="$PORT_FIRST" -v b="$PORT_LAST" '$1 != 53 && ($1 < a || $1 > b)')"
for port in $OTHERS; do
  if as_bot timeout 3 bash -c "exec 3<>/dev/tcp/127.0.0.1/$port" 2>/dev/null; then
    fail "the bot reaches 127.0.0.1:$port"
  elif probe "$port"; then
    pass "127.0.0.1:$port is shut to the bot and open to others"
  else
    fail "127.0.0.1:$port does not answer root either"
  fi
done
if as_bot getent hosts example.com >/dev/null; then pass "DNS works for the bot"; else fail "DNS fails for the bot"; fi
if as_bot curl -fsS -m 20 -o /dev/null https://example.com; then
  pass "the bot reaches the outside"
else
  fail "the bot does not reach the outside"
fi

if v="$(runuser -l "$BOT" -c 'claude --version' 2>/dev/null)"; then pass "claude $v"; else fail "claude does not run"; fi

version=""
for _ in $(seq 30); do
  version="$(as_bot curl -fsS -m 3 "http://127.0.0.1:$PORT_DEBUG/json/version" 2>/dev/null || true)"
  [ -n "$version" ] && break
  sleep 1
done
if [ -n "$version" ]; then
  pass "browser answers on 127.0.0.1:$PORT_DEBUG: $(jq -r .Browser <<<"$version" 2>/dev/null || echo '?')"
else
  fail "browser does not answer on 127.0.0.1:$PORT_DEBUG"
fi
CHROME_PID="$(pgrep -u "$BOT" -o -x chrome || true)"
if [ -n "$CHROME_PID" ]; then
  if tr '\0' ' ' <"/proc/$CHROME_PID/cmdline" | grep -q -- '--no-sandbox'; then
    fail "the browser runs without its sandbox"
  elif grep -q '^horadric-bot-chromium' "/proc/$CHROME_PID/attr/current" \
       && pgrep -u "$BOT" -f -- '--type=renderer' >/dev/null; then
    pass "the browser runs sandboxed under the AppArmor profile"
  else
    fail "the browser is not under its AppArmor profile, or has no renderer"
  fi
else
  fail "no chrome process"
fi

LISTEN="$(ss -Htlne | grep -E "uid:$BOT_UID( |$)" | awk '{print $4}' | sort -u | tr '\n' ' ')"
BAD="$(tr ' ' '\n' <<<"$LISTEN" | grep -v '^$' | grep -vE '^127\.0\.0\.1:431[0-9][0-9]$' || true)"
if [ -z "$BAD" ] && grep -q ":$PORT_VNC " <<<"$LISTEN" && grep -q ":$PORT_NOVNC " <<<"$LISTEN" \
   && grep -q ":$PORT_DEBUG " <<<"$LISTEN"; then
  pass "the bot listens on loopback only, inside its range: $LISTEN"
else
  fail "the bot's listeners are wrong: $LISTEN"
fi
mem="$(systemctl show "$SLICE" -p MemoryCurrent --value)"
printf '  note  the slice of %s uses %s MB of its 3072 MB\n' "$BOT" "$((mem / 1024 / 1024))"

# -------------------------------------------------------------- what is left
step "Left to do by hand"
cat <<EOF
  1. Log claude in:   sudo -u $BOT -i claude   (then /login)
  2. Watch the browser from your own machine:
       ssh -L $PORT_NOVNC:127.0.0.1:$PORT_NOVNC <user>@<host>
       open http://localhost:$PORT_NOVNC/vnc.html
       the password:  sudo cat $VIEW/vnc-password
  3. Not done here: the Horadric node, Claude settings and hooks, the git
     email and credential, any sign in. Ports $PORT_FIRST to $PORT_LAST are the bot's;
     the node must listen inside that range.
EOF

if [ "$FAILED" = 1 ]; then
  printf '\nSome checks FAILED, see above.\n'
  exit 1
fi
printf '\nAll checks passed.\n'
