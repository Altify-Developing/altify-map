# Altify M.A.P

Multi-layer Atlas & Pathfinder: a map plugin for worldsmith-expanded. F2 opens a full screen map
with layers, search, pins, measuring and teleports, in two views:

- 3D map mode (the default): the game is held, the player is frozen, and a script camera flies
  over the game world. Pins are drawn where they are.
- The flat map: a top-down land picture with the same pins, panning and zoom.

## Requirements

- worldsmith-expanded with the plugin API, ABI 1.x. The plugin is built against the 1.0 part of
  the table, so any 1.x core loads it (the current core is 1.9).
- The very first 1.0 core (before "Altify M.A.P and the Lua executor move to plugins") has no
  `unloading` call. On that core, unloading the trainer while the 3D map is open leaves the map
  camera and the time stop in place until the game restarts. Every later core is fine.
- A core of another major version: the plugin refuses to load. A 1.x core whose table is too
  short gets the reason in worldsmith.log ("Altify M.A.P not loaded: ..."); Menu > Plugins then
  shows "not loaded".
- `locations.json` (and optionally `altmap-base.bin`) in the data folder. They are not in this
  repository: you build them from your own game files (see "Making locations.json").

## Install

1. Build `altify_map.dll` (below) or take it from the Actions page.
2. Put it in `mods\worldsmith\plugins\` (make the folder if it is missing).
3. Put `locations.json` and `altmap-base.bin` in `mods\worldsmith\` (the folder that holds
   `worldsmith.log`).
4. Start the game. Menu > Plugins lists "Altify M.A.P" with its version.

## Commands

- `/map` (chat) or `map` (devcmd): open or close the map.
- `/map reload`: read `locations.json` and `altmap-base.bin` again (after you rebuilt them).
- `/map find <text>`: the pins the search finds, best first (8 shown), with their id, layer,
  distance and trainer command.
- `/map nearest <layer>`: the nearest pin of a layer to you (and selects it).
- `/map go <id|name> [vehicle|sky|inside]`: teleport to a pin, as T, V, H and I do on the map.
- `/map run <id|name>`: run the pin's trainer command, as X does.
- `/map layers`, `/map layer <name> on|off`: the layers with their counts, and showing or hiding one.
- `/map hold time|game|off`, `/map view 3d|flat`: how the map holds the game, and its view (as O
  and G do; the view only while the map is closed).
- `/mapkey`: show the key. `/mapkey next` (or any word but `off` and `show`): the next F key that
  the worldsmith menu and other plugins do not use. `/mapkey off`: no key.

## Keys

The open key is F2 unless changed. It opens the map only when the worldsmith menu, the chat and
other plugin overlays (the Lua console) are closed. While the map is open it takes every key
except Alt combinations and the Windows keys. A key that was already held when the map opened
(W to walk, for example) still reaches the game when it is let go, so the player does not keep
walking.

3D map mode:

- W A S D move, E or Space up, Q or Ctrl down, Shift four times faster.
- Mouse or the arrow keys look, Z and C roll.
- + and - (main keyboard or keypad) or the mouse wheel: speed (3 to 1000 m/s).
- 1 top-down, 2 orbit (around the selected pin, you, or the camera's spot), 3 first person at the
  player, 4 free flight.
- Tab the next pin near the middle of the screen, Shift+Tab the previous one; Enter the pin's
  full card; F fly to the selected pin; B back to the player.
- N the nearest pin of the selected pin's layer (or of the layer last picked in the layers list)
  to you; N again the next nearest, and round. A hidden layer is shown again.
- P a pin where the camera looks; R a measure point (twice: distance, flat distance, height).
- T teleport on foot, V teleport in your vehicle, H teleport and go 300 m up: to the selected
  pin, or where the camera looks when no pin is selected. For an interior T, V and H go to its
  entry point outside; I goes inside, on foot, to its floor. A pin that a teleport cannot reach
  (a minigame map whose map parts load first) says so instead. Teleporting leaves the map first.
- X runs the selected marker's trainer command (shown on its card, for example
  `/event start carcrash` or `/tp "Strip club"`) as a chat line. The map closes first, so the
  game runs again; the trainer's answer is said in the chat.
- Y renames your own pin (type, Enter keeps it, Esc does not). Pins keep their names in
  `altmap-pins.txt` across restarts.
- K the legend: what the shapes, the Altify mark, grey, rings, the arrow and the cross mean.
- G the flat map, O how the game is held (time stopped, game paused, not held).
- L the layers list, / (main keyboard or keypad) search, M mark the pin done, Delete remove your
  own pin.
- Esc: closes the card, then clears the measure, then the selection, then closes the map.

Flat map:

- Arrows or W A S D pan (Shift three times as far), + and - or E and Q zoom.
- F follow the player on or off, P a pin at the centre, R measure from here to the centre.
- T, V, H, I teleport to the selected pin (the centre cross with no pin). G the 3D map.
- Tab, Enter, N, X, Y, K, L, /, M, Delete, O and Esc as in 3D.

The card shows the layer, how far the pin is from you with its compass bearing and height
difference (`1.20 km · NE 45° · +12 m`), the confidence, for interiors the floor height and the
entry point, the trainer command, notes and source, and the keys that work on it. Altify markers
carry a gold "HIDDEN" badge. You are drawn as an arrow pointing where you face, on both maps.

Search: letters, digits, space and - type; Backspace deletes; Up and Down pick; Enter selects
the pin (and flies to it in 3D); Esc back. It looks in names, layer names and trainer commands,
best first: the name exactly, the name starting with it, a word of the name starting with it,
the name holding it, the layer, the command, then near misses (one wrong, missing or extra
letter in up to five, two in up to nine, spaces ignored, so `airportheist` finds "Airport heist").
At most 300 hits.

Layers: Up and Down (or W and S) move, Enter, Space, Left or Right show or hide a layer (the first
row is all layers, the "Altify markers" row is every hidden-thing layer), A shows all, N jumps to
the nearest pin of the layer under the cursor, Esc or L back. What is shown is kept in
`altmap.txt`.

## What the 3D mode does to the game

- Opening it: a script camera is made and rendered, the player and the vehicle they use are
  frozen, look and attack controls are held off, the camera is the streaming focus, and the
  interior around the camera is pinned so it shows. The game is held as O says: time scale 0
  (default), the game's pause, or not at all.
- Closing it in any way (Esc, the key, `/map`, switching to the flat map, a teleport from the
  map, plugin unload) gives everything back on the next script frame: the script camera is
  destroyed, game cameras render again, the focus is cleared, the interior unpinned, the player
  and vehicle unfrozen, time scale 1 or the pause lifted. Unit tests check this for every way of
  closing and every hold mode with a recorded fake game.
- If the camera cannot be made the map falls back to the flat view and holds nothing.

## Files

All in the data folder (`mods\worldsmith\`, beside `worldsmith.log`):

| File | Written by | Notes |
| --- | --- | --- |
| `locations.json` | you (tools/) | at most 32 MiB and 200000 entries are read; larger or broken files are logged and the map runs without pins |
| `altmap-base.bin` | you (tools/) | at most 8192 x 8192; a wrong header is logged and ignored |
| `altmap-pins.txt` | the map | your pins, `x,y,z,name` per line (the name may hold commas) |
| `altmap-done.txt` | the map | done marks, `category|name` per line |
| `altmap.txt` | the map | `key` (0x70 to 0x7b, or 0 for off), `follow` (0 or 1), `view` (3d or flat), `pause` (time, game or off), `legend` (0 or 1), `hidden` (layers, separated by `|`) |

The three files the map writes are read only up to 4 MiB each. A missing file is normal: the
map starts empty and writes it on the first change.

`locations.json` format (version 3, one entry per line):
`{"version": 3, "bounds": [minx, miny, maxx, maxy], "locations": [{"id", "cat", "name", "x", "y",
"z", "conf", "notes", "src", "hidden", "cmd", "interior", "floor", "entry", "tp"}...]}`.

- An entry needs a category and finite `x` and `y`; others are skipped and counted in the log.
- `id`: a stable id (the same place gets the same id in every build).
- `"hidden": true` puts the category in the "Altify markers" group (things the game's own map
  does not show).
- `cmd`: the trainer's chat command for it. Only one line starting with `/` (200 characters at
  most) is taken; anything else is ignored and X does nothing.
- `"interior": true` with `floor` (the z of its floor) and `entry` (`[x, y, z]`, a point outside):
  T goes to the entry, I to the floor. No entry: T goes inside and the card says so.
- `"tp": false`: a teleport cannot reach it (minigame maps); the notes say how to get there.

Older files (version 2, without these fields) still read; the trainer's own `/tpnear` reads the
same file and ignores the new fields.

`altmap-base.bin` is `AMB1`, u32 width, u32 height, f32 min x, min y, max x, max y, then one land
byte per pixel, row 0 north.

## Making locations.json

`locations.json` is built from your own game on your machine and stays there. The generator in
`tools/` is code only, no game data. It reads:

- the game's scripts you decompiled yourself (optional, see below);
- a worldsmith checkout (`--worldsmith`, can be given more than once; a later one fills in files
  an earlier one lacks): the event programs (`randevents.rs` or `events.rs`), the event table
  (`eventmap.rs` or `eventmap_table.rs`) that ties event definitions to programs, `robbery.rs`,
  `scenespot.rs` (scene spots and the interiors they are in), `maps.rs` (minigame maps) and
  `teleports.rs` (the Landmarks defaults);
- the files the trainer keeps beside its log: `landmarks.txt`, `eventspots.txt`, and
  `worldsmith.log` itself (`--eventlog`): the `events: def ... at x,y,z ... ids [...]` lines that
  `event defs <name>` and `event defs near [m]` write. Each one tied to an event program (by its
  name, kind or launched ids, directly or through the event table) becomes an event start point.
  A tab separated dump `<0xhash or program>  x  y  z` works too (`--eventdefs`).

Every class of thing the game's own map does not show becomes its own hidden layer: event starts,
events, event triggers, street racer meets, robbery spots, scene spots, landmarks, interiors,
minigame maps, plus the script layers discoverables, ambient characters, locked missions, hidden
collectibles and secret objectives. Markers the trainer has a command for get it (`/event start
<program>`, `/rob start <program>`, `/scenespot <name>`, `/tp <landmark>`).

On the way out every entry is cleaned up: category and name normalised (lower case layer names,
no dashes or underscores; names start with a capital), placeholders and points at 0,0, outside the
land (`--bounds minx,miny,maxx,maxy`, or the box of `--base-bin altmap-base.bin`) or at an
impossible height dropped, duplicates in a layer (the same program within 2 m, or the same name
within 25 m) merged keeping the surer one, names that repeat in a layer numbered, stable ids
given. The counts are printed.

To refresh the file you have (no decompiled scripts needed):

```
python tools/map_locations.py --from mods\worldsmith\locations.json --out out ^
    --worldsmith <worldsmith checkout> [--worldsmith <another>] ^
    --eventspots mods\worldsmith\eventspots.txt --landmarks mods\worldsmith\landmarks.txt ^
    --eventlog mods\worldsmith\worldsmith.log --base-bin mods\worldsmith\altmap-base.bin
