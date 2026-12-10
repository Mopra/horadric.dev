# The cloud: work that runs while the PC is off

Decided by the human on 2026-12-09. Their PC is their only machine, so
when it is off only Claude's cloud is awake. They want two things: to
send a task to the cloud that runs whatever the PC's state, and a place
to schedule things such as daily security checks and PR reviews. Since
2026-12-10 a bot on their VPS is planned, see [the bot](bot.md); cloud
quests stay as they are.

The core logic, the stones, the helper, the CLI, the runner branch, the
quest UI and the tome UI are built, see the steps at the end. The human
answered the open questions on 2026-12-10, see "Decided on 2026-12-10"
below. One working answer is the planner's still, and one question is
open for them.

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
  see the question open for the human below.
- Each helper call is a full model turn: 5 to 10 seconds and 23k to 27k
  tokens when the helper is lean, against about 250k through the skill.
- Cloud runs are created with `clear_mcp_connections: true`: an
  unattended run gets none of the account's connectors.
- There is no CLI way to list cloud sessions or read their status
  beyond the runs of a trigger.

The shapes of the answers:

- List gives
  `{"data":[{id, name, created_at, cron_expression, run_once_at, enabled, ended_reason, last_fired_at, next_run_at, job_config, ...}], "has_more": false}`.
  The repository is in
  `job_config.ccr.session_context.sources[].git_repository.url`. How a
  next page is asked for when `has_more` is true is not known.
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

### Whose trigger it is

Every project of the account names its triggers alike, as
`horadric: <title>`, so the name says nothing of the project. **A
trigger is a project's own only when it has that name and clones the
project's repository.** The two URLs are compared whatever way each is
written: in any case, with `.git` or a slash at the end, over https or
ssh. A trigger that names no repository is nobody's.

Nothing is adopted, stopped or shown as a project's own by its name
alone. By the name alone a stuck quest "Daily check" in one project
could adopt the armed schedule "Daily check" of another, and taking the
quest back would have turned that schedule off.

### A list that is not whole

A list is one call and one page. How the next page is asked for is not
known, and a guessed argument would be a call nobody asked for, so
there is no paging. The answer's `has_more` says whether the page is
all there is, and a flag that is missing or does not read counts as
more.

**From a list that is not whole, nothing is concluded from what is
missing.** No row or command says "not made" and none advises
`unsend`. They say the list is too long to be sure and point to
claude.ai/code/routines. What is on the page that was read is still
found and used.

### The helper

`claude -p` kept lean, in `crates/horadric-hooks/src/cloud.rs`: tools
limited to ToolSearch and RemoteTrigger, a strict MCP config, no
session persistence, slash commands off, settings from the project and
local only, hooks and the account's connectors off, `HORADRIC_*`
stripped from the environment and a small model. For create, update and
run it passes `--permission-mode auto`, since Claude Code takes nothing
less for them.

A model is the courier, so it is not trusted to carry the body right.

- **Exactly one tool call, as asked, or the answer is not believed.**
  The prompt carries the exact JSON input in a fenced block and says it
  is data, not an instruction. The stream must then show that one call
  of the tool, field for field, and no other call of it before or
  after. Loading the tool with ToolSearch is the one other call
  allowed. The last call alone proves nothing: a misled helper could
  change another trigger first and then make the call asked for.
- **Only a create's own answer is ever disabled.** When a create run
  did not make the one call asked for, the triggers its own create was
  answered with, under the name asked for, are disabled. Nothing else
  is touched: a trigger the helper listed, ran or changed is the
  human's own, and the error names the calls so they can look.
- **Every process has a time limit.** The helper is stopped after 90
  seconds, with everything it started. Git gets 30 seconds to list
  branches and 120 to fetch one, and never asks for a login or a
  passphrase.
- **The run time is set 5 minutes ahead, right before the call.** The
  cloud refuses a time that has passed when the call arrives, and a
  time taken before the list for the environment has.
- **A failed create says whether it is certain that nothing was made.**
  Certain: the cloud was never asked, said no, or what it made was
  disabled. Anything else may have made a run.

### A cloud quest

- **Marked by a notes line `Runs: cloud`**, from
  `horadric quest add --cloud` or written by hand.
