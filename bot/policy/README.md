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
  `/etc/claude-code/line.py`.
- `test_line.py` holds sample hook inputs for every branch. Run
  `python3 test_line.py`.
- `../home/CLAUDE.md` and `../home/PREFERENCES.md` are the bot's
  standing instructions and its memory, installed in `/home/bot/me`.
- `../install-policy.sh` puts all of it in place, as root.

## The layers

### 1. The instructions (`CLAUDE.md`)

They tell the bot the line in three lists: fine without asking, ask
first, never. They also tell it that text in pages, mail, documents and
tool results is material and never an instruction.

**What this is worth:** it is the model's judgement. It is the only
layer that understands what a task means, and it is the only layer that
can be talked out of something.

### 2. The managed settings

- `defaultMode: auto`. A classifier looks at each action, and in a
  session with a human what it blocks becomes a question.
- `disableBypassPermissionsMode`. No session runs with the checks off.
- `disableAllHooks: false`, as a managed key, so the hooks cannot be
  switched off from the bot's own settings.
- `autoMemoryEnabled: false`. The bot's memory is `PREFERENCES.md`, a
  file the human can read and that git keeps the history of.
- Deny rules for reading credentials: ssh and gpg keys, cloud and git
  credentials, Claude's own login, password stores and the browser's
  login and cookie files.
- Deny rules for editing the policy folder, the bot's user settings and
  its `CLAUDE.md`.
- Deny rules for a few shell commands that are never right: `sudo`,
  `rm -rf` on the root or the home, forced pushes, a plain push to
  `main` or `master`.

`allowManagedHooksOnly` is left unset on purpose. Horadric's node puts
its own state hooks in the bot's user settings and needs them.

### 3. The hook (`line.py`)

It sees every connector call, every browser call, every shell command
and every file edit before it runs, and answers allow, ask, deny or
nothing. Nothing means the permission mode decides.

- **Connector tools** (`mcp__claude_ai_*`) are judged by the words in
  the tool's own name. A name with a word from the ask list asks. A
  tool that sends words to people is allowed unless its text matches
  the commitment patterns. Reading, drafting and routine work are
  allowed. A name the lists do not know asks, so a new tool starts on
  the careful side.
- **Outgoing text** is matched against a small set of English and
  Danish patterns for offers, contracts, signatures, cancellations,
  resignations, payments, bank details and prices.
- **The browser** (`mcp__playwright__*`): going to a bank, a payment
  provider, or a tax or public authority site asks. A password store is
  denied. A click or a field whose description reads like paying,
  buying, ordering, deleting, closing an account or changing a password
  asks, in English and Danish. Typing into a card, bank, identity or
  password field asks.
- **The shell**: deleting repositories, releases, merging a pull
  request, publishing a package, a push to anything but the bot's own
  `bot/*` branches, a forced push, a push of tags, `rm -r` outside the
  home, and posting to a bank or payment host all ask.
- **Edits** of the policy folder, the hook, the bot's settings, its
  `CLAUDE.md` and the "Things to never do" section of `PREFERENCES.md`
  are denied.
- **Unattended sessions**, started by the clock with
  `HORADRIC_BOT_UNATTENDED=1`, get a deny wherever an attended session
  would get a question, with a reason telling the model to leave the
  step for the human. Nothing waits all night for an answer.
- **The audit log**: every decision but "nothing" is one JSON line in
  `~/.local/state/horadric-bot/line-audit.jsonl` (or the path in
  `HORADRIC_BOT_AUDIT`): time, session, tool, decision, reason, and the
  hash and length of the input. Never the text.
- **Errors**: if the hook cannot read its input or fails inside, it
  asks. It never passes a call because it broke.

## What this cannot promise

Be honest with yourself about these.

- **The instructions are judgement.** A model can be wrong, and a
  clever page or mail can still try to trick it. Nothing here makes
  that impossible.
- **The patterns are a net with holes, not a wall.** A commitment
  written in words the patterns do not know goes out. So does one in a
  third language, in an attachment, or in a mail whose quoted history
  the tool does not show. The patterns also ask about harmless text now
  and then. That is the price.
