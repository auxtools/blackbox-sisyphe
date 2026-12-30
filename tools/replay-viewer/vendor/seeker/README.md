# vendor/seeker

Copied from seeker-mcp (Sophie Wallace's headless BYOND client) at
`2c4f55b4`:

- `web/renderer/`: the WebGL2 map renderer, less `context.mjs`, which nothing
  here imports.
- `core/view/`: the draw list and what it imports (`drawlist`, `atoms`,
  `filterargs`, `particles`, `anim`, `icons`, `maptext`), `glide`, and
  `incremental` (the draw list built tile by tile, with only the tiles showing
  an `animate()` built again each frame), and `compare` (two draw lists as
  text, for the page's `?check`), unchanged.

## Local changes

Each changed line ends in a `// local:` comment. A fresh copy from upstream
has to carry these over.

- `core/view/anim.mjs`, `flickEnd` and `looker`: a flick that names an icon
  plays its state from that icon, and the atom shows that icon while the flick
  runs. Upstream plays it from the atom's own icon. seeker's own atoms never
  carry `flick.icon`, so this changes nothing for them.
- `web/renderer/compose.mjs`, a KEEP_TOGETHER group with a transform: an owner
  that has an icon turns the group about that icon's centre even when its
  state draws nothing. Upstream turns that group about the middle of what was
  drawn, which threw a lying tgstation body sideways. A Direct3D DreamSeeker
  draws it this way, measured on a test world (0 pixels off after the
  change).

- `web/renderer/maptext.mjs`, `word`: each glyph is drawn and thresholded on
  its own canvas pass, and the passes are combined with a maximum. Upstream
  draws the whole word at once, and in Chromium (Edge) two neighbouring glyphs'
  soft edges add up past the 50% cutoff, so a pixel font's `ll` came out as one
  fat stem. Firefox draws the same pixels either way.
- `core/view/drawlist.mjs`, `screenLayout`: only the tile part of a
  `screen_loc` widens the screen. Upstream counts pixel offsets too, so
  Vanderlin's `WEST-5:-16` made a 21-tile screen where DreamSeeker shows 20.
  Measured on a test world on 516.1687: `WEST-5:-48` and `EAST:33` widen nothing
  past their tile.
- `core/view/drawlist.mjs`, `buildDrawList`: a plane master's entry sits at the
  screen's bottom-left, not the view's. A relay places a plane's picture
  relative to that corner, so a relay at the widened screen's corner moves
  nothing. Upstream moved Vanderlin's world 5 tiles per relay hop (its plane
  masters and relays sit at `-4,1`, the same column as its HUD at `WEST-5`).
  The same test world puts a relay at `-4,1` with a HUD object at `WEST-5`
  exactly where one at `1,1` draws without it. Without HUD objects outside the
  view, nothing changes.
- `core/view/drawlist.mjs`, `buildDrawList`: an atom's client images come from
  `world.imagesOn`, an index by the atom they sit on that `replay_world.mjs`
  builds once per world. Upstream looks through every image for each atom,
  which was most of a list's cost on a real round (1,784 images in view): 6.9
  fps became 21.4 fps. Same images, same order. The index lives on the world
  rather than in the list because the incremental list calls `buildDrawList`
  once per tile.
- `core/view/drawlist.mjs`, `buildDrawList`: the screen's layout (the
  `screenLayout` change above) is worked out only when the call draws the
  screen, once per world and view (`screenAtOf`), and a call with
  `screenKeys` goes through those objects alone rather than skipping the rest
  of `client.screen`. Upstream does both on every call, which the incremental
  list makes once per screen object.
- `core/view/drawlist.mjs`, `buildDrawList`: a turf gets its flick from
  `world.turfFlicks`, by map cell, which `replay_world.mjs` fills. Upstream's
  client never draws a turf's flick, so its turfs carry none.
- `core/view/incremental.mjs`, `build`: takes the view's setup from
  `opts.setup` instead of scene.mjs's `viewSetup`, which works the rect out
  from seeker's own world; the replay's rect comes from the worker. scene.mjs
  is not copied.
- `core/view/incremental.mjs`, `build` and `animate`: `opts.clock0` goes to
  every `looker()`, so an icon state that loops forever counts from the
  recording's start, as it did with one full list.
- `core/view/incremental.mjs`, `pairAtoms`: `byTile` may hold an array (the
  replay's does). Upstream only asks a Set, so every animated obj or mob here
  rebuilt its whole tile.
- `web/renderer/filters/color.mjs`, the HSL conversion: the saturation
  divides by at least `1e-10`, so pure black and white (lightness exactly 0
  or 1) pass through. Upstream clears those pixels, as DreamSeeker under Wine
  does; DreamSeeker on a graphics card keeps them, and so does `crates/replay-native`.
- `web/renderer/index.mjs`, `createRenderer` and `drawFrame`: a background
  with alpha under 255 gets a canvas that can be see-through, cleared to that
  alpha. The chat panel draws its pictures this way. Upstream's canvas is
  always opaque; with the default opaque background nothing changes.

`LICENSE` is the WTFPL file Sophie said to put in our own copy; upstream has no
license file. `web/renderer/scale.mjs` ports McGuire and Gagiu's MIT MMPX
upscaler, which keeps its own attribution in the file.
