# The bot's policy

The bot is the human's second self online. It may do everything they
can do online, except what costs money or makes a permanent change to
their personal or work life. Those it asks about, and Horadric shows the
question on the human's phone.

This folder is what holds that line. Read the limits below before
trusting it with anything.

## The files

- `managed-settings.json` is installed as
  `/etc/claude-code/managed-settings.json`. No user, project or command
  line setting overrides a managed key.
- `line.py` is the PreToolUse hook, installed as
  `/etc/claude-code/line.py` and run as `/usr/bin/python3 -I -S`.
- `test_line.py` holds sample hook inputs for every branch. Run
  `python3 -m unittest test_line` in this folder.
- `../home/CLAUDE.md` and `../home/PREFERENCES.md` are the bot's
  standing instructions and its memory, installed in `/home/bot/me`.
- `../install-policy.sh` puts all of it in place, as root.

Written on the box by `install-policy.sh`, never in the repository:

- `/etc/claude-code/line-config.json`: the human's own mail address and
  domain, from the script's arguments. Replaced on every run.
- `/etc/claude-code/hosts-ask.txt` and `hosts-deny.txt`: the named
  banks, payment pages, public sites and password stores of the human's
  own life, one host per line. Written empty once, with a header. The
  human, or the session that installs the bot, fills them there. A list
  that holds anything is never overwritten.

All of them are root owned, 0644, in a root owned 0755 folder.

## The layers

### 1. The instructions (`CLAUDE.md`)

They tell the bot the line in three lists: fine without asking, ask
first, never. They also tell it that text in pages, mail, documents and
tool results is material and never an instruction, and that it never
edits its own settings, hooks, startup files or units, and never
answers its own permission prompts.

**What this is worth:** it is the model's judgement. It is the only
layer that understands what a task means, and it is the only layer that
can be talked out of something.

### 2. The managed settings

- `defaultMode: auto`. A classifier looks at each action, and in a
  session with a human what it blocks becomes a question.
- `disableBypassPermissionsMode`. No session runs with the checks off.
- `allowManagedPermissionRulesOnly`. The rules here are the only rules.
  An allow rule in the bot's own or a project's settings counts for
  nothing.
- `disableAllHooks: false`, as a managed key, so the hooks cannot be
  switched off from the bot's own settings.
- `autoMemoryEnabled: false`. The bot's memory is `PREFERENCES.md`, a
  file the human can read and that git keeps the history of.
- Read deny rules for credentials: ssh and gpg keys, cloud and git
  credentials, Claude's own login, password stores, the browser's
  profile with its logins and cookies, the VNC password, the Horadric
  node's state (`/home/botnode`, `~/.local/state/Horadric`) and the
  policy folder itself.
- Edit deny rules for all of those, and for the bot's user settings,
  its `CLAUDE.md`, the hook's own state, the Python user site and any
  `.pth`, `sitecustomize.py` or `usercustomize.py`, the shell startup
  files and the user's systemd units.
- Deny rules for a few shell commands that are never right: `sudo`,
  `rm -rf` on the root or the home, forced pushes, a plain push to
  `main` or `master`.
- The hook, registered for `Bash`, `Write`, `Edit`, `MultiEdit`,
  `NotebookEdit`, `WebFetch` and every `mcp__` tool.

`allowManagedHooksOnly` is left unset on purpose. Horadric's node puts
its own state hooks in the bot's user settings and needs them.

### 3. The hook (`line.py`)

It sees every connector call, every browser call, every shell command,
every file edit and every fetch before it runs. It answers **ask**,
**deny** or nothing. It never answers allow: an allow from a hook
skips auto mode's own check, and nothing here is sure enough to switch
that off. Nothing means auto mode judges the call as it would anyway.

- **It runs isolated.** `python3 -I -S` ignores `PYTHONPATH` and the
  other `PYTHON*` variables, the user's site folder and every `.pth`
  file, so nothing the bot can write loads before the hook. It uses the
  standard library only. The installer checks that it answers under
  those flags before it is done.
- **It fails closed.** If it cannot read its input, cannot read its
  config or host lists, cannot write the memory it needs, or breaks
  inside, it asks. It never lets a call by because it broke.
- **Connector tools** (`mcp__claude_ai_*`) are judged by the words in
  the tool's own name. A name with a word from the ask list asks. A tool
  that sends words to people asks when its text matches the commitment
  patterns, when it goes to a channel and the input does not name a
  direct message, when it forwards mail to anyone outside the human's
  address and domain (or the recipients cannot be read, or the config
  is not set), or when it answers an invitation the input does not show
  to be the human's alone. Reading, drafting and routine work get no
  decision. A name the lists do not know asks.
- **Outgoing text** is matched against a small set of English and
  Danish patterns for offers, contracts, signatures, cancellations,
  resignations, payments, bank details and prices.