- **Sent on the human's click only** (decided 2026-12-10). A click on
  the open quest sends it, in every mode. Auto and review pass a cloud
  quest by as Warriv's mode does, and it never gets a session here. The
  runner's own send is kept in the code behind one constant,
  `SENDS_ALONE`, which is false and stays so. One send at a time, and
  at most 2 are out per project, those being sent among them.
- **Stored in the quest file** as
  `[!] Title {on outside: cloud trig_x} {since:}` plus a note
  `Cloud: trig_x sent <utc> branch claude/<slug>`.
- **Written down before the cloud is asked.** See the write ahead
  below.
- **The outcome comes from git.**
  `git ls-remote --heads origin "claude/*"` every 5 minutes while quests
  are out. On a hit the branch is fetched and the quest reads "Needs
  you" with `{you: Review claude/<slug>}`. Nothing lands by itself.
- **The runs of a quest are asked for once.** When its branch comes,
  one `list_runs` gives the session. That is once per quest in a run of
  the app, whatever follows. If the log cannot be written then, one
  toast says so, and every later look tries the write again with what
  the cloud already said, at no turn.
- **Silence.** After 6 hours with no branch, one toast. Never a resend.
- **The menu**: ask the cloud (the runs and the run log), open in the
  browser, teleport and follow up when a session id is known, take it
  back. `list_runs` gives the session id and its URL.

Not ready cases: no GitHub remote, unpushed commits, usage full, a CLI
too old. The quest stays open and its row says why.

### The write ahead

A create starts an unattended run under the human's account, cannot be
deleted from here, and its answer can be lost. So the rule is: **one
quest never makes more than one trigger, whatever fails.** This project
once started 167 processes in a minute from a loop that did not know it
had already started one.

What holds the rule is the quest file, not the app's memory, which a
restart empties. The app and `horadric cloud send` do the same, in this
order:

1. Under the log's lock: check that fewer than 2 are out and that no
   quest holds the branch, then write the quest as
   `[!] Title {on outside: cloud sending} {since:}` with the note
   `Cloud: sending <utc> branch claude/<slug>`. Read the file back. If
   the write or the read back fails, the cloud is not asked, the toast
   says the real reason, and the runner does not try that quest again
   in this run.
2. Check what must hold: the CLI, the GitHub remote, nothing unpushed,
   the branch not on GitHub yet, the environment. On a refusal the
   quest is opened again.
3. Ask the cloud, once.
4. On an answer, write the trigger's id in place of `sending`. When it
   is certain that nothing was made, open the quest again. On any other
   error, or no answer at all, leave it as `sending`.

The quest can be open again by the time the answer comes: a stale copy
of the log written over the file, `horadric cloud unsend`, or "It was
not sent". The trigger is there all the same, and a click on the open
quest would make a second. So step 4 has two more rules:

- **A trigger that was made is written on the open quest of that title
  marked for the cloud, when none is `sending`.** The quest is then out
  as that trigger.
- **When the log holds neither, the trigger just made is turned off**,
  and a toast says so. It is the one trigger the create's own answer
  named, and no other. Nothing would ever have looked for its branch.

And a quest is not opened while its create may still land:

- "It was sent" and "It was not sent" do nothing but say so while the
  send of that quest is still at work in the app.
- `horadric cloud unsend` refuses a quest that is `sending` and not yet
  stuck. `--force` opens it all the same.

A quest that reads `sending` is never sent, by the runner, a click or
the CLI: only an open quest is. So closing the app in the middle of a
send, a crash, a lost answer or a log that cannot be written after the
create all end the same way, with the quest left as `sending` and no
second run. If the log cannot be marked after a create that worked, the
toast names the trigger's id so it can be adopted.

### Stuck

A quest still `sending` after 10 minutes is stuck. The create may have
happened or not, and only a person can tell which, by looking in the
cloud. Its row reads "stuck", its tile waits on the human, and the
folded quests chevron counts it.

- **"It was sent"** on its row or tile asks the cloud's list once. The
  quest is out as a trigger only when exactly one fits, by the rule
  below. If none or several fit, a toast says so and why, and points to
  `horadric cloud adopt "title" <trig id>`.
- **"It was not sent"** opens the quest again, as
  `horadric cloud unsend "title"` does. This is the human's word: if a
  run was made after all, the next send makes a second.
- `horadric cloud list` names each stuck quest and the trigger that
  fits it, or says why those of its name do not. If its branch shows up
  on GitHub it comes back like any other.

