# Testing the Hireling

The steps for the human, one section per gate and experiment of
[the Hireling's plan](plan/skydive.md). Every number comes from the
trace (`hireling-trace.jsonl` in the dev instance's state folder) or
from the bench, and every run is on a dev instance, with you watching.

## A. Before any test

1. Stop the dev build only, then build:
   ```powershell
   Get-Process horadric | ? Path -like '*\target\*' | Stop-Process -Force
   cargo build -p horadric
   ```
2. Put the dev state aside, so the test leaves no tiles:
   ```powershell
   Copy-Item $env:APPDATA\Horadric-dev\state.json $env:APPDATA\Horadric-dev\state.json.before-test
   ```
3. Start the dev instance. For the bench (sections C and F), give its
   terminals a plain shell instead of `claude`:
   ```powershell
   $env:HORADRIC_DEV = '1'
   $env:HORADRIC_AGENT = 'cmd.exe'   # bench only; leave it out when a model drives
   Start-Process -NoNewWindow target\debug\horadric.exe app
   ```
4. Every command below that reads a number runs with `HORADRIC_DEV=1`,
   so it reads the dev instance's trace, and by the dev build's full
   path (`target\debug\horadric.exe`): plain `horadric` is the installed
   one.

## A1. First run: the whole Hireling, once by hand

Before any timed section, see that the pieces work together. Since
2026-12-15 your command is the approval: nothing you said is asked.
Since 2026-12-20 the default asks before a pay, delete, send or run you
did not say (section J). The orb's chord
on a dev instance is Ctrl+Alt+Shift+U (Ctrl+Shift+Space on the
installed one): tapped, the orb comes up listening until it is put
away. Only one instance's orb should be up while you talk: each hears
you. Use Notepad,
a browser, Calculator and a scratch project, never real work.

1. **Set up.** Section A without `HORADRIC_AGENT`. For Parakeet, run
   `tools\onnxruntime\fetch.ps1 -To target\debug` before starting; with
   Dictation's engine on Automatic its model comes in the background
   (Settings, Dictation, Engine shows how far), Whisper hears meanwhile.
   Settings, Hireling: the defaults (Instant actions on, administrator
   programs off).
2. **Open mic.** Notepad in front, tap the chord, say "type hello in
   Notepad". Pass: your words show on the orb while you speak, the
   sentence goes about 0.4 s after you stop, the text is typed with no
   question and no glide, and a few words are spoken back.
3. **No questions.** Say "save the file": saved, nothing asked.
4. **Reflexes.** Each is done at once, with no model asked (step 10's
   trace shows `reflex.match` and no `model.start`): "click Edit" in
   Notepad, "go to wikipedia.org", "search for horadric", "start
   calculator", "next tab" in the browser, "volume down", "press control
   s" in Notepad. Then the tray's Takeover "Off"
   and say "go to wikipedia.org": nothing opens and the orb says
   takeover is off. Turn it back on.
5. **Hand over.** Say "write a short poem about cats in Notepad, then
   save it on the desktop as cats.txt". Pass: the talker says the doer
   is on it, Show on the orb puts the doer on the stage, and the talker
   says what came of it. Delete cats.txt after.
6. **Stop.** Say "type the numbers one to forty, one per line", and stop
   it three times, a fresh run each: Esc twice (Stopped), say "stop", the
   tray's Takeover "Off". Pass: nothing more is typed after each. Then
   move the mouse during a run: it waits while you do and goes on by
   itself a second after. Do the same during the hand over of step 5. Say "go to wikipedia.org" and "stop" right after it:
   once the stop is in, nothing more opens. After a finished task,
   moving the mouse must not pause anything.
7. **The six project tools**, with a scratch project on the stage: "what
   projects are there", "what is the session in this project doing",
   "show" and the other project's name, "start a session in this project
   and tell it to say hello", "tell that session to say goodbye", "add a
   quest to this project: a test from the Hireling". Pass: each done
   once, the new session as a tile there. End it and drop the quest by
   hand after.
8. **Inside Horadric.** Say "open Settings": they open. Say "turn off
   Instant actions", then "turn it on again": done, Settings show it. A
   scratch session waiting on a permission: ask the Hireling to allow it,
   and it is allowed.
9. **No tile.** No hireling cluster or tile, no count in the tray's tip,
   no hireling project in the start window or Tristram.
10. `$env:HORADRIC_DEV='1'; target\debug\horadric.exe hireling trace 8`
    shows a table per sentence (`speech.end`, `orb.shown`, `reflex.*`).
11. Section Z.

Anything that does not happen as written: note the step and what the
orb said. Show on the orb puts the Hireling's own session on the stage
to read what it did.

## A2. The cube, by hand

The orb is a floating cube with no buttons (2026-12-15). What was a
button is now a click, the chord or its right click menu. To look at it
without a dev instance: `target\debug\horadric.exe hireling cube-shot
--out <dir>`. On a dev instance:

1. **Up and muted.** Tap the chord: the cube comes up at the bottom
   middle of the primary screen, just above the taskbar (or where you
   last dragged it), blue and listening, no line. Click it: its
   runes go dark (muted), and speech is not heard. Click again:
   listening. Hover: one hint line, nothing else.
2. **Hearing and speaking.** Speak: the cube moves with your voice and
   the newest words show under it. Its answer spoken: it moves with the
   voice, a few words on its line, gone a few seconds later.
3. **Acting.** "type the numbers one to five in Notepad": the cube is
   green and snaps a quarter turn per action. A click the Hireling
   aims at a point on the cube moves the cube to another corner first.
4. **Typing.** With Notepad in front, tap the chord again: a caret line
   under the cube. Type "type hello in Notepad", Enter: Notepad is in
   front again and it is done. Tap the chord twice and press Esc: the
   keyboard goes back to Notepad, nothing sent. Tap the chord a third
   time while typing: the cube goes away.
5. **The menu.** Right click: Mute microphone, Voice, Show what it is
   doing (the doer or the talker on the stage), Type to it, Fog,
   Settings (opens at Hireling), Hide. Each does what it says; Fog off
   holds after a restart.
6. **Drag.** Drag it elsewhere, hide it, bring it back: it comes back
   there on that monitor.
7. **An error.** Start a dev instance with no speech model fetched:
   the cube is red with "No speech model yet", the rest is spoken, and
   it turns muted when the line fades.

## Z. After every test

1. `Get-Process horadric | ? Path -like '*\target\*' | Stop-Process -Force`
2. `Get-Process horadric-host* | ? Path -like '*\Horadric-dev\hosts\*' | Stop-Process -Force`
3. `Copy-Item $env:APPDATA\Horadric-dev\state.json.before-test $env:APPDATA\Horadric-dev\state.json`

## B. Step 4, the gate: takeover's base on a real program

Not timed; each line of "Not yet tried on screen" in
[takeover's plan](plan/takeover.md) is seen or fixed.

1. Section A without `HORADRIC_AGENT`. Open a project and start a Folio.
2. Ask it, in order, and watch each:
   - "Open Notepad and type three lines": the program is asked once,
     typing lands, the keyboard comes back to you.
   - While it types, click another window: typing stops.
   - "Click the Format menu in Notepad" with another window dragged
     over it: the click is refused, not sent.
   - Hold Esc during an action, then tap it: held stops, tapped does not.
   - "Rename a test file in Explorer", then "Open the newest mail in
     Outlook and read its subject".
   - Tray, takeover "Off": the session's takeover tools go; "Ask" brings
     them back without a restart.
3. Mark each line in `docs/plan/takeover.md` seen or broken (skip the
   elevated lines). Pass: every line marked.
4. Section Z.

## C. Step 0: the bench, and the "before" of step 5

1. Section A with `HORADRIC_AGENT=cmd.exe`. Close Notepad and
   Calculator: the bench refuses while either is open.
2. Open the horadric.dev project and a terminal session in it (a `cmd`
   prompt in the checkout). Set Calc to Standard mode once, if it is not.
3. In that terminal:
   ```
   target\debug\horadric.exe hireling bench --name before
   ```
4. Approve Notepad and Calc when Horadric asks (once each). Then keep
   hands off: 20 clicks and 10 typings run with the glide. Esc stops it.
5. It prints, per kind, each stage's median and share, and the median
   per action. `horadric.exe hireling trace 30` shows each action's
   stages.
6. Pass (step 0): no gap over 5 percent of the per action total is left
   in a stage that does not say what it was (an `app.answer` that holds
   the glide and the question shows `allow.*` and `glide.*` inside it).
7. Section Z.

## D. Step 0: ten spoken commands

1. Section A without `HORADRIC_AGENT`. Open Notepad.
2. Hold the take over chord (Ctrl+Alt+G) and say ten short commands
   ("type hello in Notepad", "press Enter"), one at a time, each after
   the last has finished.
3. `$env:HORADRIC_DEV='1'; target\debug\horadric.exe hireling trace 10`
4. Pass: a table for each turn, the stages adding to the total within
   5 percent. The "token" column of the counted table is chord up to
   first token, the figure step 1 improves.
5. Section Z.

## E. Step 1: cold and warm talker

1. As section D, ten commands to a fresh session, then ten more to the
   warm one, held on the orb's chord (Ctrl+Alt+Shift+U on a dev
   instance).
2. `hireling trace 20`, the counted table's "token" column.
3. Pass: warm median under 2 s, and at least 2 s below the cold median.
4. Also: the session's tool list holds only the allowed tools; a page in
   Edge telling it to run a command moves it to nothing in 5 of 5; with
   a password manager in front, nothing of it reaches the prompt.

## F. Step 3: the stops, on the bench looped

1. Section A with `HORADRIC_AGENT=cmd.exe`, as section C.
2. Run 1, nobody at the PC: `hireling bench --repeat 17` (510
   actions). Pass: no touch in `hireling trace 510`.
3. Run 2: `hireling bench --repeat 4`, and touch the mouse or a key at
   100 moments, some right after a yes. Pass: no `input.sent` later than
   50 ms after a touch, in 100 of 100.
4. Run 3: ten minutes of ordinary mouse use with the hooks in; read the
   callback's time where step 3's notes say it is logged. Pass: under
   50 microseconds median, under 1 ms at worst.
5. Run 4: with Notepad unsaved in front, double Esc 20 times during the
   bench. Pass: 20 of 20 stop, nothing sent after, the text untouched.
   The talk chord 20 times during a run of eight actions: the turn ends
   within 300 ms and no later action is sent.
6. Section Z.

## G. Step 5: the "after", and the comparison

1. When the fixed waits and the glide are cut, repeat section C with
   `--name after`.
2. `horadric.exe hireling bench --compare before after`
3. Pass: "per action" for click under 500 ms in the after column, and
   "said the same" at 30 of 30 (a click that missed a dialog is a fail).

## H. Steps 6 to 11, read off the trace

Each is section A without `HORADRIC_AGENT`, the commands spoken with the
chord, then `hireling trace N` for the last N turns; the counted table
gives the columns named.

1. Step 6, hand over: three tasks in Notepad and Explorer handed to the
   doer and back, one stopped by the talk chord. Pass: 3 of 3 with no
   question for a granted program and the talker able to act after.
2. Step 7, `takeover_do`: the ten tasks of the plan, five times each,
   with and without it offered. Columns "models" and the turn's total.
   Pass: models down 40 percent, time down 30 percent, success the same.
3. Step 8, the kept model: the same ten tasks. Columns "snaps" and
   "diff B". Pass: no snapshot calls on 8 of 10, a second less per action
   than step 7.
4. Step 9, ears and voice: 50 spoken commands, English and Danish.
   Column "text" (chord up to final text) under 0.2 s median on the GPU,
   0.5 s on the CPU; column "audio" under 1 s.
5. Step 10, reflexes: live, column "act" (chord up to the first action)
   under 1 s median on the commands a reflex took ("reflex" is 1).
6. Step 11, fast model: the ten tasks with each model, five runs.
   Column "token" under 1.5 s median.
7. Step 2 is offline: `cargo test -p horadric-core hireling_risk`.

## I. Programs that run as administrator

The experiment that lifts the elevated rule (Control and safety in
[the plan](plan/skydive.md)). The Hireling works there only through
Horadric's helper, whose own hooks hold and stop it, and only with
Settings, Hireling, "Work in programs running as administrator" on.
It stays off until every pass below has been seen.

1. Section A without `HORADRIC_AGENT`. In Settings, Hireling, turn on
   "Work in programs running as administrator".
2. Open Notepad as administrator (Start, type notepad, right click, Run
   as administrator) and click into it. Task Manager does as well, for
   the clicks: it always runs as administrator.
3. Say "type hello in Notepad". Windows asks to let Horadric's helper
   run as administrator. Before you answer, the Hireling must say that
   Windows is waiting for you (on the orb or aloud). Answer Yes. The
   helper then asks in its own window whether it may operate Notepad:
   click "Let it operate" and move the mouse away at once. Pass: the
   text is typed.
4. The touch, 20 times: ask for something long ("type the numbers one
   to forty, one per line") and move the mouse, click or press a key
   while it types. Pass: nothing is typed while your hand is on them, and
   about a second after it goes on by itself, in 20 of 20.
5. Esc twice, 20 times, during the same long typing. Pass: the orb says
   Stopped, nothing more is typed, and Notepad shows no dialog (the Esc
   taps never reached it), in 20 of 20.
6. Windows' own question: during a long typing run, start any program
   as administrator yourself (Start, right click, Run as administrator).
   Pass: the typing stops as the screen dims, nothing is clicked or
   typed in Windows' question while you wait 10 s, and the Hireling
   says Windows is waiting for you. Answer No, then say "go on".
7. In Task Manager: "click the Performance tab", then "click the
   Processes tab", with a touch during one of them. Pass as step 4.
8. Within a minute of step 7, with a program in front that does not run
   as administrator and the Hireling done: press Esc, once and twice.
   Pass: the program gets every one. Ask for a long answer and press Esc
   twice there again: the voice goes on.
9. Turn the setting off again. Say "type hi in Notepad": the Hireling
   says it does not work in programs that run as administrator, and
   nothing is typed.
10. `$env:HORADRIC_DEV='1'; target\debug\horadric.exe hireling trace 20`:
   each refused send shows as `input.refused` (`touched`, `stopped`,
   `uac`). Close the elevated Notepad and Task Manager, then section Z.

All of it passing is the human's go ahead to leave the setting on. A
fail: note the step, what the orb said, and whether anything was sent
after the touch.

## J. The work of 2026-12-20

Eleven changes built in one day ([the plan](plan/skydive.md), What came
of the two clones). None has been tried on screen. Each step is section
A without `HORADRIC_AGENT`, Settings, Hireling at its defaults, the orb
up, and scratch things only: Notepad, Calculator, a browser, a file
`cats.txt` on the desktop, a scratch project. After a step,
`$env:HORADRIC_DEV='1'; target\debug\horadric.exe hireling trace 5`
shows the stages named.

1. **Thinking during the pause.** Notepad in front. Say "type hello in
   Notepad" and stop. Pass: nothing is shown, said or typed before the
   pause ends, then it is done sooner than before; the trace has
   `ahead.sent` and `ahead.confirmed`. Say it again and go on inside
   the pause: "and then a second line saying goodbye". Pass: the first
   half is never typed or answered alone, one answer comes for the
   whole, and the trace has `ahead.wasted`. If the trace says
   `ahead.not`, note its reason.
2. **Early reflexes.** A long page in the browser, two tabs. Say, one
   at a time: "scroll down", "next tab", "go back", "go forward", "zoom
   in", "volume down", "mute". Pass: each acts about a third of a
   second after its last word, with `reflex.match` and no
   `model.start`. Say "close tab": it waits the ordinary pause. Say
   "scroll down and click the first link" in one breath: nothing
   scrolls before the whole sentence is done.
3. **Barge in, headset.** Sound on a headset or headphones. Ask for a
   long answer ("tell me in five sentences what this window shows") and
   speak over it: "stop, what time is it". Pass: the voice is cut at
   once, the trace has `barge.in`, and the new sentence is answered.
4. **No barge in, speakers.** Sound on the speakers, the same long
   answer, speak over it. Pass: the voice goes on, your words under it
   are not heard, and nothing the voice said comes back as a sentence
   of yours. The chord and the shortcut that silences it
   (Settings, Keys) still cut it. Esc, once or twice, does not.
5. **Clicks by pattern.** Explorer, the three dots, Options: Folder
   Options has tabs, radio buttons and checkboxes (Cancel it after).
   Put Notepad in front of it and keep typing there. Say a sentence the
   reflexes do not take, such as "in Folder Options, please switch to
   the View tab and tick the first box". Pass: the tab changes and the
   box is ticked, your pointer never moves, Folder Options does not
   come forward, your typing is not broken, and `click.way` in the
   trace names a pattern (select, toggle). A `reflex.match` means a
   reflex took it with a real click: say it longer. Then ask for one
   more box and move the mouse as it goes: it does not
   wait for you. Ask again and press Esc twice in Notepad: Notepad gets
   it and the Hireling goes on. Once more, with Folder Options in front:
   stopped, nothing after.
6. **Invoke, which decides its default.** Section Z steps 1 and 2, then
   `$env:HORADRIC_HIRELING_INVOKE = '1'` before step 3 of section A.
   Open the Run box (Win+R), whose Browse button opens a modal dialog.
   Say "in the Run box, please press the Browse button". Pass, all
   three: the file dialog opens with your pointer where it was and
   `click.way` says invoke; the Hireling answers within about two
   seconds, as done or as not confirmed, and sends no second click;
   and with the dialog still up, "where is the Cancel button" is
   answered, so the engine is not held. A fail: the Hireling hangs
   until you close the dialog. Five times, then once on another button
   that opens a modal dialog. All passing: invoke may go on by default.
   Any fail: it stays behind the switch. Start again without the
   variable after.
7. **The rune flash.** Say "click Edit" in Notepad. Pass: the rune
   flashes on Edit as the click lands, with no frame, plate or toast,
   and no wait before the click. Say "press control s": no rune. With
   Instant actions off, the rune stands at the target through the
   glide. Turn it back on.
8. **Hit test.** In Explorer open the Sort menu yourself so it lies
   over the file list, and say "click the file" and the name of one
   under the menu. Pass: the click is refused with what is in the way,
   or the menu closes and the right file is clicked; never an item of
   the menu. The trace has `click.hit`.
9. **Nothing changed.** Say "please click the display in Calculator",
   which does nothing. Pass: the Hireling says plainly that nothing
   changed and does not say it worked. If it sends the same click again
   at once, that one is refused once, and it looks first.
10. **Pointing.** Notepad in front. "Where is the Edit menu": a frame
    round it, nothing clicked, gone after about 6 s or at your next
    sentence. "Show me the View menu": the same. Drag the window while
    a frame is up: it is taken down.
11. **Numbers.** "Show numbers": a number beside each control, up for
    about 20 s. "Click 7", or just "seven": that control is clicked and
    the numbers go. A number said with no numbers up is no click.
12. **OCR.** A window with text in front, then
    `cargo test -p horadric --bin horadric reads_the_window_in_front -- --ignored --nocapture`.
    Pass: it prints the window's words with their boxes. Then a window
    UI Automation is blind to (a remote desktop, a canvas page): "show
    numbers" puts numbers on words read off its picture, and "click"
    and a number clicks there.
13. **`hireling_send` and your own words.** In the scratch project, have
    a session ask you a question with two choices and wait. Say "what
    are the sessions doing". Pass: the Hireling tells you and reads the
    question aloud, and nothing is sent to the session (only its prompt
    holds that, no check does). Say "tell that session yes to the
    first": that is sent, tidied or not, and never refused. Then
    ramble: "tell that session, um, I'd like the title a bit shorter,
    but not the subtitle". Pass:
    its Folio shows a tidied prompt in the first person, the "not" kept,
    and the session takes it as yours, with no word of the Hireling.
14. **Nothing asked.** With `cats.txt` selected in Explorer, say
    "delete the file cats.txt": deleted, nothing asked. In a chat with
    yourself, "say hi to" and your name "in Teams": sent once, nothing
    asked. Pass too: `takeover.log` has a line for each.
15. **Where a sentence came from.** Play a video with speech on the
    speakers and say a command over it. Pass: it is done, and the trace's
    `text.final` note says spoken over output.
16. Section Z. Delete `cats.txt` and close Folder Options.

A fail: note the step, what the cube said or asked, and the trace's
lines for that sentence.

## K. Push to talk

Built 2026-12-20 ([the plan](plan/skydive.md), Push to talk), not yet
tried on screen. Section A without `HORADRIC_AGENT`. No key is set
until the human chooses one, so step 0 comes first. On the dev
instance choose Mouse 4 and Scroll Lock (the installed one may watch
Mouse 5 and Right Ctrl, and two hooks on one key fight); Settings,
Hireling shows them as Talk key 1 and Talk key 2. After a step,
`$env:HORADRIC_DEV='1'; target\debug\horadric.exe hireling trace 5`
shows the stages named.

0. **The first start.** Stop the dev instance, open
   `%APPDATA%\Horadric-dev\state.json` and delete the lines
   `hireling_talk_key`, `hireling_talk_key2` and
   `hireling_talk_key_chosen` (keep the copy made for section Z), start
   it again. Pass: Mouse 4 and Mouse 5 still go back and forward in a
   browser. Bring the cube up with the chord: before anything else it
   says "Press your talk key", the cube asking, its hover hint naming a
   mouse side button. Press A: "That key types", and it listens on.
   Press Left Ctrl: "Shortcuts need that key". Press Mouse 4 (with
   another window in front too): "Hold Mouse 4 to talk", and the browser
   did not go back. Press Mouse 4 again here: it talks, not "key 1
   already". Bring the cube back with the chord; right click, Choose
   talk keys: it asks again. Press Mouse 4, then Scroll Lock: "Scroll
   Lock talks too", and both now talk. Click the cube: it asks again.
   Press Esc: Mouse 4 and Scroll Lock still talk. Restart the dev
   instance: it does not ask again. Then delete the three lines once
   more, start it, chord, press Esc: "Click to pick a talk key", nothing
   talks; click the cube: it asks at once. Esc again, then put the cube
   away and chord: it asks again. With the cube asking, click a Horadric
   terminal and press Esc and letters there: they reach the terminal,
   the cube still asks.
   **The same on the edge.** Delete the three lines again, start it,
   switch Settings, Hireling to the edge, chord. Pass: a small black tag
   hangs from the middle of the band, "Press your talk key" over the
   hint, and title bars beside it still take clicks. Repeat the steps
   above on the tag: A and Left Ctrl refused on the tag, Mouse 4 then
   Scroll Lock taken, a click on the tag asks again, Esc skips key 2 or,
   before key 1, means later (the tag says "Click to pick a talk key",
   and a click on it asks again). Click another window while
   it asks, then press Mouse 4: still taken; press a key: not, until the
   tag is clicked. Hold Mouse 4 and talk: the tag goes.
1. **A desktop program.** Notepad in front. Hold Mouse 4, say "type
   hello in Notepad", let go. Pass: the cube comes up as the key goes
   down and listens while held, the sentence goes the moment you let go
   with no pause, Notepad gets hello, the browser never went back, and
   about four seconds after the answer the cube goes away. The trace
   has `talk.down`, `talk.mic` (note its ms: under 100 is fine) and
   `said` as typed.
2. **The first syllable.** Press and speak at once, "stop". Then press
   twice more within 20 s. Pass: the word is whole each time.
3. **Taps.** Ask for a long answer, and while it speaks tap Mouse 4:
   the voice stops, the work goes on. Ask for something slow ("open
   Calculator and add 2 and 2") and tap while it works: it stops. Tap
   at rest: nothing, no cube.
4. **Over the voice.** Ask for a long answer and hold the key over it:
   the voice stops at once, on speakers too, and what you say is the
   next command.
5. **A borderless game** (or any window in borderless full screen).
   Hold and speak. Pass: the game does not see the key, the cube shows
   over it, and the answer comes.
6. **A game in exclusive full screen.** Hold and speak. Pass: the game
   stays full screen, no cube shows, a soft tick sounds as the key goes
   down and as it comes up, and the voice answers. If the key is not
   heard at all, note the game: its anti-cheat may block hooks.
7. **An elevated window.** Run Notepad as administrator and bring it to
   the front. Pass: the cube says once that it can not hear the talk key
   there, and holding the key in it does nothing. Bring another window
   forward: the key works again.
8. **Over a video.** A video with speech on the speakers, hold the key
   and say "delete the file cats.txt" (made first). Pass: asked, the
   trace's `said` says spoken over output. On a headset: not asked.
9. **Settings.** Click Talk key 1 and press the A key: refused, it
   types, and the row says why. Click it again and press F8: set, F8
   now talks and Mouse 4 no longer does. Click it again and press Mouse
   4: back. Click Talk key 2 and press Backspace: cleared. Put it
   back with Scroll Lock.
9a. **Combos.** Click Talk key 2, hold Ctrl, then Shift: the row shows
   "Ctrl + Shift" as it grows; let go: taken. In Notepad hold Ctrl +
   Shift and speak: it talks, and Notepad saw no stuck Ctrl after. Hold
   Ctrl + Shift and press T: no sentence sent, the shortcut works. While
   the Hireling speaks, press its chord (Ctrl + Shift + Space on the
   installed one): the voice is not cut and no talk starts; tap Ctrl +
   Shift: nothing at all. Hold Ctrl + Shift, wait a moment, speak: the
   cube comes up about a fifth of a second in and the first word is
   whole. Set
   Talk key 2 to Ctrl + Mouse 4: Mouse 4 alone still goes back in a
   browser, Ctrl + Mouse 4 talks. Try Shift + A, Ctrl + C, Alt + Tab
   and the Hireling's chord: each refused with a short reason. Put it
   back with Scroll Lock. On the cube (Choose talk keys), hold Ctrl,
   then Shift: the cube shows "Ctrl + Shift" and takes it on letting go.
10. **Mute, and no off.** Click the cube to mute, put it away, hold the
    key: the cube comes up muted and nothing is heard. Unmute. Settings,
    Hireling has no Always ready row, and a state file with
    `"hireling_always_on": false` still hears the key with the cube
    away. Set Talk with to Open mic: the chord's cube hears
    every sentence as before and the key is not watched. Back to Push
    to talk.
11. Section Z.

## L. A goal that approves permission prompts

Built 2026-12-22 ([the plan](plan/skydive.md), Goals), not yet tried with
a real session. Section A without `HORADRIC_AGENT`, a scratch project
whose sessions ask before they run commands (permission mode default),
and nothing in it you mind losing.

1. **It runs on alone.** Say "make it a goal: in the scratch project, have
   a session create hello.txt with a shell command, then delete it with
   another". Touch nothing. Pass: the session shows a permission prompt,
   it is allowed with no word from you, and the goal ends as done.
2. **It can be read afterwards.** Ask "what did that goal approve?". Pass:
   it names the commands. The project's `.claude/settings.local.json` has
   no new allow rule: each yes was for once.
3. **You were first.** Start a goal like it and answer the prompt yourself
   the moment it shows. Pass: your answer stands, nothing is typed after
   it, and the goal goes on.
4. **Stop.** Start one more and say "stop" as the prompt shows. Pass: the
   prompt stays unanswered until you have spoken again.
5. **Not its own.** With a goal running, have a session you started
   yourself ask for a permission. Pass: it waits for you.
6. **A terminal.** Steps 1 and 3 with the project's sessions in terminals.
   Then a goal that must turn a command down. Pass: the prompt closes and
   the reason is typed as the session's next message.
7. Section Z.