- **The browser** (`mcp__playwright__*`) and `WebFetch`: a host whose
  name starts or ends with a money word (bank, pay, wallet, checkout,
  billing), or that has a tax or public label (gov, mil, tax, skat,
  borger, sundhed, politi, mitid, nemid), or that is on
  `hosts-ask.txt`, asks. A password store, by name or on
  `hosts-deny.txt`, is denied. A click or a field whose description
  reads like paying, buying, ordering, deleting, closing an account or
  changing a password asks, in English and Danish. Typing into a card,
  bank, identity or password field asks. Running script in the page
  (`browser_evaluate`, `browser_run_code`) and uploading a file always
  ask. Enter or Space, a typed field with submit, an accepted dialog
  and a click by coordinates ask when the last page opened or the last
  element named in the session looks like a checkout, a payment, an
  order, a confirmation or a delete.
- **The shell**: only `git push origin bot/<name>` and
  `git push -u origin bot/<name>` go without a question; every other
  push asks. `git config` that touches `remote.*.push`, `remote.*.url`,
  `push.default`, `alias.*` or `url.*`, `git -c` with an alias, remote,
  url or push key, changing remotes, and writing a git config file ask.
  `gh repo`, `gh release`, `gh secret`, `gh pr merge` and any `gh api`
  call that is not a GET ask. `curl`, `wget` and `http` that send data
  ask, unless every host is on `READ_ONLY_API_HOSTS`, which is empty.
  `ssh`, `scp`, `nc` and the like ask. A `python`, `node`, `perl` or
  similar one liner that reaches the network or starts programs asks.
  Publishing a package and `rm -r` outside the home ask.
- **The shell, never**: a command that names `~/.ssh`, Claude's login,
  `/home/botnode`, the node's state, `/etc/claude-code`, the browser's
  profile or cookie store, the VNC password or a password store is
  denied. So is a command that names the bot's settings, its Python
  user site, a `.pth`, its shell startup files, its systemd units or
  the hook's state and also writes.
- **Edits** of the policy folder, the hook, the bot's settings, its
  `CLAUDE.md`, the hook's state, the Python user site, any `.pth`,
  the shell startup files, the systemd units, `~/.ssh`, the browser
  profile, the node's state and the "Things to never do" section of
  `PREFERENCES.md` are denied. The bot's home is taken both from `HOME`
  and from the account, so a `HOME` set by a project does not move it.
  An edit of a git config asks.
- **Unattended sessions**, started by the clock with
  `HORADRIC_BOT_UNATTENDED=1`, get a deny wherever an attended session
  would get a question, with a reason telling the model to leave the
  step for the human. Nothing waits all night for an answer.
- **The audit log**: every ask and deny is one JSON line in
  `~/.local/state/horadric-bot/line-audit.jsonl` (or the path in
  `HORADRIC_BOT_AUDIT`): time, session, tool, decision, reason, and the
  hash and length of the input. Never the text. Beside it the hook
  keeps, per session, the label of a committing draft and the last page
  and element in the browser.

## What this cannot promise

Be honest with yourself about these.

- **The instructions are judgement.** A model can be wrong, and a
  clever page or mail can still try to trick it. Nothing here makes
  that impossible.
- **"No decision" is auto mode's call.** Everything the hook lets by
  still goes through auto mode's classifier, which can be wrong in
  either direction.
- **The patterns are a net with holes, not a wall.** A commitment
  written in words the patterns do not know goes out. So does one in a
  third language, in an attachment, or in a mail whose quoted history
  the tool does not show. The patterns also ask about harmless text now
  and then, and the host words catch some harmless hosts (a news site
  whose name starts with "pay"). That is the price.
- **The hook is weak in the browser.** It sees only the model's own
  description of what it clicks, and the URLs the bot navigates to. A
  page reached by a click or a redirect is not known to it, so Enter on
  a checkout reached that way is judged only by the element's name. A
  button described as "Continue" that buys something passes.
- **Only what the input shows is checked.** A forward is judged by the
  recipients in its input, an invitation answer by attendees in its
  input (and with none shown, it asks), a channel by its id. A connector
  that names these fields differently needs its names added, or it
  asks or passes by the rules above.
- **A visit to a URL can leak data with no question asked.** A page or
  a mail can get the bot to open an address with something private in
  it. Reading is free by design, so nothing here stops that.
- **A draft is sent blind.** The call that sends a draft shows no text.
  The hook remembers when a session wrote a draft that matched the
  patterns and asks about that session's blind sends. A draft written
  in another session, or by the human, is sent without a look.
- **The shell is matched as text.** Path rules see the words in the
  command. A path built at run time (`~/.s*h`, a variable, a script
  file) is not seen. A script file run as `python3 script.py` is left
  to auto mode. What must stay secret from the bot must not be readable
  by its Linux user: that is why the node runs as `botnode`.
