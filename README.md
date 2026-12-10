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
- P a pin where the camera looks; R a measure point (twice: distance, flat distance, height).
- T teleport on foot, V teleport in your vehicle, H teleport and go 300 m up: to the selected
  pin, or where the camera looks when no pin is selected. Teleporting leaves the map first.
- G the flat map, O how the game is held (time stopped, game paused, not held).
- L the layers list, / (main keyboard or keypad) search, M mark the pin done, Delete remove your
  own pin.
- Esc: closes the card, then clears the measure, then the selection, then closes the map.

Flat map:

- Arrows or W A S D pan (Shift three times as far), + and - or E and Q zoom.
- F follow the player on or off, P a pin at the centre, R measure from here to the centre.
- T, V, H teleport to the selected pin or the centre cross. G the 3D map.
- Tab, Enter, L, /, M, Delete, O and Esc as in 3D.

Search: letters, digits, space and - type; Backspace deletes; Up and Down pick; Enter selects
the pin (and flies to it in 3D); Esc back. It matches names and layer names, at most 300 hits.

Layers: Up and Down (or W and S) move, Enter, Space, Left or Right show or hide a layer (the first
row is all layers, the "Altify markers" row is every hidden-thing layer), A shows all, Esc or L
back.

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
| `altmap-pins.txt` | the map | your pins, `x,y,z,name` per line |
| `altmap-done.txt` | the map | done marks, `category|name` per line |
| `altmap.txt` | the map | `key` (0x70 to 0x7b, or 0 for off), `follow` (0 or 1), `view` (3d or flat), `pause` (time, game or off), `hidden` (layers, separated by `|`) |

The three files the map writes are read only up to 4 MiB each. A missing file is normal: the
map starts empty and writes it on the first change.

`locations.json` format: `{"locations": [{"cat", "name", "x", "y", "z", "conf", "notes", "src",
"hidden"}...]}`. An entry needs a category and finite `x` and `y`; others are skipped and counted
in the log. `"hidden": true` puts the category in the "Altify markers" group (things the game's
own map does not show). `altmap-base.bin` is `AMB1`, u32 width, u32 height, f32 min x, min y,
max x, max y, then one land byte per pixel, row 0 north.

## Making locations.json

`locations.json` is built from the game's own scripts on your machine and stays there. The
generator in `tools/` is code only, no game data:

1. Decompile the game's scripts with your own tools into a folder of `0x<HASH>....cs` files, and
   export a native table (`rvamap.tsv`: rva, ?, namespace, name) and a script name table
   (`allscn.tsv`: hash, name).
2. Copy `tools/rules.example.json` to `rules.json` and fill in your own native names, category
   patterns and standard places.
3. Run:

   ```
   python tools/map_locations.py --scripts <scripts dir> --natives rvamap.tsv --names allscn.tsv ^
       --rules rules.json --out out --worldsmith <worldsmith checkout> ^
       [--landmarks landmarks.txt] [--eventspots eventspots.txt] [--events-table EVENTS-ALL.md]
   python tools/map_base.py out 1024
   ```

4. Copy `out\locations.json` and `out\altmap-base.bin` into `mods\worldsmith\`, then `/map
   reload` or restart.

## Build and test

```
cargo test --release
cargo build --release
```

The DLL is `target\release\altify_map.dll`. Windows x64, Rust stable, edition 2024. Set
`WS_PLUGIN_RS` to a worldsmith `core/src/plugin.rs` and `cargo test` also compares this plugin's
copy of the ABI with the host's source, field by field.

## What is verified and what is not

Verified by unit tests (33, no game needed):

- The ABI copy: byte offsets of every shared struct and of the 1.0 table, and (with
  `WS_PLUGIN_RS`) the same fields and constants as the host's source; version negotiation and the
  refusal message for a short or older table.
- The locations reader on empty, broken, deeply nested, oversized (200000 cap) and non-finite
  input; the base picture reader on headers that lie; pins and settings files with bad lines.
- Search, nearest pins, layer counts and their cache, the search and layers keys.
- The camera maths: basis vectors, projection (vertical and horizontal field of view, behind the
  camera, edges), the look-at pose, flights, clustering.
- The 3D mode's hold and release against a fake game: every way of closing, every hold mode,
  changing the hold while open, no camera.
- Key ups reaching the game, focus loss letting keys go, the overlay copy into the host frame.

Not tested in the game yet (needs a live check):

- That the natives it calls behave as expected on this game build: camera creation and
  rendering, time scale and pause, freeze, focus, interior pinning, the ground probe, the
  world-to-screen check used to calibrate the projection (the log says "projection checked").
- Whether the plugin's script-thread tick keeps running while the game is paused with the
  game's own pause (O, second mode). If it does not, closing the map in that mode cannot unpause.
- Drawing: the GDI text, the overlay size on different resolutions, how often it repaints.
- Teleports (on foot, in vehicle, +300 m) and the heading of the player arrow.

How to check it live: open the map (F2), fly with WASD and the mouse, press O through all three
hold modes and close with Esc after each; the game must run again and the player must move. Open
it, switch with G to flat and back, teleport with T to a pin, and unload the trainer while the
3D map is open: the game camera must come back each time. Watch `worldsmith.log` for lines
starting with `altmap:` and `plugin Altify M.A.P:`.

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