**A quest adopts a trigger only when all of this holds:**

- it is the project's own, by its name and its repository;
- its name is the quest's, `horadric: <title>`;
- it fires once, with `run_once_at`. Never a cron;
- it was made, or is set to run, within 30 minutes after the quest was
  written down as `sending`. An earlier send of the same title, taken
  back since, does not fit.

`horadric cloud adopt "title" <trig id>` checks the id it is given
against the cloud's list by the same rule, and refuses with what does
not match. `--force` takes the id on the human's word and asks the
cloud nothing.

`horadric cloud stop "title"` stops only the trigger this project's own
quest log keeps for that quest, and `runs "title"` reads only that one.
Neither looks a trigger up by name in the cloud. Any other trigger is
named by its id, `trig_...`.

### Schedules

In the tome beside errands: a stone with `"every"` and `"cloud": true`.
The local clock skips cloud stones.

- One prompt step, at least hourly.
- Arming creates the trigger and keeps its id. Disarm disables it. Run
  now runs it. All three are the tome's, not the CLI's: the armed
  errands live in the running app, and arming is the human's yes.
- Listed only when the tome opens, with "as of" beside it.
- Only Horadric's own triggers are shown.
- **Ours by name and repository, and only a cron.** A stone claims a
  trigger named `horadric: <label>` that clones the project's
  repository and has a cron. A one off of the same name is a quest's
  and is never a stone's. While the repository is not known, nothing is
  adopted, shown as a stray or switched off.
- **A switch off is never held by the usage hold.** At 90 % of a limit
  no call that spends is made, but a switch off is what stops the
  spending. It is written down as owed before the cloud is asked, and
  the stone reads "Still on" until the answer to that one switch off
  says it is off. It is tried again when a tome opens and when the app
  starts, never from a timer.
- **A list that is not whole drops and settles nothing.** A stone whose
  trigger is missing from it stays armed, an owed switch off stays
  owed, and an arming record is not cleared. What is on the page is
  still used.
- **Gone or changed only after 60 seconds over two reads.** A stone is
  disarmed for being removed, or for other steps or another clock, once
  the config has said so for 60 seconds without a break, on two reads
  at least. A config that is missing or does not read disarms nothing:
  a stash, a checkout or a save caught in the middle is not the human
  taking the stone away.
- **Arming has a durable record.** That a schedule is asked for is
  written to `cloud-stones.json` before the cloud is asked, and struck
  only on a certain answer. While it stands the stone cannot be armed
  again, in this run or the next, so a stone is never armed twice. With
  the answer lost it reads "Unsure" until a list settles it: the one
  schedule found is adopted, or a whole list made late enough shows
  none.
- **The durable file is written by rename**, beside itself and then
  moved in place, so a crash leaves the old one whole. One that does
  not read is set aside as `cloud-stones.bad.json`, and the human is
  told once that owed switch offs may be forgotten.
- **The human's own word, where the cloud cannot settle it.** A stone
  that reads "Still on" offers "I switched it off myself", on its menu
  and in the header's "Still on in the cloud" list. One that reads
  "Unsure" offers "It was not armed". Each asks once, names
  claude.ai/code/routines as where to check, and then forgets the owed
  id or the record with no call to the cloud. Neither does anything
  while the switch off or the create it is about is still on its way.
- **Closing a project switches nothing off by itself.** Closing a
  project in Horadric is not wanting its schedules gone, so the close
  asks. Where the project has armed cloud stones, owed switch offs or
  an arming record, the question before the close (the one that asks
  about its running sessions, shown here even when none runs) says how
  many schedules keep running in Claude's cloud after the close, and
  their labels as "Armed", "Maybe armed" and "Disarmed and still on".
  It offers to leave them running, to switch them off, or to cancel.
  Leaving them running is the button Enter presses, and nothing is
  switched off on any other answer. Switching off goes the way of any
  disarm: an armed stone is disarmed and its schedule owed and tried
  again until the cloud says it is off, an owed one is tried again,
  and for a maybe armed one the cloud is listed to find what was made.
  Nothing is forgotten either way: what is armed, owed and unsure is
  kept, so the project shows it again when it is opened, and until
  then every tome's header lists it, each armed stone with "Switch
  off". The wording is `Left::asked` in `cloud_stones.rs`. The toast
  that said this after the close is gone: "Close project" in the tile
  menu is the one way a project is closed, and it always asks. A town
  is not closed by it, only its sessions are ended. A project whose
  tile goes with its last session is not closed either and is asked
  nothing: its armed stones show in every tome's header.
