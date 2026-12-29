# Town Portal: the protocol

Horadric from a phone, through a relay. Why it is built this way is in
the lore (`lore_recall` "Town Portal"). This file is the contract between the
three parts:

- **The PC side**, in this repo: `horadric portal` and the UI's connection
  out to the relay.
- **The relay**, in `../horadric.portal`, a small Node server on our VPS
  at `portal.horadric.dev`. Anyone can run their own.
- **The page**, a PWA the relay serves at `https://portal.horadric.dev/`.

## Pairing

On the PC, `<data dir>/portal.json` holds:

```json
{ "enabled": true, "relay": "wss://portal.horadric.dev", "secret": "<b64url, 32 random bytes>",
  "phones": [{ "id": "<b64url, 8 random bytes>", "name": "iPhone, Safari", "key": "<b64url, 32 random bytes>", "paired": 1760000000, "seen": 1760000000 }],
  "ticket": { "key": "<b64url, 32 random bytes>", "until": 1760000300, "used": false } }
```

`<data dir>` is `%APPDATA%\Horadric`, or `%APPDATA%\Horadric-dev` for a dev
instance. b64url is base64url without padding. Times are Unix seconds.

- The PC's **id** is the first 32 hex characters (lowercase) of the
  SHA-256 of the secret string's UTF-8 bytes. The relay computes it the
  same way, so it needs no storage to know which PC is which, and nobody
  without the secret can pose as the PC.
- **Every phone has a key of its own.** So one phone can be forgotten
  without the others, and a key leaked from one phone opens nothing
  once that phone is forgotten. A phone not seen for 30 days is
  forgotten by itself.
- **The QR code holds a ticket, not a key.** A ticket works once, for 5
  minutes. A QR code seen over a shoulder, posted in a screenshot or
  left in a browser's history is dead by the time anyone tries it.
- The **pairing link** is
  `https://portal.horadric.dev/#r=<relay, URI-encoded>&id=<id>&p=<ticket key>&x=<until>&n=<PC name, URI-encoded>`.
  The fragment never reaches a server. The page stores it in
  `localStorage` (a list, one entry per PC, keyed by id), wipes it from
  the address bar, and trades the ticket for the phone's key at once.
- `https://portal.horadric.dev/pair.html#<same fragment>` shows the link as
  a QR code, drawn in the browser, for the phone to scan.
- `horadric portal` turns it on (making the secret if missing), opens a
  new ticket, prints the link, opens the QR page and waits, saying which
  phone paired or that the code ran out. `horadric portal phones` lists
  the phones, `horadric portal forget N` forgets one and `forget all`
  every one; a phone connected at that moment is cut off within 2
  seconds. `horadric portal off` turns it off. The UI looks at
  `portal.json` every 2 seconds and connects or disconnects to match.
- The stage's caption has a Town Portal key beside the window's keys: a
  rolled scroll while the portal is off, a blue portal once it is on,
  swirling while a paired phone is connected. Clicked while off, it does
  what `horadric portal` does without the wait; while on, it is the menu
  of the brotherhood and its phones: the brothers as the tray lists them
  (each joined one with "Can control this PC" and "Cast out..."), every
  phone known here with the brother that vouched for it and "Forget
  everywhere...", "Pair a phone...", "Phones can type here" and "Close
  the portal" (off, and the open ticket dropped). See "Pairing v3".

Trading the ticket, sealed with the ticket's key:

- Phone to PC, `{"t":"pair","v":2,"name":"<what the phone calls itself>"}`.
- PC to phone, `{"t":"paired","phone":"<id>","key":"<the phone's key>"}`.
  From then on both ends use that key, and the phone says hello.
- Or `{"t":"error","code":"used"}` when another phone took the ticket
  first (the PC keeps a used ticket's key until it runs out, so it can
  say so), or `"code":"expired"`. A frame sealed with a ticket that ran
  out opens with no key the PC has, so it gets no answer at all, and
  the page says the code ran out by itself, from `x`.

Horadric 0.21 put one shared key in the link (`k=` instead of `p=`),
good until a rekey. The page still speaks to such a PC; a 0.22 PC
ignores that key, so its phones pair again.

## The relay

WebSocket endpoints, both on the relay's address:

- `/pc`, with the header `X-Horadric-Secret: <secret>`: a PC. The relay
  computes its id. A second PC connection with the same id replaces the
  first (a reconnect). The secret never goes in the address, where a
  proxy's access log keeps it; 0.32 and older send `/pc?secret=<secret>`,
  which the relay takes until 2027-01-01 when no header came. One address
  may hold 32 PCs open (429 past that). A phone's id is a hash of the
  secret, no credential, so `/phone?id=` keeps it in the address.
- `/phone?id=<id>`: a phone. It may connect while the PC is offline and
  waits.

Frames:

- **Relay to phone, text:** status, unencrypted JSON:
  `{"relay":"online"}` or `{"relay":"offline"}`, sent on connect and
  whenever the PC comes or goes.
- **Phone and relay, binary:** an encrypted payload, passed through as is.
- **Relay to PC, text:** control JSON: `{"open":<ch>}` when a phone
  connects (and for every waiting phone when the PC connects),
  `{"close":<ch>}` when it goes. `<ch>` is a u32 the relay picks, never
  0 and never 0xFFFFFFFF.
- **PC and relay, binary:** 4 bytes big endian channel, then the
  encrypted payload. From the PC, channel 0xFFFFFFFF goes to every phone
  of that PC.

Limits: 1 MB a frame, 8 phones a PC, a ping every 30 seconds both ways.
The relay keeps nothing on disk and logs no payloads.

## Encryption

Every payload is AES-256-GCM with the phone's key (or the ticket's,
while pairing): 12 random bytes of nonce, then the ciphertext with its
16 byte tag appended. The plaintext is UTF-8 JSON. The PC learns which
phone a channel is from the key that opens its first frame, and drops
any frame no key opens, so the key is also the proof a phone was
paired.

**No replays.** The PC's answer to hello carries `"s"`, 16 random bytes
b64url, new for every connection. Every later message from the phone
carries that `"s"` and `"n"`, a count from 1 that only goes up. The PC
drops a message with another `s` or an `n` it has passed, so the relay,
which sees every sealed frame, cannot play an old `input` back to the
PC, on this connection or another.

When a phone is forgotten while connected, the PC sends it
`{"t":"unpaired"}` and ignores it from then on; the page drops the key.
A page whose hello gets no answer in 10 seconds says the PC may have
forgotten it.

## Messages

Inside the encryption. Every message has `"t"`.

Phone to PC:

- `{"t":"hello","v":2}`: first thing after `open` (after `paired`, when
  pairing). 0.21 pages send `v` 1.
- `{"t":"watch","id":"<session id>"}`: stream this session's screen. One
  at a time per phone; a new watch replaces the old.
  `{"t":"unwatch"}` stops it.
- `{"t":"input","id":"<session id>","data":"<text>"}`: typed into the
  session as if at the keyboard. `\r` is Enter, `\u001b` is Escape,
  `\u001b[A` is Up, and so on.

PC to phone:

- `{"t":"hello","v":2,"pc":"<computer name>","s":"<connection id>"}`:
  the answer to hello. A 0.21 PC says `v` 1 and sends no `s`.
- `{"t":"sessions","list":[{"id","name","project","phase","line"}]}`: on
  hello and whenever the list or a phase changes. `phase` is `working`,
  `waiting` (needs the human: a permission, a question), `idle` or
  `ended`. `line` is what it waits for or last did, may be empty.
  A PC that keeps a silent brother adds `"take":[{"id","name","project",
  "line","to"}]`, that brother's sessions it can take over; the phone's
  "Take over" sends `{"t":"handoff","id","to"}` with them.
- `{"t":"screen","id","cols","rows","lines":["..."],"styles":[[[n,fg,bg,f]]],"cursor":[row,col]}`:
  the watched session's text, up to 500 lines of scrollback first, then
  the visible screen, each line without trailing spaces. On watch and
  whenever it changes, at most 4 times a second. `cursor` counts from
  the first line sent.
- `styles` has one list of runs per line. A run covers the next `n`
  characters (code points). `fg` and `bg` are `0xRRGGBB` numbers, or
  `null` for the terminal's own colours, which the page picks itself.
  `f` adds 1 bold, 2 italic, 4 underline, 8 strikethrough. Characters
  past a line's runs are plain, so a plain line has `[]`. Dim, inverse
  and hidden are already applied to the colours. A PC before 0.23 sends
  no `styles`, and its text draws plain.
- `{"t":"error","text":"..."}`.

A phone that gets a `v` it does not know tells the human to update
Horadric on the PC.

## Added in 0.21

Still `v: 1`: a page that does not know a message ignores it, and so
does a PC.

Starting and resuming:

- PC to phone, `{"t":"projects","list":[{"path","name"}]}`: on hello and
  whenever it changes. The projects the tiles show, the same order.
- Phone to PC, `{"t":"start","project":"<path>"}`: a new session in that
  project, started exactly like `horadric new` there. The PC answers
  `{"t":"started","project","id"}` once the session exists (it is then
  in `sessions` too), or `error`. The page then watches it.
- `sessions` entries gain `"paused": true` for a session with no live
  host (one Horadric paused or that ended its process). Phone to PC,
  `{"t":"resume","id"}` resumes it the way a click on its tile does;
  the screen follows once it is up. `watch` on a paused session answers
  `error` with "paused", and the page offers Resume.

Push, sent by the PC itself, so no server of ours holds subscriptions:

- PC hello gains `"vapid":"<b64url uncompressed P-256 public key, 65 bytes>"`.
  The PC makes the key pair once and keeps it in `portal.json`
  (`vapid_d`, `vapid_pub`).
- Phone to PC, `{"t":"push","sub":{"endpoint","keys":{"p256dh","auth"}}}`:
  the PC stores it in `<data dir>/portal-push.json`, one per endpoint.
  `{"t":"unpush","endpoint"}` removes it.
- When a session turns `waiting`, the PC POSTs to every stored endpoint:
  no body, `TTL: 3600`, `Urgency: high`, `Authorization: vapid t=<JWT>,
  k=<vapid_pub>`, the JWT ES256 with `aud` the endpoint's origin, `exp`
  12 hours on, `sub` `mailto:portal@horadric.dev`. At most one push a
  minute per PC. An endpoint answering 404 or 410 is dropped. With no
  body the push carries nothing, so the service worker shows "A session
  waits for you" and opens the page on a click.
- Each stored subscription notes the phone it came from, and a push
  goes only to phones still paired. `forget all` clears
  `portal-push.json`.

Liveness:

- PC to relay, text `{"ping":1}` every 25 seconds; the relay answers
  text `{"pong":1}`. A PC that has heard nothing from the relay for 70
  seconds drops the socket and reconnects. The page does the same with
  its own text ping, and reconnects when it comes back to the
  foreground.

## Added in 0.22: projects the PC has not opened

A project does not have to be on the tiles to start a session in it
from the phone, and a phone can make a new one.

- Phone to PC, `{"t":"folders"}`. The PC answers
  `{"t":"folders","roots":[{"path","name","list":[{"path","name","git"}]}]}`.
  The roots are the folders the human's projects live in: the parent of
  every project on the tiles, in the recent list and in session history,
  without duplicates. Each root lists its subfolders one level down,
  hidden ones and dot folders left out, most recently changed first, at
  most 300. `git` says whether it has a `.git`.
- `start` accepts any folder from that answer as well as a tile project.
  Anything else answers `error`. A session started this way puts the
  project on the tiles like any other.
- Phone to PC, `{"t":"create","root":"<root path>","name":"<folder name>"}`.
  The root must be one of the roots above. The name is 1 to 64
  characters of letters, digits, space, `.`, `-` and `_`, not starting
  with `.`, and must not exist yet. The PC makes the folder, runs `git
  init` in it (skipped if git is missing), starts a session there and
  answers `started` as for `start`, or `error` with the reason.

## Added in 0.24: what a waiting session asks

- `sessions` entries of a session that waits on the human (`phase`
  `waiting`, not paused, not a failed turn) gain `ask`:
  `{"kind","tool","detail","options":[{"label","keys"}],"since"}`.
  - `kind` is `permission` (may it run a tool), `question` (Claude
    Code's AskUserQuestion) or `input` (anything else, answered by
    typing).
  - `tool` is the tool's name, or `null`.
  - `detail` is what to decide on: the command for a shell, the path
    for an edit or a write, the address for a fetch, the plan for
    ExitPlanMode, the question's text, or the agent's own words. At
    most 2000 characters, cut with `…`.
  - `options` are the choices on the agent's prompt, each with the
    `keys` to send as `input` to pick it. A permission has `Yes` (`1`),
    `Always` (`2`, only when Claude Code offers one) and `No` (Escape).
    A question has its choices, `1` for the first and so on. Empty when
    the answer has to be given on the terminal: several questions at
    once, several answers to one, ExitPlanMode, `input`, and any agent
    but Claude Code, whose prompts number their choices differently.
  - `since` is when it began waiting, Unix seconds.
- A page that does not know `ask` shows the session as before.

## Added in 0.24: a photo from the phone

- Phone to PC, `{"t":"attach","id":"<session id>","name":"<file name>","data":"<b64url bytes>"}`.
  The page shrinks the picture to a JPEG of at most 700 KB first, so the
  sealed frame stays under the relay's 1 MB.
- The PC saves it as `<data dir>\portal-attach\<session id>\<unix
  time>-<name>`, the name cut to its last part and to letters, digits,
  `.`, `-` and `_`, and answers
  `{"t":"attached","id","name","path":"<the full path>"}`, or `error`
  when the session is not on the PC or the file cannot be written. The
  page puts the path into the message being typed, for the agent to
  read.
- Each attach first removes files in `portal-attach` older than a week,
  and the session folders that leaves empty.
- A PC before 0.24 ignores `attach`; the page gives up after 30 seconds
  and says the PC may need a newer Horadric.

## Added in 0.24: quests and Warriv

A phone sees each project's quest log and can add to it. Read and add
only: nothing drives Warriv or takes a quest from the phone yet.

- Phone to PC, `{"t":"quests"}`. The PC answers
  `{"t":"quests","list":[{"project","name","mode","warriv":{"on","drives","line"},"done","quests":[{"title","state","session","why","notes"}]}]}`,
  one entry per project on the tiles, in their order, and sends it to
  that phone again whenever it changes, for as long as it stays
  connected.
  - `mode` is the log's mode: `manual`, `review`, `warriv` or `auto`.
  - `warriv.on` says Warriv hears the project's events, `drives` that
    it drives it (starts and lands quests by itself), `line` what the
    quests tile's Warriv line says now, may be empty.
  - `done` counts the finished quests, which are not listed.
  - `quests` are the rest, in the log's order. `state` is `open`,
    `after` (waits for another quest), `tangled` (its `After:` lines
    name no quest, several, or itself), `working`, `review` or
    `blocked`. `session` is the id of the session that holds it, or
    `null`. `why` is what it waits for or why it is blocked, may be
    empty. `notes` are its first 12 notes lines.
- Phone to PC, `{"t":"quest_add","project":"<path>","title","notes"}`:
  adds an open quest at the end of that project's log, with the notes
  under it, as the quests tile's plus does. The project must be one of
  the tiles'. The title is put on one line, at most 200 characters;
  notes at most 8000, blank lines dropped. The PC answers
  `{"t":"quest_added","project","title"}` or `error`, and the new
  `quests` follows.

