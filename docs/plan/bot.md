# The bot: an always-on Horadric on the VPS

Asked for by the human on 2026-12-10. They want an always-on Horadric on
their Linux VPS that works for them the way the always-on agents other
vendors ship do: a machine that keeps working with the PC off, takes
tasks from the PC and the phone, runs things on a schedule, and messages
the human when it is done or needs a decision. Building it ourselves is
fine.

Nothing is built but the start of W0, see "Build order". Five questions
wait on the human, see "Waiting on the human". Until they answer, the
recommendations there are the planner's and not decisions.

## The decision this reopens

[The cloud](cloud.md) was decided on 2026-12-09 on the premise that the
PC is the human's only machine. A VPS that is always on reopens that
premise, on purpose. **Cloud quests and cloud stones stay as they are.**
The bot is a second way for work to run with the PC off, not a
replacement.

## The node today

`horadric node` is a headless server for sessions, installed as a
systemd user unit. What it does:

- It starts a session only when asked.
- It keeps sessions across restarts.
- It can take over a silent brother's sessions.
- The phone reaches it through the relay with the PC off: list, start,
  input, stop, diff.

What it lacks:

- A task message. `start` carries only a project.
- A quest log.
- A clock for errands.
- A push of its own.
- The phone sees no screen and no reply text of a node session.

The pure logic for quests, errands, the Folio and web push is in
`horadric-core`. The glue is in the Windows app.

## The seam

The bot is built on the node as it is. A new pure
`crates/horadric-core/src/bot.rs` holds the logic, and the glue is in
`crates/horadric/src/node_bot.rs`. **Nothing moves out of
`horadric-ui`.**

## Stages

Each is useful alone.

### 1. Task and report

- A `task` message from a controlling PC or phone: intent, project,
  prompt, and a model if one is wanted. It is answered `tasked`.
- The node streams `tasks`, each with its state, branch and reply.
- `bot_hold` freezes intake.
- Hello gains `"bot":1`.
- The node implements `reply`.

### 2. The node's own push

So the phone is told with the PC off.

- RFC 8291 in `crates/horadric-link/src/push.rs`, on what the node
  already links. No new dependency.
- A controlling own brother gives the node the VAPID pair over the
  sealed link.
- New payload kinds `done` and `failed`.
- The PC skips pushing for a brother that pushes itself.

### 3. `Runs: bot` quests

Held on the PC, in the cloud quest's shape: written ahead, the outcome
from `git ls-remote origin "bot/*"`, and the row reads review. This
respects that a remote project has no quest log.

### 4. The clock

A stone with `"bot": true` and one prompt step, armed from the tome.
The node keeps its own armed list, and each firing is a task through
the same ledger.

### 5. Later

A browser and logins on the VPS, a morning brief, preferences, allow,
ask and block rules, and an activity view from the audit log.

## Rails from stage 1

Learned from the cloud feature's two reviews. They hold from the first
stage, not from a later hardening.

- **Write ahead.** An intent is recorded as starting before the launch.
  A repeated intent answers the same and starts nothing. A starting
  entry found at boot is failed, never retried.
- **No helper on a timer.** State moves on hook events only.
- **A cap.** At most 2 working or waiting, and 8 queued.
- **A usage hold.** It is set when a session stops on a rate limit, and
  only a controller clears it.
- **Stop works from the phone.**
- **An audit log, append only.** Who, the intent, the prompt's hash, the
  session, the branch, the pushed head and the outcome.
- **Delivery is a worktree branch `bot/<slug>`.** "Done" is claimed only
  when the remote shows that head. This answers the false "done" that
  is the weak point of the vendors' agents.

**Never without the human:** merge, the default branch, tags, releases,
publishing, spending, deleting remote refs.

## Who commands

- `task` is gated exactly like `start`: the existing control and phone
  vouching rules.
- Teammates never reach a node.
- A node has no human at it. So every armed stone records who armed it,
  and each firing checks that this person still controls. If not, the
  stone disarms and the audit log says why.
- The node never arms anything itself.

## Testing

- The pure logic on Windows.
- The push code against the RFC's vector, and a smoke run in CI on
  Linux. Linux is never built on the Windows machine. CI runs on tags
  and by hand.
- A real VPS for a real `claude`, a real phone push with the PC off and
  a real `git push`.

## Waiting on the human

Not decided. Each has the planner's recommendation.

- **May the node itself push `bot/<slug>`?** Recommended: yes, on the
  VPS only. The cloud plan's rule that Horadric never pushes for the
  human is unchanged.
- **The permission mode of bot sessions.** Recommended: auto, never
  bypass.
- **May the PC give the node its VAPID private key?** Recommended: yes,
  to own brothers that control.
- **May an armed bot stone start sessions with no click?** Recommended:
  yes, arming is the yes. `Runs: bot` quests stay click only.
- **Which GitHub credential lives on the VPS?** Recommended: a fine
  grained token for chosen repositories, plus branch protection on the
  default branch. The protection is the real boundary.

Also asked:

- Is the VPS up, with the node installed and `claude` logged in?
- Is the first use code work and schedules (recommended), before mail,
  browser and logins?

## Unconfirmed

- Whether any code shares a VAPID key between brothers today.
- How a node would learn usage percentages. Only the rate limit hook is
  confirmed.
- Whether auto mode is available on the VPS account.
- Task wiring for a node reached only over ssh, as against the relay.

## Build order

Stage 1:

- **W0.** The [PORTAL.md](../PORTAL.md) contract and `bot.rs`. In
  progress.
- **W1.** `serving.rs` parsing, and `Serve::task` and `Serve::tasks`.
- **W2.** The node glue.
- **W3.** The phone page, in `../horadric.portal`.
- **W4.** The PC view: `far.rs`, `far_node.rs`, `afar_tiles.rs`.

Stage 2:

- **W5.** `push.rs`.
- **W6.** `webpush.rs` and `serving.rs`.
- **W7.** The node's push.
- **W8.** The PC giving the key, and the page's service worker.

State on 2026-12-10: W0 in progress, nothing else started. Stages 3 to
5 have no build order yet.