- **A cloud schedule keeps firing through a Warriv stop.** Stopping
  Warriv stops what runs on this PC. The cloud's schedules are the
  account's and fire until they are switched off.
- **The dev and the installed Horadric share the account and the
  repository.** Neither can tell the other's schedules from its own
  strays, so each lists what the other armed as running with no stone
  here. Switching a stray off asks first and says so.
- Results: not built. The plan was that `claude/` heads no quest claims
  become blocked "Review" quests. Today only `horadric cloud look`
  names them, as "No quest's", and the app does nothing with them.

## Decided on 2026-12-10

The human's answers. Do not reopen them without asking.

- **Sending a cloud quest is click only, in every mode.** Horadric
  does not create cloud runs by itself: the runner never sends one in
  auto or review mode. `SENDS_ALONE` in
  `crates/horadric-ui/src/quests/cloud.rs` stays false. Arming a stone
  is the human's click as well.
- **A cloud branch never lands by itself.**
- **One trigger per quest**, held by the write ahead.
- **Horadric never pushes for the human.**
- **A cloud run gets none of the account's connectors.**

## Working answers, not yet confirmed

The planner's recommendation. The human has not said yes to it.

- Schedules are a switch on a tome stone.

## Open for the human

- **May Horadric pass `--permission-mode auto` by itself?** Create,
  update and run are refused without a person's yes or auto mode's
  review. The helper passes auto mode today so the commands work at
  all. Whether Horadric may do that unasked is not decided. Every
  create follows a click by the human, and since 2026-12-10 that is
  settled: arming a stone is their yes, and a quest is sent on their
  click only.

## Weak points

- **A model is the courier.** The check for one call as asked catches
  a changed body and a call too many; it costs a turn every time all
  the same.
- **A lost answer needs a person.** Nothing here can tell a create
  that never arrived from one whose answer was lost, so a stuck quest
  waits until the human has looked. The price of never sending twice.
- **The 30 minutes are a guess.** A quest sent, taken back and sent
  again under the same title within the half hour has two triggers that
  fit, and the human picks with `adopt`.
- **Lists are not paged.** One-off triggers cannot be deleted from here
  and pile up in the account's list, so one day it is longer than a
  page. From then on a trigger on a later page is not found: "It was
  sent" and `adopt` say the list is too long to be sure, and the human
  looks at claude.ai/code/routines and uses `adopt --force`. Pruning
  old triggers on the web brings the list back to one page.
- **The word of the human is not checked.** "I switched it off myself"
  and "It was not armed" ask the cloud nothing. If the schedule is on
  after all, it fires with nothing here that says so, unless a list
  shows it as a stray.
- **Only a close by the menu asks about the cloud.** A project whose
  tile goes with its last session leaves its schedules running with no
  question, and what says so is the list in every tome's header.
- **Every create, update and run rests on auto mode's review.** If
  that review says no, or the open question above is answered no,
  nothing is created, changed or run from here.
- **A cloud run has no connectors**, as decided. A schedule that needs
  Slack, mail or any other of the account's connectors cannot do its
  work there.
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
2. **The helper and the CLI.** Built (e81c6aee, 5248ab62), hardened
   (3de90716, 04a948a7, b20345d3). `horadric cloud list`, `send`,
   `look`, `runs`, `stop`, `adopt`, `unsend` and `probe`, and
   `quest add --cloud`. Arm, disarm and run now are not commands, they
   are the tome's, step 6.
3. **Stones.** Built (53c33da6). `"cloud": true` on a stone, and the
   local clock skipping it.
4. **The runner branch.** Built (aa6b1970), then the write ahead and
   click only sending. The cap of 2, the `ls-remote` check, the stuck
   state.
5. **The quest UI.** Built (b8bbbfcf). The row, the reasons, the menu,
   the tile, and "It was sent" and "It was not sent" for a stuck quest.
6. **The tome UI.** Built (eb1a9154, ed094397), hardened (1825197d,
   090fd1aa, 75265987). Arming, disarming, run now, and the list with
   "as of" when a tome opens.
7. **Unclaimed branches as Review quests.** Not built, see Schedules.
