# The bot's machine

What an always-on Horadric needs on a Linux machine before the node is
installed: a user for the node, a user for its sessions fenced in from
the node and the rest of the box, Claude Code and a browser.
The plan is in [docs/plan/bot.md](../docs/plan/bot.md).

`setup.sh` does all of it on Ubuntu 24.04. Copy this folder to the
machine and run it as root:

```sh
scp -r bot <user>@<host>:/tmp/horadric-bot
ssh <user>@<host> sudo bash /tmp/horadric-bot/setup.sh
```

It is safe to run again: each step looks before it acts, and it ends
with checks that must all pass. It assumes the machine may be running
other things in production, so it never upgrades or removes a package
(it stops if apt would), never restarts a service it did not create, and
never touches a firewall table but its own.

## What it sets up

- **Two users.** `botnode` runs the Horadric node and its session hosts
  and holds what the node keeps: the relay keys, the ledger, the push keys
  and subscriptions, the audit. `bot` runs the Claude sessions and the
  browser. Both are system users with a home of mode 0700, a locked
  password and no group but their own, so what a session runs can never
  read the node's keys, reach its control socket or type into its hosts.
  Linger is on for `botnode` and off for `bot`: the bot runs nothing of
  its own between sessions.
- **The one sudo rule.** `/etc/sudoers.d/horadric-bot`, from `sudoers/`:
  `botnode` may run `/usr/local/lib/horadric-bot/claude-as-bot` as `bot`,
  and nothing else. That wrapper is owned by root and starts the bot's
  Claude Code. The node starts a session with

  ```sh
  sudo -n -u bot [VAR=value ...] /usr/local/lib/horadric-bot/claude-as-bot DIR [claude args]
  ```

  `DIR` is where the session works and must be a folder `bot` can enter.
  The wrapper sets `HOME` and `PATH`; other variables are passed as
  `VAR=value` before the command. sudo keeps `botnode` as its real user,
  so the node stops a session by signalling that sudo, which hands the
  signal on. The session stays in the node's cgroup. Anything on a
  session's command line can be read by every local user, so no secret
  goes there.
- **Limits.** The sessions start through sudo, which opens no login, so
  they count against `botnode`'s slice: 2.5 GB of memory (pressure from
  2.25 GB), one and a half CPU, 768 tasks. The browser and its view sit in
  `horadric-bot.slice`: 1 GB, one CPU, 512 tasks. Together 3.5 GB. `bot`'s
  own user slice gets 1 GB, though nothing should run there.
- **The wall.** `horadric-bot-wall.service` loads the nftables table
  `inet horadric_bot` from `/etc/horadric-bot/wall.nft` (and the viewer's
  name from `wall-viewer.nft` beside it). See the ports below. From `bot`,
  a packet to loopback or to any address of the machine is refused unless
  it goes to a port of the range it is let into, or to DNS, so the bot
  cannot call the admin or control port of another service on the box.
  Stopping the unit deletes that one table. It is not `nftables.service`
  and must never be replaced by it.
- **Tools.** git, curl, tmux, jq, unzip, Xvfb, x11vnc, noVNC and fonts.
  The system Node is used as it is and never changed.
- **Claude Code**, from the native installer, in the bot's home. Not
  logged in.
- **A browser.** Playwright's Chromium, fetched as root into
  `/opt/horadric-bot/chromium`, with its sandbox on. The AppArmor profile
  in `apparmor/` is what lets the sandbox use user namespaces, and it
  attaches to that folder only: on a path the bot could write it would
  give user namespaces to any program the bot put there. Never start it
  with the sandbox off. The bot's Playwright MCP attaches to it over CDP
  and needs no browser of its own.
- **Four system services** from `units/`, owned by root and run as `bot`,
  so the bot cannot change the debug address or a flag: `bot-xvfb`
  (display `:99`, 1280 by 800), `bot-browser` (profile in
  `/home/bot/.local/share/bot-browser`), `bot-vnc` and `bot-novnc`. Each
  has `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome=read-only`
  (the browser may write its profile, `~/.cache` and its NSS database),
  `PrivateTmp`, and the kernel module, log and cgroup protections. The
  display is reached by its abstract socket, since each has its own /tmp.
