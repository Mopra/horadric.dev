# The cloud: work that runs while the PC is off

Decided by the human on 2026-12-09. Their PC is their only machine, so
when it is off only Claude's cloud is awake. They want two things: to
send a task to the cloud that runs whatever the PC's state, and a place
to schedule things such as daily security checks and PR reviews.

Nothing is built. The working answers below are the planner's and are
not yet confirmed by the human.

## The decision this reopens

Cloud session tiles were dropped on 2026-11-05 (lore #725, #676). This
reopens that on purpose, but narrower: **only work Horadric itself
sends, not a tile for every cloud session of the account.**

## What was found (Claude Code 2.1.334)

By experiment:

- `claude --cloud` cannot start a session headless. It refuses `-p`,
  piped output and `--bg`, so it is not the base.
- The `/schedule` skill works headless and calls the tool
  `RemoteTrigger`. `claude -p ... --output-format stream-json --verbose`
  shows its raw result:
  `{"data":[{id, name, cron_expression, run_once_at, enabled, ended_reason, last_fired_at, next_run_at, job_config, ...}], "has_more": false}`.
- Each helper call is a full model turn: about 11 seconds and many
  tokens.
- There is no CLI way to list cloud sessions or read their status.

From the skill's text, not yet run:

- The actions are list, get, create, update, run, list_runs and
  get_run_log. There is no delete; that is on the web only.
- Create takes a name, one of `cron_expression` (UTC, at least hourly)
  or `run_once_at`, and a job config with the environment, the git
  repository URL, the model and the prompt.

## The shape

Both parts are one object, a trigger. A cloud quest is a trigger with
`run_once_at`, a schedule is one with a cron.

Because a call costs a model turn, calls happen only on the human's
action, on a send, and once when git shows a branch. Never on a timer
of seconds.

### The helper

`claude -p` with hooks off, `HORADRIC_*` stripped from the environment,
a strict MCP config, no session persistence, a small model and a 90
second cap, modelled on `crates/horadric-ui/src/haiku.rs`.

A model is the courier, so it is not trusted to carry the body right.
The prompt carries the exact JSON body, and the tool input the stream
echoes is compared with it. On a mismatch the trigger is disabled and a
toast says so.

### A cloud quest

- **Marked by a notes line `Runs: cloud`**, from
  `horadric quest add --cloud` or written by hand.
- **Sent by the runner before it takes a local slot.** The start gap and
  the 90% usage hold are kept, and at most 2 are out per project.
- **Stored in the quest file** as
  `[!] Title {on outside: cloud trig_x} {since:}` plus a note
  `Cloud: trig_x sent <utc> branch claude/<slug>`.
- **The outcome comes from git.**
  `git ls-remote --heads origin "claude/*"` every 5 minutes while quests
  are out. On a hit the branch is fetched and the quest reads "Needs
  you" with `{you: Review claude/<slug>}`. Nothing lands by itself.
- **Silence.** After 6 hours with no branch, one toast. Never a resend.
- **The menu**: ask the cloud (the runs and the run log), open in the
  browser, teleport and follow up when a session id is known, take it
  back.

Not ready cases: no GitHub remote, unpushed commits, usage full, a CLI
too old. The quest stays open and its row says why.

### Schedules

In the tome beside errands: a stone with `"every"` and `"cloud": true`.
The local clock skips cloud stones.

- One prompt step, at least hourly.
- Arming creates the trigger and keeps its id. Disarm disables it. Run
  now runs it.
- Listed only when the tome opens, with "as of" beside it.
- Only Horadric's own triggers are shown.
- Results: `claude/` heads that no quest claims become blocked "Review"
  quests.

## Working answers, not yet confirmed

The planner's recommendations. The human has not said yes to them.

- A cloud branch never lands by itself.
- One trigger per quest.
- Horadric never pushes for the human.
- Schedules are a switch on a tome stone.

## Weak points

- **A model is the courier.** The echo check catches a changed body; it
  costs a turn every time all the same.
- **Create is unproven.** It is known from the skill's text only.
- **One-off triggers cannot be deleted from Horadric.** They pile up in
  the web list. They are named `horadric: <title>` so they can be pruned
  there.
- **The cloud sees only GitHub's copy.** Unpushed work is invisible to
  it.
- **The sandbox is Linux**, so no Win32 work can be done or checked
  there.
- **The `claude/` branch naming is unconfirmed.** The outcome check
  rests on it.
- **Cron is UTC.** A schedule drifts an hour at daylight saving.

## Steps

1. **Core logic.** `crates/horadric-core/src/cloud.rs`, tested, no new
   dependency.
2. **The helper and the CLI.** `horadric cloud list`, `send`, `arm`,
   `disarm`, `run`, `runs` and `look`, and `quest add --cloud`.
3. **Stones.** `"cloud": true` on a stone, and the local clock skipping
   it. Together with step 2.
4. **The runner branch.** Sending before a local slot, the gap, the
   hold, the cap of 2, the `ls-remote` check.
5. **The quest UI.** The row, the reasons, the menu.
6. **The tome UI.** Arm, disarm, run now, the list with "as of".
   Together with step 5.