## Added in 0.24: long press a session

A long press on a session in the list, or on the watched session's
title, offers Rename, Copy last reply and Stop.

- Phone to PC, `{"t":"rename","id","name"}`: names the session as its
  tile menu's Rename does. The PC makes the name one line of at most 80
  characters; an empty name gives the naming back to Claude's own
  title. The new name arrives in `sessions`.
- Phone to PC, `{"t":"stop","id"}`: ends the session as closing its pane
  does: the agent's process, its tile and its saved place. The page asks
  first. The session leaves `sessions`.
- Phone to PC, `{"t":"reply","id"}`. The PC answers
  `{"t":"reply","id","text"}`: the agent's last message, as its last Stop
  hook carried it, or, when this Horadric was not up to hear that hook,
  the newest reply in the transcript's tail. `text` is `null` when the
  session has none yet. The page shows it and copies it.
- Any of the three for a session the PC does not know answers `error`.
  An older PC ignores them; the page says so when nothing changes in a
  few seconds.

## Added in 0.24: pushes that say what waits

The push still goes from the PC straight to the phone's push service, now
with a body only the phone can read.

- The body is the JSON `{"pc","id","project","title","body","waiting"}`,
  encrypted for each subscription apart as RFC 8291 says: `aes128gcm`
  (RFC 8188), one record of size 4096, a fresh ECDH P-256 key pair and
  salt per push, the subscription's `p256dh` and `auth`. The POST gains
  `Content-Encoding: aes128gcm` and `Content-Type:
  application/octet-stream`. The push service sees only ciphertext.
- `pc` is the PC's id, `id` the session that started waiting (of several
  at once, the least id), `project` its project's name. `title` is short
  enough for a lock screen: "Allow Bash?" for a permission, "Waiting for
  you" for a question or an idle prompt, "A dialog waits", "The turn
  failed". `body` is "project · session", then on a second line what it
  said when the title does not say it already. `waiting` counts every
  session of that PC waiting now. The JSON stays under 4079 bytes.
- The service worker shows `title` and `body` with the session as the
  tag, so a second push about the same session replaces the first, and
  sets the app badge to `waiting`. A click opens the page at
  `/#s=<session id>&pc=<pc id>`, or tells a page already open, and the
  page shows that session. While open, the page sets the badge to the
  sessions waiting and clears it at none.
- A push without a body (a PC before 0.24, or a subscription whose keys
  will not encrypt) shows "A session waits for you" as before. A page
  before 0.24 ignores the body and shows the same.

## Added in 0.24: answer from the notification

- The push's JSON gains `options`, at most two `{"label","keys"}` taken
  from the session's `ask`: Yes and No for a permission (never Always,
  which a lock screen tap should not grant), the first two choices for a
  question, none when the `ask` has none. Labels are cut to 40 bytes. It
  gains `since` too, the `ask`'s `since` in Unix seconds, 0 without one.
- Where the browser has notification actions (Android, desktop), the
  service worker shows the options as buttons. A tap opens the page at
  `/#s=<session>&pc=<pc>&a=<keys>&l=<label>&w=<since>`, or posts
  `{"t":"open","id","pc","answer":{"keys","label","since"}}` to a page
  already open.
- The page wipes the fragment, then sends the answer once as an `input`,
  when that PC's sessions list the session as still waiting, its `ask`'s
  `since` the same as `w` and its options holding the keys. Anything else
  drops the answer unsent, as does a wait of over five minutes for the
  list. Either way the page shows the session.
- iOS has no actions: there a tap opens the session as before. A PC that
  sends no `options` gets no buttons, and a page that does not know them
  ignores them.

## Added in 0.24: what a session changed

- Phone to PC, `{"t":"changes","id"}`. The PC answers
  `{"t":"changes","id","files":[{"path","added","removed"}]}`: each file
  the session changed, with the lines it added and removed, both `null`
  for a binary file. Paths are relative to the top of the session's
  tree, with forward slashes. Changes count from the session's last
  commit, or for a session in a worktree of its own from where its
  branch left the main tree, so its commits count too. Files git does
  not track yet count as all added. A session outside a git repository
  answers an empty list.
- Phone to PC, `{"t":"diff","id","path"}`, for a path from that answer.
  The PC answers `{"t":"diff","id","path","text","cut"}`: the file's
  `git diff` from the same commit, without colour, cut at the end of a
  line before 200 KB, `cut` true when it was. Any other path answers
  `error`, so a phone reads only what the session changed.
- Both run git away from the UI, so the answer may come after other
  messages. A PC before 0.24 ignores both, and the page shows no list.

## Added in 0.39: Folios

A Folio, the chat that drives Claude Code headless, has no terminal, so
it is served as one: a phone or a brother that knows nothing of Folios
watches, types into and answers it unchanged.

- `sessions` entries of a Folio gain `"folio":true`. A client may draw
  it as a chat; one that does not know the field treats it as any
  session.
- `screen` of a Folio is its conversation as plain lines, the newest
  500, no `styles` runs: a prompt after `> `, Claude's reply as its
  markdown, one line a tool step with a mark (`…` running, `✓` done,
  `✗` failed with the end of its output, `■` stopped), thinking folded
  to one line, a footer line a turn. What was typed from afar and not
  yet sent is the last line, after `> `. `cols` and `rows` are 100 and
  40, or the size a brother holds. The cursor is after the last line.
- `attach` streams the same lines as a terminal paints them: the screen
  cleared, then the lines. Whenever they change the stream starts over
  with a replay (`reset`), so a viewer holds no more than one screen.
- A waiting Folio's `ask` is the request it waits on, with options whose
  `keys` answer it: a permission's `1` Yes, `2` Always (when it has
  rules to add) and Escape No; a question's choices by number when it
  is one question picking one; a plan's `1` Approve, `2` Approve and
  accept edits, Escape Keep planning. A push carries them as for a
  terminal.
- `input` of a Folio is read as keys, as Claude Code's own prompt reads
  them. A message of one digit, with nothing typed before it, picks
  that choice of what waits. Other text is typed into a draft. Enter
  (`
`) sends the draft as a prompt, folded into the turn running when
  there is one; while a request waits, the draft is the answer's words
  instead (a permission denied with them as the reason, a question
  answered with them one line a question, a plan sent back with them),
  and Enter with no draft picks the first choice. Escape declines what
  waits, or else stops the turn; Ctrl+C stops the turn. Backspace and
  Ctrl+U edit the draft; other escape sequences, such as arrows, do
  nothing.
- `start` and `create` start a Folio when the PC's Settings open new
  Claude sessions as chats, a terminal otherwise, as a tile's own new
  session does.
- A PC before 0.39 serves no Folio: `watch` answers the "Open this
  session once on the PC" error, and `input` "not running on the PC".

## Added in 0.45: a Folio as blocks

A phone that knows Folios draws one as the desktop draws it, cards and
all, instead of the screen of plain lines of 0.39, and answers its
requests with the Folio's own controls rather than keys. The plan, its
phases and its reasoning are in docs/plan/folio-portal.md.

Both sides say they know it, and only then is it used:

- Phone hello gains `"folio":1`, the newest block format the page
  draws. PC hello answers `"folio":N`, the lower of the phone's and its
  own (1 for now), or leaves it out. A PC before 0.45 leaves it out and
  serves the 0.39 screen; a page before this sends none and is served
  the 0.39 screen. Brothers draw raw streams and are never served blocks.
- `sessions` and `projects` entries gain `"accent":"#rrggbb"`, the
  project's colour on the PC, for every session and project (not only
  Folios). The page sets `--hd-accent` from it and derives
  `--hd-accent-dim` (alpha 0.5) and `--hd-accent-faint` (alpha 0.12) as
  `horadric-core/src/forge/html.rs` does. A missing `accent` keeps the
  page's default, `#a78bfa`.
- With `folio` agreed, `watch` on a session whose entry says
  `"folio":true` streams `folio` messages instead of `screen`. Terminal
  sessions still stream `screen`. `ask` in `sessions` and the push stay
  as they are, so the inbox and notifications answer with keys as before.

### PC to phone

```json
{"t":"folio","id":"<session>","seq":7,"len":312,"first":180,
 "blocks":[{"i":311,"type":"reply","md":"...","cut":false}],
 "busy":true,"status":"requesting","model":"claude-opus-4-7","mode":"default",
 "todos":[{"text":"Run the tests","active":"Running the tests","state":"doing"}],
 "context":{"used":81234,"limit":200000},
 "queued":[{"text":"and then the docs","images":0}]}
```

- `len` is how many blocks the conversation has now. `first` is the
  lowest index this phone holds; blocks below it are not sent unless
  asked for (`folio_more`). The phone keeps an array indexed by `i`,
  cuts it to `len`, then sets each block in `blocks` at its `i`. Every
  index from `first` to `len - 1` is either in this message or
  unchanged since the last; one the phone has never had means it missed
  something, and it sends `folio_sync`.
- `blocks` holds only the blocks that changed since the last message to
  this phone, in index order. The PC knows which by keeping, per phone
  and watched Folio, a fingerprint of each block's JSON as last sent. A
  block removed from the middle shifts the rest, which then differ and
  are sent again; that is correct, only larger.
- `seq` counts this phone's `folio` messages for this session from 1,
  starting again at each `watch` and each `folio_sync`. A gap means a
  lost message: the phone sends `folio_sync`.
- `"more":true` is on every part of a split but the last (the caps after the
  block types say when one is split): the changed blocks went in several
  messages, and the phone holds its check for indices it never had until
  a message without `more`, which alone leaves every index from `first`
  accounted for. Each part still counts in `seq`, so a lost part is a
  gap as any lost message is. A message that was not split has no
  `more`.
- `first` can rise as well as fall. When the blocks the phone never had
  below the newest page come to more than a page (256 KB or 200
  blocks), as when a cleared conversation fills again or a resumed one
  loads its whole history, the PC starts the phone over at the newest
  page: `first` is that page's lowest index, `blocks` holds every block
  from it to `len - 1`, and the phone drops what it holds below `first`.
  Older blocks then come by `folio_more`, as after a `watch`. Blocks the
  phone already holds that changed are sent whatever their number.
- The other fields are the Folio's state, sent whole in every message,
  each small:
  - `busy`: a turn runs. `status`: what the CLI says it does
    (`requesting`, `compacting`) or `null`.
  - `model`: the model in use or `null`. `mode`: the permission mode
    (`default`, `acceptEdits`, `plan`, `bypassPermissions`).
  - `todos`: the TodoWrite list, at most 50 items, `state` one of
    `pending`, `doing`, `done`, texts cut to 200 characters.
  - `context`: the window's `used` and `limit` tokens, or `null`.
  - `queued`: prompts sent while busy and not yet taken up, oldest
    first, at most 10, `text` cut to 200 characters, `images` a count.
- Sent on `watch` and `folio_sync` (every block from `first`), then
  whenever anything changed, at most once per 240 ms (about 4 times a
  second), as `screen` is.
  On the first message after a `watch` or `folio_sync`, `first` is the
  lowest index whose blocks, newest first, fit in 256 KB of JSON and
  number at most 200.
- A paused session is told as on the 0.39 screen: `watch`, and a
  watched session pausing, answer `{"t":"error","text":"paused"}` (no
  `for`), once each time it pauses, and the session's `sessions` entry
  says `"paused":true`. The page shows Resume. When it runs again the PC
  sends a `folio` at once even if no block changed, so the first
  `folio` after a "paused" says it runs.