- **The VNC password** is root's, in `/etc/horadric-bot/vnc-password`
  (0600). The vnc unit copies it as root into its private /tmp, whose
  folder only root may enter, so x11vnc reads it and the bot cannot.
- **TIOCSTI off.** `/etc/sysctl.d/60-horadric-bot.conf` keeps
  `dev.tty.legacy_tiocsti` at 0, so no process can push keys into a
  terminal. Kernels without that key (before 6.2) allow TIOCSTI; the
  script then only says so.
- **Git** `user.name` is "Horadric bot". No email, no credential.

A machine set up by the first version of this script (the four services
as the bot's own user units, the build in the bot's cache, the password
in its home) is moved to this one: the user units are stopped and
deleted, the old build is removed, and a new VNC password is made.

## The ports

Everything on the bot's side listens on 127.0.0.1, in 43100 to 43199.
On loopback and on this machine's own addresses, a new connection into
that range gets through only as below. Every other local user is
refused the whole range: the debug port is full control of a logged in
browser and has no password.

| Port          | What                                   | Who may connect            |
|---------------|----------------------------------------|----------------------------|
| 43100 to 43109| the node's hook and serving ports      | root, `bot`, `botnode`     |
| 43110 to 43119| the browser's debug port (CDP), 43110  | root, `bot`                |
| 43120         | x11vnc                                 | root, `bot` (noVNC), viewer|
| 43121 to 43129| noVNC, the view in a web page, 43121   | root, viewer               |
| 43130 to 43199| spare, the bot's own                   | root, `bot`                |

The viewer is the admin user you ssh in as. `setup.sh` takes it from
`sudo` (`SUDO_USER`), or from `HORADRIC_BOT_VIEWER=<user>`, and keeps it.
Nothing listens on a public address and no firewall port is opened.

To prove the wall by hand, give each port a listener (43109 and 43199
have none, so hold one open as root first) and try it as each user. A
connection that opens prints `open`:

```sh
sudo python3 -c 'import socket,time;l=[socket.create_server(("127.0.0.1",p)) for p in (43109,43199)];time.sleep(60)' &
for p in 43109 43110 43120 43121 43199; do
  for u in root bot botnode <viewer> nobody; do
    sudo -u $u timeout 3 bash -c "exec 3<>/dev/tcp/127.0.0.1/$p" 2>/dev/null && r=open || r=shut
    echo "$p $u $r"
  done
done
```

What must come out: 43109 open to root, bot, botnode; 43110 to root and
bot; 43120 to root, bot and the viewer; 43121 to root and the viewer;
43199 to root and bot. All else shut. And the bot is shut out of every
other service on the box, for example:

```sh
sudo -u bot curl -sS -m 3 http://127.0.0.1:2019/   # refused
sudo -u bot getent hosts example.com               # works
```

`setup.sh` runs the same tests at its end.

## Watching the browser

From your own machine, as the viewer, with a tunnel:

```sh
ssh -L 43121:127.0.0.1:43121 <viewer>@<host>
```

Then open `http://localhost:43121/vnc.html` and connect. The password
was made at install and is never printed. Read it with:

```sh
ssh <viewer>@<host> sudo cat /etc/horadric-bot/vnc-password
```

If 43121 is taken on your machine, put another number first:
`ssh -L 6080:127.0.0.1:43121 ...` and open port 6080.

## Looking after it

```sh
# the browser and its view
systemctl status 'bot-*'
# what they use of their limits, and the node with its sessions
systemctl status horadric-bot.slice user-$(id -u botnode).slice
# the wall
sudo nft list table inet horadric_bot
# what botnode may run
sudo -l -U botnode
```

## Left by hand

- Log `claude` in: `sudo -u bot -i claude`, then `/login`.
- The Horadric node (as `botnode`, on 43100 to 43109), Claude's settings
  and hooks, the git email and credential come later and are not part of
  this script. `home/` and
  `policy/` in this folder are theirs.
