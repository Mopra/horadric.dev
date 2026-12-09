# The cloud: work that runs while the PC is off

Decided by the human on 2026-12-09. Their PC is their only machine, so
when it is off only Claude's cloud is awake. They want two things: to
send a task to the cloud that runs whatever the PC's state, and a place
to schedule things such as daily security checks and PR reviews.

The core logic, the stones, the helper and the CLI are built, see the
steps at the end. The working answers below are the planner's and are
not yet confirmed by the human, and one question is open for them.

## The decision this reopens

Cloud session tiles were dropped on 2026-11-05 (lore #725, #676). This
reopens that on purpose, but narrower: **only work Horadric itself
sends, not a tile for every cloud session of the account.**

## What was found (Claude Code 2.1.334)

By experiment, the calls run for real on 2026-12-09:

- `claude --cloud` cannot start a session headless. It refuses `-p`,
  piped output and `--bg`, so it is not the base.
- The tool behind the `/schedule` skill is `RemoteTrigger`, and a
  headless `claude -p ... --output-format stream-json --verbose` can
  call it without the skill.
- Create, list, list_runs, get_run_log and update all worked through
  the helper. One probe trigger was created, fired, answered and was
  disabled. The cloud could clone the repository.
- There is no delete; that is on the web only. Get and run were not
  among the calls tried.
- **Claude Code refuses create, update and run without a yes.** It
  says: "Creating, changing or running a cloud scheduled task needs
  your approval: it runs Claude under your claude.ai account". Only a
  person's own yes or auto mode's review counts. Allow rules and hooks
  do not. The helper passes `--permission-mode auto` for those three,
  see the open question below.
- Each helper call is a full model turn: 5 to 10 seconds and 23k to 27k
  tokens when the helper is lean, against about 250k through the skill.
- Cloud runs are created with `clear_mcp_connections: true`: an
  unattended run gets none of the account's connectors.
- There is no CLI way to list cloud sessions or read their status
  beyond the runs of a trigger.

The shapes of the answers:

- List gives
  `{"data":[{id, name, cron_expression, run_once_at, enabled, ended_reason, last_fired_at, next_run_at, job_config, ...}], "has_more": false}`.
- Create takes a name, one of `cron_expression` (UTC, at least hourly)
  or `run_once_at`, and a job config with the environment, the git
  repository URL, the model and the prompt. It answers
  `{"outcome", "trigger": {...}}`, then text.
- `list_runs` gives `data[]` with `id` (`cse_...`), `status`,
  `worker_status`, `created_at` and `url`: a session id and a URL, but
  no branch name.
- `get_run_log` gives counts as JSON and the log as text in
  `tool_use_result.summary`.

Still unconfirmed:

- Which ref the cloud clones.
- The `claude/` branch naming. No run has pushed a branch yet.

## The shape

Both parts are one object, a trigger. A cloud quest is a trigger with
`run_once_at`, a schedule is one with a cron.

Because a call costs a model turn, calls happen only on the human's
action, on a send, and once when git shows a branch. Never on a timer
of seconds.

### The helper

`claude -p` kept lean, in `crates/horadric-hooks/src/cloud.rs`: tools
limited to ToolSearch and RemoteTrigger, a strict MCP config, no
session persistence, slash commands off, settings from the project and
local only, hooks and the account's connectors off, `HORADRIC_*`
stripped from the environment, a small model and a 90 second cap. For
create, update and
run it passes `--permission-mode auto`, since Claude Code takes nothing
less for them.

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
  back. `list_runs` gives the session id and its URL.

Not ready cases: no GitHub remote, unpushed commits, usage full, a CLI
too old. The quest stays open and its row says why.

### Schedules

In the tome beside errands: a stone with `"every"` and `"cloud": true`.
The local clock skips cloud stones.

- One prompt step, at least hourly.
- Arming creates the trigger and keeps its id. Disarm disables it. Run
  now runs it. All three are the tome's, not the CLI's: the armed
  errands live in the running app, and arming is the human's yes.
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

## Open for the human

- **May Horadric pass `--permission-mode auto` by itself?** Create,
  update and run are refused without a person's yes or auto mode's
  review. The helper passes auto mode today so the commands work at
  all. Whether Horadric may do that unasked, for a quest the runner
  sends or a schedule the human armed, is not decided.

## Weak points

- **A model is the courier.** The echo check catches a changed body; it
  costs a turn every time all the same.
- **Every create, update and run rests on auto mode's review.** If
  that review says no, or the open question above is answered no,
  nothing is sent unattended.
- **A cloud run has no connectors.** A schedule that needs Slack, mail
  or any other of the account's connectors cannot do its work there.
- **Which ref the cloud clones is unconfirmed.**
- **One-off triggers cannot be deleted from Horadric.** They pile up in
  the web list. They are named `horadric: <title>` so they can be pruned
  there.
- **The cloud sees only GitHub's copy.** Unpushed work is invisible to
  it.
- **The sandbox is Linux**, so no Win32 work can be done or checked
  there.
- **The `claude/` branch naming is unconfirmed.** The outcome check
  rests on it, and `list_runs` names no branch to fall back on.
- **Cron is UTC.** A schedule drifts an hour at daylight saving.

## Steps

1. **Core logic.** Built (b647a321). `crates/horadric-core/src/cloud.rs`,
   tested, no new dependency.
2. **The helper and the CLI.** Built (e81c6aee, 5248ab62).
   `horadric cloud list`, `send`, `look`, `runs`, `stop` and `probe`,
   and `quest add --cloud`. Arm, disarm and run now are not commands,
   they come with step 6.
3. **Stones.** Built (53c33da6). `"cloud": true` on a stone, and the
   local clock skipping it.
4. **The runner branch.** In progress. Sending before a local slot, the
   gap, the hold, the cap of 2, the `ls-remote` check.
5. **The quest UI.** Not started. The row, the reasons, the menu.
6. **The tome UI.** Not started. Arm, disarm, run now, the list with
   "as of". Together with step 5.