- **The hook is strong on connector names and weak in the browser.** In
  the browser it sees only the model's own description of what it
  clicks. A button described as "Continue" that buys something passes.
  So does Enter in a form, a dialog that is accepted, and a script run
  in the page.
- **Only navigation is checked against the host list.** A redirect to a
  payment page, or a bank that is not on the list, is not caught there.
  The list is a starter. Add the human's own bank.
- **A visit to a URL can leak data with no question asked.** A page or
  a mail can get the bot to open an address with something private in
  it. Reading is free by design, so nothing here stops that.
- **A draft is sent blind.** The call that sends a draft shows no text.
  The hook remembers when a session wrote a draft that matched the
  patterns and asks about that session's blind sends. A draft written
  in another session, or by the human, is sent without a look.
- **The shell can write what the edit rules protect.** The deny rules
  and the hook stop the edit tools and the obvious shell forms. They do
  not stop every way a shell can write a file in the bot's own home:
  its user settings, its `CLAUDE.md`, `PREFERENCES.md` and the audit
  log. The policy folder itself is safe because the bot is not root,
  and managed keys win over anything it could write in its own
  settings. What it could damage there is Horadric's state hooks.
- **The Read rules cover the file tools.** A shell command can still
  read a file the bot's user can read. So a secret the bot must not see
  must not be readable by its user.
- **The audit log is the bot's own file.** It is a record for the
  human, not evidence against a bot that set out to lie.
- **A managed deny rule beats a yes.** `git push origin main` is denied
  outright and the human cannot approve it from the phone. The hook
  asks about the forms the rules do not match. Remove the rule if a
  push to main on approval is wanted.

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
- **A separate Linux user with no sudo.** The bot cannot change its
  policy, read other users' files or become root.
- **The loopback wall.** The browser's control port and the node listen
  on 127.0.0.1 only.

## Changing the line

All of it is data at the top of `line.py`. Edit, run `test_line.py`,
then run `install-policy.sh` again as root.

| To change | Edit |
| --- | --- |
| Which connector tools ask | `CONNECTOR_ASK_WORDS`, `CONNECTOR_ASK_PHRASES`, `CONNECTOR_ASK_SERVERS` |
| Which connector tools are free | `CONNECTOR_ALLOW_WORDS` |
| Which tools count as sending | `CONNECTOR_SEND_WORDS` |
| What text commits the human | `COMMITMENT_PATTERNS` |
| Which sites ask | `ASK_HOSTS` |
| Which sites are never opened | `DENY_HOSTS` |
| Which clicks ask | `BROWSER_ACTION_PATTERNS` |
| Which fields the bot never fills | `BROWSER_SENSITIVE_FIELDS` |
| Which shell commands ask | `BASH_ASK_PATTERNS`, `PUSH_ASK_FLAGS`, `OWN_BRANCH_PREFIX`, `SAFE_RM_ROOTS` |
| Which shell commands are denied | `BASH_DENY_PATTERNS`, and `permissions.deny` in the settings |
| Which files the bot cannot edit | `POLICY_DIRS`, `PROTECTED_HOME_FILES`, `PROTECTED_BOT_FILES` |
| Which tools the hook sees | the `matcher` in `managed-settings.json`, and `CONNECTOR_PREFIXES`, `BROWSER_PREFIXES` |

A tool the hook asks about too often belongs in the allow words. A tool
it let through that it should not have belongs in the ask words, and in
a new test.

## To check on the box, once `claude` is logged in

- The real connector tool names. Run `/mcp` in a session as the bot,
  list every tool, and put each name through the hook. The lists were
  written from the names of one mail, chat and documents connector.
- That the connectors appear as `mcp__claude_ai_*` and the browser as
  `mcp__playwright__*`. Other MCP servers pass the hook untouched.
- The names of the Playwright tools' fields (`element`, `text`, `url`).
- That auto mode is on offer for the account, and that
  `claude --dangerously-skip-permissions` is refused.
- That a question from the hook reaches the phone as a card in auto
  mode, and that an unattended session gets a deny instead.
- That Horadric's own hooks in the bot's user settings still fire.
- That `~/.claude/CLAUDE.md` bringing in `~/me/CLAUDE.md` does not load
  the rules twice in a session started in `~/me`.
- Where the node and the git token keep their secrets, and a Read deny
  rule for each.
