# Altify M.A.P

**Multi-layer Atlas & Pathfinder**, a map plugin for **worldsmith-expanded**. F2 opens a map of the
whole world with layers, search, pins and teleports, in two views:

- **3D map mode** (the default): the game is held, you are frozen, and a camera flies over the real
  world. Pins are drawn where they are, with a layers panel, search, pin cards and measuring.
- **The flat map**: a top-down land picture with the same pins, panning and zoom.

## Requirements

- worldsmith-expanded with the plugin API (plugin ABI 1.x). Older worldsmith builds do not load
  plugins.
- `locations.json` (and optionally `altmap-base.bin`) in `mods\worldsmith\`. These are **not** in
  this repository and never will be: you build them yourself from your own game, see below.

## Install

1. Download `altify_map.dll` from the Releases or Actions page, or build it (below).
2. Put it in `mods\worldsmith\plugins\` (create the folder if it is missing).
3. Put your `locations.json` (and `altmap-base.bin`) in `mods\worldsmith\`.
4. Start the game. Menu > Plugins lists "Altify M.A.P" with its version when it loaded.

Without the plugin, worldsmith's Teleport > Altify M.A.P row and `/map` tell you which DLL to
install. worldsmith keeps its own teleports (`tpv`, `sky`, `skyv`, `tpwpv`, `tpnear <category>`,
which also reads `locations.json`).

## Keys

- **F2** opens and closes the map (Esc closes it too). `/mapkey` moves it to the next F key that
  the worldsmith menu and other plugins (the Lua console's F4) do not use, `/mapkey off` turns it
  off. It is saved in `mods\worldsmith\altmap.txt`.
- 3D map mode: WASD move, Q / E (or Space / Ctrl) down and up, mouse or arrows look, Z / C roll,
  Shift fast, + / - or the wheel speed, 1 top-down, 2 orbit, 3 first-person, 4 free; F fly to the
  pin, B back to you, P a pin where you look, R measure (two points), T / V / H leave the map and
  teleport (on foot, in your vehicle, 300 m up). G switches to the flat map.
- Flat map: arrows / WASD pan, + / - (or E / Q) zoom, F follow you, P a pin at the centre, R
  measure, G back to 3D.
- Both: Tab the next pin, Enter the pin's card, L layers, / search, M mark done, Delete remove
  your pin, O how the game is held (time stopped, paused, not held), Esc back or close.

## Features

- Layers per category, with "Altify markers": entries with `"hidden": true` (things the game's own
  map does not show) get their own layer group and a hidden badge.
- Search by name, pin cards (category, coordinates, confidence, notes, source, distance), done
  marks, your own pins, distance measuring in both views.
- Teleports from the map: on foot, in your vehicle (passengers stay seated), or 300 m up.
- Your data: `altmap-pins.txt` (your pins), `altmap-done.txt` (done marks), `altmap.txt` (key,
  view, follow, hidden layers), all in `mods\worldsmith\`, kept from earlier worldsmith versions.

## Making locations.json

`locations.json` comes from the game's own scripts, so it is built on your machine and stays
there. The generator is in `tools/` (code only, no game data):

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

4. Copy `out\locations.json` and `out\altmap-base.bin` into `mods\worldsmith\`.

Format: `{"locations": [{"cat", "name", "x", "y", "z", "conf", "notes", "src", "hidden"}...]}`.
`altmap-base.bin` is `"AMB1"`, u32 width, u32 height, f32 min x, min y, max x, max y, then one
byte of land per pixel, row 0 north. `.gitignore` keeps both out of this repository.

## Build

```
cargo test
cargo build --release
```

The DLL is `target\release\altify_map.dll`. Windows x64, Rust stable (edition 2024).

## Plugin API

`src/ws_api.rs` holds the worldsmith plugin ABI (copied from worldsmith `core/src/plugin.rs`) and a
small safe wrapper; `src/shims.rs` maps the worldsmith calls the ported map code used onto it.
The map's camera work runs in the host's per-frame script-thread tick, and the plugin's
`unloading` hook hands the game its camera back before worldsmith unloads.

## Credits and licence

GPL-3.0-or-later (see LICENSE). The map, its 3D mode and the Altify theme are ported from
**worldsmith by worldsmithh** and the worldsmith contributors (altmap.rs, altmap3d.rs, brand.rs);
that credit must stay in every copy.
