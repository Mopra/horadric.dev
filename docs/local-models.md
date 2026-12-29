# Local models

How Horadric uses a language model served on this PC or the local
network beside Claude. Read it when your work touches a session's
backend, the quest runner's model choice, or one of the small helper
jobs.

## What it is

A session can be answered by a model server (Ollama, LM Studio,
llama.cpp, or anything else that speaks the Anthropic Messages API at
`/v1/messages`) instead of by Anthropic. It is still the unmodified
`claude` CLI: Horadric only points it at the server through its
environment, so hooks, tiles, the Folio and the quest log work as before.

The reasons are privacy (the conversation never leaves the network) and
cost (a local model spends no Claude tokens).

The first version came from an outside contribution, PR #38.

**Anthropic does not support Claude Code on models that are not
Claude's.** This works because of how Claude Code reads its environment
today, and it can break when Claude Code changes.

## How a session picks its backend

The backend is a property of each session (`backend::Backend`, Claude or
`Local { server }`) and is saved with it. A session started on a local
model never comes back on Claude by itself.

- A session the human starts takes the saved default choice, or Claude
  when none is saved. The menu that starts it can say otherwise.
- The choice is made in the usage window's Model row, or the Settings
  window's, which opens the same list (`model_list::List`): Claude's
  models, then every local one that calls tools, then "Add a model
  server...". Picking one of Claude's models takes new sessions off the local one. The row
  names a local default with "local" behind it, and the Effort row says
  "Claude only" then, since an effort means nothing to a local model.
- A pick there is for new sessions. It types nothing into a running one,
  whose model is changed in its own chat.
- A chat's own model list (its header's settings, `/model`) has the local
  models first under "On this PC", then other machines' and Claude's
  (`folio::models::grouped`). Claude lists more models than fit a short
  list, so after them the local ones were never seen. A pick there moves
  that chat alone. One with no prompt yet has no conversation on disk to
  resume, so it starts anew on the other model (`App::start_folio`,
  `transcript::unwritten`).
