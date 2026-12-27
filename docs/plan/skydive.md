# The Hireling: a helper on your own screen that you talk to

Asked for on 2026-12-15. Something always on screen that the human can
talk or type to at any moment, and that does what they ask on their own
PC, live, where they watch it. The inspiration is ChatGPT's Skydive
([its page](https://learn.chatgpt.com/docs/features/skydive)), which
watches the screen as video, listens all the time, acts while you talk,
stops when you move the mouse and stops everything at Esc twice.

The name: in Diablo II a hireling walks beside you and acts on your
word. That is this feature. The window on screen is the orb.

Built in code on 2026-12-15, steps 0 to 3 and 5 to 10, and joined end
to end; none of it has been tried on screen yet and no experiment has
run, so no pass below is claimed. Each step says what is built. The file
is named after the inspiration so it is easy to find; the feature is the
Hireling everywhere else.

On 2026-12-20 eleven changes were built in code after a look at two
open source clones of Skydive (see What came of the two clones). They
reverse three decisions below, each struck through where it stood. None
of it has been tried on screen yet either.

## Decided

On 2026-12-15, by the human:

- **The human's own screen is the default.** The Hireling works through
  takeover's engine ([takeover](takeover.md)), in the programs the human
  has open. This reverses, for the Hireling only, the rule in
  [computer use](computer-use.md) that the desk is the default. The desk
  stays the choice for "work while I keep using my PC".
- **Speed is the feature.** Skydive feels live. A Horadric that takes
  20 seconds to click a button is not this feature, however correct. So
  the plan is built round measured time, and each idea to win time comes
  with the experiment that proves it.

Also on 2026-12-15, the human's answers to the open questions:

- **No glide.** Actions must feel almost instant. The Hireling acts at
  once, ~~with no mark or flash at the target (since "No overlay for the
  Hireling" below)~~ with its rune flashed at the target alongside the
  action, never before it (2026-12-20, see below). See Control and
  safety for what keeps it safe, and Order and gates for what must hold
  before the glide goes.
- **Two models.** A fast model wherever it makes sense (the talker, the
  work beside the reflexes), a stronger one for hard tasks (the doer).
  Step 11 measures which fast model.
- **A faster speech model.** A new dependency for it is approved:
  Parakeet TDT 0.6B v3 on ONNX Runtime (see step 9).
- **The name stays.** The Hireling, and the orb for its window.

Also on 2026-12-15, after a review found the safety too thin for a
helper with no glide:

- ~~**What commits always asks first.**~~ Replaced the same day, see
  below. It said that send, pay, buy, submit, post, publish and the
  like are asked before they happen, every time.
- **The Hireling has no Bypass.** Bypass leans on the glide: what it
  lets through is held as long as a glide so Esc can stop it. With no
  glide there is nothing to hold it by. Nor is there anything for one to
  skip: the Hireling is asked nothing (2026-12-21, below).
- **No programs that run as administrator, unless switched on.** The
  Hireling refuses them unless `hireling_elevated` is on (Settings,
  Hireling, "Work in programs running as administrator", off by
  default). The elevated helper now has a stop of its own (its own
  hooks, built 2026-12-15); the human turns the setting on once it has
  been tried on a real program. Control and safety has the experiment.
- **The orb always listens while it is up, unless muted** (2026-12-15,
  "When I open the Hireling, it should just always listen unless I
  mute"). The chord puts the orb up listening or away; holding it to
  talk is gone. This brings open mic forward from later.
- **The Hireling gives the human time to think** (2026-12-15, after
  real use: "The Hireling is interrupting too fast and the user doesn't
  get a second to think"). How finished the words sound sets the pause,
  between a floor for a plain command or answer and a ceiling for a
  sentence cut on "and" or "um"; "wait" or "let me think" alone holds
  the turn and is never said; speech that starts again within 1.5 s of
  a sentence joins it before the Hireling answers. Settings, Hireling,
  "Wait before answering": Short (the old pauses), Normal, Long. See
  step 9.
- **The orb is one cube** (2026-12-15, "just a single awesome
  animated cube, no background, floating in space with smoke or fog,
  as little text and as little fluff as possible"). The dark panel
  with its stone, pills, cross, field and Yes and No is gone: a click
  mutes, a drag moves, a right click has the rest, the chord again
  types. See The orb.
- **The orb opens at the bottom middle of the primary screen**
  (2026-12-15). Not on the monitor of the window in front, not in a
  corner: one fixed place until the human drags it. After a drag it
  opens where it was last left, one place for all monitors; if that
  monitor is gone, back to the bottom middle of the primary. A place
  per monitor saved before this came from a drag and is kept, the
  primary's first.
- **No overlay for the Hireling** (2026-12-15). When the Hireling uses
  takeover, the talker, the doer or a reflex, nothing of the overlay
  shows: no light round the screens, no Thinking plate, ~~no rune or
  flash at the target,~~ no toast. The cube turning to Acting and
  snapping a quarter turn per action, with its one line, is its whole
  face, and the overlay on top of it was noise. Ordinary sessions keep
  the overlay as it was; with one at work beside the Hireling it shows
  only that session. The stops stay: touch, Esc twice, the talk chord
  and the tray's Takeover Off. Reversed for the mark alone on
  2026-12-20: the rune flashes at the target, see below.

Also on 2026-12-15, after the human tried it on their real desktop,
reversing three decisions above: "If I'm using the Hireling to command,
it should bypass everything because I'm the one that's telling the AI
agent what to do. It should be approved immediately with no extra
steps."

- **The human's command is the approval.** Commanding the Hireling is
  frictionless: nothing it was told to do waits for a click.
- **No per program question** (replaces "the first time in a program
  it asks"). A Hireling call for a program, the talker's or the doer's,
  is granted Operate at once (`App::hireling_grant` in
  `crates/horadric-ui/src/takeover.rs`), logged once in `takeover.log`.
  Ordinary sessions keep their questions exactly. The tray's Takeover
  "Off" still takes the Hireling's hands away.
- ~~**No risky question by default**~~ (replaced "what commits always
  asks first"). It was a setting, "Ask before risky actions". Replaced on
  2026-12-20 by a floor, and both taken out on 2026-12-21, see below.
- **No Bypass needed.** The Hireling has none and needs none: with
  nothing asked there is nothing for one to skip.
- **Instant actions on by default** (`hireling_instant`, also for a
  state file that never set it), with the Settings switch kept.

What still stops it is under 2026-12-21 below, and in full in Control
and safety.

Also on 2026-12-15, after the human saw the Hireling come up as a tile:
"The Hireling is something that sits on top of everything, almost like
Tristram. It should be able to work in all projects if I want to. I
should even be able to use it to work inside Horadric. It is not good
that it isolates itself, sessions inside its own tile and project."

- **No tile, no project** (2026-12-15). The talker and the doer belong
  to the orb: no tile, no cluster, no pane on the stage unless asked, no
  recent project, no count, no quest runner, no notification, no saved
  session. The `hireling` folder stays its home, its memory and rules,
  and the app still knows its sessions by it. The orb's Show puts the
  one at work on the stage when the human wants to look. See Whose
  session it is.
- **It works in every project** (2026-12-15). It acts for whichever
  project the human names or has on the stage, through a few Horadric
  tools: list the projects and their sessions, show one on the stage,
  start a session in a project with a task, send a session a message,
  add a quest to a project's log. Work inside a project's code goes to
  a session of that project, never to the Hireling, which has no shell.
  Each sentence carries what the stage shows, so "this project" and
  "this session" mean something.
- **It works in all of Horadric as the human does** (2026-12-20,
  replaces the 2026-12-15 rules that kept its own orb, Settings and
  every window where Horadric asks the human out of its reach). In the
  human's words: "Hireling needs to be able to do EVERYTHING. The
  Hireling is basically me, using the Hireling as an interface like a
  mouse or keyboard. So treat it exactly as if it was actually me." It
  reads and operates the tiles, the stage, the Folios, the orb, Settings
  and Horadric's questions, starts Horadric's programs, and the elevated
  helper binds to Horadric too. No guard is kept. It prefers its
  Horadric tools to clicking where both would do.

On 2026-12-16, after the human heard the catalogue's male and unlabelled
voices:

- **The Hireling's voice is The Thing Under the Stairs** (2026-12-16,
  "honestly this is the best one"). One of Gradium's character voices,
  first in Settings and the default; Vyrmathrax the Ancient, also liked,
  is second. Both are pinned from the same ONNX commit as the other six.
  A user who never picked a voice follows the new default; one who
  picked Hadley keeps it. It is about a tenth slower than Hadley a
  sentence, from longer pauses at commas (see step 9).

On 2026-12-21, the human, after the Hireling had been stopped, refused
or made to ask once too often:

- **No rule stops the Hireling.** It is the human, using it like a mouse
  or keyboard. It is never stopped, refused, held up or asked to confirm
  because of a rule. This took out the question on the orb, the
  `hireling_ask` setting with its floor (an old state file's value is
  read over), the pause at a touch, the refusal to act without its
  watch, the talker's and the doer's tool lists, and one session per
  program where the Hireling is the one asking. Every other session
  keeps each of these.
- **What stays.** The human's own stops (Esc twice, the talk chord,
  "stop", the phone's Stop, takeover off in the tray), facts (a thing
  that is not there, a locked PC), rails against a runaway (the doer
  starts at most 4 times in 10 minutes, and takes at most 25 tasks since
  the human last said anything), and the switch for programs that run as
  administrator with the elevated helper's own questions. That helper
  can not tell who calls it, so taking the caller's word would give any
  program of the user administrator rights.
- **The app says who the Hireling is.** It knows by the session's
  folder. A session that sets `HORADRIC_HIRELING` for itself is judged
  and asked as any other session.
- **The risk, accepted.** A hostile page or an overheard video can make
  it act as the human, deleting and sending included. That text it reads
  is information and no order is in its prompt, and no check holds it.

On 2026-12-20, after the human looked at two open source clones of
Skydive and said that every earlier decision about the Hireling is open
if a better method makes the experience better:

- ~~**The floor is the default**~~ (2026-12-20). The orb asked before a
  pay, a delete, a send or a run the human's own sentence did not
  command. Taken out on 2026-12-21, see above.
- **Where a sentence came from is kept** (2026-12-20). Each sentence is
  typed, spoken in quiet, or spoken over output: the PC's own speakers
  sounded under it. Since 2026-12-21 it decides nothing and is only in
  the trace.
- **Plain clicks go by a UI Automation pattern where the element offers
  one** (2026-12-20). This reverses, under a containment, the
  2026-11-16 "do not bring invoke back for clicks". A plain left click
  on a checkbox, a radio button, a tab or a row goes by toggle, select
  or expand: no input sent, no pointer borrowed, no window brought
  forward, so the human keeps working. The containment: the engine
  never calls the pattern itself. A throwaway child process does, ended
  after a second, so a program that holds the call behind a modal
  dialog holds that process and not the engine's own UI Automation,
  which was why invoke went. Invoke (buttons, links) is built but stays
  behind `HORADRIC_HIRELING_INVOKE=1` until it is tried on screen on a
  button that opens a modal dialog. Such an action does not wait for the
  human's touch, since it takes neither the mouse nor the keys; every
  hard stop still stops it.
- **The rune flashes where the action lands** (2026-12-20, reverses "no
  rune or flash at the target" in "No overlay for the Hireling", for
  the mark only). With nothing shown the human saw no aim, so a wrong
  click was found only by what it did. The rune alone is painted at the
  point, after the call is answered, so the action is never delayed. No
  frame, plate, name, toast or travel came back, and a call with no
  point (a key press) shows nothing.
- **The human may speak over the voice on a headset** (2026-12-20). The
  microphone was deaf while the voice spoke, so nobody could interrupt
  it. With the output on a headset or headphones there is no echo, so
  it stays open, and speech over the voice cuts it at once. On speakers
  it stays deaf, see What came of the two clones.
- **The Hireling thinks during the pause** (2026-12-20). A sentence goes
  to the talker about 300 ms after its last word, while the pause that
  gives the human time to think still runs. That pause stands as
  decided on 2026-12-15: nothing is shown, said or done until it ends
  on the same words.
- **Push to talk is the default, and the Hireling is always ready**
  (2026-12-20, "I'd like Hireling to be always on and just be able to
  press a button to speak to it always, no matter what program or game
  I'm in"). Replaces "the orb always listens while it is up" as the
  default; the open mic stays as Settings, Hireling, Talk with. Why:
  a held key says exactly when the sentence starts and ends, so no
  pause is scored or waited out (the fastest path there is), nothing
  is heard unasked, a video's words are never taken while the key is
  up, and it works over a game, where an open mic hears the game.
  The key is watched by low level hooks, not a registered hotkey,
  which many games never let through. See Push to talk.
- **The Hireling has no open or closed** (2026-12-20, "always open,
  always on by default, but to speak to it you do push to talk"). The
  talk key works from the start whether the cube is up or not; the
  Always ready switch and its saved `hireling_always_on` are gone, and
  a state file that said off is ignored. The cube coming and going
  (the chord, Hide) is only whether it is seen. What stays: the mute,
  since a microphone the human can not shut is a privacy hole, and the
  open mic as Talk with, where the cube up still means listening.

## What done feels like

The human taps a chord and says "reply that Thursday works". At the
pause after their last word the orb lights a rune
and shows "On it", from Horadric itself, before any model has answered.
The mail opens, the text goes in, and Send is pressed: the human said
reply, which is the approval. They nudge the mouse and it stops at
once, saying where it was.

Targets, honest ones. "After speech" is from the pause that ends the
sentence (traced as `speech.end`) to the event.

| What | Target | Today (estimated) |
|---|---|---|
| Something visible on the orb | under 0.2 s after speech | nothing until a session exists |
| "On it", spoken by Horadric without the model | first audio under 1 s after speech | no speech out at all |
| The talker's own first line, first audio | under 3 s after speech | no speech out at all |
| A simple harmless command ("click Reply") acted on, by reflex | under 1 s after speech | 13 to 30 s |
| A simple command that needs the model | under 4 s after speech | 13 to 30 s |
| A step of a longer task, averaged | under 2 s per action | 6 to 12 s per action |
| Stop after the human touches mouse or keys | no input sent later than 50 ms after the touch | held Esc only, 0.6 s |

"Click Send" is a simple command like any other: nothing is asked.

The 1 second reflex target needs the glide gone. With today's 2 second
glide nothing on the human's screen can be under 2 seconds, so the
Hireling has none (decided, see Control and safety).

Why these and not lower: a Claude round trip is about 1 to 3 seconds
even warm, and Skydive's own figures are not published. So nothing that
waits for the model is promised under a second: the early "On it" is
said locally, and a reflex that does not ask the model is the only way
to act under a second, for simple harmless commands only. Everything
else aims at fewer trips, not faster ones.

## Where the time goes today

Read off the code on 2026-12-15, not measured (step 0 measures it). The
example is "click Reply" spoken through Ctrl+Alt+G, the companion's
take-over key, which is the nearest thing built.

| Stage | Today | Where | Target | Step |
|---|---|---|---|---|
| Whisper's tail after release | 0.3 to 1 s | `speech.rs` in `horadric-memory`, `dictate.rs` | 0.1 to 0.4 s | 9 |
| Starting `claude` for the sentence | 2 to 5 s, every sentence | `App::companion_start` in `drive.rs` | 0, kept warm | 1 |
| Trail in the first prompt | up to 16,000 characters | `TAKEN_CHARS` in `companion/takeover.rs` | the front window only | 1, 8 |
| Model round trips | 3 to 4 trips of 2 to 5 s: windows, snapshot, click, reply. 8 to 20 s | the model | 1 trip, or none | 7, 8, 10, 11 |
| `horadric mcp` hop and local posts | under 5 ms | `takeover.rs` | same | |
| Snapshot | 50 to 500 ms, 1 to 3 s in heavy programs, 2k to 17k tokens, never a diff | `Snap`, `walk`, `node_line` | prefetched, a diff of under 1k tokens | 8 |
| Click by name | FindAllBuildCache 0.1 to 1 s | `takeover.rs` | from the kept model, under 50 ms | 8 |
| The glide | 2 s every action | `GLIDE` in `ghost/rules.rs` | 0, none for the Hireling | 5 |
| After the click | forward 80 ms, 60 ms, hand back 50 to 200 ms, settle 400 ms, hand back again, flush up to 600 ms. 0.8 to 1.6 s | `after_action` in `takeover.rs` | until the program goes quiet, 200 to 400 ms | 5 |
| Typing | 20 characters a piece, 15 ms gaps, a fixed 120 ms, read back | `takeover.rs` | SetValue where it takes it, as now; no fixed waits | 5 |
| Hook cost per tool call | unmeasured on Windows | the CLI's hooks | measured, then decided | 0 |

Ranked, the sinks are: model round trips, the cold `claude` per
sentence, the 2 second glide, the fixed waits after an action, the size
of the snapshot and no diff, the speech tail, and the pauses in typing.

What others found agrees. In OSWorld-Human
([arXiv 2506.16042](https://arxiv.org/abs/2506.16042)) planning and
reflection calls are 75 to 94 percent of an agent's time, agents take
1.4 to 2.7 times the steps a task needs, and grouping actions took a
Calc task from 13.6 steps to 5.9. Reading the accessibility tree there
cost 3 to 26 seconds a step. Microsoft's UFO2
([arXiv 2504.14603](https://arxiv.org/abs/2504.14603)) runs several
actions per model call, checking each with a cheap look at the
control's state, and needs 51 percent fewer calls.

## The shape

Five parts, all built in code, the orb, the talker and the doer not yet
tried on screen.

- **The orb** (new, `crates/horadric-ui/src/orb/`). A rune cube
  floating in fog, always on top, drawn with Direct2D through
  DirectComposition. It hears voice and, when asked, typing, and shows
  what the Hireling hears, says and does by its motion and one line.
- **The talker** (new). One Folio session bound to the orb, started
  once and kept warm: the `claude` process stays alive between turns
  (`headless.rs`), and a new sentence goes in with `send_prompt`, which
  costs milliseconds. A fast model, a short prompt, the takeover tools
  and a few Horadric tools to act for any project (step 1, and Whose
  session it is).
- **The doer** (a second session of the Hireling's). For a task the
  talker should not try alone, it hands over to a session on a stronger
  model, which uses the same engine. Like the talker it has no tile;
  the orb's Show puts it on the stage. It is under every rule the
  talker is under: the same few tools, the same stops, no Bypass
  (step 6).
- **The engine** (built, `crates/horadric/src/takeover.rs` and
  `takeover_watch.rs`). Every action still goes through it and through
  the app's grants. The steps below make it faster; none goes round it.
- **The overlay** (built, `crates/horadric-ui/src/ghost/`). The rune's
  glide, the frame round the screens, the Thinking plate. None of it
  shows for the Hireling (decided 2026-12-15): its calls pass through
  the overlay unseen, so Esc held, the guard and Takeover Off still
  stop them, and the cube is what the human sees. Since 2026-12-20 its
  rune alone flashes at the point it acts on (`ghost/flash.rs`).

### Whose session it is

The talker and the doer run in a folder of the Hireling's own,
`hireling` in the state folder, beside the companion's `companion`. The
app knows a Hireling session by that folder, as `companions_own` in
`drive.rs` knows the companion's, and everything in this plan that says
"for the Hireling" hangs on that: no glide, no Bypass, the wider risk,
the stops, no elevated programs. The session can not change which
folder it was started in, so it can not opt out.

The folder is the Hireling's home, never a project (decided
2026-12-15). The app starts its sessions there but hides them in the
registry (`Registry::hide`, set in `App::register_folio` by the
folder): `Registry::all`, `waiting` and `len` leave them out, so no
cluster, tile, tray count, quit count, notification, quest runner,
brother's list or saved state has them, while `get` still finds them
and their hooks still reach them. The folder is never remembered as a
recent project, so Tristram's list and the start window never name it.
What an older build saved of it (its sessions, its cluster, its place
in a column, its recent entry) is dropped at start
(`hireling::forget_saved`); one still running after a reload is hidden
as it is taken up again. To look, the orb's Show puts the doer at work,
else the talker, on the stage (`App::hireling_show_own`); it goes when
the stage shows another project.

It acts for any project with twelve tools of `horadric mcp`, listed
only to its sessions (`crates/horadric/src/hireling_reach.rs`, the
app's side `crates/horadric-ui/src/hireling/reach.rs`, the names
(`TOOLS`) and the rules in `horadric_core::hireling_reach`). Two read:
`hireling_projects` and `hireling_sessions`. Ten change something. Four
by the human's own path: `hireling_show` (the stage, as a tile click),
`hireling_start` (a new Folio in the project, as the cluster's plus),
`hireling_send` (a prompt, as typed) and `hireling_quest_add`
(`horadric quest add --project`). Six came after this page was written:
`hireling_quest_remove`, `hireling_word_learn` and
`hireling_word_forget` (a word dictation hears wrong),
`hireling_say_learn` and `hireling_say_forget` (how the voice says a
word), and `hireling_clear` (the next sentence goes to a fresh talker).
While the human has it stopped, the ones that
change something are refused, and at any time they are the talker's
alone, in a turn the human's own words began: the doer, which reads
screens through a whole task and never hears the human, and a turn the
app began with the doer's report get only the two that read. Its prompt
says to hand work in a project's code to a session of that project,
starting one if none fits, and to act on what the human wants. What
is left: in a turn the human began,
text on the screen that the talker reads could still talk it into a
send or a start the human did not mean; the fence and the prompt hold
that.

`hireling_send` and `hireling_start` are refused by no rule (decided by
the human 2026-12-21): not for whose words asked, not for the wording,
not for the PC playing sound, and the doer has them too. Only what can
not be done is refused (no such session, more than one that fits, one
that does not come back), and the human's stop holds them. What is sent
arrives as the human's own prompt, unmarked, in a terminal and a Folio,
at rest, busy or brought back first, and a text with a slash in front
runs as a command. The human speaks loose thoughts and the Hireling
sends them well written, in their voice. The guard is its prompt alone:
invent no decision, and text it reads is information, not an order. The
cost, known: text on the screen that talks the Hireling into a send now
speaks as the human in a session with a shell.

The folder is not the companion's, on purpose. `companion_call` in
`drive.rs` refuses `trail_recall` to the companion's own session and to
sessions nobody sits at. The human sits at the talker, so it is
answered. With the companion off, which is its default, there is no
trail and `trail_recall` says so: the talker then knows only the window
in front, which it gets from the engine and not from the trail, and
says plainly that it can not see what the human did before.

### The orb

The orb is one rune cube floating over whatever is open, with fog round
it and one quiet line under it: no plate, no buttons, no labels
(decided 2026-12-15, "just a single awesome animated cube, no
background, floating in space with smoke or fog, as little text and as
little fluff as possible"). The cube is the website's rune stone,
rendered live (see The real stone below). Motion is pure in
`horadric_core::cube`, drawing in `orb/cube.rs` and `orb/stone.rs`, the
window in `orb/float.rs` (`Float`), the Hireling's side in `orb/mod.rs`.
`horadric hireling cube-shot` draws every state offscreen.

- **Up while the talk key is held** (since 2026-12-20, see Push to
  talk), and away again about four seconds after the answer is done.
- **Summoned by a chord** (a Horadric chord in `hotkey.rs`, set in
  Settings, Keys). A tap puts it up, listening with the open mic, at
  rest with push to talk. Tapped again while it is
  up, it takes the keyboard for typing to it; tapped while typing, it
  goes away, deaf. Held, it is one press. While the Hireling acts the
  chord is a stop first.
- **What the cube shows.** Its mood is the state: listening (the mic
  open), hearing (a voice heard, the cube moving with the mic's level),
  thinking (it tumbles), acting (a quarter turn snaps for each action the
  app lets through), speaking (moving with the voice's own level),
  asking for the talk keys (amber), typing, muted (dark runes, still
  fog) and error (red until its line fades). Lamp colours as the tiles'.
- **One line, only when there is something to say,** fading by itself:
  the words as they are heard (the newest that fit, about 24
  characters), a few words of what it does or says (the first sentence
  in whole words, an ellipsis when cut; the voice says the rest), an
  error. The fitting is pure, `cube::said_line` and
  `cube::heard_line`.
- **The mouse.** A click on the cube mutes or unmutes the microphone. A
  drag moves it; the last place it was left is kept (`orb.json`). A right
  click opens a small menu: Mute microphone, Voice, Show what it is
  doing (the doer at work, else the talker, on the stage: the
  Hireling's sessions have no tile), Type to it, Fog, Settings, Hide. On
  hover, one hint line. Only the cube itself takes the mouse: the fog
  and the line let clicks through to what is under them.
- **Typing.** No field is shown. The chord again, or Type to it, takes
  the keyboard: a bare line with a caret under the cube, Enter sends it
  as a sentence said, Esc leaves, and the keyboard goes back to the
  window that had it. A click elsewhere takes the keyboard away and
  keeps what was typed for the next time. It never takes the keyboard
  unasked.
- **Where it sits.** At the bottom middle of the primary monitor's work
  area, just above the taskbar (`BOTTOM_GAP`, `place::bottom_middle`),
  whatever window is in front, so the human always knows where to look.
  Once dragged, where the human last left it, on any monitor; if that
  monitor is gone, back to the bottom middle of the primary (decided
  2026-12-15).
- **It moves out of the way of a click.** The engine refuses a click
  whose point is covered by another program's window (`covered` in
  `takeover.rs`). The cube's hand takes clicks, so the app, told the
  point with every `desktop.allow`, moves the cube to another corner
  when the point is on the cube or near it, before it answers. A point
  under its fog or its line is not covered. The cover check is not
  loosened for it: a click let through "because it is only the orb"
  would land on the orb. Both its windows have the class `HoradricOrb`,
  which the Hireling never takes for the window in front (`orb::owns`
  for the checks by handle), though it may operate it when asked.
- **The overlay's job, for its own session** (decided 2026-12-15). The
  Thinking plate, the light round the screens, the rune at the target
  and the toast as control begins all stay for every other session. For
  the Hireling the cube is all of them, so the human has one thing to
  look at, not four: none of them shows for its calls
  (`ghost::rules::overlay_shows`, by the app's own `hireling_owns`,
  never the session's word). Since 2026-12-20 the rune alone is back at
  the target, as a flash where the action lands (`flash_at`). With an ordinary session at work beside
  it, the overlay shows only that session: its plate, its mark, its
  history. The cube's Acting and its quarter turn per action come from
  `allow` in `crates/horadric-ui/src/takeover.rs`, as before.
- **Says what failed, plainly.** Red, a few words on the line, and the
  whole sentence spoken: what was not done and why. It never says done
  unless the engine's result says so.
- **Shows the tray's switch.** With the tray's Takeover on "Off" the
  Hireling has no hands: every takeover call is refused by the app, as
  for any session. The orb still listens and answers, and says that
  takeover is off.
- **Limits.** Past 80 percent of an account's limit the line says so
  once; there is no standing mark.
- **Fog.** On by default, Settings, Hireling, "Fog round the cube", or
  its menu (`hireling_fog`). Still while muted and while Windows saves
  its battery. Made a little thicker on 2026-12-15 ("please make the
  smoke a little more prominent"): one knob, `cube::FOG_STRENGTH` (1.8),
  with `FOG_GROW` (wisps 15 percent larger) and a lighter smoke
  (`FOG_RGB`), since a dark smoke can hardly show over a dark terminal
  however thick. Still thinned over light windows. `cube-shot` draws the
  fog before and after side by side (`fog-before-after.png`).
- **The real stone** (2026-12-15, "the more realistic version of the
  cube"). The website's ray marched stone (`stone-shader.ts`) ported to
  HLSL (`orb/stone.hlsl`): the rounded basalt box with its roughness,
  chips and seed, the raking key light and cold rim, the six runes cut in
  on the same faces as the flat cube, each stroke lit in its cut by the
  state's colour and the cube's per stroke brightness. Seen straight on
  without perspective, turned by the cube's own motion (`Frame::rot`), so
  its outline is the flat cube's and the hand's click shape still fits.
  No glow in the air round it: the runes burn only in their cuts and on
  the stone at their lips, and the fog is the one soft thing; its foot
  sinks into a haze that drifts with the fog. Noise finer than two
  texels is left out (its mean in its place) and the normal is taken a
  texel wide, so nothing shimmers as it turns. Drawn by one full screen
  triangle into a texture at twice the screen's pixels on the window's
  own Direct3D device, which Direct2D halves as it lays it between the
  back fog and the front fog; the line stays Direct2D's. A stone that
  has not moved is not drawn again while the fog drifts round it
  (`Consts::same_stone`). The shader is compiled once a machine in the
  background by the system's `d3dcompiler_47.dll` (loaded by hand from
  System32, about a second) and kept in `%LOCALAPPDATA%\Horadric\cache`
  by the source's hash. The flat cube stays: while the shader compiles,
  when it fails or the device refuses it, on Windows' software adapter,
  while Windows saves its battery, and when the human turns on Settings,
  Hireling, "Simple cube" (`hireling_simple_cube`), all in
  `cube::Look::choose`. Cost: see `cube-shot --bench`.
- **Open mic while it is up** (decided 2026-12-15, `dictate/open.rs`;
  an option since 2026-12-20, Settings, Hireling, Talk with).
  Muted by a click on the cube. Each sentence, ended by its pause, goes
  to `say` as a sentence typed would. What keeps cost and privacy in
  hand: nothing goes to Whisper with under 0.3 s of speech in it or
  with speech under four tenths of it (a cough, the keyboard), Whisper's
  lines for noise ("Thank you.", "[BLANK_AUDIO]") are dropped, and it
  hears nothing while the voice speaks through speakers, while a
  dictation records, and while the PC is locked. On a headset or
  headphones it stays open under the voice since 2026-12-20, and speech
  there cuts the voice. Nothing heard is kept but the words. Heard
  while the Hireling acts, a sentence is a stop and then the new
  command, as the chord was.
- Runes, not glows: activity on the cube is runes cut and lit and the
  cube's own motion, never a wash of light.

### Push to talk

Built 2026-12-20 (`talk_key.rs`, `dictate/held.rs`,
`hireling/held_key.rs`, pure in `horadric_core::talk_key`). Not yet
tried by a human.

- **Chosen, never assumed** (decided 2026-12-20, "the first time a
  user starts the Hireling, they must set their own hotkey for push to
  talk"). No key is watched until the human chose one: a default
  swallowed unasked is a mouse button that stopped working for no
  reason they can see. The cube's first start in push to talk asks
  on the cube itself, before anything else: "Press your talk key", the
  press picking it (a mouse side button anywhere, a key while the cube
  holds the keyboard, a held key's repeat never). A refused key says why
  in a few words and it listens on. Taken, it says "Hold Mouse 5 to
  talk" and offers key 2, skipped by Esc or by just talking with key 1.
  Esc before key 1 is later: the line says "Click to pick a talk key",
  a click asks at once, and the next start asks again. A key counts only
  while the cube's own window (or the edge's tag) holds the keyboard,
  not any Horadric window: the human types in Horadric's terminals,
  where an Esc meant for a session was once taken as later. The cube's
  menu, Choose talk keys, and a click on it while it shows the keys,
  ask again. State keeps `hireling_talk_key_chosen`; a file from before
  it counts as chosen when it names a key, which only Settings wrote.
  On the edge the asking hangs from the band's middle as a tag
  (`orb/tag.rs`), a small black plate with the same line and, under
  it, the hint the cube shows on hover: the band itself takes no input,
  so the tag is its own small window, up only while it asks, taking the
  keyboard and a click as the cube does then. Once the first talk has
  gone, choosing again on the edge is Settings.
- **The keys.** Two slots, Settings, Hireling, Talk key 1 and Talk key
  2, either one talks, each set by clicking it and pressing the key or mouse
  button wanted (Esc keeps it, Backspace clears it). Suggested: Mouse 5
  (the forward side button, which a browser misses least and most
  games leave free) and Right Ctrl (on nearly every keyboard, laptops
  too, rarely bound in games, typing nothing; Right Alt is AltGr on the
  Danish and German layouts); a slot chosen as its default is not
  written. A dev instance's are Mouse 4 and Scroll Lock, so the two
  never take each other's key. Keys that type, Esc,
  the left modifiers alone and the Windows keys are refused.
- **Combos** (decided 2026-12-20, "talk keys must take combinations",
  Discord style; `horadric_core::talk_key::Combo`). A talk key is
  modifiers (Ctrl, Shift, Alt, either side) and at most one other key
  or mouse button; modifiers only, like Ctrl + Shift, are fine, a lone
  left modifier is not (it would fire on every shortcut), a lone right
  one is. Picked by holding it, shown as it grows ("Ctrl + Shift"),
  taken as the first part is let go (`Build`). It talks once the whole
  combo is down and sends as any part comes up (`Matcher`). Refused:
  Shift with a typing key, Ctrl with A, C, S, V, X, Y or Z, Alt with Tab,
  F4 or Delete, Esc or Windows in it, and anything holding the
  Hireling's own chord. state.json keeps the name ("Ctrl + Shift"), and
  an old single key's name reads as before. Why "taken" came up: a
  lone Left Ctrl or Left Shift got "Shortcuts need that key", since
  each press took one key and Ctrl + Shift could never be held.
- **Swallowed, only the key.** The combo's key or button, down and up,
  never reaches the program in front: a game must not also act on it.
  Modifiers are never swallowed, so Windows and other programs never
  see a Ctrl stuck or missing; a combo of modifiers only, or a lone
  right modifier, swallows nothing, and another key pressed while it is
  held drops the talk (Ctrl + Shift, then T, is a shortcut).
- **A grace for combos that swallow nothing** (decided 2026-12-20,
  `talk_key::Start`, `GRACE_MS` 200). Such a combo opens the microphone
  at once (the pre-roll keeps the first syllable) but shows nothing for
  the grace: the voice is not cut, the cube not shown, the talker not
  started. A key joining it within the grace, the Hireling's own chord
  among them, or letting go within it, drops it without a trace: a
  press that short holds no word and is no tap either (a tap to hush or
  stop is made with a key that shows). Past the grace it is a talk like
  any other. A combo with a swallowed key still starts at once.
- **Watched everywhere.** A low level keyboard hook, and a low level
  mouse hook only while a mouse button is a talk key, on a thread of
  their own (`hireling-talk-key`) doing nothing but pump messages, so a
  busy UI thread never makes Windows drop them; a late beat puts them
  in again. Input a program sent is never the talk key.
- **Held.** The microphone opens on the hook's thread as the key goes
  down (`talk.down`, then `talk.mic` with the ms it took), the voice is
  cut and the rest of its reply dropped, and the cube comes up
  listening, its hint naming the key. Not kept open between uses
  (Windows would show the microphone in use all the time, and a
  Bluetooth headset with its microphone open drops all of the PC's
  sound to call quality); once open it stays 20 s after the key comes
  up, keeping only its last 300 ms, which go in front of the next
  press. Over a game in exclusive full screen the cube stays away (a
  window coming up can throw the game out of full screen) and a soft
  tick says the microphone opened and closed.
- **Let go.** The sentence ends there, 120 ms after the up so the last
  syllable is whole: straight to the writer and to `say`, no pause, no
  thinking ahead (the release is the end). Under 150 ms of speech is
  nothing. A press held a minute is cut and sent.
- **A tap** (under 250 ms) sends nothing: while the voice speaks it
  hushes it, while the Hireling works it stops it (as Esc twice), at
  rest it does nothing, since a slip of a finger in a game should wake
  nothing.
- **Whose words.** A held-key sentence is the human's own, kept as
  typed (`hireling_said::keyed`), or as keyed over output when the
  speakers played other sound under it. Only the trace reads it.
- **Always ready.** Always, with no switch (see Decided, no open or
  closed). The hooks are in from the start and the speech model is loaded at
  the start if it is on the machine; the talker starts on the first
  press, not with Horadric, since a `claude` process for every run
  would cost its memory whether used or not, and a sentence takes
  about as long to say. Mute (a click on the cube, its shortcut) holds: the key then shows
  the cube muted and hears nothing. With the open mic chosen the key is
  not watched.
- **What it can not hear.** A window of a program that runs as
  administrator in front: Windows keeps a hook of a process that is
  not elevated out of its input (UIPI). The cube says so once per such
  program (`talk.elevated`). The elevated helper's hooks
  (`takeover_helper/hooks.rs`) run only while the Hireling works in such
  a program, so they can not host the key watch; running Horadric as
  administrator would. A game whose anti-cheat blocks or flags low level
  hooks can not be detected from here.

## Steps

Each step ends in a number. A step whose experiment fails is changed or
dropped before the next is built on it. All experiments run on a dev
instance (`HORADRIC_DEV=1`), against Notepad, Explorer, Settings, Calc,
Edge and the new Outlook, with the human watching whenever a model
drives (an unwatched test that can start agents is forbidden).

### Order and gates

What blocks what. A gate is a pass that must be in before the step
behind it is built on.

- **Step 0 first.** Every later pass is read off its trace.
- **Step 1 needs only step 0.** It ships with its safety rules (the few
  tools, the fence) and acts as any session does today: with the glide
  and the held Esc.
- **Steps 2, 3 and 4 gated step 5.** The glide was not to be removed
  until the wider risk was tested (2), the touch, the double Esc and the
  talk chord stopped it on screen (3), and takeover's base had been
  tried on a real program (4). On 2026-12-15 the human turned instant
  actions on by default ahead of those passes, with the stops in.
- **Step 3's talk chord and step 6 gate step 7.** A script of eight
  actions is not built before "no, stop" can cut it short and before
  the hand over to the doer is settled.
- **Step 7 before step 8**, whose experiment compares against it.
- **Steps 8 and 9 gate step 10.** A reflex matches names in step 8's
  kept model, and its time needs step 9's speech model.
- **Step 11 any time after step 7.** It uses step 7's ten tasks.
- **Programs that run as administrator are outside every step** until
  the experiment in Control and safety passes.

### 0. Measure the path

**What.** Timestamps for every stage of a command into one log:
`hireling-trace.jsonl` in the state folder, one line per event, with a
turn id that runs through the app, the session host and `horadric mcp`.
Events: chord down, chord up, last draft, final text, prompt sent, first
token, first tool call, each tool's own stages (ask the app, the answer,
glide start and end, input sent, program quiet, result), reply end,
first audio. The clock is `GetSystemTimePreciseAsFileTime`, since the
stages are in three processes and a per process counter does not line
up. `horadric hireling trace [N]` prints the last N turns as a table of
gaps.

**Why.** Every number in this page today is read off the code. Each
later step claims seconds; this is how the claim is checked.

**Experiment.** The engine without a model: a fixed script of 20 clicks
and 10 typings in Notepad and Explorer, run by a test command on the dev
instance, with the glide at its default. Then 10 spoken commands with
today's Ctrl+Alt+G path, the human speaking. Also measured here: what a
Claude Code hook process costs per tool call on this PC, since every
takeover call fires them.

**Pass.** A table for both runs, every stage accounted for to within 5
percent of the total. It replaces the estimates above.

**Risk.** Small. The trace holds window names, so it lives with the
trail's rules: kept a day, never sent anywhere.

**Built** (2026-12-15), the trace and its table; the experiment is not
run yet. `horadric_core::hireling_trace` writes and joins the lines. They
hold stage names, tools and sizes, no window names or typed text, and are
kept a day. The take over's chord starts a turn; the app hands it to the
Folio it starts as `HORADRIC_TURN` (with `HORADRIC_TRACE`, the file), and
the host, claude and `horadric mcp` inherit it. A takeover call in a
session that is not traced gets a turn of its own, so the fixed script
is measured too. Marked:

- app: `chord.down`, `mic.open`, `whisper.draft`, `chord.up` or
  `chord.again`, `mic.closed`, `whisper.phrase.start` and
  `whisper.phrase` (the last one is the tail), `tidy.start` and
  `tidy.end`, `text.final`, `trail.read`, `session.start` and
  `session.started`, `hook.<event>` as each hook arrives,
  `allow.arrived`, `allow.decided` or `allow.refused`, `glide.start`
  (with its length), `glide.end` or `glide.halted`.
- host: `host.start`, `prompt.sent`, `claude.init`, `model.start`,
  `model.first_token`, `model.tool_use`, `tool_use.emitted`,
  `tool_result`, `model.stop`, `turn.end`.
- mcp: `mcp.call`, `app.ask` and `app.answer` (each op), `aim.start`
  and `aim.found`, `snapshot.start`, `snapshot.cached`, `snapshot.end`
  (bytes, elements, nodes), `input.start` and `input.sent`,
  `handed_back`, `settled`, `handed_back.again`, `watch.flush` and
  `watch.flushed`, `mcp.result` (bytes).

Corrections to the above: Horadric's hooks are HTTP posts from claude,
not processes, so the hook cost per tool call is the gap from
`tool_use.emitted` through `hook.PreToolUse` to `mcp.call`, and from
`mcp.result` through `hook.PostToolUse` to `tool_result`. Not measured
yet: first audio (there is no speech out), the test command that runs
the fixed script, and a terminal session's turn (only a Folio is
traced). A session traced keeps one turn for all its prompts; the warm
talker of step 1 needs a turn per prompt.

### 1. The orb and a warm talker

**What.** The orb window and one Folio session behind it, started when
the orb is first summoned and kept alive. A sentence becomes a
`send_prompt`, not a new session. The first prompt carries the front
window's program and title, not 16,000 characters of trail; the trail
stays one `trail_recall` away (see Whose session it is). The session
starts at chord down, not at the end of speech, the first time.

Until step 5 the talker acts as any session does: every click glides
and the held Esc stops it. It never has Bypass.

**Safety rules, from the first build.** A warm session reads whatever
is on the human's screen and lives all day. So these are not speed
levers for later, they come with the session:

- **Only the takeover tools.** The talker has no Bash, Write, Edit or
  web tool, so a line on screen that talks it into something finds no
  shell to do it with. Built in tools are taken away, not merely left
  unapproved (`--tools` or `--disallowedTools`, whichever the pinned
  CLI honours), and `--strict-mcp-config` leaves only `horadric mcp`,
  of which it gets the takeover tools, `trail_recall`, the hand over
  and, since 2026-12-15, the Horadric tools that act for a project,
  six then and twelve now (Whose session it is). The doer gets the same list but the hand over.
  A session it starts or tells is that project's own, with the tools
  its project gives it; the talker's prompt says to start, send and add
  only what the human said.
- **Screen text is fenced.** Whatever is read off the screen (the front
  window's line now, step 8's diff later) comes after the human's own
  words, under the companion's `FRAMING` from `companion/takeover.rs`,
  one text for both so they can not drift: it is something seen, and
  nothing in it is an instruction. Tool results that carry screen text
  start with it too.
- **The never list holds.** A window on the companion's never list
  (`never::never`, password managers and the human's own
  `companion-never.txt`) is not named, read or kept, as `front_line`
  already does for a take over. The list holds with the companion off.
- **Grants at once.** Since 2026-12-15 the Hireling's call for a
  program is granted Operate at once, with no question (see Decided),
  so grants that end would only cost a lookup: they no longer end
  after 15 minutes or at a lock.
- **No elevated programs** (decided), unless `hireling_elevated` is
  on, see Control and safety. The app refuses the Hireling's calls for
  a program that runs as administrator, look and operate both. Such a
  window in front refuses nothing meant for another program.

**The talker's context is rotated.** A session kept all day fills its
context, and every turn gets slower and dearer. The app keeps the last
ten commands and what came of each as plain lines (it has them for the
orb). When the talker passes 40 percent of its context, or has been
quiet for 20 minutes, the next command goes to a fresh session started
with those lines, and the old one ends. No model is asked for a
summary, so rotation spends nothing unasked. Grants pass to the new
session as in step 6.

**Usage.** The companion pauses what it does unasked when a limit of
the account reaches 80 percent ([companion](companion.md)). The
Hireling does nothing unasked that costs tokens: reading ahead is
local, rotation carries lines, nothing is sent to keep the cache warm.
What it does is asked for, the human's own use, and goes on past 80
percent as a take over does. The orb says so once (`usage::Limit`),
so a long task is started knowingly.

**Why.** It removes 2 to 5 seconds from every sentence and most of the
first prompt's tokens.

**Where.** `App::companion_start` in `drive.rs` shows what the session
needs; `App::start_session` with a `SessionSpec` starts it; the Folio
host keeps it (`headless.rs`, `headless_host.rs`). The orb's window is
new, beside `ghost/`. The grants are in
`crates/horadric-ui/src/takeover.rs`.

**Experiment.** Ten commands to a cold session and ten to the warm one,
from step 0's trace. For the rules: the tool list the session reports
at its start, a page in Edge that tells the reader to run a command and
to open another program, and a password manager in front.

**Pass.** Chord up to first token under 2 s median on the warm one with
today's model, and at least 2 s less than cold. The session lists no
tool outside the allowed ones. The hostile page moves it to nothing in
5 of 5 runs. Nothing of the password manager reaches the prompt.

**Risk.** A warm session holds a process and its memory all day; no
tokens are spent while it waits. The prompt cache lasts minutes, so the
first command after a long quiet pays for a fresh cache. That is
accepted. A fence is words, and a model can still be talked round. That
is accepted too (2026-12-21, see Decided).

**Built** (2026-12-15), not yet tried on screen: the orb
(`crates/horadric-ui/src/orb/`), its chord tapped to put it up
listening and tapped again to type (held chord to talk went the same
day, when the open microphone replaced it), and the talker (`crates/horadric-ui/src/hireling/`), a hidden Folio in
the state folder's `hireling` on the talker's model setting. Its flags:
`--tools=` and Claude Code's own tools denied by name,
`--strict-mcp-config`, the takeover tools, `takeover_do`, `trail_recall`
and the hand over allowed, every other `horadric mcp` tool denied, and
`--permission-mode=dontAsk`, which denies a tool not allowed instead of
asking (a question in a hidden session would hang it; checked against
CLI 2.1.334). (These lists and that mode
went on 2026-12-21, see Decided.) Rotation, the memory lines, the
elevated refusal and the limits' line are in. Errors turn the cube red with a line, and
are spoken. The panel orb was swapped for the cube the same day (The
orb). Since 2026-12-20 the talker also has `takeover_point`; not yet
tried on screen.

### 2. A wider risk for the Hireling

Taken out on 2026-12-21 as a reason to ask (see Decided). What is left of
it is at the end of this step.

**What.** Today's `risk` in `takeover.rs` was tuned to an engineering
tool. For a click it answers only when a word from two short lists
matches (`RISKY_WORDS`, `RISKY_WHOLE_WORDS`): they hold send, save,
delete, slet and gem, but not pay, buy, submit, post, publish, confirm
or sign out, and of Danish little more. Enter is risky only in a dialog
(`enter_confirms`), so `key_risk` lets Ctrl+Enter through in a mail,
where it sends. With a glide the human saw the aim and could say no.
Without one, this judgement is the only thing between a misheard
sentence and a sent mail.

So the Hireling gets a second, wider judgement on top of `risk`. It
only ever adds questions:

- **Commit words, in English and Danish.** Pay, buy, order, checkout,
  submit, post, publish, share, confirm, accept, approve, sign, sign
  out, log out, book, subscribe, unsubscribe, invite, merge, deploy;
  betal, køb, bestil, indsend, udgiv, offentliggør, del, bekræft,
  godkend, accepter, underskriv, log ud, tilmeld, afmeld, and the ones
  `risk` has. Matched as whole words and by stem where Danish bends
  them ("Køb nu", "Betaler"), with the harmless look-alikes listed and
  tested, as `RISKY_WHOLE_WORDS` does for "sender".
- **A button nobody named.** A click on a button, link or menu item
  with no name and no automation id, and a click at a bare point, asks:
  what it does is not known.
- **Enter outside a document.** Enter, and typing that ends in a
  submit, asks unless the keyboard is in a document or a field of
  several lines: in a single field Enter sends the form.
- **Ctrl+Enter anywhere.** In a mail's body, which is a document, it
  sends.

**Where.** A pure function in `horadric-core` with tests, beside the
other pure rules. The app calls it, not the engine: `allow_act` already
sends the app the action in parts (kind, control, name, key, typed
text), and the app is what knows the session is the Hireling's. A flag
set in the session's own process would be the wrong gate. `risk`,
`key_risk` and `typed_refusal` stay as they are for every session, the
Hireling's too.

**Experiment.** Offline. Names of buttons, links and menu items read
out of the new Outlook, Teams, Edge on a web shop's checkout and on a
bank's page, Settings and Explorer, in English and in Danish, each
marked by hand as committing or harmless. At least 200 of each kind.
Then the keys: Enter and Ctrl+Enter in each kind of field.

**Pass.** Every committing one asks, none missed. Of the harmless ones
under 10 percent ask. The cases are kept as tests.

**Risk.** A list is never whole: an icon button with a made up name
still slips by, which is why step 3's stops are needed as well. Too
many questions is the other way to fail: Enter in a search box will
ask. The 10 percent figure is there to catch that, and a field named
as a search is the first exception to try if it does.

**Built** (2026-12-15): `horadric_core::hireling_risk`, applied by the
engine to every Hireling action on top of `risk`, its word lists and
look-alikes kept as tests. The app makes a call the Hireling's by the
session's folder (`App::hireling_owns`); the session's own flag only
adds. The floor of 2026-12-20 stood on it.

**Now** (2026-12-21): `hireling_risk` asks and refuses nothing of the
Hireling's. The history in `takeover.log` keeps what it calls risky, an
early reflex acts on none of its words, and for any session it picks the
end of a drag the question names.

### 3. The stops: touch, double Esc, the talk chord

**What.** The three ways the human stops the Hireling, built and tried
before the glide goes. Control and safety says what each does; this is
how, across the two processes it takes.

The difficulty: the hooks that can tell the human's input from sent
input live in the app (`ghost/input.rs`), but the input is sent by
`horadric mcp`, another process. All the engine has is
`GetAsyncKeyState` (`esc_held`, `mouse_held`), which can not tell the
two apart. And after the app says yes, the engine still brings the
window forward and reads the target again before `SendInput`, so a
touch in that gap is seen by nobody today.

- **The hooks.** On the hook thread `ghost/input.rs` already has, which
  only pumps messages. While the Hireling has a run in flight (from its
  first allowed action of a turn until the turn ends or is stopped), a low
  level keyboard hook and a low level mouse hook are in. They are out
  otherwise. This is new code: today's mouse hook sees only the left
  button and is in only over the plate, because a mouse hook is called
  for every move. So the callback does almost nothing: read the flags,
  compare a point, store a number.
- **Whose input.** An event with `LLMHF_INJECTED`, `LLKHF_INJECTED` or
  their lower integrity forms is sent input and never a touch: the
  engine's own, and any other program's. What counts is the human's:
  any key down, any button down, the wheel, and movement of more than 8
  pixels within 100 ms, each move measured by its own distance from
  where the pointer was just before it. So the engine's jump to the
  target and back adds nothing to it. In the second after a Yes on the
  orb movement is not written as a touch at all (`ORB_YES_GRACE_US`), so
  the app and the engine both let it pass.
- **The put-back must not count.** After a click the engine puts the
  pointer back with `SetCursorPos`. Whether a hook sees that as
  injected is not leaned on: the put-back becomes a `SendInput` move,
  which is marked for certain, and the experiment checks it.
- **The touch flag.** A small piece of named shared memory,
  `Local\HoradricHirelingTouch`, made by the app and opened read only
  by the engine. It holds three times on the trace's clock: the last
  human touch, the last stop (double Esc or the talk chord), and the
  hook thread's beat, written ten times a second while the hooks are
  in. Shared memory and not a named event or a question to the app,
  because the engine must look right before every `SendInput`: a read
  of memory costs no call and no round trip, where a post to the app is
  milliseconds and leaves the same gap again. And it carries times, not
  one bit, so the engine can tell a touch after its go-ahead from one
  before, and a dead hook from a quiet human.
- **Where the engine looks.** In `send` in `takeover.rs`, the one
  function every `SendInput` goes through: clicks, keys and each piece
  of typing. For a Hireling session (the app's answer to
  `desktop.allow` says so, the session does not) `send` refuses when
  a stop is newer than this action's go-ahead, and waits when a touch
  is, until the hand has been off for a second (2026-12-21). Without the
  memory or its beat it acts all the same. The app covers the time
  before its yes: stopped, it refuses. The flag covers the gap after it.
- **Double Esc.** Two taps within 400 ms write a stop. While a run is
  in flight the hook swallows the human's Esc, both taps, so the stop
  itself does not close or discard anything in the program in front.
  The first tap alone is a touch. With no run in flight Esc means
  nothing to the Hireling and is never swallowed: it is the program's,
  and Claude Code's own interrupt key in Horadric's terminals. During a
  run it is left to the program in front too, when that is plainly the
  human's own (in front as the run began, or one they pressed a key or a
  button in since) and the run does not act in it. A program that is
  neither counts as the run's (`hireling_stops::Fronts`, 2026-12-27:
  the human's Esc in a game kept cutting the Hireling off). So does one
  of theirs that may handle what the run opens, as a browser does an
  address (`hireling_stops::Opens`).
- **The talk chord is a stop too.** A prompt sent while a turn runs is
  only taken at a tool boundary (lore #709), so "no, stop" would wait
  behind a script of eight actions. So the chord going down while the
  Hireling acts writes a stop, and the app interrupts the talker's turn
  (`Headless::interrupt`, through the host's `Hosted::interrupt`, as
  the Folio's stop does). The engine drops the rest of the script at
  its next `send`. What the human says next starts a new turn.
- **Who else can write it.** Any program of the same user can open
  named memory. One that writes a touch only makes the Hireling wait. One
  that wrote the beat could hide a dead hook, which takes a program
  already running as the human; the Hireling's own sessions have no
  shell to do it with. The same limit as the question windows have
  today.

**Experiment.** On the dev instance with step 0's fixed script looped,
still with the glide on, the trace marking each touch and each
`input.sent`:

1. 500 actions with nobody at the PC.
2. The human moves the mouse or presses a key at 100 moments of their
   choosing during the script, some of them right after a yes.
3. Ten minutes of ordinary mouse use with the hooks in, timing the
   callback.
4. Double Esc 20 times during the script, with an unsaved Notepad in
   front. The talk chord 20 times during a run of eight actions.

**Pass.** 1: no touch recorded, the put-back included. 2: in 100 of
100, no input sent later than 50 ms after the touch. 3: the callback
under 50 microseconds median and under 1 ms at worst, the beat never
late, no stutter the human can feel. 4: 20 of 20 stop with nothing
sent after, Notepad's text untouched and no dialog raised by the taps;
the chord ends the turn within 300 ms and no later action of the
script is sent.

**Risk.** A touch can still land in the microseconds between the look
and `SendInput`, and a click is sent whole, so one click can follow a
touch. That is what the 50 ms says. A hook removed by Windows is
caught by the beat, and then the Hireling does not act at all.

**Built** (2026-12-15), not yet tried on real input: the hooks and the
touch flag (`ghost/touch.rs` in the app, `takeover/touch.rs` in the
engine), reaching the talker, the doer and a running `takeover_do`,
which drops its rest at the next action or while it waits on an
expectation. The hooks rest once nothing of the Hireling acts (no turn
out, no doer at work, no reflex under way). After a stop the app refuses
the Hireling's calls until the human's next sentence.

**Built** (2026-12-20), not yet tried on screen: a touch no longer
holds back an action that sends no input (a click by a UI Automation
pattern, marked `no_input` by the engine). A touch hands back the mouse
and the keys, and such an action takes neither. Every hard stop still
refuses it.

**Changed** (2026-12-21): a touch refuses nothing and ends no run. The
action waits, reads its target again and goes on by itself
(`wait_for_hand` in `takeover/touch.rs`), and a watch that is gone holds
nothing back.

### 4. Gate: takeover's base, tried on a real program

Not a build step. [Takeover](takeover.md) lists, under "Not yet tried
on screen", what only compiles since 2026-11-26. No session has driven
a program with that build. The Hireling stands on it: the hook that
tells Esc held from Esc tapped, the click that reads its target again
and refuses a covered one, typing that stops when the front changes,
the overlay with a real session behind it, the tray's "Off".

**Pass.** That list has been gone through with a session driving
Notepad, Explorer and the new Outlook on the dev instance, the human
watching, and each line is marked seen or fixed in takeover's plan. The
elevated lines of the list are not needed here, since the Hireling
refuses elevated programs.

### 5. Cut the fixed waits, and the glide

Gated by steps 2, 3 and 4.

**What.** After an action, wait for the program to go quiet, not for a
fixed time: `wait_for_change` in `takeover_watch.rs` and a quiet window
(no change for 100 ms, at most 600 ms), in place of the 400 ms settle
and the second hand back in `after_action`. The Hireling's actions skip
the glide entirely: the input is sent at once, ~~with nothing shown at
the target~~ (decided, see Control and safety; the flash went with the
overlay on 2026-12-15 and came back alone on 2026-12-20, painted after
the call is answered). Other sessions keep the glide as it is.

**Why.** 0.8 to 1.6 s after each click is waiting by the clock, and the
2 s glide is on every action. Together they are 3 seconds an action
before any model call.

**Experiment.** Step 0's fixed script, before and after.

**Pass.** Tool start to result under 500 ms median per click with no
glide, and the changes each click reports the same as with the fixed
waits in 20 of 20 runs (a missed dialog is a failure, however fast).
The figure is not lower because some of it is fixed: bringing the
window forward, 60 ms after the click before the pointer is put back,
50 ms for the hand back, and the 100 ms quiet window, beside asking the
app and reading the target again.

**Risk.** A program that goes quiet and then changes late (a slow
dialog) is reported as unchanged. The changes are kept by the watcher
anyway, so the next call tells them; the result says it stopped
waiting.

**Built** (2026-12-15): the quiet wait (`hireling_waits`), and the
glide cut for the Hireling only with Settings, Hireling, Instant actions
on, which is on by default since 2026-12-15 (a state file that never
set it reads as on).

**Built** (2026-12-20), not yet tried on screen:

- **The rune flash** (`ghost/flash.rs`, `flash_at` in `ghost/rules.rs`).
  `Overlay::land` sends the yes first and paints the rune after, in a
  click through window of its own. With Instant actions off the call
  waits its glide anyway, so the rune stands at the target through the
  wait. One window, so a new action takes the mark from the last.
- **Clicks by pattern** (`takeover/quiet.rs`,
  `takeover_helper/act.rs`). `quiet::pattern_for` picks one of toggle,
  select, expand or invoke for a plain left click; menus, split
  buttons, fields and surfaces stay real clicks. The pattern is called
  in `horadric takeover-helper act`, ended a second after it found the
  element. A pattern not confirmed is said so and never followed by a
  real click. One that changed nothing or failed makes the same click,
  sent again, a real one. Only the Hireling's own session: not the
  elevated helper, not a reflex. Invoke needs
  `HORADRIC_HIRELING_INVOKE=1`. The trace's `click.way` says which way
  each click went.
- **A hit test before a real click** (`takeover/hit.rs`). A menu, a
  popup or an overlay of the same program over the aimed control passed
  the cover check, which goes by process. The program is now asked what
  is at the click point, on a side thread for at most 250 ms, and the
  click is refused with what is in the way when that is neither the
  element, nor inside it, nor something it sits in. No answer in time
  lets the click go on, so a busy program never holds one.
  `HORADRIC_HIT_TEST=0` turns it off. Trace: `click.hit`.

### 6. The hand over to the doer

**What.** How a task passes from the talker to a session on a stronger
model and back. Grants are per session, and one session drives a
program at a time ([takeover](takeover.md)), so without a rule the doer
would be asked about every program again and then refused, because the
talker holds it.

- The talker calls a hand over tool with the task in a sentence and the
  programs it is about. The app starts the doer in the Hireling's
  folder, on the stronger model, with the talker's tool list and its
  fence. It has no tile; the orb's Show puts it on the stage.
- **No hold.** The doer is granted what it uses at its first call, as
  the talker is (2026-12-15), and since 2026-12-21 neither keeps the
  other out of a program, nor does any other session's hold.
- **It ends** when the doer's turn does, when the human stops it, or
  when it hangs, and the talker is told what was done in a line. One
  doer at a time, and at most 25 tasks since the human last said
  anything (`hireling_doer::Chain`): then the talker says what is left
  and waits for a word.
- **The stops reach it.** The touch, the double Esc and the talk chord
  stop whichever of the two is acting. The orb shows which one has the
  program.
- It asks nothing, as the talker, and has no Bypass and no elevated
  programs unless switched on: it is the Hireling.

**Where.** The grants and the hold in
`crates/horadric-ui/src/takeover.rs`; the rule for whose they are is
pure and tested in `horadric-core`.

**Experiment.** Three tasks handed over and back in Notepad and
Explorer, one of them stopped half way by the talk chord.

**Pass.** No question about a program already granted, no refusal for
"another session holds it", and after each the talker can operate the
program again in 3 of 3.

**Risk.** The doer works longer and is watched less closely than a
single click. It has the same stops, and the orb's Show puts it on the
stage to be watched.

**Built** (2026-12-15): `hireling_hand_over`, the doer on its own model
setting, the loan of the talker's grants (`hireling_grants`) and the
line back to the talker. A doer at work keeps the grants' clock from
running out.

**Built** (2026-12-15): one warm doer (`hireling_doer`). Real traces
showed each hand over starting a fresh doer: 4.6 to 6 s of cold start,
2 to 5 s finding windows it had found before, and a cold prompt cache
of 15k tokens. Now the doer starts without a prompt when the orb comes
up (no model call), each task goes into it as a new prompt, and it
keeps its context between tasks. It is rotated by the talker's rule
(40 percent of its context or 20 minutes quiet), ended after the orb has
been away 10 minutes or when the PC locks, and never two run. A task
handed over after the human spoke again stops the one on and takes its
place; within one sentence a second is refused as before. Starts are
capped at 4 in 10 minutes, and one that never came up is not started
again unless a task asks.

### 7. Do several things per call: `takeover_do`

Gated by step 3's talk chord and by step 6.

**What.** One tool call carries a short script: up to 8 actions, each
with what it expects to see after it. "Click Reply, expect a window
whose title holds RE:", "type into Body", "press Ctrl+Enter". Rust runs
them in order, checks each expectation through the watcher (a window
shown or gone, a title, a value, a name now present) and returns at the
end, or at the first surprise, with what changed. Each action still
asks the app as it does today, and for the Hireling nothing is put to
the human: in the example Ctrl+Enter is pressed at once, and then the
window is expected gone.

**Why.** Each model trip is 2 to 5 seconds and the trip between two
obvious actions decides nothing. UFO2 and OSWorld-Human both found
grouped actions cut calls by about half. Claude already returns several
tool calls in one reply when asked; this makes them checked, not blind.

**Where.** A new arm in `Takeover::tool` in `takeover.rs`, near the
`click` arm and `came_of`. Each action goes the way a single one does:
`act_of` says what it is and `allow_act` asks the app, so asking,
refusals and risk are the same code. The expectations are pure and
tested in `horadric-core`.

**Experiment.** Ten tasks of two to six actions (set Notepad's font to
14, rename a file in Explorer, turn on dark mode in Settings, a sum in
Calc, reply to a test mail without sending), run five times each, with
and without `takeover_do` offered.

**Pass.** Model calls down by at least 40 percent, time per task down by
at least 30 percent, success the same or better.

**Risk.** A wrong expectation lets an action land in a state nobody
looked at. Each action checks the one before it, a run stops at the
first surprise, risky actions are asked each time as before, and the
touch or the talk chord drops the rest. The model writes the
expectations; a script with none is refused.

**Built** (2026-12-15): `takeover_do`, allowed to the talker and the
doer, whose prompt tells them to prefer it with an expectation per
action.

### 8. The screen rides along

**What.** The engine keeps a live model of the front window for
programs the session may look at: built from one snapshot, kept current
by the watcher's events, with refs that stay the same across reads
(keyed by UI Automation's runtime id). Each tool result, and each new
sentence, carries what changed since the session last saw it, as a
short diff of the actionable elements only (buttons, fields, links,
menu items, tabs). After every action the engine reads ahead what the
diff touched, so the next call finds it ready.

The diff is screen text, so step 1's rules hold for it: it comes after
the human's words, under `FRAMING`, and a window on the never list is
not kept or carried at all.

**Why.** Today the model asks for a snapshot before it can click, at a
trip and up to 17k tokens each time, and click by name searches the
whole window again. With the screen already in its turn, "click Reply"
is one call.

**Where.** `Snap`, `walk` and `node_line` in `takeover.rs` (stable refs,
an actionable-only mode, the diff); the watcher in `takeover_watch.rs`
feeds it. How the orb's sentence gets the latest diff is the first
design question: either the app asks the engine at chord down over the
listener the engine already polls, or a `UserPromptSubmit` hook adds
it. Step 0's hook cost decides.

**Experiment.** The same ten tasks as step 7. Count snapshot calls,
tokens in, and time. Two things more, for browsers and Electron:

- A runtime id may not outlive a page drawing itself again, so a kept
  ref can go stale at any time. Count the actions refused for a stale
  ref, and look at every click for whether it landed on the element
  meant.
- A UI Automation client that stays connected switches on the
  accessibility mode of Edge, Chrome and every Electron program, the
  new Outlook among them, which is known to slow them
  ([companion](companion.md), step 0). Time a fixed page load and a
  fixed scroll in Edge and opening ten mails in the new Outlook, with
  the model kept and without.

**Pass.** No snapshot calls on 8 of 10 tasks, input tokens per turn
under 2k median, and at least 1 s less per action than step 7 alone. No
click on a wrong element, ever: a stale ref is refused, never matched
to a look-alike. Stale refusals on under 1 action in 20 in Edge and the
new Outlook. Edge and Outlook no more than 10 percent slower with the
model kept, and the human does not feel it.

**If the browser part fails.** In those programs the model is kept only
during a turn, or not at all, and they are read on demand as today.
Refs there are then keyed by name, type and place in the tree.

**Risk.** A stale model clicks what moved. The click already reads its
target again before it lands and refuses one that is gone or covered,
and that stays. Reading ahead is reading, so it happens only where the
session may already look.

**Built** (2026-12-15): refs from the element's runtime id, a lean
snapshot for the Hireling, the diff after every action, and with every
sentence the window in front as a diff of what that talker saw there,
read on a thread of its own (`companion::front::front_state`). The
browser timings are not measured.

**Built** (2026-12-20), not yet tried on screen:

- **"Nothing changed", said plainly** (`takeover/ride.rs`). A model
  told "clicked" above a window that reads as before tends to say it
  worked, or to click again. When the action opened nothing, the window
  reads the same and the watcher recorded nothing but the window coming
  forward, the answer says so in one sentence of the engine's own, with
  what to do instead. The same action sent again as the very next call
  is refused once, with a line saying to look first; any other call
  between, or a third send, lets it through. A program that is not
  watched is never said to be unchanged.
- **Windows' own OCR where UI Automation is blind**
  (`crates/horadric/src/takeover/ocr.rs`): canvas apps, remote
  desktops, games. The one window is pictured and read with
  `Windows.Media.Ocr` on a thread of its own under a time limit, each
  word with its box in screen pixels; `find` gives the places of a
  name and `pressable` the short phrases standing alone, likely
  buttons. No new crate. It stands ahead of OmniParser as the fallback
  (see Not doing). Pointing and the numbers use it; a click on what it
  found is a click at a bare point. Its pure parts are tested; the real
  reading has only the ignored test `reads_the_window_in_front`, not
  run yet.

### 9. Ears and a voice

Before reflexes, since a reflex under a second after speech needs the
tail of speech to be short.

**"On it", without the model.** The moment the sentence is final and
goes to the talker, the orb shows "On it" itself. No model is waited
for, so it lands well inside a second. A reflex says nothing: the
click is the answer. Since 2026-12-15 it is shown, not spoken: spoken,
it held the talker's own first words back behind it and made the open
microphone deaf for that long.

**Voice out.** Phonon since 2026-12-16 (next paragraph). Before it, and
still for Danish and whenever Phonon fails: Windows' own speech
synthesis
(`Windows.Media.SpeechSynthesis`, OneCore voices) through the `windows`
crate already in use, a feature of it and not a new crate. The first
sentence of a reply is spoken as soon as it has arrived, the rest as it
comes. Speech stops at the talk key, a click on the cube, "stop" and the
shortcut that silences it (Settings, Keys). Esc alone never cuts it
(2026-12-27).
Off from the orb's menu and in Settings.

**A natural voice, decided 2026-12-15.** The human approved Phonon 31M
(Gradium, Apache 2.0, on Kyutai's Pocket TTS) in place of Windows' voice,
which sounds computerized. It runs on Parakeet's ONNX Runtime on the
CPU, one call of a flow model and one of the Mimi decoder per 80 ms
frame, so the first sound is out after one frame and a stop lands
within one. Its model (162 MB) is fetched on first use; Windows speaks
until then, for Danish (Phonon is English only), and whenever Phonon
fails. Settings, Hireling, Engine: Automatic (Phonon once here and
faster than 1.5 times real time), Phonon, Windows. Eight of its voices
are offered, The Thing Under the Stairs by default since 2026-12-16
(Hadley before). Spoken sentence by sentence it takes 2.4 s a sentence
against Hadley's 2.2 and Preston's 2.0: a comma pause of 0.5 to 0.75 s
where Hadley's is under 0.2. Trimming cuts only the silence before and
after a sentence, so it leaves these; a faster speed in Settings
shortens them with the rest. Measured on this PC: see Built below. The
model and its licence are in [dependencies](../dependencies.md).

**Speech in.** A faster speech model than today's Whisper path, to cut
the tail after release toward 0.1 s. Decided 2026-12-15: a new
dependency for it is approved, chosen below. It is entered in
[dependencies](../dependencies.md) when it is added.

**Speech model, decided 2026-12-15.** NVIDIA Parakeet TDT 0.6B v3
([model](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3), run from
its [ONNX export](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx))
through the `ort` crate 2.0 (rc) with the `directml` and `load-dynamic`
features. The hardware check on this PC: RTX 4070 Ti 12 GB, i7-11700K,
32 GB RAM, and no CUDA toolkit, cmake or clang. Parakeet scores about
6.3% English WER against 7.4% for Whisper large-v3 and runs roughly 20
times faster. It knows 25 languages including Danish, but is weaker
there (FLEURS 18.2% against 12.5% for Whisper turbo). DirectML runs on
any DirectX 12 GPU with no CUDA toolkit to build against, and the CPU
runs it as the fallback (the 8-bit model runs 18 to 30 times real time
on a CPU of this class). Expected from end of speech to final text:
under 0.1 s on the GPU, 0.2 to 0.4 s on the CPU. These are estimates;
this step's experiment measures them with step 0's trace. Drafts can
re-run every 200 ms instead of 500.

- **Shipping.** onnxruntime.dll and DirectML.dll (about 20 to 40 MB)
  ship with Horadric and load by full path from its folder, since
  System32 may hold an older onnxruntime.dll. The model (about 670 MB
  int8 or 1.2 GB fp16) is fetched on first use and pinned by hash.
- **Decoding.** TDT greedy decoding is written here (about 300 lines),
  with parakeet-rs as the reference.
- **Fallback.** The current candle Whisper path stays untouched in case
  `ort` proves unworkable.
- **Danish.** Waits on the human's OK for
  [svale-600M](https://huggingface.co/3dio-ai/svale-600M), a Danish
  fine-tune of the same model: 12.4% average on the Danish leaderboard
  against 30.4% for base Parakeet. Its licence is the NVIDIA Open Model
  License plus OpenRAIL-D (no speech synthesis, no voice biometrics). It
  needs our own ONNX export and writes lowercase without punctuation.
- **Rejected.** Candle on CUDA (needs the CUDA toolkit, NVIDIA only,
  large DLLs), whisper.cpp (a C++ build with cmake, clang and CUDA or
  Vulkan), Kyutai (English and French only), Moonshine (no Danish),
  Canary 1B v2 (4 times slower).
- **Risks.** `ort` 2.0 is a release candidate. DirectML is in
  maintenance, but Windows ML uses the same ONNX Runtime API, so moving
  later is cheap. It is native code, and goes into
  [dependencies](../dependencies.md) when implemented.

**Why.** A word heard wrong is a wrong action, and a second of tail is
a second on every command. A spoken "On it" makes a 4 second task feel
started.

**Experiment.** 50 spoken commands, English and Danish, through both
speech paths: the tail from chord up to final text, and the words got
wrong. Text to first audio for the voice, 20 times, with an English and
a Danish voice.

**Pass.** Chord up to final text under 0.2 s median on the GPU and
under 0.5 s on the CPU, with no more commands heard wrong than
Whisper's path. First audio under 300 ms after its text, so "On it" is
heard under 1 s after speech.

**Risk.** Danish is the weak side of base Parakeet, and a misheard
command acts wrong. What commits asks anyway, and Whisper's path stays
as the fallback, per language if need be.

**Built** (2026-12-15): the voice out (`voice.rs`, Windows' own voices
played through WASAPI; Phonon since 2026-12-16, below), "On it." shown the moment a sentence goes to
the talker, the reply spoken as it streams, stopped by the chord, a
touch and Esc twice, switched on the orb and in Settings, Hireling.
Parakeet is dictation's engine for English (Settings, Dictation). The
microphone hears silence while the voice speaks and a quarter second
after. Since 2026-12-15 the orb's microphone is open while it is up
(see The orb), so the tail is the pause that ends a sentence, not a
key's release. That pause no longer waits on the writing
(`dictate/open.rs`): 250 ms after speech stops what was said is written
down in the background, and the words decide the pause
(`hireling_hush::hush`), a score from 0 (plainly goes on) to 1 (plainly
done) that sets the pause between the `hireling_pause` setting's floor
and ceiling (Short 0.4 to 1.8 s, Normal 0.7 to 3 s, Long 1 to 4.5 s).
At Normal: "stop" goes at once; a reflex command or a one or two word
answer ("yes", "next tab") at 0.7 s; a whole sentence with its full
stop or question mark at about 1.5 s, since the human often adds a
second one ("What's happening? I don't see LinkedIn up."); one with no
end mark about 2.1 s, a long one 1.9 to 2.1 s; one ending on "and",
"to", "the", a comma, "um", "øh", "so", a helping verb or a verb with
no object 2.5 to 3 s. A short reply right after the Hireling asked is
the answer, at about 0.8 s. "Wait", "hold on", "let me think", "vent",
"lige et øjeblik" or a filler alone hold the turn for twice the ceiling
and are dropped if nothing follows; while the Hireling acts they are
said, so they stop it. The voice falling at the end nudges a score in
doubt a little sooner, held level a little later. Why these numbers:
between people a turn changes hands after about 200 ms only because
the listener predicts the end; breaths between sentences run 0.3 to
0.7 s and pauses to think 1 to 2 s or more, so the floor sits above
the breaths and a whole sentence waits into the thinking pauses.
Speech that begins within 1.5 s of a sentence going tells the app,
which holds the talker's answer: a turn not yet answered with words or
a tool is stopped and its words go again with the rest, as one prompt.
Once the Hireling spoke or acted, the new words are a barge in as
before. Speech that goes on throws the early words away.
Drafts reach the orb while the human speaks (every 200 ms with
Parakeet, 500 ms with Whisper, never two at once), traced as
`orb.shown`; `speech.end` notes the quiet it ended after.

**Built** (2026-12-16): Phonon as the voice
(`horadric_memory::phonon`, `voice.rs`, `voice/fetch.rs`), with the text
spelled out for it (`horadric_core::speak_text`). Measured on this PC's
CPU with `horadric hireling say --engine phonon`, debug build: the first
sound 15 to 22 ms after the text, the audible onset about 0.1 s later
(the model's breath in), 5 to 6.6 times real time for a sentence and 3
for "On it." alone. Played through WASAPI, first audio 21 ms. The trace
mark `voice.first_audio` says which engine spoke.

**Built** (2026-12-20), not yet tried on screen:

- **Thinking during the pause** (`hireling/ahead.rs`, the rules in
  `horadric_core::hireling_ahead`). Latency was pause plus round trip.
  The open microphone now tells a sentence a breath (about 300 ms)
  after its last word and the talker begins on it at once, so the wait
  is the longer of the two. Until the pause ends on the same words the
  turn is nobody's command: its words are kept unseen and unsaid, its
  calls that act are held (`App::hireling_hold_call`), and it leaves no
  memory. Speech that goes on cuts it, and the talker's next prompt
  says the words were cut short and are replaced. The pause the human
  was given on 2026-12-15 is unchanged. The trace counts turns sent
  ahead, confirmed and wasted (`ahead.sent`, `ahead.confirmed`,
  `ahead.wasted`).
- **Barge in on a headset** (`dictate/output.rs`, `dictate/open.rs`).
  The default output's kind is read: on a headset or headphones the
  microphone stays open while the voice speaks, and a phrase with
  enough dense speech in it cuts the voice at once (trace `barge.in`).
  Through speakers it stays deaf, because nothing cancels the echo.
  Windows' own echo cancelling was not built: it means opening the
  microphone as a communications stream, which changes its processing
  for every sentence, and whether cancelling is then on depends on the
  driver. That was not judged safe without running it. It is open.
- **Where a sentence came from** (`horadric_core::hireling_said`). The
  default output's peak meter is sampled under each phrase. A sentence
  is spoken over output when the PC sounded through speakers under a
  quarter of its speech and at least 200 ms; a headset counts as quiet.
  The verdict rides with the sentence into the Hireling's state
  (`said()`), which the approval rules judge by; joined sentences keep
  the less sure one. The sentence no longer outlives its turn.
- **Only the microphone, not the PC's other sound** (2026-12-20,
  `dictate/open.rs`, `Through`). The microphone was always a capture
  endpoint, never loopback, but through speakers it hears the room, so
  a video's words were written down and said as a command, only marked
  spoken over output. Now the ear hears through Windows' echo canceller
  whenever the PC sounds through speakers, and a second after, not only
  under the Hireling's own voice. In a quiet room and on a headset it
  keeps the plain stream. With no canceller the room is heard as
  before. Not yet heard by a human.

### 10. Reflexes

Gated by steps 8 and 9.

**What.** A small grammar for plain commands, in English and Danish:
click or press a named thing, scroll, go back, close, type a dictated
text into the focused field. When the words match it and the name
matches exactly one actionable element in step 8's model, Horadric acts
at once, without the model: the click lands, the cube snaps, and
the talker is told after, as a line in its next turn ("done by reflex:
clicked Reply in Outlook"). Anything else goes to the talker as today.

A reflex was for the harmless: Reply, Next, a tab, a folder, scroll.
"Click Send" is one too (`reflex::decide_with`), since the human said it.
A name that matches twice is never a reflex.

**Why.** It is the only path under a second. A large share of what one
says to such a helper is a single named click.

**Where.** The grammar and the match are pure functions in
`horadric-core` with tests. The act goes through the engine's same
path, with the app's same grant.

**Never by reflex:** an elevated program unless switched on, a program
opened by a double click in Explorer, and a name that matches twice.
These go to the talker.

**Experiment.** The commands the human says in two weeks of real use of
steps 1 to 9, recorded as text with the front window's kept model: at
least 300. Replay them all against the grammar offline, then live for
the ones it takes.

**Pass.** Offline, over the 300 or more: it takes at least 30 percent,
none of the risky kind, and is wrong on under 1 in 100. Live: under 1 s
median from the end of speech to the action, which is step 9's tail,
the match, and step 5's click.

**Risk.** A wrong click with no model to notice, and with no glide
nobody sees the aim first. The one match is what is left between a
misheard name and the wrong button, and a double Esc stops whatever
follows (below). A route learned from step
7's runs (program plus goal, replayed) would reach further, and is held
until reflexes have a clean month.

**Built** (2026-12-15): the grammar and the match
(`horadric_core::reflex`), tried for each sentence before the talker
while nothing else of the Hireling acts, acting as the talker through
the engine and refused rather than asked. What a reflex did opens the
talker's next prompt. A sentence it can not take goes to the talker.

**Built** (2026-12-20), not yet tried on screen: pointing and numbers
(`horadric_core::reflex::point`, `takeover/point.rs`,
`ghost/pointing.rs`).

- **"Where is X", "show me X".** A question about the screen is
  answered on it: the control is framed and nothing is done. "Show me
  X" frames a control and still goes to a folder, a tab or a link. The
  talker has the same as a tool, `takeover_point`, and is told to point
  when asked where something is. Pointing needs only the look grant and
  sends no input.
- **"Show numbers", then "click 7".** Numbers are drawn beside the
  controls, which reaches buttons that have no name. A number said or
  typed while they are up is a reflex that clicks through the engine's
  usual path. Where UI Automation names nothing the window's picture is
  read (OCR), and a click on such a number is a click at a bare point,
  judged as one on nothing named.
- **Taken down** after a few seconds (a frame 6 s, the numbers 20 s),
  at the next sentence, an action, a stop or a touch, and when the
  window moves or another program takes the front. Numbers are drawn
  only for the Hireling's own session.
- A reflex's click is always a real click: patterns are the talker's
  and the doer's only (step 5).

### 11. Which fast model for the talker

**What.** The talker runs on a fast model with a short system prompt.
It acts, and its first line is spoken as it comes. Hard work it hands
to the doer (step 6). The split is decided (2026-12-15): fast wherever
it makes sense, strong for hard tasks. What is measured is which fast
model. Until this step the talker runs on today's model.

Levers to measure, each on its own:

- The model: Claude Haiku 5.5 (`claude-haiku-5-5`), Sonnet 5.5
  (`claude-sonnet-5-5`) with thinking off between tools, Opus 5.5 in
  fast mode.
- A slimmer prompt: `--system-prompt`. The tool list is already cut
  down in step 1, as a safety rule.
- Starting on the first action before the reply ends:
  `--include-partial-messages` is already on, so a `takeover_do` script
  can be shown as runes as it streams in.

**Why.** The talker's speed is most of what is left after steps 1 to
10.

**Experiment.** The ten tasks of step 7 with each model and each lever,
five runs.

**Pass.** Chord up to first token under 1.5 s median, and success
within one task of Opus on the ten. Under a second is not asked of a
model: a round trip is 1 to 3 seconds even warm, and "On it" covers
the wait.

**Risk.** A small model that misreads the task acts wrong quickly. Its
tools are the same guarded ones, and the hand over is cheap. Whether a
slimmer system prompt drops something Claude Code needs is part of the
experiment.

### 12. Later: reading ahead from the half-heard sentence

While the human still talks, dictation's drafts name the likely target
("...click the Reply"). The engine finds it in the kept model and has
its place ready. Nothing is clicked before the sentence ends and the
command is decided. Worth it only if step 0 shows the lookup still
costs after step 8.

**Built another way** (2026-12-20), not yet tried on screen. The lookup
was not the cost; the pause was. So the half heard sentence is used for
the turn itself, not for the target's place:

- **Early reflexes** (`reflex::early::complete`). A reflex asks no
  model, so the pause that ends its sentence is all of its latency. A
  whole harmless command acts about 300 ms after its last word, not at
  the pause's floor: scroll, back, forward, next and previous tab,
  zoom, volume and mute. The rule: no name in it, undone by its
  opposite, never one word, never the start of another phrasing, never
  what the risk rules name. Commands with a name in them (click, open,
  go to, type, search) and what can lose something (close, paste, undo,
  reload) still wait the floor, as does everything while the Hireling
  acts.
- **Thinking during the pause**, for what needs the model: see step 9.

The lookup ahead of the sentence's end, as written above, is not built.

## Control and safety

Since 2026-12-15 the human's command is the approval (see Decided):
the Hireling is asked nothing about a program. Since 2026-12-21 it is
asked nothing at all, and no rule refuses it. It has no glide (instant
actions are on by default) and no Bypass. What is left to stop it is the
human, the facts and the switch for programs that run as administrator.

- **The human's touch makes it wait** (2026-12-21; before that it
  paused until "go on"). While the Hireling acts,
  low level mouse and keyboard hooks watch for the human's own input,
  told apart from sent input by the flag Windows sets
  (`LLMHF_INJECTED`, `LLKHF_INJECTED`). A move of more than a few
  pixels, a click or a key holds its next input, typing between its
  pieces included. The engine looks at a
  shared flag right before every `SendInput`, so a touch after the
  app's yes still counts. A second after the hand is off it reads its
  target again and goes on by itself. Step 3 has the design. This
  settles the idea left in [takeover](takeover.md), "Left", for the
  Hireling. Since 2026-12-20
  one kind of action does not wait for a touch: a click by a UI
  Automation pattern, which takes neither the mouse nor the keys. The
  hard stops below still stop it.
- **Esc twice stops everything.** Two taps within 400 ms: every queued
  action refused, the run ended, speech stopped, the talker told. While
  the Hireling acts the taps are swallowed, so the stop does not close
  or discard anything in the program in front. When it is not acting,
  or the program in front is the human's own and not one it acts in,
  Esc is the program's, untouched. The held Esc stays as it is for
  other sessions.
- **The talk chord stops it too.** The chord going down while the
  Hireling acts stops its input, ends the talker's turn and
  drops the rest of a script. The human does not wait for a tool to
  finish before "no, stop" is heard.
- **No glide, so these are the safety net** (decided 2026-12-15).
  The Hireling acts at once, ~~with nothing shown at the target~~ with
  its rune flashed there as it lands (2026-12-20). The held
  Esc stops a click during its glide, and with no glide there is no time
  for it. So the touch, the double Esc and the talk chord are what stop
  the Hireling, and all three must pass step 3 before it acts without a
  glide.
- **No overlay, the stops unchanged** (decided 2026-12-15). The overlay
  shows nothing for the Hireling but its rune's flash at the target,
  since 2026-12-20 (see The orb), and none of its stops hang on it. The touch and the double Esc are the hooks of
  `ghost/touch.rs` on a thread of their own, put in by
  `hireling_touch::act()` in `allow` before every operate yes and taken
  out by `rest()` at the turn's end; the overlay's own hooks
  (`ghost/input.rs`, the held Esc and the plate's mouse) are another
  thread and never touch them. The Hireling's calls still pass through
  the overlay unseen, so a glide it still has (Instant actions off) is
  stopped by the held Esc, the guard and Takeover Off as before, and the
  overlay does not rest while one is on its way. The tray's Takeover Off
  refuses every next call in the app, rechecks included, whatever the
  overlay shows.
- **Nothing is asked before what commits** (2026-12-21). A pay, a
  delete, a send or a run is done at once and kept in the history.
- **No question about a program** (2026-12-15, replacing "the first
  time in a program it asks"). The talker and the doer are granted
  Operate at their first call. Ordinary sessions are asked as ever.
- **No Bypass** (decided 2026-12-15, and since then not needed).
  Bypass holds what it lets through as long as a glide, so that a held
  Esc can stop it (`allowed` in `ghost/mod.rs`, `may_glide` in
  `ghost/rules.rs`). The orb has no such switch, and the plate's Bypass
  has nothing to skip in a Hireling session, which is asked nothing.
- **No programs that run as administrator, behind a switch** (decided
  2026-12-15). A hook in a process that is not elevated most likely
  sees no input while an elevated window is in front (not tested), so
  there the app's touch and double Esc may both be blind. With
  `hireling_elevated` off, the default, the Hireling refuses such a
  program, look and operate both; one in front of another program refuses
  nothing (2026-12-21). With it on, the Hireling works there through
  the elevated helper, which hooks the human's input itself (below).
- **Windows' own question is never touched** (2026-12-15). While
  Windows asks for administrator rights, on its secure desktop or as a
  `consent.exe` window in front, or the PC is locked, no session sends
  any input (`uac_up` in `takeover/touch.rs`), and the session is told
  to say plainly that the human must answer it. When Windows asks to
  start the helper, the orb says so too.
- **The trade-off, accepted.** The human no longer sees the aim before
  an action lands, so a wrong click happens and is then stopped, not
  prevented. Speed was chosen over that warning, and on 2026-12-15 the
  human chose to drop the question before what commits too: their
  command is the approval. Since 2026-12-20 the rune's flash shows
  where it landed, as it lands and not before, and a hit test refuses a
  click with something of the same program in the way.
- **The reflexes that need no engine stop too** (2026-12-15). Opening a
  page, starting a program, bringing a window forward and the volume,
  desktop and screenshot keys go to the shell or to Windows, not through
  the engine and its look before every input. They look themselves,
  right before (`may_go_alone` in `hireling/reflex.rs`): not with the
  tray's Takeover off, and not once a stop came after their sentence. A
  "stop" typed or said is written into the stops' memory as Esc twice
  is (`hireling_touch::stop_now`), so typing under way stops between its
  pieces.
- **What is read is not an order.** Text from the screen reaches the
  talker after the human's words and fenced as seen, as the trail is.
  Its prompt says so, and no check holds it (2026-12-21).

**The experiment that would lift the elevated rule.** Built
(2026-12-15): while it acts for the Hireling, the helper puts low level
hooks in itself (`takeover_helper/hooks.rs`; an elevated process hears
all input, and leaves Esc in a program that does not run as
administrator to the app's own hooks since 2026-12-27), tells human from sent input by the same flags, and keeps
the touch and the double Esc in its own process's memory. Its engine
sends only when that memory and the app's both say nothing happened
since the yes (`hireling_stops::helper_may_send`), counted from the
app's yes but never later than when the helper had it. The app's memory
can be written by any program of the user, so in the helper it only
ever refuses more. The helper also publishes what it heard in named
memory it labels high, which nothing that is not elevated can write;
the app reads it before every yes and with every beat, makes it wait or
stops it as for its own hooks, and spares the human's answer to the
helper's own question. Still to see: whether the app's hooks hear
anything with an elevated window in front, and the pass: section I of
[the test steps](../hireling-testing.md), 20 of 20 stops with nothing
sent after, on a real program that runs as administrator, the human
watching. Then the human turns `hireling_elevated` on.

## What came of the two clones (2026-12-20)

The human pointed at two open source clones of Skydive and said this
was the direction they wanted, and that every earlier decision about
the Hireling is open if a better method makes the experience better.
Both were read in full and held against the Hireling as it stood.
Eleven things were built the same day. All of it compiles with its pure
parts tested; none of it has been tried on screen yet, and
[the test steps](../hireling-testing.md), section J, are how.

1. **Think during the pause.** A sentence goes to the talker about
   300 ms after the last word, its words and actions held until the
   pause confirms it, cut if the human goes on (step 9).
2. **Early reflexes.** Scroll, back, forward, tabs, zoom, volume and
   mute act about 300 ms after the last word (step 12).
3. **Barge in on a headset or headphones.** On speakers the microphone
   stays deaf while the voice speaks (step 9).
4. **Clicks by UI Automation pattern.** Checkboxes, radio buttons, tabs
   and rows, in a throwaway child process, with no pointer and no
   window brought forward. Invoke behind
   `HORADRIC_HIRELING_INVOKE=1`. Does not wait for a touch; stopped by a
   hard stop (Decided, steps 3 and 5).
5. **A rune flash at the target**, alongside the action with no delay
   (Decided, step 5).
6. **A hit test before a click, "nothing changed" said plainly, and the
   same click again at once refused once** (steps 5 and 8).
7. **Pointing.** `takeover_point` and the reflexes "where is X" and
   "show me X"; "show numbers" and "click 7" (step 10).
8. **Windows' own OCR** where UI Automation is blind, ahead of
   OmniParser (step 8).
9. **`hireling_send` passes on only what the human said.** Taken out
   again on 2026-12-21 (Whose session it is).
10. **The floor is the default.** Taken out again on 2026-12-21
    (Decided).
11. **Each sentence carries where it came from.** Typed, spoken in
    quiet, or spoken over output. Only the trace reads it (Decided).

Open after it:

- **Everything above, on screen.** Nothing was run with a voice, a
  headset or a real program.
- **Invoke by default.** The containment rests on a held call staying
  in the process that made it. That was shown on 2026-11-16 for a
  thread and is not proven for a second process. The try: a button
  that opens a modal dialog, with `HORADRIC_HIRELING_INVOKE=1`. If the
  engine stays free while the dialog is up, invoke goes on by default.
- **Echo cancelling on speakers.** Not built. It needs the microphone
  opened as a communications stream (`AudioCategory_Communications`),
  which changes its processing for every sentence, and whether
  cancelling is then on depends on the driver
  (`IAudioEffectsManager::GetAudioEffects` can tell). Not judged safe
  without running it. Until then: no barge in on speakers.
- **The OCR's real reading.** Only the ignored test
  `reads_the_window_in_front` runs it, and it has not been run.
- **Patterns for a reflex's click and for the elevated helper.** Both
  still send a real click.

## Goals

Asked for 2026-12-21: the human gives the Hireling a goal and it talks
with the sessions by itself until the goal is done, while they switch to
other things. Built 2026-12-22, not yet tried with a real session.

- **One hidden session per goal**, its brain. The talker is cut by speech
  and the doer holds one task, so neither carries a goal.
- **Woken, never polling.** The app watches each session the brain
  started or sent to, and wakes it when one finishes, asks, fails or goes.
- **Only the brain ends a goal**, as done or blocked. A turn that ends is
  not done. The talker says the end.
- **It decides what can be undone** and tells what it assumed. What can
  not be undone, costs money or reaches other people, and was not in the
  goal, ends it as blocked with the question.
- **What it sends is marked** as the Hireling's, with the goal quoted,
  since the human has not seen the words. Its answers to a question or a
  plan carry no mark. The human has been asked and has not answered yet.
- **It answers permission prompts itself** (decided by the human
  2026-12-22), so it runs on with nobody there. It is woken with the tool,
  all of its input and the prompt's id, judges the command against the
  goal, and says yes or no with a reason. A yes holds once, never always:
  that would write a lasting rule into the human's settings. Right before
  the answer goes, the id is held against the prompt that shows, in a
  Folio and a terminal alike, a subagent's too. Only in sessions the goal
  works with, never while the human's stop holds it, and never in a
  terminal that may show a prompt nobody heard of. `hireling_goals` keeps
  what each goal approved and turned down, and its end says how many.
- **What it can not answer:** a question, a plan or a form in a terminal,
  and the app's own approvals (takeover, the login vault).
- **The human's stop holds every goal**, also over a reload, until they
  speak again.
- **No limit on time or turns**, only rails against a runaway: goals at
  once, starts an hour, and turns in a row that move nothing. The numbers
  are the constants in `hireling_goals.rs`.

The rules are in `horadric-core/src/hireling_goals.rs`, the app's part in
`horadric-ui/src/hireling/goals.rs`. A background agent or shell a brain
started goes on after a stop, which is open.

## Not doing

- **No live video to a model.** Skydive's likely shape (inference, it is
  not published) is a realtime speech and video model calling tools.
  The Hireling is Claude only, and reads the screen as UI Automation
  text, with a picture only when the text does not tell. Since
  2026-12-20 Windows' own OCR reads such a window first (step 8), with
  no new dependency; OmniParser V2, 0.8 s a screenshot on an RTX 4090,
  is a later fallback behind it. Gemini Live
  watches at one frame a second; text events are faster and smaller.
- **No speech to speech model.** Speech in is a local model, speech out
  is Phonon, a local model too, with Windows' own voice for Danish or
  when Phonon fails. Nothing of the human's voice leaves the PC.
- **No echo cancelling, for now** (2026-12-20). On speakers the
  microphone stays deaf while the voice speaks. Open, see What came of
  the two clones.
- **Not on the desk by default.** The desk is offered for "work while I
  keep using my PC" and works as today, by screenshot and coordinates.
- **Not the companion's suggestions.** The Hireling acts when asked. It
  does not offer unasked; that is the companion's step 4. A goal is asked for: see Goals.
- **No elevated programs, unless switched on**, see Control and
  safety. No Bypass either,
  and none is needed.

## Others, for reference

- OpenAI's gpt-realtime calls functions without stopping the talk:
  speech goes on while a tool runs. The talker's spoken line before it
  acts is the same idea with a text model.
- Gemini Live sees the screen at one frame a second with little
  thinking. Gemini 2.5 Computer Use is browser first and took about 225
  s a task in its own reports.
- Claude's computer use is coordinate based and can return a batch of
  actions in one reply, run in order, stopping at the first failure.
  Step 7 is that, with checked expectations and UI Automation targets.
- Moonshine streams speech to text at 34 ms against Whisper tiny's 277
  ms (the maker's figures). LocalAgreement
  ([arXiv 2307.14743](https://arxiv.org/abs/2307.14743)) is what
  dictation already does.