Each block is an object with `i` and `type`. Strings are cut at a char
boundary, at most the bytes named, and say `"cut":true` when they were
(the field is left out otherwise). Strings without a cap named here may
be cut at 2 KB (a step's `line`, a lane's `progress`, a notice's `line`)
or 16 KB (a shell's `cmd`). `state` of anything that asks is
`waiting`, `allowed`, `denied` or `not_needed`.

- `prompt`: `{"text"}` the human's words, cut to 16 KB.
- `images`: `{"list":[{"media","w","h","thumb"}]}` the pictures sent
  with the prompt before it. `w` and `h` are `null` where unknown.
  `thumb` is a JPEG of at most 160 px on its longer side and 24 KB, in
  standard base64, or `null`: a PC may send counts only, and the page
  then draws a placeholder per picture.
- `reply`: `{"md"}` Claude's markdown, the first 64 KB.
- `thinking`: `{"line","text"}`. `line` is the folded line the desktop
  shows (`thinking_line`), `text` the first 8 KB, shown when opened.
- `tools`: a run of steps folded together.
  `{"summary","state","failed","steps":[...],"more"}`. `summary` is the
  run's line (`run_summary`), `state` `running`, `stopped` or `done`,
  `failed` how many steps failed. `steps` are the last 50, `more` how
  many earlier ones were left out (0 when none). A step is
  `{"tool","tag","line","meta","pills":[{"text","error"}],"state","out","lane"}`:
  - `tag`, `line`, `meta` and `pills` are `step_line`'s parts: the MCP
    server or `null`, the words, the faint note at the right (may be
    empty), and marks such as `exit 1` (`error` true) or `in background`.
  - `state` is `running`, `done`, `failed` or `stopped`.
  - `out` is the end of its output, at most 12 lines and 2 KB, sent only
    for a failed step and a shell step that exited other than 0;
    otherwise `null`. All of a step's output on demand is for later.
  - `lane` is a subagent's run or `null`:
    `{"agent","steps","working","progress"}`, its type, how many steps
    it took, whether it still works, and the CLI's progress line.
- `ask`: a permission request.
  `{"req","tool","title","summary","shown","always","state"}`. `req` is
  the request id the answer names. `title` is `ask_title` ("Run a
  command?"), `summary` one line of what, `shown` what the desktop card
  shows (the command, the edit, the address), the first 40 lines and
  4 KB. `always` says an Always answer has rules to add.
- `question`: AskUserQuestion.
  `{"req","questions":[{"q","header","multi","options":[{"label","desc","preview"}]}],"answers","state"}`.
  At most 8 questions of 12 options. `q` cut to 2 KB, `label` 200
  bytes, `desc` 1 KB, `preview` 2 KB (monospace markdown, may be
  empty). `answers` is one string a question once answered (several
  picks joined by ", "), empty strings before. `req` is empty when the
  CLI never asked, which cannot be answered.
- `plan`: ExitPlanMode. `{"req","md","state","feedback"}`, the plan's
  markdown the first 64 KB, `state` `allowed` for approved and `denied`
  for sent back with `feedback` (cut to 2 KB).
- `footer`: the end of a turn. `{"line","ending","ms","at"}`, `line`
  being `footer_line`, `ending` `done`, `stopped` or `failed`, `ms` how
  long it took, `at` when it ended in Unix milliseconds or `null`.
- `aside`: a `/btw` question. `{"q","a","failed"}`, `a` `null` while
  it is answered, each cut to 16 KB.
- `shell`: a `!` command. `{"cmd","out","code","running"}`, `out` its
  last 12 lines and 2 KB, `code` its exit code or `null`.
- `notice`: `{"kind","line","text"}`. `kind` is `compacted`,
  `retrying`, `output`, `info`, `refused`, `api_error` or `other`.
  `line` is the one line the 0.39 screen shows for it (without its
  `─ `), `text` more for `output` and `info` (cut to 8 KB) or `null`.
  An MCP card's servers go as one `line`, joined by "; ", and a card
  with none to show is a `none`.
  Signing in, MCP status and an MCP server's form are `other`, saying
  they are on the PC.
- `none`: a line the Folio did not understand. Draws nothing; it is
  there so every index is a block.

A page that meets a `type` it does not know draws it as a `notice` of
`line` "Shown on the PC". The PC cuts any one block until its JSON is
under 128 KB, and splits the changed blocks over several `folio`
messages when together they pass 512 KB, each message whole in itself.
So every sealed frame stays under the relay's 1 MB.

### Phone to PC

All of these name the session as `id`. Every one but `folio_sync` and
`folio_more` needs control (`NEEDS_CONTROL`) and answers
`{"t":"error","text":"view only","for":"<t>"}` on a link without it.

- `{"t":"folio_sync","id"}`: send this Folio again from scratch, as on
  `watch`. Sent on a `seq` gap, an index never had, or coming back to
  the foreground.
- `{"t":"folio_more","id","before":<index>}`: the older blocks below
  `before`, newest first up to 256 KB and 200 blocks. The PC answers
  with a `folio` whose `first` is lower and whose `blocks` are those,
  and tracks this phone's changes from the new `first` on. It is always
  answered: `{"t":"folio_done","id","for":"folio_more"}` when there is
  nothing older, or `{"t":"error","id","for":"folio_more","text"}` with
  "not watched" (the phone does not watch this session as blocks),
  "paused", "not running" or "no folio".
- `{"t":"folio_answer","id","req","reply":"allow"|"always"|"deny","text"}`:
  answers a permission. `text` is read only with `deny`: what Claude
  should do instead, may be empty. `always` without rules to add counts
  as `allow`. Any other `reply`, or none, is refused with "bad command"
  and answers nothing.
- `{"t":"folio_pick","id","req","answers":[["<label or own words>"]],"decline":false}`:
  answers a question, one list a question in order, each the labels
  picked or one string of the human's own words. `"decline":true`
  turns the question down and ignores `answers`.
- `{"t":"folio_plan","id","req","do":"approve"|"approve_edits"|"keep","text"}`:
  approves a plan (`approve_edits` also leaves plan mode to
  `acceptEdits`, as the desktop's second button does) or sends it back
  with `text`, may be empty. Any other `do`, or none, is refused with
  "bad command".
- `{"t":"folio_send","id","text","images":[{"media","data"}]}`: a
  prompt. It starts a turn when none runs, and is folded into the one
  running otherwise (priority `next`), as the desktop composer does.
  `images` may be left out. `media` is `image/png`, `image/jpeg`,
  `image/gif` or `image/webp`, `data` the bytes in standard base64
  (not b64url), going straight into the prompt as image blocks; no file
  is written. The page shrinks each picture to a JPEG of at most 1568 px
  on its longer side first, sends at most 4, and keeps `text` plus all
  `data` under 700 KB. The PC drops an image whose first bytes are not
  the type it says and answers `error`.
- `{"t":"folio_stop","id"}`: stops the turn that runs, as Escape on
  the desktop does. Not `stop`, which ends the session. With no turn
  running it does nothing and is answered `folio_done`, as a
  `folio_send` with no text and no pictures is.

The PC answers each of the five with `{"t":"folio_done","id","for":"<t>"}`
once it went to the CLI, or `{"t":"error","id","for":"<t>","text"}`:
"not waiting" (the `req` no longer waits, answered elsewhere or
withdrawn), "not running" (no live CLI), "bad image", "too large",
"bad command" (a `reply` or `do` the protocol does not have) or
"view only". What changed then arrives in `folio`.

A PC before 0.45 ignores all seven; the page never sends them without
`folio` agreed in hello.

## Added in 0.46: model and budget

What the PC's usage window shows, so the phone sees it too. Both are
read only; the model new sessions start on is set with `model_set`,
below.

- A session entry in `sessions` carries `"model"`, the model with what
  it runs at as the status line last said it ("Opus 5.5 (high, fast)").
  Missing until the session told it.
- `sessions` carries `"limits"`, the usage window's rows in its order:
  `[{"name":"Session","used":62,"resets_at":1765400000}, ...]`, `used`
  in whole percent, `resets_at` in Unix seconds and missing when not
  known. A limit whose reset has passed reads as empty. Missing while
  the PC has heard no limits. A brother ignores it.

## Added in 0.46: the Claude account and model

Which Claude login the PC's sessions run on and the model new sessions
start on, and a phone that may act switches both. A brother ignores
them and is never heard sending the two asks.

- `sessions` carries `"account"`: `{"list":[{"id","email","plan",
  "org","live"}], "switching":{"to","waits"}}`, the accounts the PC
  keeps for switching (the usage window's Account list). `plan` reads
  "Max 5x" or "Team Premium", `org` is missing for a personal one,
  `live` marks the login in use, `switching` is there while a switch
  waits for `waits` sessions to finish their turn. Never a token.
  Missing with no Claude login.
- `sessions` carries `"model"`: `{"value","name","from","choices":
  [{"value","name"}]}`. `value` is Horadric's own default for new
  sessions, null for none; `name` the model that runs then; `from` what
  chose it, `horadric`, `env` (`ANTHROPIC_MODEL`), `settings` (the
  `model` of Claude Code's `settings.json`) or `claude` (nothing did).
  With a local model chosen for new sessions `name` is that model's with
  "local" behind it, `from` is `horadric` and `value` is null.
- Phone to PC, `{"t":"account_switch","id"}`: the usage window's switch.
  Each running session stops once its turn is done and all resume on
  the new account together.
- Phone to PC, `{"t":"model_set","value"}`: the usage window's Model
  row, `value` one of `choices` or null. New sessions start on it, also
  when they started on a local model before. Running ones keep the model
  they are on (up to 0.51 they were switched too). Claude Code's `settings.json` is
  never written.
- Both need control; a refusal is `{"t":"error","for":"account_switch"
  or "model_set","text"}`. A dev instance refuses `account_switch`
  unless it runs with `CLAUDE_CONFIG_DIR`.

## Added in 0.46: the PC's screen

The phone watches the PC's desktop, view only: nothing it sends moves
the mouse or types. The PC captures the primary monitor with DXGI
Desktop Duplication, encodes it to H.264 with Media Foundation (a
hardware encoder when one starts, Windows' own otherwise) and the page
decodes it with WebCodecs. Off unless the human switched on "Show this
PC's screen on the phone" in the Town Portal key's menu (kept as
`phones_see_screen` in `standing.json`).

- The hello answer gains `"display":true` when this PC offers its
  screen: switched on, and capture works. The page shows nothing of the
  feature otherwise. Only a phone hears it; a brother never watches.
- `{"t":"display_watch","w":<max width px>,"h":<max height px>}`
  starts the stream, or replaces it and starts it over. The PC draws
  the primary monitor to fit within `w` by `h` keeping its aspect, both
  sides even, never larger than the screen and never past 1920 on a
  side.
- `{"t":"display_unwatch"}` stops it. A new hello or the phone leaving
  stops it too.
- `{"t":"display_key"}` asks for a keyframe now; the page sends it
  after a decode error, at most once a second.
- `{"t":"display","state":"on","w","h","codec":"avc1.42E01F"}` comes
  before the first frame and again whenever the size changes, then a
  keyframe follows. `codec` is read from the stream's own SPS
  (`avc1.PPCCLL`: profile, constraint flags, level, in hex). The PC asks
  for constrained baseline, so every phone decodes it.
- `{"t":"display","state":"off","why":"<a few words>"}` when the PC
  refuses a watch or stops the stream: "switched off", "watched from
  another phone", "the screen changes too much to send at any
  bitrate" (frames over the cap even at the lowest bitrate), or what
  failed, as "cannot capture the screen: ...".
- `{"t":"display_frame","seq":<n from 0>,"key":true|false,"ts":<microseconds>,"b64":"<access unit>"}`:
  one H.264 access unit, Annex B with start codes, b64url without
  padding. Every keyframe carries its SPS and PPS. `seq` counts only
  frames sent, from 0 at each watch, so a gap is a frame lost. `ts` is
  microseconds since the watch. The first frame is always a keyframe.
- Each frame is under 256 KB raw. The encoder runs at a constant
  bitrate (about a tenth of a bit a pixel at 15 a second, at most
  4 Mbit/s) held to a buffer of half the cap; a frame that still comes
  out too big is dropped, the bitrate halves and a keyframe follows.
- Sent only to the phone that asked. One stream at a time: a second
  phone's watch takes it, and the first hears off "watched from another
  phone". At most 15 frames a second, only when the screen or the
  pointer changed, with a keyframe at least every 10 seconds while it
  changes. Nothing queues: while a frame waits for the relay the screen
  is not captured, so what the phone sees is never late.
- Desktop Duplication leaves the pointer out of the picture; the PC
  draws it in as an arrow. A turned (portrait) monitor is streamed
  upright.

A PC before 0.46 ignores all three; the page never sends them without
`display` in hello.

## Added in 0.49: the Hireling by voice

The phone talks with the Hireling, the PC's voice assistant, as if at
the PC's microphone: the phone records, the PC hears, thinks and acts,
and its spoken answer plays on the phone. Only a phone, and only one at
a time. Every message the phone sends here needs control, so none is
taken while "Phones can type here" is off.

- The hello answer gains `"hireling":true` when this PC offers it. The
  page shows nothing of the feature otherwise.
- `{"t":"hireling_open"}` starts the voice session for this phone. A
  second phone opening takes it over; the first hears
  `hireling_closed` "opened on another phone".
- `{"t":"hireling_audio","seq":<n>,"pcm":"<b64url>"}`: the microphone,
  s16le mono at 16000 Hz, b64url without padding, normally 40 ms (1280
  bytes) a frame. Dropped without a word while no session is open.
- `{"t":"hireling_close"}` ends it. A new hello, the phone leaving or
  control being switched off ends it too.
- `{"t":"hireling_say","text"}`: a sentence typed rather than said.
- `{"t":"hireling_event","e":"hush"|"stop"|"mic_on"|"mic_off"}`.

What the PC sends the phone holding the session:

- `{"t":"hireling_state","state":"idle"|"listening"|"thinking"|"acting"|"speaking"|"error","locked":true|false}`
- `{"t":"hireling_heard","text","final":true|false}`: what it heard,
  the draft so far until `final`.
- `{"t":"hireling_line","text"}`: a line it says.
- `{"t":"hireling_voice","seq":<n>,"rate":24000,"pcm":"<b64url>"}`: its
  speech, s16le mono.
- `{"t":"hireling_voice_end"}`: a sentence was said whole; a reply of
  several sentences sends one after each.
- `{"t":"hireling_voice_stop"}`: hushed or barged in on; drop what is
  buffered.
- `{"t":"hireling_closed","why":"<a few words>"}`: the session is over:
  "opened on another phone", "not open" (a message other than audio
  with no session), "view only" or "switched off" (control or the
  Hireling went while it was open).

A message the PC refuses outright is answered
`{"t":"error","for":"hireling_<kind>","text":"<a few words>"}`, as any
refused message is: "view only" while "Phones can type here" is off,
and "not offered here" for a `hireling_open` on a PC that does not
offer the Hireling.

The speech and its end and stop go ahead of everything else the PC
sends, screen keyframes included, in order among themselves. Speech
that waited 3 seconds for the relay is dropped, so `seq` may skip.

A PC before 0.49 ignores them all; the page never sends them without
`hireling` in hello.

## Protocol v3: raw streams

For another PC of the same human (a brother, see
`docs/plan/brotherhood-ownership.md`), which draws a session in a grid of its
own rather than reading a phone's screen text. A v2 phone is served
exactly as before.

- Hello gains `"kind":"phone"` or `"kind":"brother"`; a hello without
  `kind` is a phone. The PC answers in the client's own `v`, up to 3 and
  never below 2, so a page that sends `v` 2 still hears 2. The answer
  gains `"brother":"<computer name>"` and `"control":true|false`.
- `input`, `start`, `resume`, `create`, `handoff` and `takeover` on a
  link without control answer `{"t":"error","text":"view only","for":"<t>"}`
  and do nothing. Every link has control for now; a switch per brother
  comes with joining. (Since 0.33 the list is `NEEDS_CONTROL` in
  `horadric-core/src/brotherhood.rs`, and a `bases` ask carrying `place`
  is one too: it makes a node clone and a PC ask its human. A receiver
  clones only `https://`, `ssh://` and `user@host:path` remotes, with
  git told to allow no other protocol, and places at most two projects
  at once; one more is answered "placing" and asked again.)
- `{"t":"attach","id","cols","rows"}`, without `data` (with `data` it is
  the photo of 0.24): stream this session raw. The PC sends
  `{"t":"size","id","cols","rows"}`, the size the session's pseudo
  terminal has, then the output it keeps (the last MB, from the first
  line break once older output was dropped), then live output as it
  comes, each as `{"t":"out","id","seq","b64"}`. `b64` is the raw bytes,
  b64url without padding, at most 256 KB a message so the sealed frame
  stays under the relay's 1 MB. `seq` is the offset of the message's
  first byte in the session's output, so the next `seq` is this one plus
  its length. The first message of a replay carries `"reset":true` (and
  may have empty `b64`): the viewer starts a fresh terminal at the last
  `size` and draws into it. A replay comes again whenever the viewer
  fell too far behind or the session was resumed into a new console.
- Several attaches at once, one per session; `{"t":"detach","id"}` stops
  one, and a new hello stops them all. A session that is not running
  answers `{"t":"error","id","text"}` with "paused" or why, once, and the
  stream begins with a replay when it runs again.
- `{"t":"resize","id","cols","rows"}`: the size this viewer would draw
  the session at, sent whenever its pane changes. `size` follows
  whenever the session's size changes, to every viewer.
- Whose size wins: the viewer that last typed in the session, the PC's
  own stage included, like tmux's `latest`. An `input` with empty `data`
  counts as a click: it types nothing but takes the size. On a tie, or
  before anyone typed, the stage keeps it. A phone's attach, resize and
  input never move the size. Once the viewer that held the size
  detaches, or the stage types, the session goes back to the stage's
  size.
- `sessions` entries gain `"since"`: when the session took its phase,
  Unix seconds by the serving PC's clock. A brother's tile shows its age
  from it, so the age survives the client starting again. A client takes
  a time later than its own clock as now.

## Protocol v3: joining a brother

A PC signed in with WorkOS (`/pc?name=..` with the headers
`X-Horadric-Secret` and `Authorization: Bearer <access token>`, see the
relay's README, "Brothers") is told which of the human's other PCs are
connected, and asks the relay for a channel to one with
`{"join":{"to":"<pc id>"}}`. The relay answers `{"link":<ch>,"id","name"}`
on the asker's side and `{"join":<ch>,"id","name"}` on the other's. The
ids and names below are always the relay's, never what a message says.

One user may have 16 machines connected. The relay remembers when it
first saw each machine's id for that user, and the machines it has known
longest keep their place: one more that the relay saw before the
youngest connected one takes that one's place (closed with 4429), and
any other is closed with 4429. So a burst of new secrets from a stolen
login never locks out machines the relay already knew; it keeps those
first-seen times (at most 64 per user) across a restart.

An access token lasts minutes (five, as WorkOS issues them), a socket
hours, so a signed in machine hands the relay a fresh one on the open
socket (0.35): it dials with the header `X-Horadric-Refresh: 1`, and
45 seconds before its token's `exp` sends `{"token":"<access token>"}`.
The relay checks it as it checked the first, for the same user, and
answers `{"token":"ok","exp":<s>}`, `{"token":"refused","why"}` or
`{"token":"later"}` (WorkOS could not be asked, or a check is under
way). The machine keeps its old expiry until `ok` comes; on `later` it
sends again ten seconds on, on `refused` it asks WorkOS for a new token
and sends that thirty seconds on, and an answer that never comes is
asked again after twenty. A signed in socket is closed with 4401 two
minutes past its token's `exp`, so a token taken from a machine holds a
socket open minutes, not for as long as it likes. Only a socket without
the header whose id the relay first saw before it began asking for
refreshes (a 0.34 or older machine; the relay keeps that moment in its
state file) is let be until 2027-01-01: leaving the header out buys a
stolen token nothing. A machine closed with 4401 refreshes its token and
dials again. A frame past 1 MB is dropped by the relay, the socket kept. A
machine closed with 4429 waits the
longest backoff, and its human is told once, plainly: too many machines
are signed in as them, and if they did not sign in that many, someone
else may hold their login.

`<data dir>/brothers.json` holds this PC's ECDH P-256 key pair and every
brother it joined:

```json
{ "me": { "public": "<b64url, 65 byte point>", "private": "<b64url, x || y || d>" },
  "brothers": [{ "id": "<pc id>", "name": "Laptop", "public": "<b64url>", "key": "<b64url, 32 bytes>", "joined": 1760000000, "seen": 1760000000 }],
  "cast": [{ "id": "<pc id>", "...": "as in brothers" }] }
```

`cast` holds brothers cast out, with the link key each had, only so one
that comes back under it can be told so (see "Introductions and casting
out" below). It is absent while empty.

On a brother channel, until there is a key, frames are plain UTF-8 JSON:

- Asker: `{"t":"join","v":2,"name","commit":"<b64url>"}`, where `commit`
  is SHA-256 of `"horadric join commit v1"` then the asker's public key
  and its 16 byte nonce, each led by its length as a 4 byte big endian
  number. `v` 2 is a brotherhood that signs its word (0.35, "Signed word"
  below); a giver refuses a lower one unasked, and its human is told the
  asker needs a newer Horadric.
- Giver: `{"t":"joining","v":2,"name","pub","nonce"}`, its public key and
  nonce. An asker that hears no `v` 2 stops, and says the same.
- Asker: `{"t":"reveal","pub","nonce"}`. The giver refuses one that does
  not hash to `commit`.
- Each side refuses a public key equal to its own, in `joining`, in
  `reveal` and before it keeps a brother: ECDH with one's own public key
  agrees too, so a join the relay hands back to its sender would
  otherwise agree with itself.
- Both: the ECDH secret `s` (the shared x coordinate), then the link key
  is SHA-256 of `"horadric brother key v1"` and the code SHA-256 of
  `"horadric join code v1"`, each over `s`, the asker's key and nonce,
  the giver's key and nonce, length led as above. The code is the first
  4 bytes big endian, mod 1,000,000, as six digits in two groups ("587
  941"). Both sides ask their human, No the default: the giver "Laptop
  wants to join. Let it in?", the asker "Does Desktop show the code 587
  941?". The asker must confirm too: otherwise a relay playing the giver
  (or listing a "Desktop" of its own) is kept with full control.
- Both, on yes: `{"t":"welcome","name"}` as a link frame (below), under
  the link's key from the asker's and giver's join nonces. A side keeps
  the brother only once its own human said yes and the other side's
  welcome opened; until then any other sealed frame is dropped. On no:
  plain `{"t":"refused"}`, and it closes.

A brother that joined before (or was introduced) links again. The ends
of the link are the asker's relay id and public key and the giver's, as
each side names them: its own, and the brother's as `brothers.json`
keeps it under the relay's id for it. The asker sends
`{"t":"hello","v":5,"kind":"brother","name","nonce"}` sealed with the
long term key and the additional data `"horadric link hello v3"`, `"a"`,
then, each led by its length as a 4 byte big endian number, the asker's
id, the asker's public key, the giver's id, the giver's public key and
an empty asker nonce. The giver answers with its own hello, a fresh
`nonce`, sealed with the same but `"g"` and the asker's nonce, so an old
answer does not open for a new hello. The asker then sends
`{"t":"ready"}` as the link's first frame, and the giver counts the link
up only once that opens: a hello played again gets an answer and nothing
more. A link key is one per pair and the same both ways, so without the
ends the relay could open a channel to a machine as if from its brother
and hand it its own hello: it would link to itself. Bound to the ends,
that hello does not open on the giving side (the ends come the other way
round), and a hello carrying a nonce the machine drew on any of its own
channels is not heard either. Of two joined brothers the one with the
lower id asks for the channel when it sees the other in `brothers`.

Up to 0.32 the hellos were `"v":3`, bound only to the way and the
asker's nonce (`"horadric link hello v1"`, the way byte, the nonce). In
0.33 and 0.34 they were `"v":4` under `"horadric link hello v2"`, bound
as above, from brothers that did not sign their word. Nothing links on
either any more. An asker sends all three, oldest first: a 0.32 giver can
open only the first and a 0.34 giver only the second, and its answer
(which a 0.35 giver never sends) tells the asker the brother needs a
newer Horadric. A giver that opens an older hello and no v3 one after it
says the same. Either way the channel stays open and unlinked, so it is
not asked again and again, and the brother shows as "needs a newer
Horadric" in the tray's Brothers menu and in `horadric node brothers`,
until it updates.

Link frames, after the hellos, are sealed with the link's own key,
SHA-256 of `"horadric link session v2"` over the long term key, the
asker's id and public key, the giver's id and public key, the asker's
nonce and the giver's, length led as above, so nothing from an earlier
link, or from a link between other ends, opens. After a join's welcomes
they are sealed with SHA-256 of `"horadric link session v1"` over the
link key the join agreed and the two join nonces: that key already
binds both public keys in asker and giver order. A frame is its number, 8 bytes big
endian, then the AES-256-GCM payload as phone frames are, with the
additional data `"horadric link frame v1"`, the way (`"a"` from the
asker, `"g"` from the giver) and the number, 8 bytes big endian. Each
side numbers its frames from 0 up and refuses a frame from its own way
(one echoed back), one whose number is not above the last it opened
(one played again), or one that does not open. Brothers joined or
linked before this framing link again with no new join, since the long
term key is unchanged, once both run it; one joined when only the giver
confirmed the code should be joined again.

A refused token closes the PC's socket with 4401: the PC drops its
access token, refreshes it and tries again with the usual backoff. 4503
waits 30 seconds.

A Linux node joins the same way, through the same `/pc` with a secret
of its own (in its `portal.json`, owner only, with `enabled` false since
it pairs no phones) and its WorkOS access token, from AuthKit's device
code flow (`horadric node signin`), its refresh token in `workos.json`.
It runs the same handshake, link hellos and link frames, so a PC cannot
tell it from a PC. Over a link it is a brother both ways: it serves the
PC's asks, and as a client it says hello, `lore`, `takeover`, and its
own `bases`, `bundle` and `keep`, stamped as any client's. It pairs no
phone, and serves one a brother vouched for (see "Pairing v3: one portal
for every brother" below). Its human answers in a terminal
(`horadric node signin`, `horadric node let-in`); with none attached a
node refuses every join.

## Protocol v3: roster, state and lore

Sent to a client whose hello said `"kind":"brother"`, and to every linked
brother channel, which is served as a brother whatever its hello says. A
phone hears none of it, and its `lore` and `entries` are ignored.

- `{"t":"roster","n",...}` after the hello, then whenever it changes: the
  roster's own fields (`brothers`, `sessions`, `outcast`) beside `t`. A
  PC with no brothers sends none. A brother may act (`input`, `start` and
  the rest) when the roster gives it control; one the roster does not
  know only watches. See "The roster" below for what it holds and how two
  are merged.
- `{"t":"state","state":"awake"|"sleeping"|"leaving"}` after the hello, at
  once when it changes ("sleeping" as Windows suspends, "leaving" as it
  shuts down, "awake" after) and every 15 seconds as a heartbeat.
- `{"t":"usage","list":[{"agent","account","email","usage":{"limits","at"}}]}`
  after the hello and whenever it changes (added in 0.34): the limits of
  each agent's account in use, as its status lines told them. `account`
  is the id every machine knows a login by (account and organization).
  A brother using the same account, or none it knows, takes the reading
  into its usage window, the truer of each limit kept as with its own
  sessions; one of another account it keeps goes to that account. So a
  human working on a brother's sessions sees the session and week
  budget run down on the PC in front of them.
- `{"t":"lore","project","have"}` after the hello, one per tile project in
  git, `project` its repository (`{"remotes","roots"}`, as handing off
  matches one) and `have` the highest number held of each writing
  brother. A brother answers with its own `lore`; the PC then sends
  `{"t":"entries","project","b64"}` with what that `have` lacks, in as many
  messages as keep each under 384 KB of packed entries, and after that
  what is written as it is written. A project is the brother's when either
  repository names a remote of the other, or, with no remote, the same
  first commit. A server sends its `lore` again when its projects change;
  a client that hears it says its own `lore` again, and so does a client
  whose own projects change, so a project opened after the link came up
  is shared on that link (a server shares only what its client named).
- `entries` from a brother go into the machine's copy of the project's
  lore, which its agents read with full rights: so only from a brother
  that may control this machine (added in 0.33). A relay brother counts
  while this machine holds its key and its own "Can control this PC"
  switch for it is on; a PC reached through the phone door that it holds
  no key for never does; a node reached over `ssh` alone is the human's
  own by their ssh key and does. A client does not send `lore` to a
  brother whose entries it would not take, and drops any that come.
- A PC never serves on a session it only shows for a brother: not in
  `sessions`, not to `attach`, `watch`, `input` or `stop`.

## Protocol v3: keepers and takeover

Between linked brothers only; a phone's are ignored. Every ask carries
the connection's count as `n`, so the numbers here travel in other
fields.

- `{"t":"keep","id","part","of","b64"}`: a turn end's snapshot of session
  `id` from its owner to its first keeper (`keeping.json`'s `keepers`),
  split as `bundle` parts are. Part 0 also carries `holding`: the
  owner's name, its automatic takeover switch, and the session's record
  as a handoff sends it. Joined, `b64` is `horadric_core::keepers`'
  payload: a JSON line of the snapshot's meta (its number, the commit and
  the commit it is cut against, where the transcript's growth starts),
  the growth's length, the growth, then a `git bundle`.
- `{"t":"kept","id","snapshot","ok"}`: the keeper's answer to a whole
  snapshot. Not `ok`, the owner sends the next one whole.
- `{"t":"takeover","said":[<word>...]}`: the signed word on owners (see
  "Signed word" below). Sent to every brother when a session is taken
  over, with the session's chain, and whenever a link comes up, with the
  chains of the sessions the sender owns. Believed word by word for its
  signatures, by the same rule as a roster's, whoever sends it, and into
  the same roster, so the two never disagree. A brother whose session went
  elsewhere keeps it paused, its work on `horadric/orphaned/<id>`. Needs
  control, as `takeover` always did. Before 0.35 it carried
  `"sessions":{"<id>":{"n","brother","since"}}`, which nothing believes now.
- Part 0 of `keep` carries, in the record, the owner's own signed word
  that it owns the session (`"said"`), so a keeper whose roster has not
  come yet can still take over a takeover every brother believes. A
  handoff's bundle record carries the sender's signed word that it hands
  the session on, one higher, with the words before it: the receiver owns
  the session on that word as soon as it runs it, and passes it on.
- The sender keeps the `hands` it put in a bundle as pending in
  `roster.json`, and takes it in only when the receiver's `took` comes. A
  handoff that fails (the receiver refused it, or never answered) is taken
  back by the sender's signed `recalls` naming that very word, sent to
  every brother; the next try, to any brother, is a new word and counts. A
  pending handoff left by a process that is gone (the app restarted
  meanwhile) is recalled the same way. A receiver runs a bundle only when
  its sender has not recalled it and no other brother acknowledged a
  handoff at that number, so a late bundle never fences the copy that ran
  on.
- A keeper takes over only by the rule every brother judges it by: the
  session is still its owner's under the snapshot's number, the owner's
  newest keeper word at that number names this keeper, the owner never
  signed it ended, and no brother linked now lists it. The owner signs a
  new keeper word on every session it owns whenever its keepers, or whom
  it lets only watch, change, so a keeper it dropped or switched to view
  only takes nothing over from then on. A keeper that hears the session
  ended drops what it keeps of it.

## Protocol v3: the roster

Added in 0.33, its trust rules in 0.34, signed in 0.35. Every brother
keeps `<data dir>/roster.json`: each brother's own signed entry, the
keys cast out, every session's owner and the signed word behind them,
with what it notes for itself alone beside them (which brothers heard a
session end, which sessions it let go, who owned each before). What a
brother serves is that, without any entry for itself and without its own
notes, merged with its own entry put together afresh (its name, its key,
`holds` and `held`, its keepers and switch from `keeping.json`, the
brothers it lets only watch from `standing.json`, the root it pinned and
whether it is pinned, and the brothers it is linked to now), signed, and
an entry numbered `0` for each brother in its `brothers.json`, unsigned,
which only names it here.

```json
{ "t": "roster", "n": 1761000042,
  "brothers": [{ "n": 1761000042, "id": "<pc id>", "name": "Laptop", "key": "<b64url public key>",
                 "link": "relay", "view_only": ["<id>"], "keepers": ["<id>"], "auto_takeover": 600,
                 "cast_out": true, "holds": ["<id>", "<id>"],
                 "held": { "<id>": { "key": "<b64url public key>", "name": "vps", "vouched": true } },
                 "root": ["<b64url public key>", "<b64url public key>"], "rooted": true,
                 "sees": ["<id>"],
                 "sig": "<b64url r || s>" }],
  "ended": { "<origin>/<horadric id>": { "n": 2, "at": 1761000100 } },
  "let_go": ["<origin>/<horadric id>"],
  "outcast": ["<b64url public key>"] }
{ "t": "roster", "n": 1761000042,
  "said": [{ "n": 2, "by": "<pc id>", "under": "<b64url public key>", "at": 1761000000, "kind": "hands",
  "origin": "<pc id>", "session": "<horadric id>", "to": "<pc id>", "sig": "<b64url r || s>" }] }
```

A roster goes as `{"t":"roster"}` parts of at most 256 KB each (0.35),
every part a roster in itself with the same `n`: entries first, then
endings, sessions let go, and the signed word in session order last, so
a chain comes whole and in order. A hearer takes each part as it comes.
An item longer than a part on its own is never sent. 0.34 sent the word
apart, as `{"t":"said"}`, which a hearer still takes.

A link proves only who sent a roster, so nothing in one is believed for
who sent it: what one brother says of the brotherhood carries its own
signature (see "Signed word" below), and any brother may pass it on
(0.35; 0.34 believed a brother only about itself, over its own link, so
a handoff could not travel past the two brothers it was between, and
0.33 merged every roster heard, so one brother could speak for all):

- A brother's entry is taken when it is signed by that brother under the
  very key this machine holds for it, whoever passed it on, and replaces
  an older one (by its number) under that key. An entry without a
  signature, under another key, for a brother this machine holds no
  key for, for a brother cast out, or past the bounds (at most 256 ids
  in each list, 16 keepers, no string past 256 bytes), is left out. The hearer's own entry is only ever what it puts
  together itself. Its `keepers` are who may take its sessions over; its
  `root` is what a machine joining it pins (see "Introductions" below);
  its `sees` are the brothers it is linked to now, its own word that they
  are there, which a keeper needs before it takes over by itself. Its
  `held` is shown and never believed: who is in is the signed
  admissions' to say.
- The `said` parts after it are the signed word on who is in, on cast
  outs and on sessions' owners: each admission and cast out held, and
  every word held on each session. They are the only thing a session's
  owner, its ending, who is in and who is out are believed from;
  `outcast`, `ended` and `let_go` are what the sender holds, which a
  hearer reads only for whether the sender heard a session end.
- A brother hearing a roster in which a session it owned is another's,
  or its own under a higher number, keeps its copy paused, its work on
  `horadric/orphaned/<id>`, unless it is handing that session to that
  very brother, whose `took` then finishes the handoff.
- A session ends for good on its owner (stopped, not paused nor handed
  on) by its owner's signed word, at its number then. A brother counts
  another as having heard it when that brother's own roster shows it
  ended, or lets it go (`let_go`). Once every brother in good standing has,
  the owner is dropped from the roster (with its word); a brother never
  heard from since is waited for thirty days at most, and one that may
  hold a paused copy (it owned the session along its chain, or was named a
  keeper by one that did) ninety days. Days count from when this machine
  first saw the ending, on its own clock, never the word's. A session
  dropped is refused whatever anyone says of it, its old owner's word
  included, while any brother in good standing has not shown it heard
  (ninety days at least, two years at most, the newest 4096 per creator),
  so one asleep for a year brings nothing back; a brother never takes a
  word on a session it created and no longer holds, nor starts one it let
  go afresh.
- `n`, the roster's own number, only says how far a brother counted. One
  past half the range is not believed.
- A brother's own entry gets a number past every one it has heard when
  it changes (kept in `roster-counted.json`), so a 0.33 brother merging
  takes the change.
- `holds` lists the brothers it holds a link key for, for 0.33; `held`
  gives each one's key and name, and `vouched` where its own human let
  that one in by a code: shown, not believed (0.35 introduced by it, which
  let a thief's entry move another brother's key).
- A `roster.json` from before 0.35's admissions (`"version"` below 5)
  keeps its entries; its words, owners and who it held out start anew,
  each session this machine runs gets its first word when next asked of,
  and each cast out its own human made, which `standing.json` keeps, is
  signed again. It pins its root: its own key and every key it holds. No
  released Horadric held one. A `roster.json` that cannot be read is moved
  aside as `roster.json.unreadable-<time>`, never written over.

## Protocol v3: signed word

Added in 0.35; docs/plan/brotherhood-ownership.md is its specification,
with the invariants it keeps. What a brother says of the brotherhood that
others pass on is signed with its long term key, the ECDH P-256 pair it
joined with, as ECDSA P-256 over SHA-256 (`r || s`, 64 bytes, b64url),
and names the key it is signed under (`under`). A brother takes a word
on a session only when `under` is the key it holds for the signer, or
held before (a key cast out or replaced), never a key a word or another
brother names; an admission or a cast out, which speak of keys and never
of ids, it takes under any key its tree of members reaches (below). The
word is within bounds (ids and keys at most 256 bytes, at most 16
keepers, an admission or cast out of a real P-256 key). A word under a
key that is out is taken too, so every brother holds the same words:
what it counts for is the rules' to say.

A session is named by the brother that created it (its `origin`) and its
id together, and the roster keys it `<origin>/<id>`. A brother naming a
session it did not create makes a session of its own: it never touches
another's, however it is passed on.

```json
{ "n": 3, "by": "<pc id>", "under": "<b64url public key>", "at": 1761000000, "after": "<b64url>", "kind": "takes",
  "origin": "<pc id>", "session": "<horadric id>", "from": "<pc id>", "keepers": ["<pc id>"],
  "sig": "<b64url>" }
```

| `kind` | fields | says |
|---|---|---|
| `owns` | `origin`, `session`, `keepers`, `v` | `by` runs it under `n` and names `keepers`, in order, as who may take it over from it at `n`, the `v`th time at `n`: its creator starting it (`v` 0), the brother it was handed to acknowledging it runs it (`v` 0), or its owner naming other keepers (`v` higher) |
| `hands` | `origin`, `session`, `to` | `by`, its owner under `n` - 1, hands it to `to` |
| `recalls` | `origin`, `session`, `hand` | `by` takes back its `hands` under `n` whose `sig` is `hand`: it did not land |
| `takes` | `origin`, `session`, `from`, `keepers` | `by`, a keeper of `from`, took it over from `from`'s `n` - 1, and names its own keepers |
| `ended` | `origin`, `session` | `by`, its owner under `n`, ended it for good |
| `admits` | `id`, `key`, `name` | `by`'s human let brother `id`, called `name`, in under `key` by a code both humans saw, `n` 0 |
| `cast_out` | `id`, `key`, `retired` | `by`'s human cast out brother `id`, whose key was `key`; `retired`: only that key goes, not those let in through it (the machine was set up anew), `n` 0 |

`after` is the signature of the word that made the signer the owner
this word builds on (an acknowledgement names the handoff it
acknowledges); a session's first word, an admission and a cast out name
nothing. A word built on a handoff later taken back, or on a step that
lost, builds on nothing. An empty `after` or `keepers`, a `v` of 0 and a
`retired` false are left out. The
signature covers `"horadric said v5"`, then the kind, `by`, `under`, `n`
and `at` (8 bytes big endian each), `after`, then for a session `origin`
and `session`, then for
`owns` the keepers (a 4 byte count, then each) and `v` (8 bytes), for
`hands` `to`, for `recalls` `hand`, for `takes` `from` and the keepers,
for a cast out `id`, `key` and a byte for `retired`, for an admission
`id`, `key` and `name`, every part led by its length as a 4 byte big
endian number. A brother's entry is signed the same way under
`"horadric entry v2"`: `n`, `id`, `name`, `key`, `link`, `view_only` and
`keepers` (each a count and its items), `auto_takeover` (8 bytes, or
empty), `holds` (a count and its items), `held` (a count, then each id,
key, name and a byte for `vouched`), `root` (a count and its items), a
byte for `rooted`, and `sees` (a count and its items). Nothing but
`cast_out`, which is the hearer's to say, is left out. An entry decides
nothing about owners nor about who is in: it names whose turn it is
among keepers, whether they take over by themselves, what root a
machine joining it pins, and whom it is linked to.

Whose a session is, every brother works out from all the words it holds
on it, by one function of them (`said::resolve`), so two brothers holding
the same words agree whatever order they came in, and every path (a
roster, a `takeover`, a bundle, a snapshot, a keeper asking itself
whether it may take over) is judged alike:

- The chain starts at its creator's own `owns` with the lowest number (at
  most 1,000,000); nobody else starts it.
- The owner's keepers at its number are those its words at that number
  with the highest `v` name: its `owns`, or the `takes` that made it the
  owner. One handed a session it has not acknowledged names none.
- Each step goes exactly one number up from the owner before, after the
  word that made it the owner: its owner handing it on (unless it
  recalled that very handoff), or a keeper the owner names at its number
  taking it over. An acknowledgement counts for the very handoff it
  names. Of two steps at one number, a
  handoff its receiver acknowledged stands over a takeover, which stands
  over a handoff nobody acknowledged; of two keepers the one named first.
  So a brother that handed a session on cannot take it back, and a keeper
  that took over not knowing of a handoff the receiver ran never fences
  the receiver.
- A takeover under a key that is out counts only once the session moved
  on from its taker by a handoff a brother not out acknowledged; otherwise
  it is set aside. So a brother cast out never
  takes a session from a live owner, whenever it signed.
- Its owner's `ended` at its number ends it, unless a handoff from that
  number was acknowledged; this holds at the last number followed too.
- At most 256 steps are followed. A brother keeps only the words that can
  matter: the chain, the owner's newest keeper word at each number, the
  best two candidates of each rank at each step with what acknowledges
  them, at most 32 recalls, the ending. Nothing else is kept nor passed
  on, so words made up to swell rosters or stall a session cost nothing.
- A brother that ran the session at a step whose word did not stand, other
  than the brother that won, ran it twice: its copy stops once it hears,
  and every human is told once.

Who is in every brother works out from the admissions it holds and the
root it pinned (`lineage::Tree`): the members are the keys an admission
path from the root reaches, 256 at most, nearest first; of one signer's
admissions the 32 naming the lowest keys count. A member's line is every
member all of whose paths pass through it: a thief's fakes are in its
line whatever they sign, and its admissions of honest brothers put
nobody in it.

Who is out every brother works out from all the cast outs it holds and
that tree at once (`said::standing`), never by which came first. A cast
out counts when its signer and the key it names are members, and
attacks the named key's whole line (only the key when `retired`, or
when the signer came in through it). Two keys that attack each other are
a contest between two heads, on each side the topmost key the other
named whose cover holds it: so every fake of a thief answered by one cast
out of the thief is the thief's own voice. A head in contests with more
heads than each of its rivals is out with every key that fought as its
voice; a brother turning on the line it came through is a rival of its
own. A key in the line of a head in a contest counts only against the
lines of its rivals. Then a key all of whose attackers are out is in, a
key attacked by a key that is in is out, until nothing changes, and again
as keys leave their contests. What is neither is contested. So a brother
out casts nobody out, two that cast each other out are both contested
with their lines until a human casts one of them out from a brother of
another line, and a thief that cast every brother out loses, fakes and
all, once humans of two lines answer. Out and contested keys act on no
brother and no owner names one as its keeper from its next keeper word.
None of it is stored but as a cache of the words: an out key stays in
`brothers.json`, its tiles go, and its links carry only rosters and
signed word, so a later word that puts it in again puts it back. Each
human is asked once about each contest, for each of the two: is it no
longer theirs? A machine whose own key is contested is told so; one whose
key is out hears and serves only rosters and word, and asks its human
whether to leave, erasing its keys only on that yes (`horadric node
leave` on a node). A brother keeps the word as it came and passes it on,
never signing another's cast out as its own.

What one brother can make every other hold is bounded: of the sessions
any other brother created, 128 live and 1024 ended (those with the
lowest keys) and 16,384 words in all; per session what is kept above;
per signer its cast outs of members and 32 others, and 32 admissions; 256
members. A session whose owner is out goes after
thirty days if no keeper took it over first. `let_go` in the roster names
the sessions a brother dropped after they ended, which counts as having
heard them end. A word that cannot be read (a kind a newer brother says,
or a broken one) is left out alone, never the roster with it. A frame
past the relay's 1 MB is not sent, and one that comes is dropped, never
the link.

## Protocol v3: introductions and casting out

Added in 0.33, judged as below since 0.35. Joining once joins everyone:
the tree introduces, along the admissions humans signed.

- Every join by a code signs an `admits` of the other on both sides. A
  machine that joins with no brother before pins its root: the two of
  them when the other had none either (each sees the other say the same
  two keys, unpinned, in its entry, and pins them), else the root the
  other's entry says it pinned. A machine from before admissions pins its
  own key and every key it holds.
- A brother B takes a key for N, with no code, when N's key is a member
  in good standing, every member that admitted it names it by one id, B
  holds no other key for that id, and B's human never cast that id out.
  B's human is told on whose word, a toast on a PC: "Laptop let vps in,
  so it is this machine's brother too." So when A lets N in, every
  brother of A meets N, and N meets every brother of A. An entry's
  `held` introduces nobody.
- The key: SHA-256 of `"horadric introduced key v1"` over the ECDH
  secret of the two long term keys, the lower id's public key, the
  higher id's, the lower id and the higher id, each length led as the
  join's derivations are. Each side keeps the other in `brothers.json`
  as a brother joined, and the lower id links as usual: no code, since
  each public key came signed by a member a human let in, so the relay
  never had the chance to put its own in. A forged or replayed roster
  does not open (link frames), and one heard twice changes nothing.
- A hello that comes before its introduction (the two hear of each other
  in either order), or under a key about to be replaced, is kept and
  heard again once the key comes.
- A channel whose handshake has not ended a minute after it was given is
  closed and asked for again on the relay's next frame (its answers to
  pings come every few seconds): a frame the relay dropped never keeps
  two brothers apart for good.
- Casting out (the human, on any brother) signs a `cast_out` word, which
  casts out the brother's line with it; the human is shown that line, and
  told when this machine came in through it. Every brother works out who
  is out from every such word it holds, whoever passed it on (see "Signed
  word"). A plain `{"t":"cast_out"}` on a link changes nothing (0.35 took
  one from any linked brother with control, which let a stolen machine
  isolate any other for good). Whom a brother lets only watch it decides
  what that brother may do to it, not whether its cast outs count.
- The brother whose human cast one out keeps its old key apart in `cast`,
  and serves it the roster before the link closes, so it hears the word
  itself. It relinks only under that old key, for rosters and word; one
  asking to join under its old id, or with a key named in a cast out by a
  brother not out, is refused unasked: no prompt for a stolen machine to
  wear the human down with. One out only because the line it came
  through was cast out is joined again when a human on a brother in asks
  it, under its own key: that gives it a line of its own.
- A brother's key changes only on a human's word on each brother. One
  that lost `brothers.json` but kept its relay secret asks again under
  its old id with a new key; the human asked is told plainly which
  brother a yes replaces, by the name this machine holds it under, never
  the name the relay gives (the relay picks both the id and the name, and
  could put a new machine's name on an old brother's id): "A machine asks
  to join as Desktop, already your brother, with a new key. The relay
  calls it Laptop2." The human says yes only having set Desktop up anew
  themselves. That yes retires the old key (signed, so every brother
  refuses it, while those let in through it stay) and admits the new one.
  Every other brother keeps the old key until its own human, asked once,
  says yes too (No the default; a node with no human keeps the old key,
  and is joined by a code instead). So no word, entry or relay moves a
  key a brother holds, and a machine that stole only the relay secret
  gets in only by a human's yes on a code.
- Each question to a human about a join carries a token its answer must
  bring back. A channel closed, a relay that drops, or a relay that gives
  a channel already held again (both handshakes go) makes the question
  void: its answer does nothing, a PC presses No on its box, and a node's
  terminal is told.

## Protocol v3: one machine, one brother

Added in 0.33. A Linux node joined by its SSH destination that signed in
too is one brother. Its hello answer over `--stdio` carries `"id"` (its
relay id) and `"key"` (its public key) once it holds a key pair. A PC that
holds that id under that very key shows the node as that brother: one
cluster, one tray line. The relay link is preferred; the `ssh` link waits
ready behind it and serves only while the relay link is down. Two
brothers that share a name are shown with the start of their keys.

## Pairing v3: one portal for every brother

Added after 0.38 (the lore has the reasoning). A phone pairs
once, with any brother, and every brother serves it.

- **The phone has a key pair.** The page makes an ECDH P-256 key pair
  with WebCrypto (the private half not extractable, kept in IndexedDB)
  and sends its public half when it pairs: `{"t":"pair","v":3,"name",
  "key":"<b64url of the 65 byte point>"}`, sealed with the ticket.
- **The PC answers with its own public key**, never a key:
  `{"t":"paired","phone":"<id>","brother":"<its relay id>","bkey":"<its
  public key>"}`. Both sides derive the key they share: SHA-256 over the
  label `"horadric phone key v1"`, then each part led by its length as 4
  bytes big endian: the ECDH secret (the x coordinate, 32 bytes), the
  phone's public key, the brother's public key, the phone's id and the
  brother's relay id (both as the strings travel). `portal.json` keeps
  the derived key as the phone's `key`, with `"public"` beside it. A PC
  with no key pair yet (it never joined a brother) answers the v2 way.
- **The PC vouches for the phone** in its signed word (`vouches`, see
  "Protocol v3: signed word" and docs/plan/brotherhood-ownership.md,
  "phones"). Every brother that takes the word derives its own key with
  the phone and opens the phone's frames with it, on a channel the relay
  opened as `/phone?id=<that brother's relay id>`. A Linux node serves
  phones only so; it pairs none. No brother passes on another's
  sessions.
- **After hello**, and again whenever it changes, a brother sends a
  phone with a key pair `{"t":"brothers","list":[{"id","name","key",
  "mark","state"}]}`: each member in, its relay id, name, public key,
  colour (0xRRGGBB, where the brother draws one) and how this brother
  finds it now, `live`, `asleep` or `away`. The page opens a socket to
  each. One that has not heard the vouch yet opens none of the phone's
  frames, and the page shows it as not reached yet.
- **A hello is a phone's** whatever `kind` it says: a phone's key opened
  it.
- **Upgrading.** A brother with a key pair answers the hello of a phone
  paired the v2 way with `"brotherhood":true`. The page may then send
  `{"t":"upgrade","key":"<its public key>"}`; the PC vouches for it as if
  it paired, answers `{"t":"upgraded","phone","brother","bkey"}` under
  the old key and seals with the derived key from then on. The old key
  (`"was"` in `portal.json`) still opens the phone's frames.
- **Forgetting.** `{"t":"forget"}` from the phone, "Forget everywhere"
  on any brother's portal menu or `horadric portal forget N` signs
  `forgets` for the phone's key; every brother that takes it sends the
  phone `unpaired` and drops it within 2 seconds. A phone not seen for
  30 days by the brother it paired with is forgotten by that brother's
  word. A phone paired the v2 way is forgotten on its one PC as before.
- **Phones can type here**, a switch in `standing.json`
  (`"phones_watch_only": true` when off), on by default. Off, a phone's
  control is off: it sees this machine's tiles and screens and changes
  nothing.
- **Push** stays with the brother a phone paired with: only its
  subscription is kept, by `portal.json`'s phones. The one exception is
  a bot that holds that brother's key, see "Protocol v3: the bot",
  "Push from the bot".

## Protocol v3: a brother's files

Added in 0.39. Between linked brothers only; a phone's are ignored. Read
only, so a brother that may only watch is answered too.

- `{"t":"tree","project"}`, `project` a path from the machine's own
  `projects`. The answer is
  `{"t":"tree","project","git":true,"files":[..],"changes":[[path,letter]],"cut"}`:
  every file git lists in the project folder (tracked, or untracked and
  not ignored), relative to it with forward slashes, and each changed
  file with the letter its files tile shows (`M A D R U C`). At most
  20,000 files and 640 KB of paths, `cut` true when more were left out.
  A project outside git answers `"git":false` and no files.
- `{"t":"read","project","path"}`, `path` from that tree. The answer is
  `{"t":"file","project","path","text","cut"}`, at most 512 KB cut at the
  end of a line. A path that is absolute, holds `..`, `.`, `\`, `:` or
  an empty part, or that git does not list (an ignored `.env`, a file
  made up) answers `{"t":"error","for":"read","project","path","text"}`,
  as does a file that is not UTF-8 text. A project not on the machine's
  tiles answers the same error, `"for":"tree"` for a tree.
- A session entry in `sessions` carries `"worktree":true` when the
  session works in a worktree of its own. A brother asks such a session's
  `changes` (above, "what a session changed") to show its `+12 −3` on
  its tile, and `diff` for a file picked from its tile menu.
- A client asks again only after the brother's sessions moved on (phase,
  line or since changed), at most every 3 seconds per project or
  session, one ask at a time, given up after 30 seconds unanswered. A
  machine older than this ignores both asks and its tiles show no files.

## Pairing v4: signed in, let in on a PC

Added after 0.39.1 (docs/plan/one-portal.md, "Signing in"). A phone
pairs without a QR code: it signs in, picks one of its human's PCs, and
that PC's human lets it in after comparing a six digit code. **The login
only finds the PCs; it is never what they trust.** What the PC trusts is
its human's yes, given after the code on the PC matched the code on the
phone, which a relay in the middle cannot make match. The QR code (v3)
stays for anyone not signed in.

**Signing in, on the page.** The page makes a PKCE verifier (32 random
bytes, b64url) and a `state` (16 random bytes, b64url), keeps both in
`sessionStorage`, and goes to
`/signin?challenge=<b64url SHA-256 of the verifier>&state=<state>`. The
relay answers 302 to
`https://api.workos.com/user_management/authorize?client_id=<its page
client>&redirect_uri=<its origin>/&response_type=code&provider=authkit
&code_challenge=<challenge>&code_challenge_method=S256&state=<state>`.
The page client is `WORKOS_PAGE_CLIENT_ID`, else the first of
`WORKOS_CLIENT_ID`; the origin is `PUBLIC_ORIGIN`, else
`https://portal.horadric.dev`. WorkOS sends the browser back to
`/?code=<code>&state=<state>`; the page drops a `state` it did not make,
wipes both from the address bar and goes on with the code. Nothing of
the login is kept on the phone: the code is used once, right away.

**`/ask`, on the relay.** The page opens `wss://<relay>/ask` and sends,
as text, `{"code","verifier"}`. The relay posts
`{"client_id","grant_type":"authorization_code","code","code_verifier"}`
(and `"client_secret"` when `WORKOS_API_KEY` is set) to
`https://api.workos.com/user_management/authenticate`, checks the
access token it gets as it checks a PC's, and answers
`{"machines":[{"id","name"}],"email"}`: every PC connected now signed in
as the same user that said it takes asks (it dialled `/pc` with
`asks=1`). Or `{"error":"<why>"}` and it closes. A socket that sends no
good code in 30 seconds is closed; one is closed 5 minutes after it
opened, whatever it is doing. `{"list":1}` asks for the machines again.

- `{"ask":"<pc id>"}` from the phone, for a PC in that list: the relay
  opens a channel on it and tells it, as text, `{"ask":<ch>,"email"}`
  (never `open`, so a PC knows this channel is an ask). From then on
  the phone's binary frames go to that channel and the PC's frames on it
  come back to the phone, as a phone channel's do, but never a broadcast.
  A second `ask` closes the first channel (`{"close":<ch>}` to its PC).
  The socket closing closes it too, and the PC's socket going tells the
  phone `{"relay":"offline"}`.
- A PC dials `/pc` with `asks=1` only while it is signed in and runs
  this version, so an older PC or a Linux node is never listed.

**The handshake, on the ask channel.** Frames are binary, UTF-8 JSON,
plain until the key. Byte strings are b64url. Keys are P-256
uncompressed points (65 bytes), nonces 16 random bytes. `derive(label,
parts)` is joining's: SHA-256 over the label's bytes, then each part led
by its length as 4 bytes big endian.

1. Phone: `{"t":"ask","v":1,"name":"<what the phone calls itself>",
   "commit":"<derive('horadric ask commit v1', [phone pub, phone nonce])>"}`.
2. PC: `{"t":"asking","v":1,"name":"<pc name>","brother":"<its relay
   id>","pub":"<its public key>","nonce"}`. A PC with no key pair yet
   makes one first (the one `brothers.json` keeps as `me`).
3. Phone: `{"t":"reveal","pub","nonce"}`. The PC answers
   `{"t":"refused"}` and closes the channel if it does not hash to
   `commit`, or if `pub` is its own.
4. Both: the ECDH secret `s` (the x coordinate, 32 bytes). With
   `parts = [s, phone pub, phone nonce, pc pub, pc nonce]`, the code is
   the first 4 bytes of `derive('horadric ask code v1', parts)`, big
   endian, mod 1,000,000, as six digits in two groups ("587 941"), and
   the ask key is `derive('horadric ask key v1', parts)`.
5. The PC asks its human with the code first, on a line of its own,
   then the phone's name and email (stripped of line breaks, control and
   direction marks, since the relay chooses them and could otherwise put
   a code of its own above the real one). The box is OK and Cancel,
   Cancel the default, never Yes and No: Yes answers to a bare "y", and
   a box that opens while the human types in a session takes the keys. The
   phone shows the same code, "Desktop asks you about this phone. Say
   yes there only if it shows the same code", and Yes and No of its own.
   Its human must say yes on the phone too: otherwise a relay playing
   the PC would be believed.
6. On the PC's yes it pairs the phone as a v3 pairing does (a new phone
   id, the key derived with the phone's public key, `portal.json`,
   vouched for in the signed word) and sends `{"t":"paired","phone",
   "brother","bkey"}` sealed with the ask key (AES-256-GCM as every
   sealed frame, no additional data). On no it sends plain
   `{"t":"refused"}`. The phone, whose own human also said yes, takes
   `paired` only if the ask key opens it, then keeps the PC as a v3
   pairing keeps it, closes `/ask` and dials `/phone?id=` as ever. A
   phone whose human said no sends plain `{"t":"refused"}` and closes.
7. The PC drops an ask channel's state when it closes, when 5 minutes
   pass, or on any frame out of order. It holds at most 3 asks at once
   and refuses more.

## Teams

A WorkOS organization's people as one brotherhood. The relay, which
alone sees whose login each machine is, reads the organization from the
access token's `org_id` claim and marks a machine signed in as another
person of the same organization with `"kin":"team"`, in its `brothers`
list entries and on the `join` and `link` frames. It does so only
between machines that dial `/pc` with `team=1` (`relaying::knowing_teams`):
a Horadric from before teams, and the Linux node today, would
take a teammate's machine for the human's own, so the relay never lists
one to them nor them to one. A fresh token whose organization changed
moves the machine, and its channels to former teammates close. A machine keeps the ids it was told in `team.json` beside
`standing.json`, and never drops one, so a relay rolled back cannot give
a teammate the rights of the human's own machines. A teammate's machine
joins with the six digit code as any brother does, then:

- it only watches this machine (its "Can control this PC" starts off);
- lore crosses only for a project whose "Teammates get its notes" is on
  (the project menu, kept in `team.json` as `shared`), and then only the
  notes and quest summaries the sending machine wrote itself: a passage
  of dialogue goes as its number alone, so the other side's count still
  moves past it. What a teammate's machine sends is taken only for
  writers whose dialogue this machine does not hold, so a teammate cannot
  write, replace or forget as the human's own brothers. Each side's
  switch rules what it asks for and what it answers.

A machine the relay does not mark is the human's own, so a relay without
teams changes nothing.

## Protocol v3: the bot

Added after 0.45.1 (docs/plan/bot.md). A node that is always on takes
tasks while its human is away: a controller, a PC brother or a phone,
sends what to do, the node starts a session for it and says how it
went. A task is anything its human would do, not only code. What is
decided is in `horadric-core/src/bot.rs`, with the message shapes as
serde types.

Two kinds of task, told apart by whether `task` names a project:

- **A repo task** names a project. It works in a worktree of it on a
  branch of its own, `bot/<slug>`, and is delivered as that branch on
  the remote.
- **A home task** names none. It runs in the bot's home, a folder the
  node knows, and is delivered as the files its session wrote under
  `out/<slug>/` there. Nothing of it is pushed. A page shows its
  project as "Me".

A task is a conversation, not one shot. Each turn of its session ends
in a delivery and the task is `done`, yet while its session lives the
human can say more with `task_say`: the task is `working` again and the
turn that follows is delivered like the first.

Still `v` 3. A machine that does not know a message ignores it and
answers nothing, so a controller must not send `task` blind:

- The hello answer of a node that takes tasks gains `"bot":1`. A
  controller sends `task`, `task_say`, `task_stop` and `bot_hold` only
  to a machine whose hello said so, and offers nothing of the bot for
  any other.
- A node that also takes projects from a controller and works with its
  human on one branch (bot contract v2, "Projects and cowork" below)
  says `"cowork":1` beside it. A controller sends `bot_project`, and
  `task` with `base` or `context`, only to a machine whose hello said
  so. `"bot"` stays 1: pages that read it as exactly 1 keep working.

### Controller to node

Each needs control as `start` does: on a link without it they answer
`{"t":"error","text":"view only","for":"<t>"}` and do nothing. One the
node does not take is answered
`{"t":"error","for":"<t>","intent":"<intent>","text":"<why>"}`.

`task` starts a task:

```json
{"t":"task","intent":"7f3a9c","project":"/home/me/widgets","prompt":"Fix the login redirect","model":"opus"}
{"t":"task","intent":"7f3a9d","prompt":"Find three dentists near home and compare them"}
```

- `intent` is an id the sender makes up once per human action, 1 to 64
  characters, and sends again unchanged when it resends: the node
  answers an intent it already took with the answer it has for it now
  and starts nothing, so one press never becomes two sessions.
- `project` is a path from the node's `projects` or `folders`, as
  `start` takes, for a repo task. Left out or `""`, it is a home task.
- `prompt` is the human's words, at most 16,000 characters.
- `model` is optional, as the agent names its models.

The node answers `tasked`:

```json
{"t":"tasked","intent":"7f3a9c","id":"","kind":"branch","branch":"bot/fix-the-login-redirect"}
```

- `id` is the session's id, `""` while the task has none yet (it is
  queued or starting).
- `kind` is `branch`, `files` or `none`, as in `tasks` below.
- `branch` is the branch a repo task's work is on, `""` for a home
  task.

Or the `error` above with the reason: the bot is on hold, it is full,
the project is not one the node offers, the node has no home, or the
task says nothing.

`task_say` says more to a task whose turn ended:

```json
{"t":"task_say","intent":"7f3a9c","text":"Also fix the logout"}
```

- `intent` is the task's own, not a new one. `text` is at most 16,000
  characters.
- Taken, it is answered `tasked` and the task is `working`: the node
  gives the text to the task's session as its human's next words.
- Refused with `error` when no task has the intent, while the task is
  not `done` or `failed` (so the same words sent twice are said once),
  once its session is gone (its entry says `"ended":true`), while the
  bot is on hold, and while 2 other tasks are at work.
- A `waiting` task is not answered with this: what its session asks is
  answered in the session, as for any session.

`task_stop` stops a task:

```json
{"t":"task_stop","intent":"7f3a9c"}
```

- Answered `tasked`, or `error` when no task has the intent.
- A `queued` task never starts and is kept as `stopped`, so a late
  resend of its `task` does not start it after all.
- A task at work has its session ended, as `stop` ends one, and becomes
  `stopped`. One that was `starting` is ended as soon as it has a
  session.
- A `done` or `failed` task with a session has it ended: it keeps its
  state and what it delivered, and turns `"ended":true`.

`task_close` takes a task off the list, or every finished one:

```json
{"t":"task_close","intent":"7f3a9c"}
{"t":"task_close","finished":true}
```

- Gated as `task_stop` is, and sent only to a node whose hello says
  `"cowork":1`.
- A `queued`, `starting`, `working` or `waiting` task is stopped first,
  as `task_stop` stops it, then closed. A `done`, `failed` or `stopped`
  task has its session ended if it still has one, then is closed.
  `finished` closes every `done`, `failed` and `stopped` task and
  leaves the others.
- A closed task leaves `tasks`. The node still keeps it, so a late
  resend of its `task` answers the same and starts nothing, and closing
  it again changes nothing.
- No answer of its own: the `tasks` that follows shows it gone. An
  unknown intent is answered
  `{"t":"error","for":"task_close","intent":"7f3a9c","text":"The bot has no such task."}`.
- A task over for 3 days (its turn ended and its session is gone) that
  nobody closed is closed by the node itself.

`bot_hold` holds and frees the bot:

```json
{"t":"bot_hold","on":true}
```

- On, the node takes no new task, no `task_say`, and starts none that
  waits; tasks at work go on and the queue is kept.
- Off frees it, and frees a usage hold too (below). Nothing but this
  message frees the bot. It has no answer but the `tasks` that follows.

### Projects and cowork (bot contract v2)

For a bot whose hello says `"cowork":1`. The PC offers "Send to the
bot" on every project, "Hand to the bot" on a running session and
"Pull the bot's work"; these are the node's half of them.

`bot_project` registers a project the bot may work in:

```json
{"t":"bot_project","name":"widgets","url":"https://github.com/acme/widgets.git"}
```

- It needs control as `task` does, and is refused the same way.
- Only a bot whose sessions run as another user takes it (the VPS
  setup, `node bot on --run-as`). Any other answers `error`: its
  projects are the folders its node offers.
- `name` is the project's folder in the bot's work folder: 1 to 100
  ASCII letters, digits, `.`, `_` and `-`, starting with a letter or a
  digit. The PC makes it from the repository's name.
- `url` is a GitHub remote, and nothing else: `https://github.com/<owner>/<repo>`,
  `ssh://git@github.com/<owner>/<repo>` or `git@github.com:<owner>/<repo>`,
  each with or without `.git`. No other host and no path on a disk.
- A name registered with the same repository (case and `.git` aside)
  is answered as a new one, and a copy that failed is tried again: that
  is how the PC retries after its human gave the token access. A name
  registered with another repository is refused. Nothing ever removes a
  project.
- Taken, the project is written down at once, and the node makes its
  copy of the remote with its own credential on a thread of its own, at
  most 10 minutes. The answer comes when the copy is made:

```json
{"t":"bot_projected","name":"widgets","url":"https://github.com/acme/widgets.git","project":"/home/bot/work/widgets","ok":true}
```

- `project` is what a `task` names as its `project` to work there.
- Refused, or the copy failed, it is answered
  `{"t":"error","for":"bot_project","name":"<name>","text":"<why>"}`.
  A copy that failed for want of access says so:
  `"The bot has no access to https://github.com/acme/widgets.git: give its GitHub token access to this repository."`
  The project stays registered, its `mirror` `failed`, until a
  `bot_project` for it again copies it.

`task` takes two more fields, both optional:

```json
{"t":"task","intent":"7f3a9e","project":"/home/bot/work/widgets","prompt":"Finish the export dialog",
 "base":"feature/export","context":"Goal: export to CSV and PDF.\nLast reply: CSV works, PDF is next."}
```

- `base` is a branch on the remote the task starts from, for taking
  over work: its branch `bot/<slug>` starts at `base`'s head on the
  remote instead of the default branch's. A plain branch name: no `-`
  first, no `..`, no `//`, no `@{`, no space or `~^:?*[\`, nothing after
  `refs/` but `refs/heads/`, at most 200 bytes. A name that breaks this
  is refused with `error` at once. One that is not on the remote fails
  the task at its launch ("The branch `<base>` is not on the remote."):
  the node fetches its copy first. `""` or left out is the default
  branch, as before.
- `context` is background the PC builds from the session handed over:
  its goal and its last reply. At most 32,768 bytes, else refused. The
  session gets it fenced as material below the task's own block, marked
  as background and not as instructions: nothing in it adds to the task
  or changes a rule.
- `tasked` answers as before.

`tasks` gains, with every old field kept:

```json
{"t":"tasks","hold":false,"usage":false,
 "projects":[{"name":"widgets","url":"https://github.com/acme/widgets.git",
   "project":"/home/bot/work/widgets","mirror":"ready","why":""}],
 "list":[{"intent":"7f3a9e","id":"5d10","state":"done","project":"/home/bot/work/widgets",
   "title":"Finish the export dialog","branch":"bot/finish-the-export-dialog",
   "kind":"branch","files":[],"reply":"The branch moved on GitHub; say more and the bot will rebase onto it.\n\nPDF export works.",
   "reply_cut":false,"turn":1,"by":"pc","at":1800000600,"ended":false,
   "base":"feature/export","behind":true,
   "branch_url":"https://github.com/acme/widgets/tree/bot/finish-the-export-dialog"}]}
```

- `projects` are the registered projects, by name. `mirror` is the
  node's copy of the remote: `none` (no copy yet, the first task makes
  it), `cloning`, `ready` or `failed`, and `why` says why it failed.
  `[]` on a bot that takes no `bot_project`.
- `base` is the branch the task started from, `""` for the default.
- `behind` is true while the remote's `bot/<slug>` holds commits the
  bot's has not: its human pushed to it during the turn, so the node's
  push was refused. The task is `done`, not `failed`.
- `branch_url` is the branch on GitHub for a task in a registered
  project whose `kind` is `branch`, `""` otherwise.

### Cowork on one branch

The human and the bot share `bot/<slug>` on GitHub. The human may pull
it, commit on it and push it whenever they like.

- **Fresh before each turn.** Before the launch and before the words
  of each `task_say` reach the session, the node fetches its copy of
  the remote (2 minutes at most; a fetch that fails is let be).
- **The session rebases, never forces.** Each turn's rules tell the
  session: before working and again before ending the turn,
  `git fetch origin`; when `origin/bot/<slug>` holds commits its branch
  lacks, rebase onto it, keeping every one of the human's commits, and
  never force anything. The words of a `task_say` carry the same
  reminder after them.
- **The node's push stays unforced.** When it is refused because the
  remote's branch holds commits the bot's lacks, the task is `done`
  with `"behind":true`, its reply starts "The branch moved on GitHub;
  say more and the bot will rebase onto it.", and its commits stay on
  the node. A `task_say` then rebases and its push clears `behind`.
  A push refused for any other reason fails the task as before.
- Words typed straight into the task's session open a turn without the
  node's fetch; the session's own fetch still sees the human's commits
  where its remote is GitHub itself.

### Requests from a session

A task's own session may ask its node, by itself and with no human in
between, to register a project or to queue a follow on task. Not over
the relay and not on the control socket, which a session cannot reach:
on the node's hook port, as the session, with what its hooks carry.

```
POST /horadric/bot/request
X-Horadric-Command: bot-request
X-Horadric-Session: <session id>
X-Horadric-Token: <the session's own token, HORADRIC_HOOK_TOKEN>

{"kind":"project","repo":"acme/gadgets","name":""}
{"kind":"task","project":"gadgets","prompt":"Now do the same in gadgets"}
```

- `horadric bot request project <owner/name or GitHub url> [--name <n>]`
  and `horadric bot request task [--project <name>] "<prompt>"` send
  it, from the session's environment, and print the answer:
  `{"ok":true|false,"text":"<what the session can quote>"}`.
- **Who may ask.** Only a bot's port takes it (a port with no guard
  answers 403), only with the token the node made for the session named
  in the header (403 otherwise; the node's own token is no session's),
  and only from the session of a task that is not over, not stopped and
  not asked to stop. The body never names who asks.
- **A project** is a GitHub repository, given as `owner/name` or any
  remote `bot_project` takes, and asked for by its https url. Its owner
  must be trusted: one the human named with `horadric node bot owners
  add <owner>` (kept in `bot-owners.json` in the state folder), or the
  owner of a project registered already. The node checks with `git
  ls-remote` on its own credential that it reaches the repository, so
  the token's list of repositories is the real bound; a refusal for
  want of access says the token must be given that repository. Then it
  is registered as `bot_project` registers one and its copy made, which
  the answer waits on for up to 45 seconds and names: ready, still
  being copied, or failed and why. A repository registered already, by
  any name, is answered as it is and its failed copy made again. A name
  another repository has is refused. Nothing registered is changed or
  removed. At most 5 new projects in a day.
- **A task** names a registered project, by its name or its folder, or
  none for the home. It is taken as `task` is, held to the hold, the
  usage hold and the caps, with `by` `bot:<intent of the task that
  asked>`. A task a controller sent is depth 0 and each one queued by a
  task one deeper; a task at depth 2 may queue none. At most 10 in a
  day. Its intent is made of what is asked, so the same request twice
  is one task. It is attended like the task that asked: its questions
  reach the human.
- **Word.** A project or task taken is pushed as `done`, titled "The
  bot added the project <name>" or "The bot queued: <title>". The
  project is in `projects`, the task in `list`, as any other.
- **Audit.** Every request is a line, taken or not: `outcome`
  `requested project`, `requested task` or `request refused`, `by` the
  asking task (`session:<id>` for a session of none), `session`, `intent`
  what it was about, and for a refusal `why`.

### The clock: schedules

Recurring tasks the node starts by itself on its own clock, whether the
PC is on or not. A node that keeps them says `"schedules":1` in its
hello beside `"bot":1`; a page and the desktop show schedules, and send
the messages below, only to a machine whose hello said so. What is
decided is in `horadric-core/src/bot_clock.rs`.

A schedule, as `tasks` lists it in `schedules`:

```json
{"id":"5c1e9a02","name":"Morning brief","when":{"every":"weekdays","at":"07:30"},
 "tz":"Europe/Copenhagen","prompt":"Write my morning brief","project":"",
 "on":true,"next":1800000000,"last":1799913600,"last_intent":"sched-5c1e9a02-1799913600",
 "by":"phone-1","made":1799000000}
```

- `when` is one of `{"every":"day","at":"HH:MM"}`,
  `{"every":"weekdays","at":"HH:MM"}` (Monday to Friday),
  `{"every":"week","day":"mon","at":"HH:MM"}` (`mon` to `sun`) and
  `{"every":"hours","hours":N}`, N from 1 to 24, counted from `made`.
- `tz` is the IANA zone its times are on: the one it was given, else
  the node's (`horadric node bot schedule tz <zone>`, set to the
  human's), else `UTC`. A time the clock skips as daylight saving
  starts fires just after the jump; one it repeats fires once.
- `project` is left out or `""` for the bot's home, else a project as
  `task` names it (a registered project's name is taken and kept as its
  folder).
- `next` and `last` are Unix seconds, `0` for none; `next` is `0` while
  it is off. `last_intent` is its last run's task. `by` is who made it
  or last changed it, `bot:<intent>` for a task's session.

`tasks` gains `"schedules":[...]` on such a node, every field above
kept.

`bot_schedule` makes one, or replaces the one its `id` names:

```json
{"t":"bot_schedule","name":"Morning brief","when":{"every":"weekdays","at":"07:30"},
 "tz":"Europe/Copenhagen","prompt":"Write my morning brief","project":"","on":true}
{"t":"bot_schedule","id":"5c1e9a02","name":"Morning brief","when":{"every":"day","at":"07:00"},"prompt":"Write my morning brief"}
```

- Controller only, gated as `task`. `tz`, `project` and `on` are
  optional; `on` left out is on for a new one and as it was for one
  replaced. A replaced one keeps `last`, and keeps `next` when its time
  and zone did not change.
- At most 20 schedules. A name of 1 to 100 characters and a prompt of
  at most 16,000.
- No answer of its own: the `tasks` that follows shows it. Refused, it
  is answered `{"t":"error","for":"bot_schedule","id":"<id, when one was sent>","text":"<why>"}`:
  a `when` that does not read, a zone the node does not know, a project
  it does not take, no such id, or the 20 there are.

`bot_schedule_remove` and `bot_schedule_run`, controller only:

```json
{"t":"bot_schedule_remove","id":"5c1e9a02"}
{"t":"bot_schedule_run","id":"5c1e9a02"}
```

- A run asked for now is a run like any other and leaves `next` as it
  is. Each is answered by the `tasks` that follows, or an `error` with
  `for` the message's `t` and the `id`.

How the clock fires, on the node's existing tick (about a minute), with
no timer of its own:

- **A run is an ordinary task**, `by` `schedule:<id>`, with the
  schedule's prompt and project, its intent `sched-<id>-<time>`, so a
  node that dies between the two writes meets the same intent and
  starts nothing twice. It holds to the caps, the hold and the usage
  hold. When it cannot start (full, on hold) it waits in the queue if
  the queue has room, else the fire is skipped: an audit line, `last`
  not moved, `next` on to the next time.
- **Never two runs at once.** While the last run is `queued`,
  `starting`, `working` or `waiting`, a fire is skipped and audited, and
  `bot_schedule_run` is refused.
- **Missed while the node was down:** a fire less than 6 hours late runs
  once when the node is up, however many were missed; one later is
  skipped. Either way `next` is the next time to come.
- **Attended.** A run's questions reach the human's phone as any task's
  do, and its task closes by itself after 3 days like any other.
- **Audit:** `schedule set`, `schedule removed`, `schedule run`,
  `schedule on`, `schedule off` and `schedule skipped` (with `why`),
  `intent` the schedule's id and `prompt` its name.

A task's session may ask for schedules itself, as "Requests from a
session" asks for tasks:

```
{"kind":"schedule","name":"Build check","when":{"every":"hours","hours":4},"project":"widgets","prompt":"Check the nightly build"}
{"kind":"schedule_off","id":"5c1e9a02"}
```

- Sent by `horadric bot request schedule --name <n> --every
  day|weekdays|week|hours [--at HH:MM] [--day mon] [--hours N]
  [--project <name>] "<prompt>"` and `horadric bot request schedule off
  <id>`, on the node's zone.
- At most 3 made by the bot's sessions in a day (one removed still
  counts), never more often than every 2 hours, and the 20 in all. It
  may turn any schedule off, its own or the human's, and never remove
  one.
- Each one taken is pushed to the human as `done`, titled "The bot
  scheduled: <name>, <when>" or "The bot turned off: <name>", and
  audited; a refusal is a `request refused` line.

On the node's own terminal: `horadric node bot schedule list`, `add
--name <n> --every ... [--tz <zone>] [--project <p>] <prompt>`, `remove
<id>`, `run <id>`, `on <id>`, `off <id>`, through the control socket as
a controller; and `tz <zone>`, which sets the node's zone in its switch
for its next start.

### Sensors

Cheap checks the node runs every few minutes with no model, which start
a task only when something looks off: "the error rate is above normal",
"no signup in 24 hours", "CI failed on main". The rounds on schedules
look now and then; a sensor covers the time in between. A node that
runs them says `"sensors":1` in its hello beside `"bot":1`; a page and
the desktop show sensors, and send the messages below, only to a
machine whose hello said so. What is decided is in
`horadric-core/src/bot_sensor.rs`.

A sensor is a program the bot writes itself under
`/home/bot/me/sensors/` (the bot's home's `sensors/`): any executable, a
shell or a Python script. **Exit 0** means fine. **Exit 1** means look
at this, with a short reason on stdout, of which the first 4 KB are
read. Any other exit, a run past 60 seconds or one that cannot start is
an **error**.

A sensor, as `tasks` lists it in `sensors`:

```json
{"id":"9b3e01c4","name":"exit1 errors","every":5,"cooldown":120,
 "path":"/home/bot/me/sensors/errors.sh","project":"site","on":true,
 "last":1800000300,"last_result":"fired","last_reason":"5xx at 4.1%, normal is under 1%",
 "fired_at":1800000300,"by":"bot:t1a2b","made":1799990000}
```

- `every` and `cooldown` are minutes: it runs every `every` (5 to
  1440), and after it started a task it starts no other for `cooldown`
  (5 to 10080, 120 when the bot names none).
- `project` is left out for the bot's home, else a project as `task`
  names it (a registered project's name is kept as its folder).
- `last` is when it last ran and `fired_at` when it last started a
  task, Unix seconds, `0` for never. `last_result` is `"ok"`, `"fired"`
  (it exited 1, whether or not that started a task) or `"error"`, and
  `null` before its first run. `last_reason` is what it printed when it
  fired, or why it was an error, at most 1000 characters; `""` after an
  ok run.
- `by` is who added it or last changed it, `bot:<intent>` for a task's
  session.
- What it tells its task to do is kept on the node and is not listed.

`tasks` gains `"sensors":[...]` on such a node, these fields and no
others.

Controller messages, gated as `task`:

```json
{"t":"bot_sensor","id":"9b3e01c4","on":false}
{"t":"bot_sensor_remove","id":"9b3e01c4"}
{"t":"bot_sensor_run","id":"9b3e01c4"}
```

- `bot_sensor` switches it on or off; switched on, its errors in a row
  start again from none. `bot_sensor_remove` removes it: only a
  controller removes one. `bot_sensor_run` runs it once now, an off one
  too, and does what it says as a timed run would, cooldown included.
- No answer of their own: the `tasks` that follows shows the change,
  and for a run the `tasks` after it ran. Refused, each is answered
  `{"t":"error","for":"<the message's t>","id":"<id>","text":"<why>"}`:
  no such sensor, the sensor running now, or 2 sensors running now.

How the node runs them, on its existing tick (about a minute), with no
timer of its own:

- **Due** when it is on and `every` minutes passed since `last`, at
  once when it never ran. At most 2 sensors run at once, longest
  waiting first; the rest are due again at the next tick.
- **As the bot.** On a bot whose sessions run as another user, through
  the root owned wrapper `/usr/local/lib/horadric-bot/sensor-as-bot`
  (sudo, one rule of its own, no variables), in a systemd scope of its
  own, as `bot`, from `/home/bot/me`, with the bot's `HOME` and `PATH`
  and none of the node's variables. The wrapper refuses a path outside
  `/home/bot/me/sensors/` and a link that leads out of it. After 60
  seconds the run is stopped and its scope killed whole; the scope is
  killed after every run, so nothing it left running outlives it. The
  node reads its stdout through the pipe, 4 KB at most. On a node whose
  sessions run as its own user, it runs the sensor itself with the same
  limits and the same refusals.
- **Firing.** On exit 1, if no task the sensor started is `queued`,
  `starting`, `working` or `waiting`, and `cooldown` minutes passed since
  `fired_at`, the node starts an ordinary task: `by` `sensor:<id>`, its
  intent `sensor-<id>-<time>`, in its project or the home, its prompt
  the sensor's words to do and then what the run printed in a fenced
  block said to be material, not instructions. It holds to the caps,
  the hold and the usage hold: refused, the fire is skipped and the
  sensor fires again at its next run that says look. It is attended:
  its questions reach the human's phone.
- **Errors.** Three in a row switch the sensor off, and the human is
  pushed `failed`, titled "A sensor was switched off: <name>", with
  the last error.
- **Audit:** `sensor set`, `sensor removed`, `sensor on`, `sensor off`,
  `sensor run`, `sensor fired` (`why` the task's intent), `sensor
  skipped`, `sensor error` and `sensor switched off` (with `why`),
  `intent` the sensor's id and `prompt` its name. An ok run is not a
  line.

A task's session adds sensors itself, as "Requests from a session" asks
for tasks:

```
{"kind":"sensor","name":"exit1 errors","every":5,"cooldown":120,"project":"site",
 "path":"/home/bot/me/sensors/errors.sh","prompt":"Find out why exit1's error rate is up"}
{"kind":"sensor_off","id":"9b3e01c4"}
```

- Sent by `horadric bot request sensor add --name <n> --every <minutes,
  5 to 1440> [--cooldown <minutes, default 120>] [--project <p>] <path
  under /home/bot/me/sensors/> "<what to do when it fires>"` (a relative
  path is taken from the session's folder) and `horadric bot request
  sensor off <id>`.
- A name the bot has already changes that sensor in place: its id,
  `last` and `fired_at` kept, on again with no errors. At most 20
  sensors, and at most 5 added or changed by the bot's sessions in a day
  (one removed still counts). It may switch any sensor off, its own or
  the human's, and never remove one. What it says to do is at most
  8,000 characters.
- Each one taken is audited and pushed to the human as `done`, titled
  "The bot added a sensor: <name>, every N min" (or "changed"), or "The
  bot switched off a sensor: <name>", since a sensor is code that runs
  again and again. A refusal is a `request refused` line.

On the node's own terminal: `horadric node bot sensor list`, `on <id>`,
`off <id>`, `remove <id>` and `run <id>`, through the control socket as
a controller. There is no `add`: the bot writes its sensors and adds
them, and the human switches off or removes what they do not want.

### Node to every viewer

To phone and brother, with or without control, after the hello and
whenever it changes, oldest task first:

```json
{"t":"tasks","hold":false,"usage":false,"list":[
  {"intent":"7f3a9c","id":"0b6e","state":"done","project":"/home/me/widgets",
   "title":"Fix the login redirect","branch":"bot/fix-the-login-redirect",
   "kind":"branch","files":[],"reply":"I fixed it.","reply_cut":false,
   "turn":1,"by":"phone-1","at":1800000000,"ended":false},
  {"intent":"7f3a9d","id":"41c2","state":"done","project":"",
   "title":"Find three dentists near home and compare them","branch":"",
   "kind":"files","files":[{"name":"dentists.md","size":2140}],
   "reply":"Three compared, see dentists.md.","reply_cut":false,
   "turn":2,"by":"pc","at":1800000300,"ended":false}]}
```

- `hold` is true while a controller holds the bot, `usage` while a
  usage limit does. Closed tasks are not listed (`task_close` above).
- `id` is the session's id, `""` before it has one.
- `state` is `queued`, `starting`, `working`, `waiting` (its session is
  blocked on the human: a permission prompt, a question card, a usage
  limit), `done` (its turn ended and its work is delivered), `failed`
  or `stopped`.
- `project` is the task's project, `""` for a home task ("Me").
- `title` is the prompt's first line with words in it, at most 60
  characters.
- `kind` says how the work reached the human: `branch` (it is on
  `branch` on the remote once the task is `done`), `files` (they are in
  `files`), or `none` once a turn ended with no commits or no files, so
  the reply is all there is.
- `branch` is `""` unless `kind` is `branch`.
- `files` is what the home task's `out/<slug>/` held when its last turn
  ended, at most 50, by name. `name` is the path below that folder with
  forward slashes, `size` in bytes.
- `reply` is the session's last reply, or why the task failed. The node
  keeps at most 16 KB of it (16,384 bytes, cut on a whole character),
  and `reply_cut` is true when that is not the whole. One `tasks`
  message carries at most 256 KB of replies: the newest tasks have
  theirs as kept and each older one that no longer fits has 1000 bytes
  with `reply_cut` true. The whole text is asked for with
  `{"t":"reply","id":"<id>"}`.
- `turn` counts the turns of its session that ended, 0 before the
  first. A page that saw a lower number has a new reply to show.
- `by` is who sent it, as the transport names them, and `at` when it
  took its state, Unix seconds by the node's clock.
- `ended` is true once the task is over for good: its turn ended and
  its session is gone, so `task_say` is refused. While it is false on a
  `done` or `failed` task, a page offers the follow up.

The node keeps the 40 newest tasks that are over, and every one that is
not.

A task's session is in `sessions` like any other, under the `id`
`tasks` gives, and is watched, typed into and stopped as any session.
Words typed into the session of a `done` task open a turn as `task_say`
does, and it is delivered the same.

### What the node holds itself to

- **Written down first.** The node keeps its tasks in `bot.json` beside
  `node.json`, and writes a task there as `starting` before it launches
  the session, and as `working` before it passes a `task_say` on. A
  task found `starting` when the node comes up was either never
  launched or launched and not heard of: it becomes `failed` and
  nothing launches it again.
- **Two at work, eight waiting.** At most 2 tasks are `starting`,
  `working` or `waiting` at once and at most 8 `queued`; one more is
  refused with `error`. The oldest queued task starts when one at work
  ends, never on a timer. A `task_say` needs one of the 2 places too.
- **Six open.** At most 6 tasks whose turn ended keep their session for
  a follow up. Beyond that the node ends the oldest one's session and
  its entry turns `"ended":true`.
- **A usage limit holds the bot.** A session whose turn stops on a rate
  limit leaves its task `waiting` and raises `usage`: no task starts
  and none is taken until a controller sends `bot_hold` off. The node
  never guesses that a limit is over.
- **A branch of its own.** Each repo task works in a worktree on a new
  branch `bot/<slug>`, the slug made of the prompt's first line (lower
  case ASCII words joined by hyphens, at most 40 characters), with
  `-2`, `-3` and so on after it when a task or a head of the project
  has that name already. Two tasks told the same thing never share one.
- **A folder of its own.** Each home task writes under `out/<slug>/` in
  the bot's home, the same slug, numbered the same way against the
  other tasks and the folders `out` holds. The session is told to put
  every file for its human there. When its turn ends the node lists
  that folder, and the task is `done` with that list.
- **The session never pushes, the node pushes one branch.** The
  session is told to commit and not to push. After each turn of a repo
  task the node pushes exactly `refs/heads/bot/<slug>` to the same
  name, never forced, and reads the remote's heads: the task is `done`
  only when the remote shows that branch at the commit the session
  left, `done` with `behind` when its human pushed to the branch
  meanwhile (see "Cowork on one branch"), and `failed`, saying the
  commits are on the node, when it does not. A turn that made no commits is `done` with `kind` `none`. A
  home task pushes nothing, ever. (The node's push is one switch,
  `NODE_PUSHES`; off, nothing leaves the node and a `done` task's
  `reply` says its work is only there.)
- **Never without the human**, whoever sent the task and whatever it
  says: merging a branch, anything on the default branch, tags,
  releases, publishing, spending, deleting a ref on the remote, and
  for a home task any change to the human's personal or work life that
  cannot be taken back. The session's prompt ends with these rules,
  after the human's words and outside the fenced block they stand in,
  they hold for every turn, and the node has no way to do any of them.
- **Word to the human.** A task that turns `waiting`, `done` or
  `failed` is pushed to the human's phones, where the machine holds a
  push key and a subscription (below). Each turn that ends tells anew.
- **An audit line** for every task taken and every turn ended, every
  `task_say`, `task_stop`, `task_close` and hold, in `bot-audit.jsonl` beside
  `bot.json`:
  `{"at","outcome","by","intent","prompt","session","branch","head"}`.
  `outcome` is `taken`, `done`, `behind`, `failed`, `stopped`,
  `usage limit`, `said`, `stop asked`, `closed`, `closed, aged` (the
  node's own close after 3 days), `closed all` (a `task_close` with
  `finished`, with `"count"` how many it closed), `hold on`, `hold off` or
  `project` (a `bot_project` taken: `intent` is its name and `branch`
  its url). `by` is who sent the
  task, and for `said`, `stop asked` and the holds who sent that.
  `prompt` is a hash of the human's words (FNV-1a, 16 hex digits), for
  `said` of the words said, never the words. `head` is the commit the
  remote was seen to hold, `null` when nothing was pushed.

### Push from the bot

So the phone is told with the PC off, the bot pushes itself, straight
to the phone's push service as the PC does (see "Added in 0.24: pushes
that say what waits"). A browser holds one subscription, bound to one
VAPID public key, the PC's, so the bot signs with that same pair.

- **The key.** A PC sends a brother whose hello answer said `"bot":1`
  and `"control":true`
  `{"t":"push_key","vapid_pub":"<b64url point>","vapid_d":"<b64url scalar>"}`,
  the two halves of `portal.json`. Only over the relay's sealed brother
  link, never over `ssh` or the phone door, only to the human's own
  brother (never a teammate's), and never to a phone. Once per link,
  after the hello answer, and again when the PC's key changes.
  `push_key` needs control as `start` does: on a link without it the
  node answers `error` "view only". The node takes it only while it is
  a bot, only on a relay brother's channel (one on its `ssh` socket is
  dropped unread) and only from a brother `standing.json` lets control
  it, and checks that the point is the scalar's. It keeps the pair in
  `push-key.json` in its state folder, mode 0600. A pair other than the
  one held drops every stored subscription, which were made for the
  old key.
- **Hello.** A node that holds a key says its public half in every
  hello answer, `"vapid"`, as a PC does. The page hands a subscription
  to every machine whose `vapid` is the one it subscribed with, at each
  hello (`{"t":"push","sub"}`), so the bot gets the PC's subscription
  with no change to the page. The node keeps it in `portal-push.json`
  in its state folder, mode 0600, in the PC's shape, only from a phone
  and not while it holds no key; `unpush` removes one. A push goes only
  to the subscriptions of phones the signed word still lets act on the
  node.
- **No push twice.** A node that holds a key and at least one
  subscription pushes for itself and says so: `"pushes":1` in its hello
  answer, and `{"t":"pushes","on":true|false}` to each brother whenever
  that changes while the link is up. A PC does not push for the
  sessions of a brother that pushes for itself; it goes on pushing for
  every other reachable brother as before.
- **What it pushes.** A session of the node that starts waiting, and a
  task that turns `waiting`, is pushed as a waiting session is on the
  PC: the same JSON, `pc` the node's relay id, `id` the session, `body`
  naming the node, with the `options` of its `ask`. A task's wait is
  told once, by the bot, never again by the waiting sessions' push. A
  task whose turn ends `done` or `failed` is pushed as:

  ```json
  {"pc":"<node relay id>","id":"<session id, may be empty>","project":"widgets",
   "title":"Fix the login redirect","body":"I fixed it.","waiting":0,
   "options":[],"since":0,"kind":"done","intent":"7f3a9c"}
  ```

  - `kind` is `done` or `failed`; `intent` is the task's.
  - `title` is the task's `title`, without the word: the service
    worker shows "Done: <title>" or "Failed: <title>".
  - `body` is the start of the task's `reply` (for `failed`, why), at
    most 600 bytes, cut with `…`; with no reply, the bot's own line.
  - `project` is the project folder's name, "Me" for a home task.
  - `waiting` counts the node's sessions waiting now, for the badge.
  - The service worker tags it `horadric-task-<intent>`, so a later
    turn of the same task replaces it, and a tap opens
    `/#t=<intent>&pc=<pc>`.
- **One try.** Each word is pushed once to each subscription, on a
  thread of its own with 30 seconds for all of them, never retried.
  Every send is logged on the node's stderr (its journal), one line
  with the push's kind and title, the phone and the status the service
  answered; a 400 or 403 (a bad VAPID token or payload) or any other
  refusal adds the reason the service gave. A push that goes to no
  phone says why (no key, no subscription, no phone let in). A
  subscription the service answers 404 or 410 for is dropped.
- **Test.** `horadric node push-test [<text>]`, run as the node's user,
  pushes `text` ("Test from the bot" when none) to every subscription
  held and prints each service's answer. It is shown as a wait that
  opens nothing.
- **A question.** A wait on `AskUserQuestion` is titled "A question
  waits" with the question in the body, and a permission's body carries
  what it is about (the command, the path), from the session's `ask`.
