# Implementation plan

Where Horadric is, what comes next, and what was decided along the way. It
is the handover document: someone picking the project up cold should need
nothing else.

This page is the index of work still to do. Each part is a file of its
own in [plan/](plan/), with its reasoning and decisions. Read this page,
then open only the parts your work touches. A new part is a new file in
`plan/` and a line here under Next.

When a part is built, its decisions, traps and untested corners go into
the lore as notes (`lore_note`, naming the code files), and its file and
line here are deleted. So what was decided about anything already built
is found with `lore_recall`, by question or by file, and the old plan
files are in git history (removed 2026-10-19).

Ideas that are not planned yet, most of them from the Diablo name, are in
[IDEAS.md](IDEAS.md).

## Shape of the thing

Seven crates, one binary.

| Crate | Owns | Platform |
|---|---|---|
| `horadric-core` | Session, Phase, Registry, the state machine | any |
| `horadric-hooks` | The localhost listener, its client, the settings installer | any |
| `horadric-link` | The relay and the crypto for linked machines | any |
| `horadric-pty` | Pseudo consoles (ConPTY, and a unix half), the session host and its pipe protocol | Windows, unix |
| `horadric-ui` | Cluster and terminal windows, layout, drawing | Windows |
| `horadric-memory` | Embeddings, the memory store, recall, Whisper for dictation | any |
| `horadric` | The command line, `horadricw` for Explorer, the wiring | Windows, Linux |

`horadric-core` and the pure halves of `horadric-ui` (`layout`, `columns`, `theme`,
`palette`, `keys`, `frame`, `files`, `viewer`, `highlight`, `shell`, `board`) have no
I/O and
are tested. `horadric-pty` has a
test that runs `cmd.exe` in a real pseudo console. Everything else is
verified on screen.

Windows is the product. On Linux the binary is a headless node for
linked machines, with no tiles. The macOS port was removed on 2026-12-03:
nobody used it, and it could not be looked at without a Mac on the desk.
It is in git history.

Threads: the listener thread owns the socket, a feeder thread applies events
to the registry, the UI thread owns every window and never blocks. Each
console adds two: a reader that parses what its session host sends into
the grid and notices the exit, and a writer that owns the pipe's sending
side so typing never blocks the UI. The host process has its own. Everything off the UI thread reaches it as a message to one
hidden message-only window, never a thread message: thread messages are
dropped while Windows runs a modal loop, and dragging a terminal's edge is
one. The registry is an `Arc<Mutex<Registry>>`, each console's grid an
`Arc<Console>` with the terminal behind a mutex.

## Next

- [Computer use](plan/computer-use.md): Windows only, two ways for a session to use the PC. The agent's desk, a second Windows session driven beside the human, is the default; [takeover](plan/takeover.md) operates programs on the human's own desktop with real clicks, for what only works there. Both built; left: trying the permission, engine, watcher and overlay work of 2026-11-26 on a real program (it only compiles, with its pure parts tested), and hosting takeover's engine in the desk's hand.
- [The companion](plan/companion.md): an assistant that follows the human's work across the whole computer, so it can take over with the context already known and later help unasked. A first cut is built (2026-11-27): the trail of what is on screen, `trail_recall`, and a key that hands the thing in front to a session. Listening, suggestions and catching misses are not.
- [One portal](plan/one-portal.md): a phone paired once, by QR code or by signing in, sees every brother and every session. Built and live; left: the test with three machines and a real phone signing in.
- [A Folio on the phone](plan/folio-portal.md): the Town Portal page draws a Folio as the desktop does, from blocks the PC sends, with full control (PORTAL.md, "Added in 0.45"). Protocol written 2026-12-03; left: the PC side, the page, then runes and the rest of phase 3.
- Memory: built. Left: arming the daily distill. The "Distill the day" errand in `.horadric/config.json` runs `horadric distill` at 04:00 and does nothing until the human arms it in the tome, since it starts a session a day. Not tried end to end, since that starts an agent.
- [Vault](plan/vault.md): built, with Restart them for sessions on an old identity; left: the human's checks. The git credential helper, `secret run --file` and Keep this login were turned down on 2026-11-08.
- [Dictation](plan/dictation.md): built, with four models, Danish and a plate by the caret; left: trying it with a real voice.
- [Towns](plan/towns.md): built (2026-11-08), several Tristrams each with its own Claude home, browser profile and usage rows; left: the two-town check on screen.
- [The Forge](plan/the-forge.md): built, pins on web pages too; left: pins on PDF and Word files, and keeping web pins.
- [Remote screen](plan/remote-screen.md): built, a remote Windows machine's desktop watched and driven in the browser pane through an SSH tunnel, each destination allowed by the human once per project; left: the human's test against a real remote.
- [GPU light](plan/gpu-light.md): steps 1 to 7 built, steps 1 and 2 approved; left: the human's look at steps 3 to 7, measuring the UI thread cost again, and a remote desktop run.
- [The cloud](plan/cloud.md): work that runs while the PC is off, decided 2026-12-09. A quest marked `Runs: cloud` is sent to Claude's cloud, and a tome stone with `"cloud": true` is a schedule there; both are one trigger, and a result is a `claude/` branch to review, never landed by itself. Nothing built; the working answers are not yet confirmed by the human.
- [The bot](plan/bot.md): an always-on Horadric on the human's Linux VPS, asked for 2026-12-10. Built on the existing node: it takes tasks from the PC and the phone, pushes to the phone itself with the PC off, runs `Runs: bot` quests and stones with `"bot": true`, and delivers a `bot/` branch to review, never landed by itself. It reopens the cloud plan's premise that the PC is the only machine; cloud quests stay. The contract and `bot.rs` are in progress, nothing else is started, and five questions wait on the human.
## Reference

Specifications of built parts that the code follows. Where one and the
code disagree, one of them is a bug.

- [Who owns a session](plan/brotherhood-ownership.md): the brotherhood's signed word, whose a session is and who is out, with the invariants both simulations check.