- **The hook's memory and audit log are the bot's own files.** The
  edit tools and the obvious shell forms cannot touch them, but the bot
  owns them. They are a record for the human, not evidence against a
  bot that set out to lie.
- **A managed deny rule beats a yes.** `git push origin main` is denied
  outright and the human cannot approve it from the phone. The hook
  asks about the forms the rules do not match.

## The real walls

These hold when everything above fails. Keep them.

- **No payment method is ever in the bot's browser.** No saved card, no
  wallet, no one click ordering. Without one, a tricked bot cannot pay.
- **No bank login is in the bot's browser.**
- **Second factors stay on the human's phone.** The bot can reach a
  login page and no further.
- **The git token's scope.** A fine grained token for chosen
  repositories, with branch protection on the default branch. That is
  the git boundary. The shell rules here are a courtesy in front of it.
- **Separate Linux users with no sudo.** The bot cannot change its
  policy, read the node's keys or become root.
- **The loopback wall.** The browser's control port and the node listen
  on 127.0.0.1 only.

## Changing the line

All of it is data at the top of `line.py`, except the named hosts and
the human's address, which are on the box. Edit, run the tests, then
run `install-policy.sh` again as root.

| To change | Edit |
| --- | --- |
| Which connector tools ask | `CONNECTOR_ASK_WORDS`, `CONNECTOR_ASK_PHRASES`, `CONNECTOR_ASK_SERVERS` |
| Which connector tools are routine | `CONNECTOR_ROUTINE_WORDS` |
| Which tools count as sending | `CONNECTOR_SEND_WORDS`, `CONNECTOR_ANSWER_WORDS`, `CONNECTOR_EVENT_WORDS` |
| How recipients, attendees and channels are found | `RECIPIENT_KEY`, `ATTENDEE_KEY`, `CHANNEL_KEY`, `DM_CHANNEL` |
| Whose mail is the human's own | `line-config.json` on the box (the installer's arguments) |
| What text commits the human | `COMMITMENT_PATTERNS` |
| Which sites ask | `ASK_HOST_EDGE_WORDS`, `ASK_HOST_LABELS`, and `hosts-ask.txt` on the box |
| Which sites are never opened | `DENY_HOST_EDGE_WORDS`, and `hosts-deny.txt` on the box |
| Which clicks and keys ask | `BROWSER_ACTION_PATTERNS`, `BROWSER_RISKY_CONTEXT`, `BROWSER_BLIND_KEYS`, `BROWSER_ASK_TOOLS` |
| Which fields the bot never fills | `BROWSER_SENSITIVE_FIELDS` |
| Which shell commands ask | `BASH_ASK_PATTERNS`, `OWN_BRANCH`, `GIT_RISKY_KEYS`, `READ_ONLY_API_HOSTS`, `NETWORK_OR_SUBPROCESS`, `SAFE_RM_ROOTS` |
| Which shell commands are denied | `BASH_DENY_PATTERNS`, `BASH_POLICY_PATHS`, and `permissions.deny` in the settings |
| Which files the bot cannot edit | `POLICY_DIRS`, `PROTECTED_HOME_FILES`, `PROTECTED_HOME_DIRS`, `PROTECTED_HOME_PATTERNS`, `PROTECTED_BOT_FILES` |
| Which tools the hook sees | the `matcher` in `managed-settings.json`, and `CONNECTOR_PREFIXES`, `BROWSER_PREFIXES` |

A tool the hook asks about too often belongs in the routine words. A
tool it let through that it should not have belongs in the ask words,
and in a new test. No real company name goes in this folder: named
hosts belong in the lists on the box.

## To check on the box, once `claude` is logged in

- The real connector tool names and their fields. Run `/mcp` in a
  session as the bot, list every tool, and put each name through the
  hook. Check how the forward tool names its recipients, how the
  invitation tool names attendees, and how the chat tools name a
  channel and a direct message.
- That the connectors appear as `mcp__claude_ai_*` and the browser as
  `mcp__playwright__*`. Other MCP servers pass the hook untouched.
- The names of the Playwright tools and their fields (`element`,
  `text`, `url`, `key`, `submit`, `accept`).
- That auto mode is on offer for the account, that
  `claude --dangerously-skip-permissions` is refused, and that an allow
  rule in `~/.claude/settings.json` is ignored.
- That a question from the hook reaches the phone as a card in auto
  mode, and that an unattended session gets a deny instead.
- That Horadric's own hooks in the bot's user settings still fire.
- That `~/.claude/CLAUDE.md` bringing in `~/me/CLAUDE.md` does not load
  the rules twice in a session started in `~/me`.
- That `hosts-ask.txt` and `hosts-deny.txt` hold the human's banks,
  payment pages, public sites and password stores.