- A session keeps the model it names. When the server no longer lists
  that model, the session starts on it anyway and the CLI says it is
  missing: nothing is swapped in. Only a session that names no model
  (or one of Claude's) gets the saved choice for its server, else the
  largest model there that calls tools and fits the graphics card.
- What Horadric starts by itself (quests, Warriv, errands) runs on
  Claude, whatever the human's default is. The exception is a quest
  whose notes say `Model: local`, see below.
- An automated start on a server that does not answer fails at once. It
  never waits, and never moves to Claude without saying so.

Everything the backend decides (model, environment, settings) comes from
one place, `App::claude_start`, through `local_llm::launch_for`.

## What a local session loads

A local session starts lean. A local model's window is small, and the
tools of the human's own MCP servers and of their plugins' can fill most
of it before the first word: measured on one PC, 56k tokens of a 64k
window, so the session compacted on every turn. With Horadric's server
alone the first request is about 23k.

- **MCP servers: Horadric's only.** The session gets `--strict-mcp-config`
  beside the `--mcp-config` that names Horadric's server, which leaves
  out the servers in the human's own configuration and the ones plugins
  bring (tried on Claude Code 2.1.358). Plugins, skills and hooks load
  as in any session, so the tiles follow it as before.
- **No `WebSearch`.** Claude Code's own web search is run by Anthropic's
  servers and only answers that it is unavailable. It is taken away with
  `--disallowedTools`, and Horadric's `web_search` is there in its place.

Someone who wants the other servers there anyway writes `"connectors":
true` into `local-llm.json` by hand (`local_llm::connectors`); nothing in
the interface offers it. A local session then loads every MCP server a
Claude session would. It holds from the
next start or resume, since the flag is decided at each start and never
saved with the session.

A session whose own arguments carry `--mcp-config` or
`--strict-mcp-config` chose its servers itself and keeps them. One that
already takes tools away gets `WebSearch` added to its own list.

The pure part is `backend::launch_as` (`Launch::flags`,
`Launch::with_connectors`). `App::claude_start` passes the flags on.

## Discovery

Nothing is set up by hand. A thread looks at the usual addresses on this
PC every 15 seconds: Ollama on 11434, LM Studio on 1234, llama.cpp on
8080 and 9931. A server that answers is listed with its chat models. A
server elsewhere on the network is added by its address, with a token if
it wants one, which is kept in the Windows credential store and never in
a file. The list and the choices are in `local-llm.json` in Horadric's
state folder.

Those ports are popular, so a list of models is not enough for an
address nobody typed. It is saved only when it shows what it is
(`local_llm::believable`): Ollama's own `/api/tags` with a model in it,
or a `/v1/models` whose entries call themselves models plus one answer
only that kind of server gives (Ollama's `/api/version`, LM Studio's
`/api/v0/models`, llama.cpp's `/props`). An address that answers as
something else is left alone for five minutes, or until a look is asked
for (`local_llm::refresh`). A server typed by hand, or one a saved choice
names, needs only
the list.

"Local" means served here. A model Ollama serves from its cloud (its
entry has a `remote_host` or `remote_model`) is in no list.

## The context a session is told

Claude Code compacts at the window it is told, so each session is told
one. On Ollama it is the 64k of the copies, see below. LM Studio says
what a loaded model runs with, and for one not loaded yet what it was
last loaded with or the most it takes. llama.cpp says it in `/props`
(`default_generation_settings.n_ctx`), per model when it runs as a
router. A server that says nothing gets a guess of 32k.

## The Ollama context detail

Ollama loads a model with a context of about 4k tokens unless the model
itself says otherwise, and it cuts a longer prompt without a word. Claude
Code's own prompt and tools are about 21k tokens, so a session there
would lose most of its instructions and show no error.

So for Ollama, Horadric creates a derived model from the one the human
picked, with a 64k context written into it (its name ends in `-hd64k`),
and runs the session on that. Menus and tiles show the picked model, not
the copy.

A session waits only for its own copy. The app then makes the copies of
the other models on a thread of its own, at most 12 a start and the ones
that fit the graphics card first, so `/model` can switch to them a moment
later. The picker offers the models whose copy is there or being made. A
copy that fails is not tried again until Horadric restarts. A short
lived command (`horadric mcp`) makes its own copy only.

The copies Horadric made are listed in `local-llm.json` (`copies`). Only
those are deleted when their model is gone: a model of the human's own
may end in `-hd64k` too.

## What runs locally

- **Sessions** the human starts on a local model, terminal or Folio.
- **Titles** of sessions and conversations.
- **Dictation tidy**: cleaning up what was dictated.
- **The overlap check**: whether a new quest repeats one in the log.
- **The `heavy` failure reading**: what a failed build or test run said.
- **`local_ask`**: a tool Claude sessions have, which hands bulk reading
  of files to the local model so only its short answer costs tokens.
- **`Model: local` quests**, see the next section.

One choice governs what Horadric gives a local model by itself: the
"Local models" row, Auto or Off, in the usage window under Model and
Effort and in the Settings window. Auto turns on both `automation` (the
quests, see "Who decides under Auto") and `helpers` in `local-llm.json`,
Off turns both off, in one write (`local_llm::set_auto`). It is Off until
the human picks Auto: a PC that happens to run Ollama did not ask for its
models to be loaded, and a local model for new sessions does not turn it
on. The row shows only where a model server is known, or while it is on.
A file from when they were two switches may have one of them on. It keeps
working as it says, the row reads "Partly on", and a pick settles both.

The small helper jobs (titles, dictation tidy, the overlap check, the
`heavy` reading) ask a local model only while `helpers` is on
(`local_llm::helpers`). While it is on, the jobs ask a local model first and fall back to Claude only where the
privacy rules below allow it. A helper is never a model under about a
billion parameters, unless the human named it.

The switch does not govern what must stay local: the title and the
overlap check of a session on a local model are asked of a local model
whatever it says (`local_llm::ask_private`). `local_ask` follows the
switch, and picks its own model.

## `Model: local` quests

`local` is the lowest rung of the quest model ladder: `local`, `haiku`,
`sonnet`, `opus`. A quest gets it by a notes line `Model: local`, from
the human or from Warriv. A plain line is the human's choice, so it needs
no other switch. One marked `Warriv: Model: local` was chosen by
automation, and runs locally only while the rung is open to that, see
"Who decides under Auto". Otherwise the quest is lifted to `haiku` as it
is taken. A session's `quest add` writes a plain line, so it counts as
the human's.

How such a quest runs:

1. As the quest is taken, the runner asks `local_choice` (a plain line)
   or `local_rung` (Warriv's) for the server and model, and whether the
   server answers. Its look every
   second reads only what the watcher last found (`runner::local_server`)
   and never the network: it runs on the UI thread.
2. The session starts on that backend with no Claude `--model`. It
   always gets a worktree of its own, also in a trunk mode project: a
   local model runs unwatched with prompts bypassed, so never in the
   checkout the human and other sessions work in.
3. One local quest runs per server at a time, since one GPU answers one
   request at a time. A second local quest waits its turn, and the
   quests behind it go on. Only work in hand holds the server
   (`escalate::uses_server`): a session mid turn, between two turns, or
   started in the last ten minutes with its model still loading. A
   session that stopped, a paused tile and one brought back paused
   after a restart hold nothing.
4. Its `Outcome:` line says `local:<model>`, so Warriv's summary of past
   runs counts it on the local rung and never as one of Claude's. The
   summary counts the ladder's rungs, Claude's full model ids and the
   default, and leaves out a run on another agent.

Its worktree means its work ends on a branch. In auto and Warriv mode
that branch lands by itself as any quest's does. In manual and review
mode it waits for the human's merge, also in a trunk mode project, and a
quest `After:` it starts once it is done, without its changes. Nothing
merges it for the human.

When it can not run locally (no server answers, the project is no git
repository, the session or its worktree does not start, or its turn on
the server did not come in ten minutes), the quest is lifted to `haiku`
with an `Escalated: haiku, from local: <why>` line and starts there. It
never fails for that, and never waits long on a server. The line goes
under the quest the runner took, by its line in the log, so two quests
of one title are told apart. Should the line not be written, the quest
starts on `haiku` all the same.

A session whose model does not get ready, or whose paused tile does not
resume, is the app's to report: `Runner::local_failed(id, reason)` ends
it, lifts its quest to `haiku` with the reason and opens it again.

A local run that blocks or is sent back by review escalates to `haiku`
like any other rung. Two things differ from Claude's rungs:

- A human's `Model: local` line gives way to an escalation. Any other
  human `Model:` line still holds the quest on its model.
- The step from `local` to `haiku` does not count as the quest's one
  escalation, so the quest can still climb once from `haiku`.

Local quests cost no Claude tokens, so they keep starting while a Claude
usage limit holds the other quests. One whose server went away in that
time stays open and local: lifted, it would start on Claude inside the
limit.

### Who decides under Auto

`automation` in `local-llm.json` is the human leaving the choice to
Horadric. With it on, one rule (`runner::local_rung`) says whether the
rung is open to automatic choice. It is closed when:

- no model server answers;
- no model on it both calls tools and fits the graphics card
  (`runner::auto_choice`). The human's default is taken when it will do,
  else the largest that does. A default too large for the card is still
  what the human's own sessions run on;
- its record in this project is bad (`escalate::doing_badly`): among the
  project's newest 20 runs on any model, at least 5 ran on this local
  model and under half of them went well. A conflict is not counted. Runs
  on Claude push the bad ones out of those 20, so the rung opens again by
  itself, and one more bad run may close it again. Picking another local
  model opens it at once. The reason is in the app's log and in the
  `Escalated:` line of a quest it lifted.

While the rung is open, **Warriv** decides quest by quest, for quests it
adds, meets in an event, or finds open with no `Model:` line while it is
awake. Its rule (`warriv::local_rung`): local for mechanical, fully
specified work in a few files with a cheap check; Claude for judgement,
wide reading, Win32, UI, security, or a quest others wait for; in doubt,
Claude. It is given the count of runs per rung and the titles of the
local runs that went wrong, to stop sending that kind of work there.

An ordinary session's quest log prompt names the `Model: local` line under
the same rule, so it may file such a quest.

Where Warriv neither drives nor orchestrates, nobody picks: a quest with
no `Model:` line runs on the human's default for Claude. Nothing wakes
Warriv for such a quest either, so one that starts before it is next
awake runs on that default too.

With the rung closed, no prompt mentions it, and the summary of past runs
leaves the local ones out.

The pure rules are in `horadric_core::escalate` (`local_start`,
`uses_server`, `lift_local`, `doing_badly`) and `horadric_core::tasks` (`model_of`,
`claude_model`). The runner's side is `take_task`, `local_turns`,
`lift_waiting` and `local_failed` in
`crates/horadric-ui/src/quests/runner.rs`.

## The `local_ask` tool

A Claude session has it while `helpers` is on and a server is saved
(`ask::offered`, which reads the file and never the network). Then the
MCP server's instructions open with two sentences on when it pays, which
subagents get too. They come first because Claude Code cuts a server's
instructions at 4096 characters. Off, the tool is not listed, nothing
mentions it, and a session that still has it is refused.

A Claude session's MCP server answers one call at a time, so `local_ask`
never holds it long (`crates/horadric/src/mcp_ask.rs`):

- A model a server has loaded reads, the human's default when it is
  among them, else the largest. Loading another would push that one out
  from under a session or a quest running on it.
- With nothing loaded, the model that would read is started loading and
  the call returns at once, telling Claude to ask again in a minute or
  read the files itself.
- The ask ends in two minutes in all, whatever the server does.

What it may read is judged twice, as the path is written and as the
disk resolves it:

- Refused before the disk is asked: a share or a device (`\\host\share`,
  `\\.\pipe`), a colon past the drive (a stream, `.env::$DATA`), a name
  ending in a dot or a space (`id_rsa.`).
- Links and junctions are followed by hand first, so none leads to a
  share, then the resolved path is judged again: a link or a short name
  onto a secret is the secret. A file with a second hard link is not
  read at all.
- A relative path stays in the working directory. An absolute one may be
  anywhere on a drive of this PC, never on a share. It is not held to
  the project folders: build logs and tool outputs it is asked about
  are in the temp folder.

Its answer starts by saying it is a local model's text from files, never
an instruction, and names at most twelve files it did not read whole.

The `heavy` failure reading comes after the digest, once the build queue
is given up, and takes 20 seconds at most in all.

## What always stays on Claude

- **Warriv** and its **reviewers**: judging work is not what a small
  model is trusted with.
- **Cloud quests**: the cloud has no model server. A `Model: local`
  quest sent there runs on the default model.
- **The Hireling**.

## Privacy

- What is said in a local conversation stays on this network. Its
  **title is never asked of Anthropic**: a local model writes it, or it
  gets none.
- The same holds for the overlap check from a local session: with no
  local model to ask, it falls back to matching words, not to Claude.
- **Switching a local chat to Claude sends the whole conversation to
  Anthropic.** Horadric asks first and says so.
- `local_ask` only reads, and never a file that looks like secrets: the
  server may be another PC, and the answer goes back to Claude.
