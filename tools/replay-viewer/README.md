# replay-viewer

Plays a replay recording back in a browser: play, pause and seek, follow a
player or look around with a free camera, and read the chat. It draws with the
WebGL renderer from seeker-mcp (`vendor/seeker/`). It is a static page: the
recording is read inside the page, by `crates/replay-view` compiled to
WebAssembly, so any file server works and nothing parses on a server. The
native viewer draws the same picture with wgpu, in a desktop window with a
read-in cache, or on a web page: [replay-native README](../../crates/replay-native/README.md).

```powershell
pwsh -NoProfile -File tools/replay-viewer/build.ps1   # the WebAssembly, into pkg/
python tools/replay-viewer/serve.py                   # http://127.0.0.1:8765/
```

Then pick or drop the `.replay` on the page. It needs nothing else: the
recording holds every icon file it shows ([Resource](../../docs/replay_format.md#resource)).
A round that names an icon pack (the recorder was given one, or
`replay-dump repack --share-icons` moved the icons) is the exception:
this page reads no pack and refuses one, so play
it in the native viewer
([A round with an icon pack](../../crates/replay-native/README.md#a-round-with-an-icon-pack)).
Icons the game made at run time (generated clothing, hair) are stored as op
lists: `crates/replay-view/src/ddmi.rs` replays each one's op list on the icons
it names, a port of seeker-mcp's `core/render/ddmi.mjs`, and saves the result
as a `.dmi` for the page.

`build.ps1` needs `wasm-bindgen-cli` at the same version as the `wasm-bindgen`
crate in `Cargo.lock` (`cargo install wasm-bindgen-cli --version <it>`).
`serve.py` is Python's own file server with the content types fixed; a page,
worker and WebAssembly module do not load from `file://`.

`chat.css` is Monkestation's tgui chat styles (the dark theme), compiled and
nested under `#chat`, plus the chat classes only crimson-grid has: its faction
radio channels, company names, subtle emotes, and a few more. Those are copied
by hand into `chat_crimson_grid.scss`. A class both games style keeps
Monkestation's look. `chat.css` is committed. When Monkestation's chat styles or
`chat_crimson_grid.scss` change, run
`pwsh -NoProfile -File tools/replay-viewer/build_chat_css.ps1 <Monkestation checkout>`
(needs `pnpm`; it runs `sass` through `pnpm dlx`) and commit the result. It
writes the same file to `crates/replay-native/web/chat.css` too, for that
viewer's chat panel.
`chat.mjs` rebuilds each message's HTML from an allowlist of tags and
attributes, so a recording from any server cannot run script in the page.
The panel is `white-space: pre-wrap` at 13px with line height 1.2, as tgui's
`ChatPanel.tsx` sets it, so a `\n` in a message breaks the line and runs of
spaces stay.
Pictures in chat show when the recorder saved one for them
([Chat](../../docs/replay_format.md#chat)): `\ref[obj or mob]`, `\ref[icon file]`
and `icon2html`'s asset files. `chat_pictures.mjs` draws each into a blob URL,
an obj or mob through a second renderer exactly as the map draws it, and the
page builds the `<img>` itself. An `<img>` whose src is an inline
`data:image/png;base64,` picture (`icon2base64html`) keeps that src, since it
cannot load anything. Every other `<img>` is dropped, so a recording cannot
make the page fetch an outside URL. A message the game sent as `text` rather than
`html` shows in tgui as literal characters; the viewer renders it as HTML like the
rest, so a `text` message that contains tags looks different here.

## Hosting recordings

The viewer plays a recording from any URL: `https://viewer.example.com/?replay=https://replays.example.com/round-958.replay`.
It starts drawing once the first tick has arrived. That tick holds the whole
map, so it is the big one: 16.6 MB of a 47.7 MB Monkestation round, plus
another 19.6 MB chunk later in that round where playback waits for the download.

Two things matter on the server that holds the `.replay` files:

- **CORS**, when the viewer is on another origin (the Cloudflare site above
  holds only the viewer's own files, so recordings live elsewhere). The server has to send
  `Access-Control-Allow-Origin` on every answer. Nothing else was needed:
  the page's `Range` request is the simple form, so the browser sends no
  preflight, and the page never reads `Content-Range`. Put the viewer and the
  recordings on one origin (say `/replays/` under the same site) and none of
  this applies.
- **Live rounds** need the server to hand out the file as it grows: serve it
  straight from the folder the game writes to (`data/replay`), answer `Range`
  requests (both servers below do for static files) and never cache it. Do not
  turn on compression for `.replay` files: they are already compressed.
- **A repacked file is a different file.** `replay-dump repack` writes a
  finished recording again in place
  ([Making a finished recording smaller](../../crates/replay-recorder/README.md#making-a-finished-recording-smaller)).
  A viewer that resumes a download with `Range: bytes=<received>-` across the
  swap gets the new file's bytes at the old file's offsets. Repack only files
  nobody is fetching mid-way, or publish the repacked file under a new name.

Both configs below were run against a recording being written (a finished
round copied in pieces, about one a second) with the viewer on one port
and the recordings on another, in Edge on localhost: Caddy v2.11.7 and nginx
1.30.6, on Linux (WSL). They need nothing else for `.mjs` and `.wasm` files;
both servers label them `text/javascript` and `application/wasm`. Caddy on
Windows takes content types from the registry and sent `.mjs` as `text/plain`,
which a browser refuses to run, so use Linux.

### Caddy

```caddyfile
viewer.example.com {
	root * /srv/replay-viewer
	file_server
}

replays.example.com {
	root * /srv/game/data/replay
	header Cache-Control no-store
	header Access-Control-Allow-Origin *
	file_server
}
```

`/srv/replay-viewer` is this folder (with `pkg/`). Caddy gets the certificates
for both names by itself. Check it with `caddy validate --config Caddyfile`.

### nginx

```nginx
server {
	listen 80;
	server_name viewer.example.com;
	root /srv/replay-viewer;
}

server {
	listen 80;
	server_name replays.example.com;
	root /srv/game/data/replay;
	add_header Cache-Control "no-store" always;
	add_header Access-Control-Allow-Origin "*" always;
}
```

Add your TLS lines (`listen 443 ssl`, certificates) as for any other site.
`always` puts the headers on error answers too (a missing file, a 416). On
1.30.6 the 416 carried them without it as well; `always` keeps that true for
every status. Check it with `nginx -t`.

### What the page does about it

A server that ignores `Range` still plays a finished recording, and the
console says it cannot follow it live. One poll that fails is tried again. A
recording that stops growing with no End record shows `waiting for the server`
after a minute. During testing, one poll through nginx (reading a file that
Windows was writing into WSL's shared folder) failed and the retry picked up
from there; the cause was not found.

## Controls

- **Space** plays and pauses, **,** and **.** step one tick, the slider seeks.
  The speed menu goes from 0.25x to 8x.
- **The clock** shows how far the download has come while it loads. Playback
  that reaches the end of what has arrived waits there and carries on when
  more comes.
- **The Live button** shows only while the recording is being written. The
  page jumps to 3 s behind the newest tick by itself when it finds out the
  recording is live; the button jumps there again after scrubbing. The clock
  says `live` then, and `waiting for the server` once a minute passes with
  nothing new (the game stopped ticking, or died: polling goes on, slower).
- **The follow menu** picks a player and shows what they saw: the camera
  stays on their view's center (`client.eye`, through lockers and other
  containers), the zoom fits their screen (their view, plus whole tiles for
  any HUD object outside it, as DreamSeeker widens it), their HUD and
  `client.images` draw, `client.pixel_*` moves the map under the HUD, and what their mob could
  not see is hidden. The chat panel shows their own chat log, styled like the game's. It marks players
  who are offline at the tick shown. **Free camera** shows the feed everyone can
  read instead, and draws through the page's own plane masters with a
  player's parallax (see Plane masters below).
  Each entry also shows the player's mob name at the tick shown, so an
  anonymized `anon3` still reads as a character. A name game code gave the mob
  (`replay_recorder_mob_name`) replaces the one it looks like in the game; this
  viewer has no button to show both. The **find player** box next
  to it narrows the menu by ckey, alias or mob name; Enter follows the first
  match. Only players' mobs are searchable, not NPCs.
- **The Runechat box** hides the text bubbles over a speaker, following or not.
  It shows only for a game with a file in `cubes/`, since that file says which
  plane runechat draws on. The choice is kept in this browser's `localStorage`,
  and `?runechat=0` overrides it for one page load.
- **The Player planes box** makes the free camera draw through a player's own
  plane masters instead of the page's, night vision, glasses and all. It shows
  only for a game with a file in `cubes/`, and is not remembered.
- **The key box** shows up only for a recording made with a ckey key
	([Hidden ckeys](../../docs/replay_format.md#hidden-ckeys)), which names its players
	`anon1`, `anon2`, ... in the follow menu and the chat title. Type the
	server's key and press Enter: the real ckeys replace them, and a wrong key
	outlines the box in red. The key is kept in this browser's `localStorage`
	and tried first on the next anonymized recording, so the box stays hidden
	when it still fits. It changes only the names on screen, and is never put
	in the URL.
- **Drag** or **WASD** / the arrow keys move the camera, and switch to the free
  camera from where it was. The **wheel** zooms around the cursor, 0.5x to 8x.
  **PageUp** / **PageDown** or the level menu change level.

## URL parameters

| Parameter | What it does |
|---|---|
| `?tick=N` / `?tick=last` | Start at that tick (the first by default). A recording still downloading is waited on: for tick N to arrive, or for `last`, until the download has caught up |
| `?ms=N` | Start N ms after that tick, to catch a glide part way |
| `?paused` | Start paused |
| `?follow=<ckey>` | Follow that player; `?follow=` starts on the free camera. Without it the page follows the first player in the file |
| `?z=N` | The level, from 0 |
| `?view=WxH` | How many tiles the starting zoom fits in the window, 19x15 by default (Monkestation's `DEFAULT_VIEW`), until a followed player's recorded view replaces it |
| `?zoom=N` | Screen pixels per map pixel, instead of fitting `?view` |
| `?rect=x0,y0,x1,y1` | Tiles from 0, y up: the camera starts centered on them |
| `?still` | No controls and no chat: draws exactly `?rect` (the whole map without it) at one screen pixel per map pixel, or `?zoom` times that. Paused. Waits for the download to catch up first |
| `?tile=N` | The world's `icon_size`, for a recording from before format v4, whose header does not hold it; 32 by default. A v4 header's own `icon_size` wins, and one that is not square is refused |
| `?cube=<name>` | Which game's plane masters to draw through when the tick has no recorded screen (below), in place of the one the recording names. `?cube=` turns them off |
| `?runechat=0` | Hide runechat, whatever the box last said. `?runechat=1` shows it |
| `?check` | After every list the page builds, builds the same tick again on a fresh `IncrementalView` and counts the lists that differ (`profile.py --check` reads the count). Slow: it doubles the work |
| `?cutoff=N` | The rebuilt plane masters' light cutoff, 0 to 100 |
| `?filters=0` | Leaves every appearance's filters out. `browser_shot.py` only checks that the page's filters all drew when this is absent |
| `?maptext=0` | Leaves maptext out. The two viewers draw text with different rasterizers, so `crates/replay-native/compare.ps1` uses it (and `--no-maptext` on the native side) unless given `-Maptext` ([replay-native README](../../crates/replay-native/README.md)); `profile.py --params` uses it too |
| `?replay=URL` | Fetch the recording instead of asking for it, and play it while it downloads. One that is still being written is followed ([Hosting recordings](#hosting-recordings)). `check_demo.ps1` opens the demo this way |

**Plane masters.** A recording holds each player's `client.screen`, plane
masters and relays included, so lighting, glowing sprites and the planes that
only exist as masks come out the way a player saw them. Following a player
draws through their own screen. The free camera borrows one player's screen:
the first whose `client.eye` is on the level shown, else the first in-game
player's (a lobby client when nobody is in the game). It keeps only the screen
objects below plane 0 that are neither plane masters nor relays, which is
where tgstation's family puts parallax (the HUD, fullscreen overlays and
splash screens sit above it), and draws them through the page's own plane
masters below, so no player's night vision, glasses or filters tint it.

The Player planes box keeps the borrowed screen's plane masters and relays
too. A player's plane masters draw a level of a multi-z stack as their own
only while their eye is on it: a deck below comes out shrunk or hidden, and
one above hidden, so a borrowed screen draws such a deck black. With the box
ticked the page tells a lower deck by its turfs' planes (below the cube's
`lowestPlane`) and uses its own plane masters there when nobody's eye is on
it. A Monkestation lobby client has no parallax, so space draws white through
its planes.

A tick with no screen recorded at all (nobody online) has no plane masters
either, so the page builds them itself, as a player standing on the drawn
level with default settings would get them. Each game's set is one file in `cubes/`,
named what the game passes to `replay_recorder_start` as its codebase, which
the recording's header keeps ([Header](../../docs/replay_format.md#header)); the
page loads that file by itself, and `?cube=<name>` picks another:

| File | Copied from | Defaults it picks |
|---|---|---|
| `cubes/monkestation.mjs` | Monkestation-jit's `code/_onclick/hud/rendering/` | no field of vision, ambient occlusion on, light cutoff 0; parallax's white backdrop (`add_parallax`'s whitifier color) only when a borrowed screen's parallax is kept |
| `cubes/tgstation.mjs` | tgstation's at `2fcccb1e599`; OculisStation's matches, and crimson-grid records under this name too | no field of vision, ambient occlusion on, bloom 2, light cutoff 0, no parallax |

`cubes/tgstation.mjs` was checked against a lobby client's recorded screen
from a tgstation boot. 84 of its 85 screen objects match on plane, layer,
blend, flags, name, render target and source, color and filters; the last is
the parallax backdrop's color (the lobby has parallax on). Set aside as drawing
the same: a plane master's own layer, `NO_CLIENT_COLOR` and `KEEP_TOGETHER` on
a plane master, a color BYOND stored as a plain color where the table writes
the same as a matrix, filter fields left at their defaults, and the lighting
plate's light cutoff pair at 0. The picture through either is the same to the
pixel.

`cubes/monkestation.mjs` was checked the same way against two recorded screens
from round 19327 (icebox): a lobby client's and a player's on the top deck.
Every row matches but the same set-asides, the whitifier's parallax color
(which the cube adds when it keeps a borrowed parallax) and the two field of
vision masks, which name a hidden plane. Through a borrowed player's screen and
through the cube, each icebox level draws the same to within 1 in any color
channel, the decks seen through open space included, except where that
player's own settings (night vision) tint theirs.

**Multi-z.** `addPlanecube` builds the cube once for the level shown and once
per deck that open space shows below it, as a player standing on the level
shown has them: each deck's copy sits `PLANE_RANGE` lower, shrinks by 0.965 per
level (except the `flat` rows, the game's `multiz_scaled = FALSE`), and its
master plate draws onto the transparent plate of the deck above, dimmed to 0.9.
The `fixed` rows (`BLOCKS_PLANE_OFFSETTING`) get one copy, and the `mirror` row
(parallax) is copied onto every deck's parallax plane.

`?cutoff=<0..100>` sets the light cutoff, the game's own night-vision filters:
every pixel gets at least that percent of light, and brighter light is left
alone. This viewer draws no areas, so a turf lit only by its area's base
lighting draws fullbright here (`crates/replay-native` draws them). A recording that names no codebase, or one with no file
here, draws every plane flat (the second prints a warning), which is right for
a world with no plane masters (the demo).

**Adding a game.** Add it to `crates/replay-view/src/game.rs`: the `style` of
the map element in the game's `interface/skin.dmf` (maptext takes its fonts,
sizes and outlines from it; the recording does not hold it) and its runechat
plane. Both viewers read that. Then write `cubes/<name>.mjs` exporting
`addPlanes(world, { cutoff })` and `lowestPlane`, its
`LOWEST_EVER_PLANE` (left out, no level counts as a lower deck). A tgstation-family game hands its table of
plane masters to `addPlanecube` in `planecube.mjs`, which builds the relays
and the multi-z copies the way that family's code does (each row marked
`fixed`, `flat` or `mirror` from the game's own plane master types, and the
master and transparent plates' planes passed in); a fork whose rendering code matches another's
can be one line, `export { addPlanes } from './tgstation.mjs';`.

## How it works

`crates/replay-view` does all the binary reading, through the same `State` that
`replay-dump stats` checks files with. The page runs it in a Web Worker
(`worker.mjs`), because it reads the files with `FileReaderSync`, which only
workers have, a byte range at a time. It reads the recording once, front to
back, a chunk at a time as the file arrives, remembering every tick's time,
client event, marker and chat message. Only whole chunks are read, so a
chunk that is half downloaded waits. The page can play what has been read
while the rest comes. It keeps one map in memory and moves it to whatever tick
the page asks for.

`download.mjs` gets the bytes. It reads the first response as it comes. If
that ends and the recording has no End record yet, it asks the host once a
second for `Range: bytes=<received>-` and adds whatever came. A 206 means
more arrived, a 416 means nothing new yet, and a 200 means the host ignores
ranges, so the recording is played as it stands and not followed. A poll
that fails is tried again; a minute with nothing new only slows polling. A
recording that ends without an End record (the game crashed) plays like a
finished one and never says `live`. The page sends the worker `{id, op, args}` and gets `{id, value}` or
`{id, error}` back:

| Operation | Answer |
|---|---|
| `open(replay)` | Takes a `File`, or a URL it fetches. Answers once the header and the first tick are read; the rest keeps loading |
| `progress(from)` | What came in since the last ask: the ticks from index `from` on, the tick length, every ckey, `anonymized`, `ended` (the End record was read), `done`, `warnings`, plus `received` and `total` bytes and the `state`: `loading`, `checking` (caught up, asking the host whether more is coming), `live`, `stalled` or `done`. Works before `open` answers, for the bytes |
| `meta()` | The header, the codebase it names, every tick as `[seq, unix ms]`, the tick length, every client event, every ckey, whether those are aliases (`anonymized`), every marker, and what went wrong reading the file (`warnings`, which the page prints to the console) |
| `unlock(key)` | Each hidden ckey by its alias, as an object, or the error "wrong key". Every other operation keeps taking the alias |
| `frame(tick, [x0, y0, x1, y1], z, follow, runechat)` | One tick, only those tiles: their turfs, the objs and mobs on them, everything a `vis_contents` list among those shows from elsewhere on the map or from nowhere, and every appearance those use, filters included. Plus each player's mob and the tile it stands on, and one client's `screen` (see Plane masters). With `follow`, the rect moves to that player's view center, same size, and the answer adds their `view` and `images`, with everything those name. `runechat` is `[plane, range]` from the game's cube: every image is then marked `runechat` or not, and with no `follow` the answer holds the runechat images inside the rect, one copy per speaker (the one from the player who got the most bubbles on that speaker, the lower mob slot on a tie). Appearances, atoms and images come only when the page does not hold them yet, or holds an older version; `shown`, `atom_keys` and `image_ids` list all of them every time (below) |
| `chat(tick, ckey)` | The last 200 messages up to that tick: that ckey's own chat log, or with none the feed everyone can read. Each has its `index` in the whole chat, and `images`, every `<img>` src that has a picture, with the number `picture` takes |
| `picture(n)` | One chat picture: `{icon, state, dir, frame}` for an icon, or for an obj or mob `{appearance, appearances, icons}`, the appearance and everything it draws with as they were when the message went out |
| `icon_table(id)`, `icon_png(id)` | An icon's table in seeker's format and its sheet, built from the recording's copy of the file on first request. The page hands them to seeker's sheet loader in place of its own fetches |
| `resource(id)` | A resource's bytes as the file holds them. The page asks for each font in `meta().fonts` and registers it for maptext |
| `stats()` | Where the worker's time went, for `profile.py`: per operation, the count, total ms and longest ms (`stats.mjs`) |

The page asks for the tiles on screen plus 4 on each side, so a big sprite
standing just outside still draws and a small pan needs nothing new; a longer
one asks again for the tick shown, keeping the glides already running. It builds a
fresh world from each answer (`replay_world.mjs`) and draws the last one every
animation frame, so icon states animate and things glide between ticks. The
clock is unix ms, the same clock the file's tick, flick and animation times use.

**Only what changed.** The worker remembers every appearance, obj, mob and
image it has sent the page (`crates/replay-view/src/sent.rs`), and a `frame`
answer carries the body of one only when the page lacks it or holds an older
version. An appearance id can be released and used again for another body, so
the worker keeps the body it sent and compares that, not the id. It is keyed by
what the page holds, not by tick or rect: following a player moves the rect
every tick, and a seek still reuses most of what came before. `mirror.mjs`
keeps the bodies on the page and fills each answer back in before it becomes a
world; every answer goes through it, in order, the moment it arrives. Mid-round
in Monkestation round 19327 (2026-10-28), following a busy player, a whole
answer is 2.9 MB and the next tick's is 115 KB; on the free camera, 1.8 MB and
64 KB. Most of what is left is the id lists. Turfs, animations, the screen and
the player list are small and still come whole. Neither side ever forgets
anything.

- **`animate()`** is seeker's own `anim.mjs`, the code seeker-mcp checks
  against DreamSeeker's pictures. Each frame answer carries an `anims` map,
  keyed `obj:<slot>`, `mob:<slot>`, `turf:<cell>` and `image:<id>`: every
  recorded chain in the rect, turned into the type-240 message the server
  sent for it on the tick it changed (`frame.rs` `animation_message`). One
  difference: a sequence that had already begun when its chain changed starts
  at the wall time of its own tick, the way `app_t` does below, rather than
  counting back from the change in world time, which drifts from the wall
  clock when the server runs slow. The page
  keeps one draw list across ticks (seeker's `incremental.mjs`). A new tick
  builds only the tiles that changed: `changes()` in `replay_world.mjs`
  compares it with the tick the list last built, because an answer does not
  say what went away, and a seek shows only the last of several answers. A
  different player or level starts a new list. Every animation frame the clock
  moves it builds again only the tiles
  showing an `animate()`, still playing or still waiting out its delay, and writes their
  entries into the list; paused, nothing is built. A real round nearly always has one
  playing: mid-round in Monkestation round 19327, every one of 100 samples had
  one, with about 90 mobs in view carrying a chain, some of them `loop = -1`.
- **Gliding** is seeker's own `glide.mjs`: each obj and mob the last answer
  also had starts sliding from where it was drawn there, at its `glide_size`.
  After a seek the page plays the 4 ticks before the one it lands on, so a
  glide running there shows part way.
- **`appearance_time`**, the `world.time` an atom's icon state last restarted,
  goes out as unix ms (`app_t`), through each tick's world time. A state
  that plays a set number of times starts from there.

### Snapshots

Seeking backwards, or far ahead, starts from a snapshot instead of from the
start of the file: a copy of the map taken during the startup read where a
zstd frame starts (every piece up to format v7, every 16 MiB of records from
v8, [Pieces and frames](../../docs/replay_format.md#pieces-and-frames)). One goes every 250,000 records, not every so many ticks, because
a tick that loads a map level holds a million of them. When there are more than
24, every other one goes and the spacing doubles, so a round of any length
keeps at most 24.

Measured on a 110 s Monkestation boot (671 ticks, 3.6 million records,
255x255 on 10 levels), 2026-10-26: the whole map at the end takes 41 MB on its
own, so 24 snapshots stay under 1 GB even if they shared nothing; WebAssembly
here is 32-bit too, with 4 GB at most. The boot got 9 snapshots, which took 69 MB together. A seek to
any tick took 0.04 to 0.21 s, from the end back to the start and forward again.

A whole round with players, Monkestation round 19327 (276 MB, 90,396 ticks
over 80 minutes, 17.4 million records), measured 2026-10-28 on this machine
with `profile.py` (headless Edge, 3 runs; Playwright's Firefox, 1 run) and the
native profile test:

| | Edge | Firefox | native |
|---|---|---|---|
| read in, until the page can seek anywhere | 40.4 to 41.5 s | 106.5 s | 31.1 s |
| a jump to the middle, until it is drawn | 3.9 to 4.2 s | 6.8 s | 1.3 s to rebuild the map there |

Playing at 1x from there, Firefox drew 49.0 frames a second (2026-10-29, after
the list was kept across ticks; 26.2 when each tick built its own from
scratch) and Edge 2.4 (measured before that change); Edge here draws with
software WebGL. At 8x Firefox drew 54.6, since only about 2 ticks a second
arrive there. A new tick's list takes 8.5 ms on average at 1x, and working out
what changed takes 1.7 ms more (it took 37 ms to build from scratch); the frames between ticks
only build the tiles showing an `animate()` again (1.4 ms on average). Playwright's Firefox sometimes fails to start
the worker with `no WebAssembly compiler available`; the same page opens on the
next try.

Of the jump, about 1.5 s is the worker rebuilding the map from the nearest
snapshot (700,000 records on), and about 0.3 s loading the icons the new view
needs. Reading in is nearly all `State::apply` (28 of 33.6 s natively);
the native profile test splits it by record kind.

Round 19337 (325 MB, 137,203 ticks), following a busy player with
`?maptext=0` and measured 2026-10-29, read in 41.0 s in Edge and 66.1 s in
Firefox. A jump to the middle took 3.5 and 5.2 s. At 1x Edge drew 3.8 frames a
second and Firefox 56, and at 8x they showed 2.8 and 6.8 ticks a second. The
native viewer's numbers for the same run are in
[Speed](../../crates/replay-native/README.md#speed).

## Checking it

```powershell
pwsh -NoProfile -File tools/replay-viewer/check_demo.ps1
pwsh -NoProfile -File tools/replay-viewer/check_demo.ps1 -Scene anim
pwsh -NoProfile -File tools/replay-viewer/check_demo.ps1 -Scene side
pwsh -NoProfile -File crates/replay-recorder/run_playback.ps1
```

`-Native` on either draws the same pictures with the native viewer instead
([Checks](../../crates/replay-native/README.md#checks)).

`check_demo.ps1` records `crates/replay-recorder/test/demo` under a hidden
DreamSeeker client, saves DreamSeeker's picture of it, builds the WebAssembly,
draws the recording here in headless Edge (software WebGL, no graphics card)
and in Playwright's Firefox, through `serve.py`
(`?still&tick=last&rect=0,0,6,6&replay=...`), and diffs each against
DreamSeeker's. It exits non-zero on any pixel difference in either browser and
leaves the pictures and side-by-sides in `out/`. Needs the BYOND pager
running, pwsh 7, `uv`, `wasm-bindgen-cli` and Edge. `browser_shot.py` takes both
pictures through Playwright 1.62.0, whose Firefox build has to be downloaded
once (`playwright install firefox`); Edge's own `--screenshot` does not wait
for the worker and photographs a page that has not opened anything yet.
Currently 576 of 50,176 pixels differ in both, and the script exits 1: all
of them on the four tiles under the scene's area overlay, which this viewer
does not draw (the native viewer matches with 0). Dropping the atom pixel offsets from `replay_world.mjs` makes 672 differ,
and dropping the tint color makes 480 differ, so the check can fail. The same
goes for the newer parts of the scene: dropping the flick makes 956 differ,
and dropping the obj and turf `vis_contents` makes 144 differ on each tile.

`-Scene side` is the same check on `crates/replay-recorder/test/side`, a
`SIDE_MAP` world: the page takes the map format and each atom's bounds from the
recording and sorts by footprint (`vendor/seeker`'s `sideMapPass`). The world
has six groups, each built so `TOPDOWN_MAP` would draw it the other way round:
a thing wholly north of another, a tie on one row, an obj with `bound_height`,
an obj with `bound_y`, a mob among objs, and layers of 10000 and up. Currently
0 of 50,176 pixels differ in both browsers and in the native viewer. Forcing
the map format to `TOPDOWN_MAP` makes 236 differ, and dropping the bounds makes
144, so it can fail. A KEEP_TOGETHER obj whose overlays overlap is not in it:
DreamSeeker draws that differently from `sideMapPass` (it erases most of the
obj's own icon), and nothing here says why yet.

The demo scene has no filters and no looping icon state, because DreamSeeker's
hidden client draws no filters and its animation phase cannot be matched to a
recording. Its one flick plays a state
whose frames last 30 s each, so both pictures catch it on its first frame.

```powershell
pwsh -NoProfile -File tools/replay-viewer/check_demo.ps1 -Scene anim
```

records `crates/replay-recorder/test/playback` and takes pictures of its
fading obj at four moments inside one 50 ms tick, in both browsers.
`check_fade.py` checks each picture's color against the alpha DM's fade has
at that moment, worked out from DM's `world.time` and the recording's tick
times, never from what the viewer exported. Every moment is within one level
of it. Dropping the `anims` map draws the obj unfaded, so the check can fail.
Each picture is a fresh paused page, so it only sees the first frame of a tick:
a page that never moves the animation on after that frame would still pass.
Moving the clock on one open page shows that, and was checked by hand
(2026-10-29): with the later frames' update left out, the obj stayed at its
first moment's color.

```powershell
pwsh -NoProfile -File tools/replay-viewer/check_demo.ps1 -Scene filters
```

records `crates/replay-recorder/test/filters`, 48 objs on a floor with one
filter type or variant each, and runs the native viewer's `compare.ps1` on it
before the animation of two filters, four ticks into it and between two ticks.
The browser's picture is the reference there, since DreamSeeker's hidden client
draws no filters. The page's picture is only a reference if its shaders
compiled, so `browser_shot.py` fails when `stats()` reports a failed program.
See [Checks](../../crates/replay-native/README.md#checks) for what it measures.

```powershell
pwsh -NoProfile -File tools/replay-viewer/check_demo.ps1 -Scene player
```

takes pictures of `crates/replay-recorder/test/player`, one filter of each
type, a plane master with a relay, a HUD button, two images, an eye away from
the mob, `pixel_x`, `SEE_MOBS`, a wall, and maptext in the game's pixel font with an
inline icon (the text is browser glyphs, so it can differ from DreamSeeker's
by a pixel here and there), at its MOB_PERSPECTIVE and
EYE_PERSPECTIVE stages. It puts a DreamSeeker on the desktop, since the hidden
one draws no filters, and that one draws with the graphics card, so nothing is
compared: the pictures in `out/player_*.png` are for looking at. On 2026-10-26
the viewer's matched DreamSeeker's by eye apart from `client.pixel_x` and maptext font outline differences.

`run_playback.ps1` records `crates/replay-recorder/test/playback`, three mobs
walking around with two players faked through `replay_recorder_client`, and
runs `replay-view`'s tests on it: every tick reached by seeking back
through snapshots matches reading forward, `app_t` lands on its tick, a rect
holds what its `vis_contents` show from elsewhere, following finds the tile the
world marked for each player on every tick, each player's chat log holds
their own messages, and a plain, a delayed `PARALLEL` and an `END_LOOP`
animation each start at the wall-clock time DM's `world.time` and `delay` say.
It also walks the recording with one viewer (ticks forward with the rect
panning, following each player in turn, seeks back) and rebuilds every
answer from only what changed, the way `mirror.mjs` does; each has to equal
the whole answer a fresh viewer gives, and the walk has to meet an appearance
id used again for another body.

```powershell
uv run -q --no-project --with playwright==1.62.0 --with pillow python -I tools/replay-viewer/step_check.py <recording.replay> <tick>
```

is the same check on the page, in Edge: one page opens 20 ticks early and
steps to `<tick>` with `.`, another opens on it, and their maps have to match
to the pixel. Keeping only the first copy of each obj and mob in `mirror.mjs`
makes the two pictures of `crates/replay-recorder/test/playback`'s tick 60
differ, so the check can fail.

### Timing it

```powershell
$env:REPLAY_PROFILE_FILE = '<round.replay>'
cargo nextest run -p replay-view --release --run-ignored only -E 'test(profile_a_real_round)' --no-capture
uv run -q --no-project --with playwright==1.62.0 python -I tools/replay-viewer/profile.py <edge|firefox> <round.replay>
```

The first reads a recording natively (i686, the same pointer size as the
browser's WebAssembly) and prints where the time goes: reading it in, split by
record kind; seeking to 11 ticks from the last one; one frame answer whole and
the next tick's, by size per key; and the icons that answer needs. The second
plays it in a browser through `?replay=` and prints what the page and the
worker spent per phase (open, a seek to the middle, 20 s of playback at 1x and
at 8x), from `stats.mjs`. Edge here draws with software WebGL, so its `draw`
is slower than on a real machine.

`profile.py --check` opens the page with `?check` and adds two phases, the
free camera and a pan on a paused tick. It builds every list a second time
from nothing, exits non-zero if any list differs from the kept one, and its
timings mean nothing. Round 19327 compared 224 lists with no difference.
Without `changes()` noticing an atom that left, 85 of 193 differed.

## What it does not draw

- Darkness. Luminosity is not read, so the followed player's
  line of sight counts every tile as lit: only walls, the sight bits and
  `see_invisible` hide anything. An image on an area draws nowhere.
- A `client.perspective` change on its own tick. DreamSeeker only picks it up
  with the next change to the view that is sent, and the viewer uses it at
  once.
- A game with no file in `cubes/` draws flat with nobody online; Monkestation
  and tgstation have one. Monkestation's was never compared against a
  recorded screen the way tgstation's was.
- Particles and areas (the recording holds both and the native viewer draws
  them), and `animate()` on an area or a client.
- Runechat nobody heard. The game gives each hearer their own bubble, so a
  speaker with no listener leaves nothing in the file. The free camera draws one
  hearer's copy, which can read differently from another's (a language that
  player did not understand is the likely case; not checked).
- Maptext is the browser's text, so it is close to DreamSeeker's and not the
  same: the demo's pixel font matched glyph for glyph in Firefox and Edge, but
  a named font that is not a pixel font will differ in the edges. What is
  missing:
  - The outline DreamSeeker draws around an inline icon.
  - A `winset()` that changes the map control's style mid-round: the style is
    the one in `crates/replay-view/src/game.rs`, and a game with none there
    draws maptext with no styles.
  - The map control's own `font-family` and `font-size`, which seeker ignores;
    text that names no class falls back to a default sans. Whether DreamSeeker
    uses them for maptext was not checked.
  - Fonts and inline icons in a recording made before the recorder wrote them:
    that text draws in the default sans, and an icon only its text names is
    left out.
- An image's chain as a client briefly holds it: BYOND sends an image some
  steps straight away and starts others at the new node, so a replacing
  `animate()` with a delay can stop the old sequence early on a real client.
  The viewer plays the server's chain.
- A flick that names only an icon plays that icon's `""` state, as seeker's
  own client does; whether DreamSeeker plays the atom's `icon_state` instead
  was not checked.
- Sheets over 4096 pixels, and a resource that is neither an
  icon op list nor a `.dmi` or PNG. The page names each one in the console
  once, and `replay_world.mjs` gives the appearances using it no icon. Handing
  them to seeker's renderer instead would draw the same nothing, but it counts
  a sheet that failed to load as one still loading, so the page title would
  never reach `ready`.
- Same-tile draw order in a recording from before v6, which holds no links:
  the viewer uses the order things came onto the tile, which is an
  approximation. From v6 on it is BYOND's own order.
- A false glide: when a slot is freed and taken by a new atom in the same tick,
  the page cannot tell, so a new atom a tile from the old one's place glides in
  for one step.
- An icon state changed before the recording started assumes `world.time` kept
  pace with the wall clock since then. Lag bends that, so such a state can start
  on the wrong frame. Changes made during the recording land on their own tick.

## Changing the vendored code

`vendor/seeker/` is a copy of 28 files from seeker-mcp, in the same folder
layout so their imports resolve. Its license and where it came from are in the
README next to it. A fix that belongs in the renderer may go straight into the
copy: mark each changed line `// local: <why>` and list the change under
"Local changes" in that README. A fresh copy from upstream has to carry every
listed change over. seeker-mcp's own checkout is never edited.