```

The old file's entries are kept except in the layers the sources build again. More event start
points: in game, stand in different parts of the map and run `event defs near 5000` (or `event
defs <name>` per event; each writes its 12 nearest definitions) so the log holds them, then
refresh again.

To build from scratch from decompiled scripts:

1. Decompile the game's scripts with your own tools into a folder of `0x<HASH>....cs` files, and
   export a native table (`rvamap.tsv`: rva, ?, namespace, name) and a script name table
   (`allscn.tsv`: hash, name).
2. Copy `tools/rules.example.json` to `rules.json` and fill in your own native names, category
   patterns, standard places, display names for programs (`names`) and interiors with their floor
   point and entry point (`interiors`).
3. Run:

   ```
   python tools/map_locations.py --scripts <scripts dir> --natives rvamap.tsv --names allscn.tsv ^
       --rules rules.json --out out --worldsmith <worldsmith checkout> ^
       [--landmarks landmarks.txt] [--eventspots eventspots.txt] [--eventlog worldsmith.log] ^
       [--events-table EVENTS-ALL.md] [--base-bin altmap-base.bin]
   python tools/map_base.py out 1024
   ```

Then copy `out\locations.json` (and `out\altmap-base.bin`) into `mods\worldsmith\`, and `/map
reload` or restart.

To check a file: `python tools/map_locations.py --check locations.json [--base-bin ...]` prints
the entries per layer (shown and hidden) and every problem it finds (duplicates, repeated names,
points at 0,0, outside the land or at a placeholder spot, names and layers not normalised, hidden
layers not flagged, missing ids, interiors without a floor or an entry point, commands that are
not chat lines). It exits 1 when there are errors, 2 when the file is not readable JSON.

## Build and test

```
cargo test --release
cargo build --release
python -m pytest tools -q -p no:cacheprovider
```

The DLL is `target\release\altify_map.dll`. Windows x64, Rust stable, edition 2024. Set
`WS_PLUGIN_RS` to a worldsmith `core/src/plugin.rs` and `cargo test` also compares this plugin's
copy of the ABI with the host's source, field by field. The Python tests need pytest and make up
all their inputs.

## What is verified and what is not

Verified in the game (round 20, by worldsmith.log): the map opens and closes in all three hold
modes and the game camera comes back each time (`altmap: map mode off, game camera back`).

Verified by unit tests (49 Rust, 16 Python, no game needed):

- The ABI copy: byte offsets of every shared struct and of the 1.0 table, and (with
  `WS_PLUGIN_RS`) the same fields and constants as the host's source; version negotiation and the
  refusal message for a short or older table.
- The locations reader on empty, broken, deeply nested, oversized (200000 cap) and non-finite
  input, the new fields (ids, commands, interiors, entry points, no-teleport), and old files
  without them; the base picture reader on headers that lie; pins and settings files with bad
  lines; pin names and layer visibility surviving a save and a read.
- Search ranking (exact, prefix, word, inside, layer, command, near misses), nearest of a layer
  and N again, layer counts and their cache, the search, layers and pin name keys, the legend.
- Interiors going to the entry or inside, pins a teleport cannot reach, X running only a marker's
  command, the card's rows and keys, compass bearings and the heading direction.
- The camera maths: basis vectors, projection (vertical and horizontal field of view, points
  behind the camera and inside the near plane culled, edges), segments cut at the near plane,
  painting far to near, labels that never overlap, level of detail by distance (icons and labels
  near, groups and dots far, at most 600 icons and 28 labels), the look-at pose, flights.
- Paint time without the game, on this machine (median of 9, the test run's own CPUs): 5000
  markers in the 3D overlay at 1920x1080 in about 13 to 21 ms (fails above 33 ms), the flat map
  at 1728x972 in about 5 ms (fails above 25 ms).
- The 3D mode's hold and release against a fake game: every way of closing, every hold mode,
  changing the hold while open, no camera.
- Key ups reaching the game, focus loss letting keys go, the overlay copy into the host frame.
- The data pipeline: every source parser, clean up (bounds, placeholders, duplicates, numbering,
  stable ids in any input order), hidden layers and commands, `--check` errors and exit codes, a
  refresh and a build from made-up scripts.

Not tested in the game yet (needs a live check):

- Teleports from the map by key: T, V, H, I to pins and interiors, and X running a marker's
  command (the chat line goes through the plugin API's `run_line`).
- The 3D visuals: icons, groups, dots and labels over the game, the legend, the heading arrow and
  its direction, the measure line cut at the camera, the card layout at other resolutions.
- That the natives it calls behave as expected on this game build: time scale and pause, freeze,
  focus, interior pinning, the ground probe, the world-to-screen check used to calibrate the
  projection (the log says "projection checked").
- Whether the plugin's script-thread tick keeps running while the game is paused with the
  game's own pause (O, second mode). If it does not, closing the map in that mode cannot unpause.
- The event start points: positions come from the game's own definitions as the trainer logged
  them; none was visited.

How to check it live: open the map (F2), fly with WASD and the mouse, press O through all three
hold modes and close with Esc after each; the game must run again and the player must move. Open
it, select a marker with Tab or search, Enter for its card, then T, and again with V and H; pick
an interior (N on the interiors layer) and try T and I; pick an event start and press X. Switch
with G to flat and back, press K for the legend, and unload the trainer while the 3D map is open:
the game camera must come back each time. Watch `worldsmith.log` for lines starting with
`altmap:` (`altmap: ran ...` after X) and `plugin Altify M.A.P:`.

## Plugin API

`src/ws_api.rs` holds the worldsmith plugin ABI (copied from worldsmith `core/src/plugin.rs`,
1.0 part) and a small safe wrapper; `src/shims.rs` maps the worldsmith calls the ported map code
used onto it. The map's camera work runs in the host's per-frame script-thread tick, keys are
turned into actions on the plugin's own worker thread, and the picture is drawn on the host's
overlay thread only when something changed.

## Credits and licence

GPL-3.0-or-later (see LICENSE). The map, its 3D mode and the Altify theme are ported from
worldsmith by worldsmithh and the worldsmith contributors (altmap.rs, altmap3d.rs, brand.rs);
that credit must stay in every copy.
