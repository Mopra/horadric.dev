# The bot's machine

What an always-on Horadric needs on a Linux machine before the node is
installed: a user of its own, fenced in, with Claude Code and a browser.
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

- **The user `bot`.** A system user with home `/home/bot` (mode 0700), a
  locked password and no group but its own. Linger is on, so its user
  services run without a login.
- **Limits.** Everything the user runs sits in its slice, capped at 3 GB
  of memory (pressure from 2.5 GB), one and a half CPU and 768 tasks:
  `/etc/systemd/system/user-<uid>.slice.d/limits.conf`.
- **The wall.** `horadric-bot-wall.service` loads the nftables table
  `inet horadric_bot` from `/etc/horadric-bot/wall.nft`. From the user
  `bot`, a packet to loopback or to any address of the machine itself is
  refused, unless it goes to the bot's own ports or to DNS. So the bot
  cannot call the admin or control port of another service on the box.
  Stopping the unit deletes that one table. It is not `nftables.service`
  and must never be replaced by it.
- **Tools.** git, curl, tmux, jq, unzip, Xvfb, x11vnc, noVNC and fonts.
  The system Node is used as it is and never changed.
- **Claude Code**, from the native installer, in the bot's home. Not
  logged in.
- **A browser.** Playwright's Chromium under
  `/home/bot/.cache/ms-playwright`, with its sandbox on. The AppArmor
  profile in `apparmor/` is what lets the sandbox use user namespaces.
  Never start it with the sandbox off.
- **Four user services** of `bot`, from `units/`: `bot-xvfb` (display
  `:99`, 1280 by 800), `bot-browser` (profile in
  `/home/bot/.local/share/bot-browser`), `bot-vnc` and `bot-novnc`.
- **Git** `user.name` is "Horadric bot". No email, no credential.

## The bot's ports

The wall lets the bot reach only ports 43100 to 43199 on its own
machine, so everything it listens on must be placed there, on 127.0.0.1.

| Port  | What                                        |
|-------|---------------------------------------------|
| 43100 | kept for the Horadric node (not installed)  |
| 43110 | the browser's debug port (CDP)              |
| 43120 | x11vnc                                      |
| 43121 | noVNC, the view in a web page               |

Nothing listens on a public address and no firewall port is opened. The
wall fences the bot in. It does not fence others out: another local user
can reach these ports, and the debug port has no password. Keep that in
mind before giving anyone else a login on the machine.

## Watching the browser

From your own machine, with a tunnel:

```sh
ssh -L 43121:127.0.0.1:43121 <user>@<host>
```

Then open `http://localhost:43121/vnc.html` and connect. The password
was made at install and is never printed. Read it with:

```sh
ssh <user>@<host> sudo cat /home/bot/.config/bot-view/vnc-password
```

If 43121 is taken on your machine, put another number first:
`ssh -L 6080:127.0.0.1:43121 ...` and open port 6080.

## Looking after it

```sh
# the bot's services
sudo -u bot XDG_RUNTIME_DIR=/run/user/$(id -u bot) systemctl --user status 'bot-*'
# what it uses of its limits
systemctl status user-$(id -u bot).slice
# the wall
sudo nft list table inet horadric_bot
```

## Left by hand

- Log `claude` in: `sudo -u bot -i claude`, then `/login`.
- The Horadric node, Claude's settings and hooks, the git email and
  credential come later and are not part of this script. `home/` and
  `policy/` in this folder are theirs.
