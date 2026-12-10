// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

//! Ported from worldsmith altmap.rs onto the worldsmith-expanded plugin API (shims.rs).
//!
//! Altify M.A.P (Multi-layer Atlas & Pathfinder). F2 (Teleport > Altify M.A.P key, or chat /map)
//! opens and closes it. Two views, G switches (kept in altmap.txt):
//! - 3D map mode (default, altmap3d.rs): the game's own world is the map. The game is held, you
//!   are frozen, and a camera flies: WASD, Q / E (or Space / Ctrl) down and up, mouse or arrows
//!   look, Z / C roll, Shift fast, + / - or the wheel speed, 1 top-down, 2 orbit, 3 first-person,
//!   4 free; F fly to the pin, B back to you, P a pin where you look, R measure (two points),
//!   T / V / H leave the map and teleport. Esc gives the game its camera back.
//! - The flat 2D map: arrows / WASD pan, + / - (or E / Q) zoom, F follow you, P a pin at the
//!   centre, R measure.
//! Both: Tab the next pin, Enter the pin's card, L layers, / search, M mark done, Delete remove
//! your pin, O how the game is held (time stopped, paused, not held), Esc back / close.
//!
//! Altify markers: locations.json entries with "hidden": true are things the game's own map does
//! not show (discoverables and secrets, ambient characters, mission starts to find, hidden
//! collectibles, event trigger points, secret objectives). Their categories form their own layer
//! group with the Altify mark as icon and a "hidden" badge on the card.
//!
//! Data in mods\worldsmith (see the README and tools/), built outside this repository (nothing from the game's files in here):
//! - locations.json: `{"locations": [{"cat", "name", "x", "y", "z", "conf", "notes", "src"}...]}`
//! - altmap-base.bin: the land picture: "AMB1", u32 w, u32 h, f32 min x, min y, max x, max y,
//!   then w*h bytes of land (row 0 north).
//! Written here: altmap-done.txt (done pins), altmap-pins.txt (your pins), altmap.txt (key,
//! follow, hidden layers).
//!
//! Light on the game: the picture is drawn only when something changed (a key, the player moved),
//! and the land at each zoom is kept (up to a size) so panning only copies it.

use crate::lang::tr;
use crate::locate::Game;
use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

#[path = "altmap3d.rs"]
mod view3d;
pub use view3d::{frame, shutdown};

/// The open / close key (VK); 0 = off. Default F2.
static KEY: AtomicU16 = AtomicU16::new(0x71);
static OPEN: AtomicBool = AtomicBool::new(false);
/// Bumped on every change the picture shows; the overlay redraws only when it moves.
static GEN: AtomicU64 = AtomicU64::new(1);
static KEYS: Mutex<VecDeque<(u16, bool)>> = Mutex::new(VecDeque::new());
static SHIFT: AtomicBool = AtomicBool::new(false);

pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

fn bump() {
    GEN.fetch_add(1, Ordering::Relaxed);
    // the host shows the overlay while the map is open, and redraws it now
    if let Some(h) = crate::ws_api::host() {
        h.overlay_visible(OPEN.load(Ordering::Relaxed));
    }
}

// ---------------------------------------------------------------------------------------------
// key setting

/// The key in use, 0 when off or taken (the Lua console skips it).
pub fn open_key() -> u16 {
    active_key().unwrap_or(0)
}

/// `active_key` as the worker saw it before taking the map's state: the key handlers below run
/// with the state locked and must not call into the host from there.
static ACTIVE: AtomicU16 = AtomicU16::new(0);

fn active_now() -> Option<u16> {
    Some(ACTIVE.load(Ordering::Relaxed)).filter(|&k| k != 0)
}

/// The key in use: none when off or when a menu key took it.
fn active_key() -> Option<u16> {
    let k = KEY.load(Ordering::Relaxed);
    (k != 0 && !crate::menu::taken(k)).then_some(k)
}

pub fn key_label() -> String {
    match KEY.load(Ordering::Relaxed) {
        0 => crate::worldx::on_off(false).to_string(),
        k if crate::menu::taken(k) => format!("F{} {}", k - 0x6f, tr("(taken by the menu)")),
        k => format!("F{}", k - 0x6f),
    }
}

/// Forward: the next F key the menu does not use; back: off.
pub fn cycle_key(fwd: bool) {
    if !fwd {
        KEY.store(0, Ordering::Relaxed);
    } else {
        KEY.store(next_f_key(KEY.load(Ordering::Relaxed), &crate::menu::taken), Ordering::Relaxed);
    }
    if let Some(h) = crate::ws_api::host() {
        h.claim_key(u32::from(KEY.load(Ordering::Relaxed)));
    }
    save_settings();
}

fn next_f_key(mut k: u16, taken: &dyn Fn(u16) -> bool) -> u16 {
    for _ in 0..12 {
        k = if (0x70..0x7b).contains(&k) { k + 1 } else { 0x70 };
        if !taken(k) {
            return k;
        }
    }
    0
}

// ---------------------------------------------------------------------------------------------
// data

#[derive(Clone, Debug, PartialEq)]
pub struct Loc {
    pub cat: String,
    pub name: String,
    pub p: [f32; 3],
    pub conf: String,
    pub notes: String,
    pub src: String,
    /// An Altify marker: not on the game's own map.
    pub hidden: bool,
    /// The generator's stable id ("" in older files).
    pub id: String,
    /// The trainer's chat command for it (`/event start carcrash`, `/tp "Strip club"`), or "".
    pub cmd: String,
    /// An interior: `floor` is the z of its floor, `entry` a point outside it.
    pub interior: bool,
    pub floor: Option<f32>,
    pub entry: Option<[f32; 3]>,
    /// False when a plain teleport cannot reach it (a minigame map whose parts must load first).
    pub tp: bool,
}

/// Where a teleport to a pin goes, and what to say about it: an interior's entry point outside,
/// unless `inside` (or no entry point is known), then its floor. Err: a teleport cannot reach it.
fn tp_target(l: Option<&Loc>, p: [f32; 3], inside: bool) -> Result<([f32; 3], &'static str), String> {
    let Some(l) = l else { return Ok((p, "")) };
    if !l.tp {
        return Err(format!("{}: {}", tr("not by teleport"), if l.notes.is_empty() { tr("its map must load first") } else { l.notes.as_str() }));
    }
    if !l.interior {
        return Ok((p, ""));
    }
    let floor = [p[0], p[1], l.floor.unwrap_or(p[2])];
    match (inside, l.entry) {
        (false, Some(e)) => Ok((e, tr("to the entry"))),
        (false, None) => Ok((floor, tr("inside: no entry point known"))),
        (true, _) => Ok((floor, tr("inside"))),
    }
}

struct Base {
    w: usize,
    h: usize,
    min: [f32; 2],
    max: [f32; 2],
    px: Vec<u8>,
}

struct Data {
    locs: Vec<Loc>,
    cats: Vec<String>,
    /// Categories of Altify markers (hidden things).
    hidden_cats: BTreeSet<String>,
    base: Option<Base>,
}

fn data_of(locs: Vec<Loc>, base: Option<Base>) -> Data {
    let mut cats: Vec<String> = Vec::new();
    for l in &locs {
        if !cats.contains(&l.cat) {
            cats.push(l.cat.clone());
        }
    }
    let hidden_cats = locs.iter().filter(|l| l.hidden).map(|l| l.cat.clone()).collect();
    Data { locs, cats, hidden_cats, base }
}

static DATA: Mutex<Option<Arc<Data>>> = Mutex::new(None);

/// locations.json larger than this is not read (the map says so and works without it).
const MAX_LOCATIONS_FILE: u64 = 32 << 20;
/// Entries read from it at most.
const MAX_LOCATIONS: usize = 200_000;
/// altmap-base.bin: 8192 x 8192 land plus the header.
const MAX_BASE_FILE: u64 = (8192 * 8192 + 28) as u64;
/// The map's own small files (pins, done marks, settings).
const MAX_SMALL_FILE: u64 = 4 << 20;

fn data() -> Arc<Data> {
    let mut d = DATA.lock().unwrap_or_else(|p| p.into_inner());
    d.get_or_insert_with(|| Arc::new(load_data())).clone()
}

/// Reads the locations at plugin start on the map's worker, so the first picture does not.
pub fn preload() {
    let _ = data();
}

/// chat `/map reload`: reads locations.json and altmap-base.bin again.
pub fn reload() -> String {
    *DATA.lock().unwrap_or_else(|p| p.into_inner()) = None;
    LAND_AT.lock().unwrap_or_else(|p| p.into_inner()).clear();
    MARKS.fetch_add(1, Ordering::Relaxed);
    let d = data();
    bump();
    format!("Altify M.A.P: {} locations in {} categories, base map {}", d.locs.len(), d.cats.len(), d.base.as_ref().map_or("missing".into(), |b| format!("{}x{}", b.w, b.h)))
}

fn load_data() -> Data {
    let text = match crate::log::beside("locations.json").map(|p| crate::ws_api::read_capped(&p, MAX_LOCATIONS_FILE)) {
        Some(Ok(Some(t))) => t,
        Some(Ok(None)) => {
            log!("altmap: no locations.json in the data folder (the map shows no pins; see the README)");
            String::new()
        }
        Some(Err(e)) => {
            log!("altmap: locations.json not read: {e}");
            String::new()
        }
        None => String::new(),
    };
    let (locs, note) = parse_locations_report(&text);
    if let Some(n) = note {
        log!("altmap: locations.json: {n}");
    }
    let base = crate::log::beside("altmap-base.bin").and_then(|p| match std::fs::metadata(&p) {
        Ok(m) if m.len() > MAX_BASE_FILE => {
            log!("altmap: altmap-base.bin is {} bytes, more than {MAX_BASE_FILE}: not read", m.len());
            None
        }
        Ok(_) => {
            let b = parse_base(&std::fs::read(&p).ok()?);
            if b.is_none() {
                log!("altmap: altmap-base.bin is not an AMB1 picture: not used");
            }
            b
        }
        Err(_) => None,
    });
    let d = data_of(locs, base);
    log!("altmap: {} locations in {} categories ({} Altify marker layers), base map {}", d.locs.len(), d.cats.len(), d.hidden_cats.len(), d.base.as_ref().map_or("missing".into(), |b| format!("{}x{}", b.w, b.h)));
    d
}

fn parse_base(b: &[u8]) -> Option<Base> {
    if b.len() < 28 || &b[..4] != b"AMB1" {
        return None;
    }
    let u = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
    let f = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let (w, h) = (u(4), u(8));
    let n = w.checked_mul(h)?;
    if n == 0 || n as u64 > MAX_BASE_FILE {
        return None;
    }
    let px = b.get(28..28usize.checked_add(n)?)?.to_vec();
    let (min, max) = ([f(12), f(16)], [f(20), f(24)]);
    let sane = min.iter().chain(&max).all(|v| v.is_finite()) && max[0] > min[0] && max[1] > min[1];
    sane.then(|| Base { w, h, min, max, px })
}

/// Categories in file order (Teleport > Nearest of, chat /tpnear).
pub fn categories() -> Vec<String> {
    data().cats.clone()
}

/// A typed category: exact, then a prefix, case-insensitive.
pub fn match_category(q: &str) -> Option<String> {
    let q = q.to_ascii_lowercase();
    let c = categories();
    c.iter().find(|c| c.eq_ignore_ascii_case(&q)).or_else(|| c.iter().find(|c| c.to_ascii_lowercase().starts_with(&q))).cloned()
}

/// The nearest location of a category to a point (x, y).
pub fn nearest(cat: &str, at: [f32; 2]) -> Option<(String, [f32; 3])> {
    let d = data();
    d.locs.iter().filter(|l| l.cat == cat).min_by(|a, b| dist2(a.p, at).total_cmp(&dist2(b.p, at))).map(|l| (l.name.clone(), l.p))
}

/// Locations whose name contains any of `qs` (case-insensitive), e.g. an event's name or program.
pub fn named(qs: &[&str]) -> Vec<(String, [f32; 3])> {
    let qs: Vec<String> = qs.iter().filter(|q| q.len() >= 4).map(|q| q.to_ascii_lowercase()).collect();
    data().locs.iter().filter(|l| { let n = l.name.to_ascii_lowercase(); qs.iter().any(|q| n.contains(q.as_str())) }).map(|l| (l.name.clone(), l.p)).collect()
}

fn dist2(p: [f32; 3], at: [f32; 2]) -> f32 {
    (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2)
}

// A small JSON reader: enough for locations.json (objects, arrays, strings, numbers, literals).
#[derive(Debug, PartialEq)]
enum J {
    Obj(Vec<(String, J)>),
    Arr(Vec<J>),
    Str(String),
    Num(f64),
    /// true / false / null: true only for true.
    Lit(bool),
}

struct Rd<'a> {
    s: &'a [u8],
    i: usize,
}

impl Rd<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) {
            self.i += 1;
        }
    }
    fn val(&mut self, depth: usize) -> Option<J> {
        self.ws();
        if depth > 32 {
            return None;
        }
        match *self.s.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return Some(J::Obj(v));
                    }
                    let J::Str(k) = self.val(depth + 1)? else { return None };
                    self.ws();
                    (self.s.get(self.i) == Some(&b':')).then_some(())?;
                    self.i += 1;
                    v.push((k, self.val(depth + 1)?));
                    self.ws();
                    if self.s.get(self.i) == Some(&b',') {
                        self.i += 1;
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Some(J::Arr(v));
                    }
                    v.push(self.val(depth + 1)?);
                    self.ws();
                    if self.s.get(self.i) == Some(&b',') {
                        self.i += 1;
                    }
                }
            }
            b'"' => {
                self.i += 1;
                let mut out = Vec::new();
                loop {
                    let c = *self.s.get(self.i)?;
                    self.i += 1;
                    match c {
                        b'"' => return Some(J::Str(String::from_utf8_lossy(&out).into_owned())),
                        b'\\' => {
                            let e = *self.s.get(self.i)?;
                            self.i += 1;
                            match e {
                                b'n' => out.push(b'\n'),
                                b't' => out.push(b'\t'),
                                b'r' => out.push(b'\r'),
                                b'b' => out.push(8),
                                b'f' => out.push(12),
                                b'u' => {
                                    let hex = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
                                    self.i += 4;
                                    let ch = char::from_u32(u32::from_str_radix(hex, 16).ok()?).unwrap_or('?');
                                    out.extend(ch.to_string().as_bytes());
                                }
                                e => out.push(e),
                            }
                        }
                        c => out.push(c),
                    }
                }
            }
            b't' | b'f' | b'n' => {
                let yes = self.s[self.i] == b't';
                while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphabetic()) {
                    self.i += 1;
                }
                Some(J::Lit(yes))
            }
            _ => {
                let st = self.i;
                while self.s.get(self.i).is_some_and(|c| matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[st..self.i]).ok()?.parse().ok().map(J::Num)
            }
        }
    }
}

fn parse_locations(text: &str) -> Vec<Loc> {
    parse_locations_report(text).0
}

/// The locations, and what was wrong with the file if anything (for the log).
fn parse_locations_report(text: &str) -> (Vec<Loc>, Option<String>) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return (Vec::new(), None);
    }
    let Some(J::Obj(top)) = (Rd { s: text.as_bytes(), i: 0 }).val(0) else { return (Vec::new(), Some("not readable JSON (or nested deeper than 32): no pins".into())) };
    let Some((_, J::Arr(items))) = top.into_iter().find(|(k, _)| k == "locations") else { return (Vec::new(), Some("no \"locations\" array: no pins".into())) };
    let total = items.len();
    let mut out = Vec::new();
    for it in items {
        if out.len() >= MAX_LOCATIONS {
            break;
        }
        let J::Obj(f) = it else { continue };
        let s = |k: &str| f.iter().find(|(n, _)| n == k).and_then(|(_, v)| if let J::Str(s) = v { Some(s.clone()) } else { None }).unwrap_or_default();
        let n = |k: &str| f.iter().find(|(n, _)| n == k).and_then(|(_, v)| if let J::Num(x) = v { Some(*x as f32) } else { None });
        let (Some(x), Some(y)) = (n("x"), n("y")) else { continue };
        let cat = s("cat");
        if cat.is_empty() || !x.is_finite() || !y.is_finite() {
            continue;
        }
        let flag = |k: &str, want: bool| f.iter().any(|(n, v)| n == k && *v == J::Lit(want));
        let entry = f.iter().find(|(k, _)| k == "entry").and_then(|(_, v)| match v {
            J::Arr(a) if a.len() == 3 => {
                let n: Vec<f32> = a.iter().filter_map(|x| if let J::Num(x) = x { Some(*x as f32) } else { None }).filter(|x| x.is_finite()).collect();
                (n.len() == 3).then(|| [n[0], n[1], n[2]])
            }
            _ => None,
        });
        out.push(Loc {
            cat,
            name: s("name"),
            p: [x, y, n("z").filter(|z| z.is_finite()).unwrap_or(0.0)],
            conf: s("conf"),
            notes: s("notes"),
            src: s("src"),
            hidden: flag("hidden", true),
            id: s("id"),
            // a command is one chat line: nothing else is run from the file
            cmd: Some(s("cmd")).filter(|c| c.starts_with('/') && !c.contains(['\n', '\r']) && c.len() <= 200).unwrap_or_default(),
            interior: flag("interior", true),
            floor: n("floor").filter(|z| z.is_finite()),
            entry,
            tp: !flag("tp", false),
        });
    }
    let note = if total > MAX_LOCATIONS && out.len() >= MAX_LOCATIONS {
        Some(format!("{total} entries, only the first {MAX_LOCATIONS} read"))
    } else if out.len() < total {
        Some(format!("{} of {total} entries skipped (no category, or no finite x and y)", total - out.len()))
    } else {
        None
    };
    (out, note)
}

// ---------------------------------------------------------------------------------------------
// state

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Map,
    Card,
    Layers,
    Search,
    /// Y: typing a name for your pin.
    Name,
}

struct St {
    loaded: bool,
    mode: Mode,
    center: [f32; 2],
    /// Half steps: the scale is fit * 2^(zoom / 2).
    zoom: i32,
    follow: bool,
    /// A pin: index into the locations, or locations.len() + index into `pins`.
    sel: Option<usize>,
    tab: usize,
    hidden: BTreeSet<String>,
    layer_row: usize,
    query: String,
    results: Vec<usize>,
    res_row: usize,
    done: BTreeSet<String>,
    pins: Vec<([f32; 3], String)>,
    measure: Option<[f32; 2]>,
    /// 3D measure: up to two points.
    measure3: Vec<[f32; 3]>,
    player: Option<([f32; 3], f32)>,
    toast: Option<(String, std::time::Instant)>,
    /// K: the legend shown.
    legend: bool,
    /// Mode::Name: the pin name being typed.
    edit: String,
    /// The layer N jumps in when no pin is selected (the last one picked in the layers list).
    last_cat: Option<String>,
}

static ST: Mutex<St> = Mutex::new(St {
    loaded: false,
    mode: Mode::Map,
    center: [0.0, 0.0],
    zoom: 0,
    follow: true,
    sel: None,
    tab: 0,
    hidden: BTreeSet::new(),
    layer_row: 0,
    query: String::new(),
    results: Vec::new(),
    res_row: 0,
    done: BTreeSet::new(),
    pins: Vec::new(),
    measure: None,
    measure3: Vec::new(),
    player: None,
    toast: None,
    legend: false,
    edit: String::new(),
    last_cat: None,
});

#[cfg(test)]
impl St {
    fn empty() -> St {
        St {
            loaded: true, mode: Mode::Map, center: [0.0; 2], zoom: 0, follow: false, sel: None, tab: 0, hidden: BTreeSet::new(), layer_row: 0,
            query: String::new(), results: Vec::new(), res_row: 0, done: BTreeSet::new(), pins: Vec::new(), measure: None, measure3: Vec::new(), player: None, toast: None, legend: false, edit: String::new(), last_cat: None,
        }
    }
}

fn st() -> std::sync::MutexGuard<'static, St> {
    ST.lock().unwrap_or_else(|p| p.into_inner())
}

const MY_PINS: &str = "my pins";
/// The layers row that heads (and toggles) the Altify markers.
const GROUP: &str = "\u{1}altify markers";

/// (category, name, position) of a pin index.
fn pin(d: &Data, s: &St, i: usize) -> Option<(String, String, [f32; 3])> {
    pin_ref(d, s, i).map(|(c, n, p)| (c.to_string(), n.to_string(), p))
}

/// `pin` without copies, for the loops over every pin (the pictures are painted often).
fn pin_ref<'a>(d: &'a Data, s: &'a St, i: usize) -> Option<(&'a str, &'a str, [f32; 3])> {
    match d.locs.get(i) {
        Some(l) => Some((l.cat.as_str(), l.name.as_str(), l.p)),
        None => s.pins.get(i.checked_sub(d.locs.len())?).map(|(p, n)| (MY_PINS, n.as_str(), *p)),
    }
}

/// Bumped whenever pins or done marks change (or the data is read again): the layer counts the
/// pictures show are kept until then.
static MARKS: AtomicU64 = AtomicU64::new(1);

fn done_key(cat: &str, name: &str) -> String {
    format!("{cat}|{name}")
}

fn load_saved(s: &mut St) {
    if s.loaded {
        return;
    }
    s.loaded = true;
    let read = |f: &str| match crate::log::beside(f).map(|p| crate::ws_api::read_capped(&p, MAX_SMALL_FILE)) {
        Some(Ok(t)) => t.unwrap_or_default(),
        Some(Err(e)) => {
            log!("altmap: {f} not read: {e}");
            String::new()
        }
        None => String::new(),
    };
    s.done = read("altmap-done.txt").lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
    s.pins = read_pins(&read("altmap-pins.txt"));
    load_settings_text(s, &read("altmap.txt"));
    MARKS.fetch_add(1, Ordering::Relaxed);
    if s.center == [0.0, 0.0]
        && let Some(b) = &data().base
    {
        s.center = [(b.min[0] + b.max[0]) / 2.0, (b.min[1] + b.max[1]) / 2.0];
    }
}

fn parse_pin(l: &str) -> Option<([f32; 3], String)> {
    let mut it = l.splitn(4, ',');
    let mut n = || it.next().and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite());
    let p = [n()?, n()?, n()?];
    Some((p, it.next().unwrap_or("Pin").trim().to_string()))
}

fn load_settings_text(s: &mut St, text: &str) {
    for l in text.lines() {
        let Some((k, v)) = l.split_once('=') else { continue };
        match k.trim() {
            "key" => {
                // F1..F12 or 0 (off): anything else would open the map on an ordinary key
                if let Ok(k) = u16::from_str_radix(v.trim().trim_start_matches("0x"), 16)
                    && (k == 0 || (0x70..=0x7b).contains(&k))
                {
                    KEY.store(k, Ordering::Relaxed);
                }
            }
            "follow" => s.follow = v.trim() == "1",
            "view" => view3d::VIEW3D.store(v.trim() != "flat", Ordering::Relaxed),
            "pause" => view3d::PAUSE.store(
                match v.trim() {
                    "game" => 1,
                    "off" => 2,
                    _ => 0,
                },
                Ordering::Relaxed,
            ),
            "legend" => s.legend = v.trim() == "1",
            "hidden" => s.hidden = v.split('|').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect(),
            _ => {}
        }
    }
}

/// Reads the key and layers at load (the key works before the map was ever opened).
pub fn load() {
    let mut s = st();
    load_saved(&mut s);
}

fn save_settings() {
    let s = st();
    save_settings_of(&s);
}

/// altmap.txt as written: the key, follow, view, hold, legend and the hidden layers.
fn settings_text(s: &St) -> String {
    format!(
        "# Altify M.A.P settings\nkey={:#x}\nfollow={}\nview={}\npause={}\nlegend={}\nhidden={}\n",
        KEY.load(Ordering::Relaxed),
        u8::from(s.follow),
        if view3d::VIEW3D.load(Ordering::Relaxed) { "3d" } else { "flat" },
        ["time", "game", "off"][view3d::PAUSE.load(Ordering::Relaxed).min(2) as usize],
        u8::from(s.legend),
        s.hidden.iter().map(|c| c.replace(['|', '\n', '\r'], " ")).collect::<Vec<_>>().join("|")
    )
}

fn save_settings_of(s: &St) {
    if let Some(p) = crate::log::beside("altmap.txt") {
        let _ = std::fs::write(p, settings_text(s));
    }
}

/// altmap-pins.txt as written: `x,y,z,name` per pin (a name keeps its commas, loses line breaks).
fn pins_text(pins: &[([f32; 3], String)]) -> String {
    let mut t = String::from("# Altify M.A.P: your pins (x,y,z,name)\n");
    for (p, n) in pins {
        t += &format!("{:.2},{:.2},{:.2},{}\n", p[0], p[1], p[2], n.replace(['\n', '\r'], " ").trim());
    }
    t
}

fn read_pins(text: &str) -> Vec<([f32; 3], String)> {
    text.lines().filter(|l| !l.starts_with('#')).filter_map(parse_pin).collect()
}

/// A name for a new pin: "Pin n" with the smallest n no pin has.
fn new_pin_name(pins: &[([f32; 3], String)]) -> String {
    (1..).map(|n| format!("Pin {n}")).find(|n| !pins.iter().any(|p| p.1 == *n)).unwrap_or_default()
}

fn save_done(s: &St) {
    MARKS.fetch_add(1, Ordering::Relaxed);
    let mut t = String::from("# Altify M.A.P: pins marked done (category|name)\n");
    for k in &s.done {
        t += k;
        t.push('\n');
    }
    if let Some(p) = crate::log::beside("altmap-done.txt") {
        let _ = std::fs::write(p, t);
    }
}

fn save_pins(s: &St) {
    MARKS.fetch_add(1, Ordering::Relaxed);
    if let Some(p) = crate::log::beside("altmap-pins.txt") {
        let _ = std::fs::write(p, pins_text(&s.pins));
    }
}

/// Open or close (menu row, chat /map, devcmd map).
pub fn toggle() -> String {
    let now = !OPEN.load(Ordering::Relaxed);
    if now && crate::luaconsole::is_open() {
        return tr("Altify M.A.P: close the other overlay (the Lua console) first").into();
    }
    OPEN.store(now, Ordering::Relaxed);
    if now {
        let mut s = st();
        load_saved(&mut s);
        s.mode = Mode::Map;
    }
    bump();
    crate::menu::poke();
    if now { "Altify M.A.P".into() } else { String::new() }
}

// ---------------------------------------------------------------------------------------------
// keys (the host's keyboard hook thread)

/// Every key while the game has focus, before the menu and the chat. True = swallow it.
pub fn on_key(vk: u16, down: bool, alt: bool) -> bool {
    if matches!(vk, 0x10 | 0xa0 | 0xa1) {
        SHIFT.store(down, Ordering::Relaxed);
    }
    if !OPEN.load(Ordering::Relaxed) {
        // the cheap test first: the host is asked only about the map's own key
        if down && !alt && vk == KEY.load(Ordering::Relaxed) && Some(vk) == active_key() && !crate::menu::is_open() && !crate::chat::typing() && !crate::luaconsole::is_open() {
            OPEN.store(true, Ordering::Relaxed);
            if let Ok(mut q) = KEYS.try_lock() {
                q.push_back((0, true));
            }
            bump();
            return true;
        }
        return false;
    }
    if alt || matches!(vk, 0x5b | 0x5c) {
        return false;
    }
    view3d::set_held(vk, down);
    if down && let Ok(mut q) = KEYS.try_lock() && q.len() < 64 {
        q.push_back((vk, SHIFT.load(Ordering::Relaxed)));
    }
    true
}

/// The game lost focus: key ups are not seen, so nothing counts as held any more.
pub fn let_go() {
    SHIFT.store(false, Ordering::Relaxed);
    view3d::clear_held();
}

// ---------------------------------------------------------------------------------------------
// chat verbs: what the keys do, by command (`/map find`, `nearest`, `go`, `run`, `layers`, `layer`,
// `hold`, `view`), so it can be done (and tested) without the keyboard

/// Work a chat verb leaves to the map's worker: it asks the host where you are and teleports.
enum Req {
    Nearest(String),
    Go(String, u8),
    Run(String),
}

static REQS: Mutex<Vec<Req>> = Mutex::new(Vec::new());

const CHAT_USAGE: &str = "usage: /map [find <text> | nearest <layer> | go <id|name> [vehicle|sky|inside] | run <id|name> | layers | layer <name> on|off | hold time|game|off | view 3d|flat | reload]";

/// `/map <verb> ...`: None when `rest` is not one of these verbs (the caller opens or closes).
pub fn chat_verb(rest: &str) -> Option<String> {
    let (verb, arg) = rest.trim().split_once(char::is_whitespace).map_or((rest.trim(), ""), |(v, a)| (v, a.trim()));
    let verb = verb.to_ascii_lowercase();
    let queue = |r: Req, what: String| {
        let mut q = REQS.lock().unwrap_or_else(|p| p.into_inner());
        if q.len() >= 16 {
            return tr("Altify M.A.P: busy, try again").to_string();
        }
        q.push(r);
        what
    };
    Some(match verb.as_str() {
        "find" | "search" if arg.is_empty() => "usage: /map find <text>".into(),
        "find" | "search" => find_text(&data(), &st_loaded(), arg),
        "nearest" if arg.is_empty() => "usage: /map nearest <layer> (/map layers)".into(),
        "nearest" => queue(Req::Nearest(arg.into()), format!("{} {arg}...", tr("nearest"))),
        "go" | "tp" => {
            let (q, how) = split_how(arg);
            if q.is_empty() {
                return Some(CHAT_USAGE.into());
            }
            queue(Req::Go(q.clone(), how), format!("{} {q}...", tr("going to")))
        }
        "run" if arg.is_empty() => "usage: /map run <id|name>".into(),
        "run" => queue(Req::Run(arg.into()), format!("{} {arg}...", tr("running the command of"))),
        "layers" => layers_text(&data(), &st_loaded()),
        "layer" => layer_switch(&data(), &mut st_loaded(), arg),
        "hold" => match arg.to_ascii_lowercase().as_str() {
            k @ ("time" | "game" | "off") => {
                view3d::PAUSE.store(["time", "game", "off"].iter().position(|x| *x == k).unwrap_or(0) as u8, Ordering::Relaxed);
                save_settings_of(&st_loaded());
                format!("{}: {k}", tr("Altify M.A.P holds the game"))
            }
            _ => format!("{}: {} (/map hold time|game|off)", tr("Altify M.A.P holds the game"), ["time", "game", "off"][view3d::PAUSE.load(Ordering::Relaxed).min(2) as usize]),
        },
        "view" => match arg.to_ascii_lowercase().as_str() {
            v @ ("3d" | "flat") => {
                if OPEN.load(Ordering::Relaxed) {
                    return Some(tr("close the map first (/map), then switch the view").into());
                }
                view3d::VIEW3D.store(v == "3d", Ordering::Relaxed);
                save_settings_of(&st_loaded());
                format!("{}: {v}", tr("Altify M.A.P view"))
            }
            _ => format!("{}: {} (/map view 3d|flat)", tr("Altify M.A.P view"), if view3d::VIEW3D.load(Ordering::Relaxed) { "3d" } else { "flat" }),
        },
        "help" | "?" => CHAT_USAGE.into(),
        _ => return None,
    })
}

fn st_loaded() -> std::sync::MutexGuard<'static, St> {
    let mut s = st();
    load_saved(&mut s);
    s
}

/// `<what> [vehicle|car|sky|inside]`: the words and the teleport kind (0 on foot, 1 in your vehicle,
/// 2 300 m up, 3 inside an interior).
fn split_how(arg: &str) -> (String, u8) {
    let (head, last) = arg.rsplit_once(char::is_whitespace).map_or((arg, ""), |(h, l)| (h.trim(), l));
    match last.to_ascii_lowercase().as_str() {
        "vehicle" | "car" | "v" => (head.into(), 1),
        "sky" | "h" => (head.into(), 2),
        "inside" | "i" => (head.into(), 3),
        _ => (arg.trim().into(), 0),
    }
}

/// The pin a typed id or name means: an exact id first, then the best search hit.
fn resolve(d: &Data, s: &St, q: &str) -> Result<usize, String> {
    let q = q.trim().trim_matches('"');
    if let Some(i) = d.locs.iter().position(|l| !l.id.is_empty() && l.id.eq_ignore_ascii_case(q)) {
        return Ok(i);
    }
    let hits = ranked(d, s, q);
    hits.first().copied().ok_or_else(|| format!("{} \"{q}\" (/map find)", tr("no pin matches")))
}

/// `search` for a query typed in chat.
fn ranked(d: &Data, s: &St, q: &str) -> Vec<usize> {
    let mut hits: Vec<(u8, &str, usize)> = (0..d.locs.len() + s.pins.len())
        .filter_map(|i| {
            let (c, n, _) = pin_ref(d, s, i)?;
            let cmd = d.locs.get(i).map_or("", |l| l.cmd.as_str());
            rank(q, n, c, cmd).map(|r| (r, n, i))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1)).then(a.2.cmp(&b.2)));
    hits.into_iter().take(MAX_HITS).map(|h| h.2).collect()
}

/// One pin as a chat line: id (or "pin"), name, layer, distance from `at` and what X would run.
fn pin_line(d: &Data, s: &St, i: usize, at: Option<[f32; 3]>) -> String {
    let Some((cat, name, p)) = pin(d, s, i) else { return String::new() };
    let l = d.locs.get(i);
    let id = l.map_or("", |l| l.id.as_str());
    let mut t = if id.is_empty() { format!("{name} ({cat})") } else { format!("[{id}] {name} ({cat})") };
    if let Some(a) = at {
        let (deg, dir) = bearing(a, p);
        t += &format!(", {} {dir} {deg:.0}", metres(dist2(p, [a[0], a[1]]).sqrt()));
    } else {
        t += &format!(" at {:.0}, {:.0}", p[0], p[1]);
    }
    if let Some(c) = l.map(|l| l.cmd.as_str()).filter(|c| !c.is_empty()) {
        t += &format!(" ; {c}");
    }
    t
}

/// How many hits `/map find` lists.
const FIND_SHOWN: usize = 8;

fn find_text(d: &Data, s: &St, q: &str) -> String {
    let hits = ranked(d, s, q);
    if hits.is_empty() {
        return format!("{} \"{q}\"", tr("no pin matches"));
    }
    let at = s.player.map(|p| p.0);
    let mut out = vec![format!("{} {}:", hits.len(), tr("pins match"))];
    out.extend(hits.iter().take(FIND_SHOWN).map(|&i| pin_line(d, s, i, at)));
    if hits.len() > FIND_SHOWN {
        out.push(format!("... {} {}", hits.len() - FIND_SHOWN, tr("more")));
    }
    out.join("\n")
}

fn layers_text(d: &Data, s: &St) -> String {
    let rows = layer_rows(d, s);
    let mut out = vec![format!("{} {}, {} {}:", d.locs.len() + s.pins.len(), tr("pins"), rows.len().saturating_sub(1), tr("layers"))];
    for (c, n, done) in rows.iter().skip(1) {
        let (name, on) = if c == GROUP { (tr("Altify markers (all hidden layers)").to_string(), d.hidden_cats.iter().any(|h| visible_cat(s, h))) } else { (c.clone(), visible_cat(s, c)) };
        let mark = if d.hidden_cats.contains(c) { " *" } else { "" };
        let done = if *done > 0 { format!(", {done} {}", tr("done")) } else { String::new() };
        out.push(format!("{name}{mark}: {n}{done}, {}", if on { tr("on") } else { tr("off") }));
    }
    out.join("\n")
}

/// A typed layer: exact (any case), then a prefix, among the categories and "my pins".
fn match_layer(d: &Data, q: &str) -> Option<String> {
    let q = q.trim().to_lowercase();
    let all: Vec<&str> = d.cats.iter().map(String::as_str).chain([MY_PINS]).collect();
    all.iter().find(|c| c.to_lowercase() == q).or_else(|| all.iter().find(|c| c.to_lowercase().starts_with(&q))).map(|c| c.to_string())
}

fn layer_switch(d: &Data, s: &mut St, arg: &str) -> String {
    let (name, onoff) = arg.rsplit_once(char::is_whitespace).map_or((arg, ""), |(n, o)| (n.trim(), o));
    let on = match onoff.to_ascii_lowercase().as_str() {
        "on" | "show" => true,
        "off" | "hide" => false,
        _ => return "usage: /map layer <name> on|off (/map layers)".into(),
    };
    let Some(c) = match_layer(d, name) else { return format!("{} \"{name}\" (/map layers)", tr("no layer named")) };
    if on {
        s.hidden.remove(&c);
    } else {
        s.hidden.insert(c.clone());
    }
    MARKS.fetch_add(1, Ordering::Relaxed);
    save_settings_of(s);
    bump();
    format!("{c}: {}", if on { tr("on") } else { tr("off") })
}

/// Worker: the queued chat requests, each answered in the chat and the log.
fn chat_requests(g: &Game) {
    let reqs: Vec<Req> = std::mem::take(&mut *REQS.lock().unwrap_or_else(|p| p.into_inner()));
    if reqs.is_empty() {
        return;
    }
    let d = data();
    let me = crate::ws_api::host().and_then(|h| h.player()).filter(|m| m.ped != 0 && m.pos.iter().all(|v| v.is_finite())).map(|m| m.pos);
    for r in reqs {
        let (what, out) = match r {
            Req::Nearest(q) => {
                let out = {
                    let mut s = st_loaded();
                    match (match_layer(&d, &q), me) {
                        (None, _) => format!("{} \"{q}\" (/map layers)", tr("no layer named")),
                        (Some(_), None) => tr("your position is not known yet").into(),
                        (Some(c), Some(at)) => match nearest_of(&d, &s, &c, [at[0], at[1]], None) {
                            Some(i) => {
                                s.sel = Some(i);
                                s.last_cat = Some(c.clone());
                                format!("{} {c}: {}", tr("nearest"), pin_line(&d, &s, i, Some(at)))
                            }
                            None => format!("{c}: {}", tr("nothing in this layer")),
                        },
                    }
                };
                (format!("nearest {q}"), out)
            }
            Req::Go(q, how) => {
                let job = {
                    let s = st_loaded();
                    resolve(&d, &s, &q).and_then(|i| {
                        let (_, name, p) = pin(&d, &s, i).ok_or_else(|| tr("no such pin").to_string())?;
                        tp_job(d.locs.get(i), p, &name, how)
                    })
                };
                (format!("go {q} ({})", ["on foot", "vehicle", "sky", "inside"][how.min(3) as usize]), match job {
                    Ok(j) => run_job(g, j),
                    Err(e) => e,
                })
            }
            Req::Run(q) => {
                let job = {
                    let s = st_loaded();
                    resolve(&d, &s, &q).and_then(|i| match d.locs.get(i).map(|l| l.cmd.clone()).filter(|c| !c.is_empty()) {
                        Some(c) => Ok(Job::Run(c)),
                        None => Err(format!("{}: {}", pin(&d, &s, i).map_or(String::new(), |p| p.1), tr("no trainer command for this pin"))),
                    })
                };
                (format!("run {q}"), match job {
                    Ok(j) => run_job(g, j),
                    Err(e) => e,
                })
            }
        };
        crate::log!("altmap: chat {what}: {out}");
        if let Some(h) = crate::ws_api::host() {
            h.say(&out);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// worker tick: keys, actions, the player marker

pub fn tick(g: &Game) {
    chat_requests(g);
    let keys: Vec<(u16, bool)> = KEYS.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default();
    if !OPEN.load(Ordering::Relaxed) && keys.is_empty() {
        return;
    }
    let d = data();
    ACTIVE.store(open_key(), Ordering::Relaxed);
    let mut jobs: Vec<Job> = Vec::new();
    {
        let mut s = st();
        load_saved(&mut s);
        for (vk, shift) in keys {
            if vk == 0 {
                s.mode = Mode::Map;
                view3d::clear_held();
                continue;
            }
            let j = if view3d::VIEW3D.load(Ordering::Relaxed) && matches!(s.mode, Mode::Map | Mode::Card) && Some(vk) != active_now() {
                key3d(&d, &mut s, vk, shift)
            } else {
                key(&d, &mut s, vk, shift)
            };
            jobs.extend(j);
            bump();
        }
        view3d::MOVE_OK.store(matches!(s.mode, Mode::Map | Mode::Card), Ordering::Relaxed);
        if !OPEN.load(Ordering::Relaxed) {
            view3d::clear_held();
        }
    }
    for j in jobs {
        let out = run_job(g, j);
        if !out.is_empty() {
            st().toast = Some((out, std::time::Instant::now()));
            bump();
        }
    }
    if OPEN.load(Ordering::Relaxed) {
        sample_player(g);
        let mut s = st();
        if s.toast.as_ref().is_some_and(|t| t.1.elapsed().as_secs() >= 4) {
            s.toast = None;
            bump();
        }
    }
    crate::menu::poke();
}

fn sample_player(g: &Game) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut l = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if l.is_some_and(|t| t.elapsed().as_millis() < 250) {
            return;
        }
        *l = Some(std::time::Instant::now());
    }
    // one question to the host (each may wait a frame on the script thread)
    let Some(me) = crate::ws_api::host().and_then(|h| h.player()).filter(|m| m.ped != 0) else { return };
    let p = me.pos;
    if !p.iter().all(|v| v.is_finite()) {
        return;
    }
    let e = if me.vehicle != 0 { me.vehicle } else { me.ped };
    let h = crate::scriptthread::entity_cmd(g.base, e, 0x91D0_AAF8_3DCF_226A, &[]).map(|r| f32::from_bits(r[0] as u32)).filter(|h| h.is_finite()).unwrap_or(0.0);
    let mut s = st();
    let moved = s.player.is_none_or(|(q, qh)| (q[0] - p[0]).abs() + (q[1] - p[1]).abs() > 0.75 || (qh - h).abs() > 3.0);
    if moved {
        s.player = Some((p, h));
        if s.follow {
            s.center = [p[0], p[1]];
        }
        bump();
    }
}

enum Job {
    Go([f32; 3], String),
    GoCar([f32; 3], String),
    Sky([f32; 3], String),
    DropPin([f32; 2]),
    /// 3D: a pin where the camera looks.
    Pin3D(view3d::Cam),
    /// 3D: the next measure point where the camera looks.
    Measure3D(view3d::Cam),
    /// 3D: teleport (0), in vehicle (1) or +300 m (2) to where the camera looks.
    GoLook(view3d::Cam, u8),
    /// A marker's trainer command, as a chat line.
    Run(String),
}

/// The teleport job for a pin (T 0, V 1, H 2, I 3 inside on foot), or the reason there is none.
fn tp_job(l: Option<&Loc>, p: [f32; 3], name: &str, how: u8) -> Result<Job, String> {
    let (to, note) = tp_target(l, p, how == 3)?;
    let n = if note.is_empty() { name.to_string() } else { format!("{name} ({note})") };
    Ok(match how {
        0 | 3 => Job::Go(to, n),
        1 => Job::GoCar(to, n),
        _ => Job::Sky(to, n),
    })
}

fn run_job(g: &Game, j: Job) -> String {
    // a teleport or a command leaves map mode first: the game gets its camera back, you are
    // unfrozen and time runs (an event started with the game held would not start)
    if matches!(j, Job::Go(..) | Job::GoCar(..) | Job::Sky(..) | Job::GoLook(..) | Job::Run(..)) && view3d::engaged() {
        view3d::leave();
    }
    match j {
        Job::Run(line) => {
            OPEN.store(false, Ordering::Relaxed);
            bump();
            let r = crate::tpx::chat(&line);
            crate::log!("altmap: ran {line}: {r}");
            if let Some(h) = crate::ws_api::host() {
                h.say(&format!("{line}: {r}"));
            }
            format!("{line}: {r}")
        }
        Job::Pin3D(c) => {
            let (p, hit) = view3d::look_at(c);
            let name = {
                let mut s = st();
                let name = new_pin_name(&s.pins);
                s.pins.push((p, name.clone()));
                save_pins(&s);
                name
            };
            if hit { format!("{} {name}", tr("dropped")) } else { format!("{} {name} ({})", tr("dropped"), tr("no ground in view: 300 m ahead")) }
        }
        Job::Measure3D(c) => {
            let (p, _) = view3d::look_at(c);
            let mut s = st();
            if s.measure3.len() >= 2 {
                s.measure3.clear();
            }
            s.measure3.push(p);
            String::new()
        }
        Job::GoLook(c, how) => {
            let (p, _) = view3d::look_at(c);
            let n = format!("{:.0}, {:.0}", p[0], p[1]);
            run_job(g, match how {
                0 => Job::Go(p, n),
                1 => Job::GoCar(p, n),
                _ => Job::Sky(p, n),
            })
        }
        Job::Go(p, n) => crate::teleports::to_point(g, p, &n),
        Job::GoCar(p, n) => crate::tpx::tpv(g, p, &n),
        Job::Sky(p, n) => {
            let r = crate::teleports::to_point(g, p, &n);
            crate::nap(std::time::Duration::from_millis(600));
            format!("{r}; {}", crate::tpx::sky(g, crate::vehx::my_vehicle(g).is_some()))
        }
        Job::DropPin(xy) => {
            let z = crate::spawn::ground_z(g, xy[0], xy[1], 1000.0).filter(|z| z.is_finite()).or_else(|| st().player.map(|p| p.0[2])).unwrap_or(0.0);
            let name = {
                let mut s = st();
                let name = new_pin_name(&s.pins);
                s.pins.push(([xy[0], xy[1], z], name.clone()));
                save_pins(&s);
                name
            };
            format!("{} {name}", tr("dropped"))
        }
    }
}

/// The world direction (x east, y north) of a game heading: 0 north, counter-clockwise.
fn heading_dir(h: f32) -> [f32; 2] {
    let r = h.to_radians();
    [-r.sin(), r.cos()]
}

/// Compass bearing from `a` to `b`: degrees clockwise from north (+y), and its 8-point name.
fn bearing(a: [f32; 3], b: [f32; 3]) -> (f32, &'static str) {
    let deg = (b[0] - a[0]).atan2(b[1] - a[1]).to_degrees().rem_euclid(360.0);
    let names = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    (deg, names[((deg + 22.5) / 45.0) as usize % 8])
}

fn metres(m: f32) -> String {
    if m >= 1000.0 { format!("{:.2} km", m / 1000.0) } else { format!("{m:.0} m") }
}

/// A legend row's picture.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Sym {
    /// A layer's shape (0 circle, 1 square, 2 diamond, 3 triangle).
    Shape(u8),
    /// The Altify mark: a hidden thing.
    Mark,
    Done,
    /// 3D: far pins grouped, with their count.
    Group,
    Selected,
    You,
    Cross,
}

/// The legend (K): what each picture means, then the keys that are easy to miss.
fn legend_rows(three: bool) -> Vec<(Sym, &'static str)> {
    let mut v = vec![
        (Sym::Shape(0), tr("circle, square, diamond, triangle: a layer (colours in the layers list)")),
        (Sym::Mark, tr("the Altify mark: a hidden thing, not on the game's map")),
        (Sym::Done, tr("grey: marked done (M)")),
        (Sym::Selected, tr("ringed: the selected pin (Tab, search, N)")),
        (Sym::You, tr("arrow: you, pointing where you face")),
        (Sym::Cross, if three { tr("cross: where T, V and H go with no pin selected") } else { tr("cross: the map centre (T, V, H with no pin, P, R)") }),
    ];
    if three {
        v.insert(3, (Sym::Group, tr("ring with a number: far pins grouped; fly closer")));
    }
    v
}

/// The keys the legend lists (the footer has the rest).
const LEGEND_KEYS: &str = "N nearest of the layer  ·  X run the command  ·  I inside  ·  Y rename your pin  ·  K legend";

/// How a card row is coloured.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tone {
    Text,
    Dim,
    /// The pin's layer colour.
    Layer,
    Gold,
}

/// What a pin's card says: (label, value, tone) rows and (key, action) buttons. `full`: the whole
/// card (Enter), else the short one the 3D view shows while a pin is selected.
fn card(d: &Data, s: &St, i: usize, full: bool) -> (Vec<(&'static str, String, Tone)>, Vec<(&'static str, &'static str)>) {
    let (mut rows, mut keys) = (Vec::new(), Vec::new());
    let Some((cat, name, p)) = pin_ref(d, s, i) else { return (rows, keys) };
    let loc = d.locs.get(i);
    rows.push((tr("Layer"), cat.to_string(), Tone::Layer));
    if full {
        rows.push((tr("Coordinates"), format!("{:.1}, {:.1}, {:.1}", p[0], p[1], p[2]), Tone::Text));
    }
    if let Some((me, _)) = s.player {
        let flat = (me[0] - p[0]).hypot(me[1] - p[1]);
        let (deg, compass) = bearing(me, p);
        rows.push((tr("From you"), format!("{}  ·  {compass} {deg:.0}\u{b0}  ·  {:+.0} m", metres(flat), p[2] - me[2]), Tone::Text));
    }
    rows.push((tr("Confidence"), loc.map_or_else(|| tr("your pin").to_string(), |l| if l.conf.is_empty() { "-".into() } else { l.conf.clone() }), Tone::Text));
    if let Some(l) = loc {
        if !l.tp {
            rows.push((tr("Teleport"), tr("not directly: see the notes").into(), Tone::Gold));
        } else if l.interior {
            let floor = l.floor.unwrap_or(p[2]);
            let v = match l.entry {
                Some(e) => format!("{} {floor:.1}  ·  {} {:.0}, {:.0}, {:.0}", tr("floor"), tr("entry"), e[0], e[1], e[2]),
                None => format!("{} {floor:.1}  ·  {}", tr("floor"), tr("no entry point: T goes inside")),
            };
            rows.push((tr("Interior"), v, Tone::Text));
        }
        if !l.cmd.is_empty() {
            rows.push((tr("Command"), l.cmd.clone(), Tone::Gold));
        }
        if full && !l.notes.is_empty() {
            rows.push((tr("Notes"), l.notes.clone(), Tone::Text));
        }
        if full && !l.src.is_empty() {
            rows.push((tr("Source"), l.src.clone(), Tone::Dim));
        }
    }
    let done = s.done.contains(&done_key(cat, name));
    if full {
        rows.push((tr("Done"), if done { tr("yes").into() } else { tr("no").into() }, if done { Tone::Layer } else { Tone::Dim }));
    }
    let interior = loc.is_some_and(|l| l.interior);
    if loc.is_none_or(|l| l.tp) {
        keys.push(("T", if interior && loc.is_some_and(|l| l.entry.is_some()) { tr("Teleport to the entry") } else { tr("Teleport") }));
        if interior {
            keys.push(("I", tr("Teleport inside")));
        }
        keys.push(("V", tr("In vehicle")));
    }
    keys.push(("H", tr("+300 m")));
    if loc.is_some_and(|l| !l.cmd.is_empty()) {
        keys.push(("X", tr("Run the command")));
    }
    keys.push(("M", if done { tr("Not done") } else { tr("Mark done") }));
    if cat == MY_PINS {
        keys.push(("Del", tr("Remove pin")));
    }
    (rows, keys)
}

/// The view's centre in the world (the player when following).
fn focus(s: &St) -> [f32; 2] {
    match (s.follow, s.player) {
        (true, Some((p, _))) => [p[0], p[1]],
        _ => s.center,
    }
}

fn visible_cat(s: &St, cat: &str) -> bool {
    !s.hidden.contains(cat)
}

/// Pins shown now, nearest the view centre first.
fn nearest_shown(d: &Data, s: &St, at: [f32; 2]) -> Vec<usize> {
    let mut v: Vec<(f32, usize)> = (0..d.locs.len() + s.pins.len())
        .filter_map(|i| pin_ref(d, s, i).filter(|(c, ..)| visible_cat(s, c)).map(|(_, _, p)| (dist2(p, at), i)))
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().map(|x| x.1).take(40).collect()
}

/// Search hits at most.
const MAX_HITS: usize = 300;

/// The fewest edits (insert, delete, change one letter) that turn `q` into some part of `t`.
fn fuzzy_dist(q: &[char], t: &[char]) -> usize {
    // Sellers: edit distance with a free start and end in the text
    let mut col: Vec<usize> = (0..=q.len()).collect();
    let mut best = col[q.len()];
    for &tc in t {
        let mut diag = col[0];
        col[0] = 0;
        for i in 1..=q.len() {
            let up = col[i];
            col[i] = (diag + usize::from(q[i - 1] != tc)).min(up + 1).min(col[i - 1] + 1);
            diag = up;
        }
        best = best.min(col[q.len()]);
    }
    best
}

/// How well a typed query matches a pin, lower is better, None no match: 0 the name exactly,
/// 1 the name starts with it, 2 a word of the name starts with it, 3 the name holds it, 4 the
/// layer starts with it, 5 the layer or the trainer command holds it, 6 to 8 a near miss (one to
/// three letters wrong, missing or extra) in the name or the command.
fn rank(q: &str, name: &str, cat: &str, cmd: &str) -> Option<u8> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let n = name.to_lowercase();
    if n == q {
        return Some(0);
    }
    if n.starts_with(&q) {
        return Some(1);
    }
    if n.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
        return Some(2);
    }
    if n.contains(&q) {
        return Some(3);
    }
    let (c, m) = (cat.to_lowercase(), cmd.to_lowercase());
    if c.starts_with(&q) {
        return Some(4);
    }
    if c.contains(&q) || m.contains(&q) {
        return Some(5);
    }
    let qc: Vec<char> = q.chars().filter(|c| !c.is_whitespace()).collect();
    let allowed = match qc.len() {
        0..=2 => return None,
        3..=5 => 1,
        6..=9 => 2,
        _ => 3,
    };
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<Vec<char>>();
    // the fewer letters off, the better: "carcrsh" is one from "car crash", two from "car showroom"
    let off = fuzzy_dist(&qc, &squash(&n)).min(fuzzy_dist(&qc, &squash(&m)));
    (off <= allowed).then(|| 5 + off.max(1) as u8)
}

/// The pins the query finds, best first (then by name), at most MAX_HITS.
fn search(d: &Data, s: &St) -> Vec<usize> {
    if s.query.trim().is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u8, &str, usize)> = (0..d.locs.len() + s.pins.len())
        .filter_map(|i| {
            let (c, n, _) = pin_ref(d, s, i)?;
            let cmd = d.locs.get(i).map_or("", |l| l.cmd.as_str());
            rank(&s.query, n, c, cmd).map(|r| (r, n, i))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1)).then(a.2.cmp(&b.2)));
    hits.into_iter().take(MAX_HITS).map(|h| h.2).collect()
}

/// The layers list: (category or "" for All, shown count, done count).
fn layer_rows(d: &Data, s: &St) -> Vec<(String, usize, usize)> {
    let mut v = vec![(String::new(), d.locs.len() + s.pins.len(), s.done.len())];
    let plain = d.cats.iter().filter(|c| !d.hidden_cats.contains(*c)).cloned().chain([MY_PINS.to_string()]);
    let marked: Vec<String> = d.cats.iter().filter(|c| d.hidden_cats.contains(*c)).cloned().collect();
    let group = (!marked.is_empty()).then(|| GROUP.to_string());
    for c in plain.chain(group).chain(marked) {
        if c == GROUP {
            v.push((c, d.locs.iter().filter(|l| l.hidden).count(), 0));
            continue;
        }
        let names: Vec<&str> = if c == MY_PINS { s.pins.iter().map(|p| p.1.as_str()).collect() } else { d.locs.iter().filter(|l| l.cat == c).map(|l| l.name.as_str()).collect() };
        let done = names.iter().filter(|n| s.done.contains(&done_key(&c, n))).count();
        v.push((c, names.len(), done));
    }
    v
}

/// `layer_rows`, kept until the data, the pins or the done marks change (the pictures show it on
/// every paint; counting walks every location).
fn layer_rows_kept(d: &Arc<Data>, s: &St) -> Arc<Vec<(String, usize, usize)>> {
    type Kept = Option<(usize, u64, Arc<Vec<(String, usize, usize)>>)>;
    static KEPT: Mutex<Kept> = Mutex::new(None);
    let key = (Arc::as_ptr(d) as usize, MARKS.load(Ordering::Relaxed));
    let mut k = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((p, m, rows)) = k.as_ref()
        && (*p, *m) == key
    {
        return rows.clone();
    }
    let rows = Arc::new(layer_rows(d, s));
    *k = Some((key.0, key.1, rows.clone()));
    rows
}

const MIN_ZOOM: i32 = -2;
const MAX_ZOOM: i32 = 16;

fn key(d: &Data, s: &mut St, vk: u16, shift: bool) -> Option<Job> {
    let esc = vk == 0x1b;
    if Some(vk) == active_now() && s.mode != Mode::Search {
        OPEN.store(false, Ordering::Relaxed);
        return None;
    }
    match s.mode {
        Mode::Name => {
            match vk {
                0x1b => s.mode = Mode::Card,
                0x08 => {
                    s.edit.pop();
                }
                0x0d => {
                    let n = s.edit.trim().to_string();
                    if let Some(j) = s.sel.and_then(|i| i.checked_sub(d.locs.len())).filter(|&j| j < s.pins.len())
                        && !n.is_empty()
                    {
                        s.pins[j].1 = n;
                        save_pins(s);
                    }
                    s.mode = Mode::Card;
                }
                _ => {
                    if s.edit.chars().count() < MAX_PIN_NAME
                        && let Some(c) = crate::ws_api::char_of(vk, shift)
                    {
                        s.edit.push(c);
                    }
                }
            }
            return None;
        }
        Mode::Search => {
            match vk {
                0x1b => s.mode = Mode::Map,
                0x08 => {
                    s.query.pop();
                }
                0x26 => s.res_row = s.res_row.saturating_sub(1),
                0x28 => s.res_row = (s.res_row + 1).min(s.results.len().saturating_sub(1)),
                0x0d => {
                    if let Some(&i) = s.results.get(s.res_row)
                        && let Some((.., p)) = pin(d, s, i)
                    {
                        s.sel = Some(i);
                        s.follow = false;
                        s.center = [p[0], p[1]];
                        s.zoom = s.zoom.max(8);
                        s.mode = Mode::Card;
                        view3d::fly_to_point(p);
                    }
                    return None;
                }
                0x20 => s.query.push(' '),
                0x30..=0x39 | 0x41..=0x5a => s.query.push((vk as u8).to_ascii_lowercase() as char),
                0xbd | 0x6d => s.query.push('-'),
                _ => {}
            }
            s.results = search(d, s);
            s.res_row = s.res_row.min(s.results.len().saturating_sub(1));
            return None;
        }
        Mode::Layers => {
            let rows = layer_rows(d, s);
            s.layer_row = s.layer_row.min(rows.len() - 1);
            match vk {
                0x1b | 0x4c => s.mode = Mode::Map,
                0x26 | 0x57 => s.layer_row = s.layer_row.saturating_sub(1),
                0x28 | 0x53 => s.layer_row = (s.layer_row + 1).min(rows.len() - 1),
                0x0d | 0x20 | 0x25 | 0x27 => {
                    let c = &rows[s.layer_row.min(rows.len() - 1)].0;
                    if c == GROUP {
                        if d.hidden_cats.iter().any(|c| !s.hidden.contains(c)) {
                            s.hidden.extend(d.hidden_cats.iter().cloned());
                        } else {
                            for c in &d.hidden_cats {
                                s.hidden.remove(c);
                            }
                        }
                    } else if c.is_empty() {
                        if s.hidden.is_empty() {
                            s.hidden = rows.iter().skip(1).filter(|r| r.0 != GROUP).map(|r| r.0.clone()).collect();
                        } else {
                            s.hidden.clear();
                        }
                    } else if !s.hidden.remove(c) {
                        s.hidden.insert(c.clone());
                    }
                    save_settings_of(s);
                }
                0x41 => {
                    s.hidden.clear();
                    save_settings_of(s);
                }
                0x4e => {
                    let c = rows[s.layer_row.min(rows.len() - 1)].0.clone();
                    if !c.is_empty() && c != GROUP {
                        jump_nearest(d, s, Some(c));
                    }
                }
                _ => {}
            }
            return None;
        }
        Mode::Map | Mode::Card => {}
    }
    if let Some(j) = shared_key(d, s, vk) {
        return j;
    }
    let sel = s.sel.and_then(|i| pin(d, s, i).map(|x| (i, x)));
    let step = |s: &St| 140.0 / scale_of(d, s.zoom, 1000);
    match vk {
        _ if esc => {
            if s.mode == Mode::Card {
                s.mode = Mode::Map;
            } else if s.measure.is_some() {
                s.measure = None;
            } else if s.sel.is_some() {
                s.sel = None;
            } else {
                OPEN.store(false, Ordering::Relaxed);
            }
        }
        0x25 | 0x41 | 0x27 | 0x44 | 0x26 | 0x57 | 0x28 | 0x53 => {
            let k = step(s) * if shift { 3.0 } else { 1.0 };
            let c = focus(s);
            let (dx, dy) = match vk {
                0x25 | 0x41 => (-k, 0.0),
                0x27 | 0x44 => (k, 0.0),
                0x26 | 0x57 => (0.0, k),
                _ => (0.0, -k),
            };
            s.follow = false;
            s.center = [c[0] + dx, c[1] + dy];
        }
        0xbb | 0x6b | 0x45 => s.zoom = (s.zoom + 1).min(MAX_ZOOM),
        0xbd | 0x6d | 0x51 => s.zoom = (s.zoom - 1).max(MIN_ZOOM),
        0x09 => {
            let near = nearest_shown(d, s, focus(s));
            if !near.is_empty() {
                s.tab = if shift { (s.tab + near.len() - 1) % near.len() } else { (s.tab + 1) % near.len() };
                let k = s.tab;
                s.sel = Some(near[k]);
            }
        }
        0x0d => {
            if s.sel.is_some() {
                s.mode = if s.mode == Mode::Card { Mode::Map } else { Mode::Card };
            }
        }
        0x4c => {
            s.mode = Mode::Layers;
        }
        0x47 => {
            view3d::VIEW3D.store(true, Ordering::Relaxed);
            save_settings_of(s);
        }
        0x4f => {
            view3d::PAUSE.store((view3d::PAUSE.load(Ordering::Relaxed) + 1) % 3, Ordering::Relaxed);
            save_settings_of(s);
        }
        0xbf | 0x6f => {
            s.mode = Mode::Search;
            s.results = search(d, s);
        }
        0x46 => {
            s.follow = !s.follow;
            if !s.follow {
                s.center = focus(s);
            }
            save_settings_of(s);
        }
        0x52 => {
            s.measure = if s.measure.is_some() { None } else { Some(focus(s)) };
        }
        0x4d => {
            if let Some((_, (c, n, _))) = &sel {
                let k = done_key(c, n);
                if !s.done.remove(&k) {
                    s.done.insert(k);
                }
                save_done(s);
            }
        }
        0x50 => return Some(Job::DropPin(focus(s))),
        0x2e => {
            if let Some((i, (c, ..))) = &sel
                && c == MY_PINS
            {
                s.pins.remove(i - d.locs.len());
                s.sel = None;
                s.mode = Mode::Map;
                save_pins(s);
            }
        }
        0x54 | 0x56 | 0x48 | 0x49 => {
            let how = tp_how(vk);
            // on the selected pin, else the crosshair (ground found on arrival)
            return match &sel {
                Some((i, (_, n, p))) => pin_job(d, s, *i, *p, n, how),
                None => {
                    let c = focus(s);
                    tp_job(None, [c[0], c[1], s.player.map_or(50.0, |p| p.0[2])], &format!("{:.0}, {:.0}", c[0], c[1]), how).ok()
                }
            };
        }
        _ => {}
    }
    None
}

/// T on foot, V in your vehicle, H +300 m, I inside (interiors) on foot.
fn tp_how(vk: u16) -> u8 {
    match vk {
        0x54 => 0,
        0x56 => 1,
        0x48 => 2,
        _ => 3,
    }
}

/// The teleport to the selected pin `i`, or a toast saying why not.
fn pin_job(d: &Data, s: &mut St, i: usize, p: [f32; 3], name: &str, how: u8) -> Option<Job> {
    match tp_job(d.locs.get(i), p, name, how) {
        Ok(j) => Some(j),
        Err(e) => {
            s.toast = Some((e, std::time::Instant::now()));
            None
        }
    }
}

/// Longest pin name typed with Y.
const MAX_PIN_NAME: usize = 60;

/// The pin of layer `cat` nearest `at`; after `after` (the pin N picked last) the next further
/// one, and round again after the farthest.
fn nearest_of(d: &Data, s: &St, cat: &str, at: [f32; 2], after: Option<usize>) -> Option<usize> {
    let mut v: Vec<(f32, usize)> = (0..d.locs.len() + s.pins.len()).filter_map(|i| pin_ref(d, s, i).filter(|(c, ..)| *c == cat).map(|(_, _, p)| (dist2(p, at), i))).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let k = after.and_then(|a| v.iter().position(|x| x.1 == a)).map_or(0, |k| (k + 1) % v.len());
    v.get(k).map(|x| x.1)
}

/// N: the nearest pin of a layer (`cat`, else the selected pin's, else the last one picked in the
/// layers list) to you, or to the view when your position is not known; again: the next one.
fn jump_nearest(d: &Data, s: &mut St, cat: Option<String>) {
    let cat = cat.or_else(|| s.sel.and_then(|i| pin_ref(d, s, i)).map(|p| p.0.to_string())).or_else(|| s.last_cat.clone());
    let toast = |s: &mut St, t: String| s.toast = Some((t, std::time::Instant::now()));
    let Some(cat) = cat else { return toast(s, tr("N: select a pin, or a layer in the list (L), first").into()) };
    let at = s.player.map(|p| [p.0[0], p.0[1]]).or_else(|| view3d::pose().filter(|_| view3d::VIEW3D.load(Ordering::Relaxed)).map(|c| [c.pos[0], c.pos[1]])).unwrap_or_else(|| focus(s));
    let after = s.sel.filter(|&i| pin_ref(d, s, i).is_some_and(|p| p.0 == cat));
    let Some(i) = nearest_of(d, s, &cat, at, after) else { return toast(s, format!("{cat}: {}", tr("nothing in this layer"))) };
    let Some((_, name, p)) = pin(d, s, i) else { return };
    if s.hidden.remove(&cat) {
        save_settings_of(s);
    }
    s.last_cat = Some(cat.clone());
    s.sel = Some(i);
    s.follow = false;
    s.center = [p[0], p[1]];
    s.zoom = s.zoom.max(8);
    if s.mode == Mode::Layers {
        s.mode = Mode::Map;
    }
    view3d::fly_to_point(p);
    toast(s, format!("{} {cat}: {name}, {}", tr("nearest"), metres(dist2(p, at).sqrt())));
}

/// Keys the flat map and the 3D view share: N nearest, K legend, X command, Y rename your pin.
fn shared_key(d: &Data, s: &mut St, vk: u16) -> Option<Option<Job>> {
    match vk {
        0x4e => jump_nearest(d, s, None),
        0x4b => {
            s.legend = !s.legend;
            save_settings_of(s);
        }
        0x58 => return Some(run_cmd(d, s)),
        0x59 => match s.sel.and_then(|i| i.checked_sub(d.locs.len())).and_then(|j| s.pins.get(j)) {
            Some(p) => {
                s.edit = p.1.clone();
                s.mode = Mode::Name;
            }
            None => s.toast = Some((tr("Y renames your own pins (P drops one)").into(), std::time::Instant::now())),
        },
        _ => return None,
    }
    Some(None)
}

/// X: the selected marker's trainer command.
fn run_cmd(d: &Data, s: &mut St) -> Option<Job> {
    let cmd = s.sel.and_then(|i| d.locs.get(i)).map(|l| l.cmd.clone()).filter(|c| !c.is_empty());
    if cmd.is_none() && s.sel.is_some() {
        s.toast = Some((tr("no trainer command for this pin").into(), std::time::Instant::now()));
    }
    cmd.map(Job::Run)
}

/// 3D map mode keys (Map and Card; the layers and search lists use `key`). Movement keys are read
/// held by the camera each frame (view3d), not here.
fn key3d(d: &Data, s: &mut St, vk: u16, shift: bool) -> Option<Job> {
    use view3d::Preset;
    if let Some(j) = shared_key(d, s, vk) {
        return j;
    }
    let sel = s.sel.and_then(|i| pin(d, s, i).map(|x| (i, x)));
    let me = s.player.map(|p| p.0);
    let cam = view3d::pose();
    match vk {
        0x1b => {
            if s.mode == Mode::Card {
                s.mode = Mode::Map;
            } else if !s.measure3.is_empty() {
                s.measure3.clear();
            } else if s.sel.is_some() {
                s.sel = None;
            } else {
                OPEN.store(false, Ordering::Relaxed);
            }
        }
        0xbb | 0x6b => {
            let mut f = view3d::fly();
            f.speed = (f.speed + 1).min(view3d::SPEEDS.len() - 1);
        }
        0xbd | 0x6d => {
            let mut f = view3d::fly();
            f.speed = f.speed.saturating_sub(1);
        }
        0x31..=0x34 => {
            let target = sel.as_ref().map(|x| x.1.2).or(me).or(cam.map(|c| c.pos)).unwrap_or([0.0; 3]);
            let p = [Preset::TopDown, Preset::Orbit, Preset::FirstPerson, Preset::Free][(vk - 0x31) as usize];
            view3d::set_preset(p, target, me);
        }
        0x09 => {
            // the next pin nearest the middle of the screen
            let Some(c) = cam else { return None };
            let mut v: Vec<(f32, usize)> = (0..d.locs.len() + s.pins.len())
                .filter_map(|i| {
                    let (cat, _, p) = pin_ref(d, s, i)?;
                    if !visible_cat(s, cat) {
                        return None;
                    }
                    let q = view3d::project_now(&c, p)?;
                    ((-0.1..=1.1).contains(&q[0]) && (-0.1..=1.1).contains(&q[1]) && q[2] < 6000.0).then(|| ((q[0] - 0.5).hypot(q[1] - 0.5) + q[2] / 40000.0, i))
                })
                .collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            v.truncate(40);
            if !v.is_empty() {
                s.tab = if shift { (s.tab + v.len() - 1) % v.len() } else { (s.tab + 1) % v.len() };
                s.sel = Some(v[s.tab.min(v.len() - 1)].1);
            }
        }
        0x0d => {
            if s.sel.is_some() {
                s.mode = if s.mode == Mode::Card { Mode::Map } else { Mode::Card };
            }
        }
        0x4c => s.mode = Mode::Layers,
        0xbf | 0x6f => {
            s.mode = Mode::Search;
            s.results = search(d, s);
        }
        0x47 => {
            view3d::VIEW3D.store(false, Ordering::Relaxed);
            save_settings_of(s);
        }
        0x4f => {
            view3d::PAUSE.store((view3d::PAUSE.load(Ordering::Relaxed) + 1) % 3, Ordering::Relaxed);
            save_settings_of(s);
        }
        0x46 => {
            if let Some((_, (_, _, p))) = &sel {
                view3d::fly_to_point(*p);
            }
        }
        0x42 => {
            if let Some(p) = me {
                view3d::fly_to(view3d::looking_at(p, cam.map_or(0.0, |c| c.yaw), 150.0, 180.0));
            }
        }
        0x4d => {
            if let Some((_, (c, n, _))) = &sel {
                let k = done_key(c, n);
                if !s.done.remove(&k) {
                    s.done.insert(k);
                }
                save_done(s);
            }
        }
        0x2e => {
            if let Some((i, (c, ..))) = &sel
                && c == MY_PINS
            {
                s.pins.remove(i - d.locs.len());
                s.sel = None;
                s.mode = Mode::Map;
                save_pins(s);
            }
        }
        0x50 => return cam.map(Job::Pin3D),
        0x52 => return cam.map(Job::Measure3D),
        0x54 | 0x56 | 0x48 | 0x49 => {
            let how = tp_how(vk);
            return match &sel {
                Some((i, (_, n, p))) => pin_job(d, s, *i, *p, n, how),
                None => cam.map(|c| Job::GoLook(c, if how == 3 { 0 } else { how })),
            };
        }
        _ => {}
    }
    None
}

// ---------------------------------------------------------------------------------------------
// drawing

const BG: u32 = 0xff09_101c;
const SEA: [f32; 3] = [11.0, 20.0, 36.0];
const LAND: [f32; 3] = [52.0, 82.0, 72.0];
const ACCENT: u32 = 0xff2e_e6c8;
const ACCENT2: u32 = 0xff7c_5cff;
const TEXT: u32 = 0xffe8_f0f4;
const DIM: u32 = 0xff8a_9bb0;
const PANEL: u32 = 0xee0d_1626;

/// Colour and shape (0 circle, 1 square, 2 diamond, 3 triangle) of a category.
fn style(cat: &str) -> (u32, u8) {
    match cat {
        "collectibles" => (0xffff_d23f, 2),
        "missions" => (0xffff_5a5f, 0),
        "mission-spots" => (0xffc0_6070, 3),
        "shops" => (0xff3f_c1ff, 1),
        "safehouses" => (0xff7d_ff6b, 1),
        "robberies" => (0xffff_8a2b, 2),
        "events" => (0xffc7_7dff, 0),
        "hideouts" => (0xffff_3fb4, 3),
        "activities" => (0xff4f_ffd8, 0),
        "landmarks" => (0xffff_ffff, 2),
        "standard" => (0xff9e_e8ff, 1),
        MY_PINS => (0xff00_ff90, 2),
        // Altify markers: warm golds and magentas (drawn with the Altify mark)
        "discoverables" => (crate::brand::GOLD, 4),
        "ambient characters" => (0xffff_9a3c, 4),
        "locked missions" => (crate::brand::MAGENTA, 4),
        "hidden collectibles" => (0xffff_e07a, 4),
        "event triggers" => (0xffff_6fd8, 4),
        "secret objectives" => (0xffff_b0f0, 4),
        _ => (0xff70_7c8c, 0),
    }
}

/// Pixels per metre at a zoom for a map area `area` px tall.
fn scale_of(d: &Data, zoom: i32, area: i32) -> f32 {
    let span = d.base.as_ref().map_or(18000.0, |b| (b.max[1] - b.min[1]).max(b.max[0] - b.min[0]));
    area as f32 / span * 2f32.powf(zoom as f32 / 2.0)
}

/// The land at one zoom: (size in px, pixels), kept while it is at most this big.
const KEEP_SIDE: usize = 2600;
const KEEP_PIXELS: usize = 16 << 20;
static LAND_AT: Mutex<Vec<(i32, i32, Arc<Vec<u32>>)>> = Mutex::new(Vec::new());

fn shade(v: f32) -> u32 {
    let c = |i: usize| (SEA[i] + (LAND[i] - SEA[i]) * v) as u32;
    0xff00_0000 | c(0) << 16 | c(1) << 8 | c(2)
}

fn sample(b: &Base, u: f32, v: f32) -> f32 {
    // bilinear in the base picture (u, v in pixels)
    let (x0, y0) = (u.floor(), v.floor());
    let (fx, fy) = (u - x0, v - y0);
    let at = |x: f32, y: f32| {
        if x < 0.0 || y < 0.0 || x >= b.w as f32 || y >= b.h as f32 {
            0.0
        } else {
            b.px[y as usize * b.w + x as usize] as f32 / 255.0
        }
    };
    let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1.0, y0) * fx;
    let bot = at(x0, y0 + 1.0) * (1.0 - fx) + at(x0 + 1.0, y0 + 1.0) * fx;
    top * (1.0 - fy) + bot * fy
}

/// The land at a zoom, whole, if small enough to keep (`side` px square).
fn land_at(b: &Base, zoom: i32, side: i32) -> Option<Arc<Vec<u32>>> {
    if side as usize > KEEP_SIDE || side <= 0 {
        return None;
    }
    let mut kept = LAND_AT.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(k) = kept.iter().find(|k| k.0 == zoom && k.1 == side) {
        return Some(k.2.clone());
    }
    let n = side as usize;
    let k = b.w as f32 / side as f32;
    let mut px = vec![0u32; n * n];
    for y in 0..n {
        for x in 0..n {
            px[y * n + x] = shade(sample(b, x as f32 * k, y as f32 * k));
        }
    }
    let px = Arc::new(px);
    kept.retain(|k| k.0 != zoom);
    kept.push((zoom, side, px.clone()));
    // at most 4 zooms and 16 M pixels (64 MB) kept; the newest always stays
    while kept.len() > 4 || (kept.len() > 1 && kept.iter().map(|k| k.2.len()).sum::<usize>() > KEEP_PIXELS) {
        kept.remove(0);
    }
    Some(px)
}

struct Canvas {
    w: i32,
    h: i32,
    px: Vec<u32>,
}

impl Canvas {
    fn put(&mut self, x: i32, y: i32, c: u32) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.px[(y * self.w + x) as usize] = c;
        }
    }
    fn blend(&mut self, x: i32, y: i32, c: u32, a: f32) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            let i = (y * self.w + x) as usize;
            let o = self.px[i];
            let m = |sh: u32| (((o >> sh) & 0xff) as f32 * (1.0 - a) + ((c >> sh) & 0xff) as f32 * a) as u32;
            self.px[i] = 0xff00_0000 | m(16) << 16 | m(8) << 8 | m(0);
        }
    }
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let a = (c >> 24) as f32 / 255.0;
        for yy in y.max(0)..(y + h).min(self.h) {
            for xx in x.max(0)..(x + w).min(self.w) {
                if a >= 0.999 { self.put(xx, yy, c) } else { self.blend(xx, yy, c, a) }
            }
        }
    }
    fn line(&mut self, a: [f32; 2], b: [f32; 2], c: u32, t: i32) {
        let n = ((b[0] - a[0]).abs().max((b[1] - a[1]).abs()) as i32).clamp(1, 8000);
        for i in 0..=n {
            let f = i as f32 / n as f32;
            let (x, y) = ((a[0] + (b[0] - a[0]) * f) as i32, (a[1] + (b[1] - a[1]) * f) as i32);
            self.rect(x - t / 2, y - t / 2, t.max(1), t.max(1), c);
        }
    }
    /// A filled shape centred at (x, y) with radius r.
    fn shape(&mut self, x: i32, y: i32, r: i32, kind: u8, c: u32) {
        for dy in -r..=r {
            for dx in -r..=r {
                let inside = match kind {
                    0 => dx * dx + dy * dy <= r * r,
                    1 => dx.abs() < r && dy.abs() < r,
                    2 => dx.abs() + dy.abs() <= r,
                    4 => (dx.abs() as f32) <= r as f32 * 0.866 && (dy.abs() as f32) <= r as f32 - dx.abs() as f32 * 0.577,
                    _ => dy >= -r && dy <= r && 2 * dx.abs() <= dy + r,
                };
                if inside {
                    self.put(x + dx, y + dy, c);
                }
            }
        }
    }
    /// A triangle pointing at `deg` (game heading: 0 north, counter-clockwise).
    fn arrow(&mut self, x: f32, y: f32, r: f32, deg: f32, c: u32, edge: u32) {
        let a = deg.to_radians();
        let rot = |px: f32, py: f32| [x + px * a.cos() + py * a.sin(), y - px * a.sin() + py * a.cos()];
        let p = [rot(0.0, -r), rot(r * 0.75, r * 0.8), rot(-r * 0.75, r * 0.8)];
        let (lo_x, hi_x) = (p.iter().map(|q| q[0]).fold(f32::MAX, f32::min) as i32, p.iter().map(|q| q[0]).fold(f32::MIN, f32::max) as i32);
        let (lo_y, hi_y) = (p.iter().map(|q| q[1]).fold(f32::MAX, f32::min) as i32, p.iter().map(|q| q[1]).fold(f32::MIN, f32::max) as i32);
        let side = |a: [f32; 2], b: [f32; 2], q: [f32; 2]| (b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0]);
        for yy in lo_y - 2..=hi_y + 2 {
            for xx in lo_x - 2..=hi_x + 2 {
                let q = [xx as f32 + 0.5, yy as f32 + 0.5];
                let s = [side(p[0], p[1], q), side(p[1], p[2], q), side(p[2], p[0], q)];
                if s.iter().all(|v| *v >= 0.0) || s.iter().all(|v| *v <= 0.0) {
                    self.put(xx, yy, c);
                }
            }
        }
        for i in 0..3 {
            self.line(p[i], p[(i + 1) % 3], edge, 2);
        }
    }
}

struct Text {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: String,
    c: u32,
    size: f32,
    bold: bool,
    right: bool,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Draws the texts with GDI over the picture (everything is opaque: alpha set back to 255).
fn draw_texts(cv: &mut Canvas, texts: &[Text]) {
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = cv.w;
        bi.bmiHeader.biHeight = -cv.h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if !bmp.is_null() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(cv.px.as_ptr(), bits as *mut u32, cv.px.len());
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            let face = wide(crate::lang::font("Segoe UI"));
            // one font per size and weight (a paint has dozens of texts in a few sizes)
            let mut fonts: Vec<((i32, bool), HFONT)> = Vec::new();
            for t in texts {
                let fk = (t.size as i32, t.bold);
                let font = match fonts.iter().find(|f| f.0 == fk) {
                    Some(f) => f.1,
                    None => {
                        let f = CreateFontW(-fk.0, 0, 0, 0, if t.bold { 700 } else { 500 }, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, face.as_ptr());
                        fonts.push((fk, f));
                        f
                    }
                };
                let of = SelectObject(dc, font);
                // COLORREF is 0x00BBGGRR
                SetTextColor(dc, (t.c & 0xff) << 16 | (t.c & 0xff00) | (t.c >> 16 & 0xff));
                let s = wide(&t.s);
                let mut r = RECT { left: t.x, top: t.y, right: t.x + t.w, bottom: t.y + t.h };
                DrawTextW(dc, s.as_ptr(), (s.len() - 1) as i32, &mut r, if t.right { DT_RIGHT } else { DT_LEFT } | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                SelectObject(dc, of);
            }
            for (_, f) in fonts {
                DeleteObject(f);
            }
            GdiFlush();
            let n = cv.px.len();
            for (o, v) in cv.px.iter_mut().zip(std::slice::from_raw_parts(bits as *const u32, n)) {
                *o = v | 0xff00_0000;
            }
            SelectObject(dc, old);
            DeleteObject(bmp);
        }
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

static FRAME: Mutex<Option<(u64, i32, i32, Arc<Vec<u32>>, i32, i32)>> = Mutex::new(None);

/// The map as premultiplied BGRA pixels for a game window of client_w x client_h: (w, h, pixels),
/// the same pixels (same Arc) while nothing changed.
pub fn render(client_w: i32, client_h: i32) -> Option<(i32, i32, Arc<Vec<u32>>)> {
    if !is_open() || client_w < 200 || client_h < 200 {
        return None;
    }
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let now = GEN.load(Ordering::Relaxed);
    let three = view3d::VIEW3D.load(Ordering::Relaxed);
    let mut f = FRAME.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((g, cw, ch, px, w, h)) = f.as_ref()
        && (*cw, *ch) == (client_w, client_h)
        && (*w == client_w) == three
    {
        // the same picture while nothing changed; while flying, at most about 30 a second
        let soon = LAST.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|t| t.elapsed().as_millis() < 30);
        if *g == now || (three && soon) {
            return Some((*w, *h, px.clone()));
        }
    }
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
    let (w, h) = if three { (client_w, client_h) } else { ((client_w as f32 * 0.9) as i32, (client_h as f32 * 0.9) as i32) };
    let px = Arc::new(if three { view3d::paint(w, h) } else { paint(w, h) });
    *f = Some((now, client_w, client_h, px.clone(), w, h));
    Some((w, h, px))
}

fn paint(w: i32, h: i32) -> Vec<u32> {
    let d = data();
    let s = st();
    paint_flat(&d, &s, w, h)
}

/// The flat map for given data and state (the benchmark paints without the game).
fn paint_flat(d: &Arc<Data>, s: &St, w: i32, h: i32) -> Vec<u32> {
    let k = (h as f32 / 970.0).clamp(0.6, 2.5);
    let sz = |v: f32| (v * k) as i32;
    let mut cv = Canvas { w, h, px: vec![BG; (w * h) as usize] };
    let mut texts: Vec<Text> = Vec::new();
    let mut text = |x: i32, y: i32, tw: i32, th: i32, s: &str, c: u32, size: f32, bold: bool, right: bool| texts.push(Text { x, y, w: tw, h: th, s: s.to_string(), c, size: size * k, bold, right });
    let (head, foot) = (sz(64.0), sz(30.0));
    let side_w = if s.mode == Mode::Map { 0 } else { sz(380.0) };
    let (mx, my, mw, mh) = (0, head, w - side_w, h - head - foot);
    // the land
    let scale = scale_of(&d, s.zoom, mh);
    let c = focus(&s);
    let to_px = |p: [f32; 2]| [mx as f32 + mw as f32 / 2.0 + (p[0] - c[0]) * scale, my as f32 + mh as f32 / 2.0 - (p[1] - c[1]) * scale];
    if let Some(b) = &d.base {
        let side = ((b.max[0] - b.min[0]) * scale) as i32;
        let origin = to_px([b.min[0], b.max[1]]);
        let kept = land_at(b, s.zoom, side);
        let kpx = b.w as f32 / ((b.max[0] - b.min[0]) * scale);
        for y in my..my + mh {
            for x in mx..mx + mw {
                let (u, v) = (x as f32 - origin[0], y as f32 - origin[1]);
                let col = match &kept {
                    Some(px) => {
                        let (ui, vi) = (u as i32, v as i32);
                        if ui >= 0 && vi >= 0 && ui < side && vi < side { px[(vi * side + ui) as usize] } else { shade(0.0) }
                    }
                    None => shade(sample(b, u * kpx, v * kpx)),
                };
                cv.px[(y * w + x) as usize] = col;
            }
        }
    } else {
        cv.rect(mx, my, mw, mh, shade(0.0));
    }
    // grid every 1 km (or 5 km zoomed out), faint
    let step = if scale * 1000.0 < 40.0 { 5000.0 } else { 1000.0 };
    let (x0, x1) = (c[0] - mw as f32 / 2.0 / scale, c[0] + mw as f32 / 2.0 / scale);
    let (y0, y1) = (c[1] - mh as f32 / 2.0 / scale, c[1] + mh as f32 / 2.0 / scale);
    let mut gx = (x0 / step).ceil() * step;
    while gx < x1 {
        let p = to_px([gx, 0.0]);
        for y in my..my + mh {
            cv.blend(p[0] as i32, y, 0xffff_ffff, 0.06);
        }
        gx += step;
    }
    let mut gy = (y0 / step).ceil() * step;
    while gy < y1 {
        let p = to_px([0.0, gy]);
        for x in mx..mx + mw {
            cv.blend(x, p[1] as i32, 0xffff_ffff, 0.06);
        }
        gy += step;
    }
    // pins
    let inside = |q: [f32; 2]| q[0] >= mx as f32 && q[1] >= my as f32 && q[0] < (mx + mw) as f32 && q[1] < (my + mh) as f32;
    let r = sz(if s.zoom >= 6 { 6.0 } else { 4.0 }).max(2);
    for i in 0..d.locs.len() + s.pins.len() {
        let Some((cat, name, p)) = pin_ref(&d, &s, i) else { continue };
        if !visible_cat(&s, cat) || Some(i) == s.sel {
            continue;
        }
        let q = to_px([p[0], p[1]]);
        if !inside(q) {
            continue;
        }
        let (col, kind) = style(cat);
        let done = s.done.contains(&done_key(cat, name));
        cv.shape(q[0] as i32, q[1] as i32, r + 1, kind, 0xff05_0a12);
        cv.shape(q[0] as i32, q[1] as i32, r, kind, if done { 0xff4a_5260 } else { col });
        let lx = q[0] as i32 + r + 4;
        let room = (mx + mw - lx).min(sz(240.0));
        if s.zoom >= if cat == "mission-spots" { 14 } else { 11 } && room > sz(40.0) {
            text(lx, q[1] as i32 - sz(9.0), room, sz(18.0), name, if done { DIM } else { TEXT }, 13.0, false, false);
        }
    }
    // measuring line
    if let Some(a) = s.measure {
        let (pa, pb) = (to_px(a), to_px(c));
        cv.line(pa, pb, ACCENT2, sz(2.0).max(2));
        cv.shape(pa[0] as i32, pa[1] as i32, sz(5.0), 0, ACCENT2);
        let m = ((a[0] - c[0]).powi(2) + (a[1] - c[1]).powi(2)).sqrt();
        let what = if m >= 1000.0 { format!("{:.2} km", m / 1000.0) } else { format!("{m:.0} m") };
        text(pb[0] as i32 + sz(12.0), pb[1] as i32 + sz(8.0), sz(200.0), sz(22.0), &what, ACCENT2, 17.0, true, false);
    }
    // the selected pin, on top
    if let Some((cat, name, p)) = s.sel.and_then(|i| pin(&d, &s, i)) {
        let q = to_px([p[0], p[1]]);
        if inside(q) {
            let (col, kind) = style(&cat);
            for rr in [r + 9, r + 8] {
                cv.shape(q[0] as i32, q[1] as i32, rr, 0, if rr == r + 9 { ACCENT } else { 0xff05_0a12 });
            }
            cv.shape(q[0] as i32, q[1] as i32, r + 3, kind, col);
            let lx = q[0] as i32 + r + 12;
            text(lx, q[1] as i32 - sz(11.0), (mx + mw - lx).clamp(0, sz(320.0)), sz(22.0), &name, TEXT, 16.0, true, false);
        }
    }
    // the player
    if let Some((p, hd)) = s.player {
        let q = to_px([p[0], p[1]]);
        if inside(q) {
            cv.shape(q[0] as i32, q[1] as i32, sz(16.0), 0, 0xff10_3040);
            cv.arrow(q[0], q[1], sz(13.0) as f32, hd, ACCENT, 0xff00_0000);
        }
    }
    // crosshair when not following
    if !s.follow {
        let q = to_px(c);
        let l = sz(12.0);
        cv.line([q[0] - l as f32, q[1]], [q[0] + l as f32, q[1]], 0xffff_ffff, 2);
        cv.line([q[0], q[1] - l as f32], [q[0], q[1] + l as f32], 0xffff_ffff, 2);
    }
    // header: the Altify banner, mark and title
    {
        let mut b = crate::brand::Buf { px: &mut cv.px, w, h };
        b.banner(0, 0, w, head, 1.0);
        b.mark(head as f32 * 0.55, head as f32 * 0.47, head as f32 * 0.34);
    }
    let tx = (head as f32 * 1.05) as i32;
    text(tx, sz(6.0), sz(420.0), sz(34.0), crate::brand::MAP_TITLE, TEXT, 28.0, true, false);
    text(tx + sz(2.0), sz(38.0), sz(520.0), sz(20.0), crate::brand::MAP_SUB, ACCENT, 15.0, false, false);
    let pos = s.player.map_or("-".into(), |(p, _)| format!("{:.0}, {:.0}, {:.0}", p[0], p[1], p[2]));
    let follow = if s.follow { tr("following you") } else { tr("free look") };
    text(w - sz(620.0), sz(8.0), sz(600.0), sz(24.0), &format!("{}  {pos}", tr("You")), TEXT, 16.0, true, true);
    text(w - sz(620.0), sz(34.0), sz(600.0), sz(22.0), &format!("{follow}  ·  {} {}  ·  {:.0} m", tr("zoom"), s.zoom, (mw as f32 / scale).round()), DIM, 14.0, false, true);
    // footer: keys
    cv.rect(0, h - foot, w, foot, 0xff0a_1220);
    let hint = match s.mode {
        Mode::Search => tr("type to search  ·  Up / Down pick  ·  Enter go to it  ·  Esc back"),
        Mode::Layers => tr("Up / Down move  ·  Enter / Space show or hide  ·  A show all  ·  N nearest of it  ·  Esc or L back"),
        Mode::Name => tr("type the name  ·  Enter keep  ·  Esc back"),
        _ => tr("Arrows / WASD pan  ·  + / - zoom  ·  Tab next pin  ·  N nearest  ·  Enter card  ·  T teleport  ·  V in vehicle  ·  H +300 m  ·  X command  ·  L layers  ·  / search  ·  M done  ·  P pin  ·  F follow  ·  R measure  ·  K legend  ·  G 3D  ·  Esc close"),
    };
    text(sz(14.0), h - foot, w - sz(140.0), foot, hint, DIM, 13.0, false, false);
    crate::brand::Buf { px: &mut cv.px, w, h }.mark((w - sz(104.0)) as f32, (h - foot / 2) as f32, 8.0 * k);
    text(w - sz(92.0), h - foot, sz(84.0), foot, crate::brand::FOOTER, ACCENT, 13.0, true, false);
    // side panel
    if side_w > 0 {
        let (px0, py0) = (w - side_w, head);
        cv.rect(px0, py0, side_w, h - head - foot, PANEL);
        cv.rect(px0, py0, sz(2.0), h - head - foot, ACCENT);
        let (lx, lw, row) = (px0 + sz(18.0), side_w - sz(30.0), sz(30.0));
        match s.mode {
            Mode::Layers => {
                text(lx, py0 + sz(10.0), lw, sz(30.0), tr("Layers"), ACCENT, 20.0, true, false);
                let rows = layer_rows_kept(&d, &s);
                let first = s.layer_row.saturating_sub(14);
                for (n, (cat, count, done)) in rows.iter().enumerate().skip(first).take(22) {
                    let y = py0 + sz(48.0) + (n - first) as i32 * row;
                    if n == s.layer_row {
                        cv.rect(px0 + sz(6.0), y, side_w - sz(12.0), row, 0xff1c_3040);
                    }
                    if cat == GROUP {
                        let on = d.hidden_cats.iter().any(|c| visible_cat(&s, c));
                        crate::brand::Buf { px: &mut cv.px, w, h }.mark_in((lx + sz(8.0)) as f32, (y + row / 2) as f32, 8.0 * k, crate::brand::GOLD, crate::brand::MAGENTA, if on { 1.0 } else { 0.4 });
                        text(lx + sz(24.0), y, lw - sz(150.0), row, tr("Altify markers"), if on { crate::brand::GOLD } else { DIM }, 15.0, true, false);
                        text(lx + lw - sz(130.0), y, sz(120.0), row, &count.to_string(), DIM, 14.0, false, true);
                        continue;
                    }
                    let on = if cat.is_empty() { s.hidden.is_empty() } else { !s.hidden.contains(cat) };
                    let (col, kind) = style(cat);
                    if !cat.is_empty() {
                        cv.shape(lx + sz(8.0), y + row / 2, sz(6.0), kind, if on { col } else { 0xff3a_4250 });
                    }
                    let label = if cat.is_empty() { tr("All layers").to_string() } else { cat.clone() };
                    text(lx + sz(24.0), y, lw - sz(150.0), row, &label, if on { TEXT } else { DIM }, 15.0, n == s.layer_row, false);
                    let right = if *done > 0 { format!("{done}/{count}") } else { count.to_string() };
                    text(lx + lw - sz(130.0), y, sz(120.0), row, &right, if *done > 0 { ACCENT } else { DIM }, 14.0, false, true);
                }
            }
            Mode::Name => {
                text(lx, py0 + sz(10.0), lw, sz(30.0), tr("Pin name"), ACCENT, 20.0, true, false);
                cv.rect(lx, py0 + sz(46.0), lw, sz(34.0), 0xff1a_2838);
                text(lx + sz(10.0), py0 + sz(46.0), lw - sz(20.0), sz(34.0), &format!("{}_", s.edit), TEXT, 17.0, false, false);
                text(lx, py0 + sz(86.0), lw, sz(22.0), tr("Enter keeps it, Esc leaves it as it was"), DIM, 13.0, false, false);
            }
            Mode::Search => {
                text(lx, py0 + sz(10.0), lw, sz(30.0), tr("Search"), ACCENT, 20.0, true, false);
                cv.rect(lx, py0 + sz(46.0), lw, sz(34.0), 0xff1a_2838);
                text(lx + sz(10.0), py0 + sz(46.0), lw - sz(20.0), sz(34.0), &format!("{}_", s.query), TEXT, 17.0, false, false);
                text(lx, py0 + sz(84.0), lw, sz(22.0), &format!("{} {}", s.results.len(), tr("found")), DIM, 13.0, false, false);
                let first = s.res_row.saturating_sub(12);
                for (n, &i) in s.results.iter().enumerate().skip(first).take(20) {
                    let Some((cat, name, _)) = pin(&d, &s, i) else { continue };
                    let y = py0 + sz(110.0) + (n - first) as i32 * row;
                    if n == s.res_row {
                        cv.rect(px0 + sz(6.0), y, side_w - sz(12.0), row, 0xff1c_3040);
                    }
                    let (col, kind) = style(&cat);
                    cv.shape(lx + sz(8.0), y + row / 2, sz(5.0), kind, col);
                    text(lx + sz(24.0), y, lw - sz(24.0), row, &name, TEXT, 14.0, n == s.res_row, false);
                }
            }
            _ => {
                if let Some((cat, name, _)) = s.sel.and_then(|i| pin(&d, &s, i)) {
                    let (col, kind) = style(&cat);
                    cv.shape(lx + sz(10.0), py0 + sz(30.0), sz(9.0), kind, col);
                    text(lx + sz(28.0), py0 + sz(12.0), lw - sz(28.0), sz(36.0), &name, TEXT, 20.0, true, false);
                    let mut y = py0 + sz(58.0);
                    if d.hidden_cats.contains(&cat) {
                        cv.rect(lx, y + sz(3.0), sz(78.0), sz(20.0), crate::brand::GOLD);
                        text(lx, y + sz(3.0), sz(78.0), sz(20.0), &format!("  {}", tr("HIDDEN")), 0xff1a_0a14, 12.0, true, false);
                        text(lx + sz(88.0), y, lw - sz(88.0), sz(26.0), tr("Altify marker: not on the game's map"), crate::brand::GOLD, 12.0, false, false);
                        y += sz(28.0);
                    }
                    let (rows, buttons) = card(&d, &s, s.sel.unwrap_or(usize::MAX), true);
                    for (label, v, tone) in rows {
                        let c = match tone {
                            Tone::Text => TEXT,
                            Tone::Dim => DIM,
                            Tone::Layer => col,
                            Tone::Gold => crate::brand::GOLD,
                        };
                        text(lx, y, sz(110.0), sz(26.0), label, DIM, 14.0, false, false);
                        text(lx + sz(112.0), y, lw - sz(112.0), sz(26.0), &v, c, 15.0, false, false);
                        y += sz(28.0);
                    }
                    y += sz(12.0);
                    for (key, what) in buttons.iter() {
                        cv.rect(lx, y, lw, sz(34.0), 0xff16_2a3a);
                        cv.rect(lx, y, sz(46.0), sz(34.0), ACCENT);
                        text(lx, y, sz(46.0), sz(34.0), &format!("  {key}"), 0xff05_1018, 15.0, true, false);
                        text(lx + sz(58.0), y, lw - sz(58.0), sz(34.0), what, TEXT, 15.0, true, false);
                        y += sz(40.0);
                    }
                } else {
                    text(lx, py0 + sz(12.0), lw, sz(30.0), tr("No pin selected: Tab picks the nearest"), DIM, 15.0, false, false);
                }
            }
        }
    }
    // per-layer progress (bottom left, only layers with something done)
    let mut y = h - foot - sz(10.0);
    for (cat, count, done) in layer_rows_kept(&d, &s).iter().skip(1).filter(|r| r.2 > 0).take(6) {
        y -= sz(24.0);
        cv.rect(sz(12.0), y, sz(250.0), sz(22.0), 0xcc0a_1220);
        let (col, kind) = style(cat);
        cv.shape(sz(24.0), y + sz(11.0), sz(5.0), kind, col);
        text(sz(36.0), y, sz(220.0), sz(22.0), &format!("{cat}  {done}/{count}"), TEXT, 13.0, false, false);
    }
    // the legend (K), top left over the map
    if s.legend {
        let rows = legend_rows(false);
        let (gx, gy, gw, row) = (sz(12.0), my + sz(12.0), sz(470.0), sz(24.0));
        let gh = sz(40.0) + (rows.len() as i32 + 1) * row;
        cv.rect(gx, gy, gw, gh, 0xee0a_1220);
        cv.rect(gx, gy, sz(2.0), gh, ACCENT);
        text(gx + sz(14.0), gy + sz(6.0), gw, sz(26.0), tr("Legend"), ACCENT, 16.0, true, false);
        for (n, (sym, what)) in rows.iter().enumerate() {
            let (ix, iy) = (gx + sz(24.0), gy + sz(40.0) + n as i32 * row + row / 2);
            match sym {
                Sym::Shape(_) => {
                    for (k, kind) in [0u8, 1, 2, 3].iter().enumerate() {
                        cv.shape(ix - sz(8.0) + k as i32 * sz(6.0), iy, sz(3.0), *kind, TEXT);
                    }
                }
                Sym::Mark => crate::brand::Buf { px: &mut cv.px, w, h }.mark_in(ix as f32, iy as f32, 8.0 * k, crate::brand::GOLD, crate::brand::MAGENTA, 1.0),
                Sym::Done => cv.shape(ix, iy, sz(6.0), 0, 0xff4a_5260),
                Sym::Group | Sym::Selected => {
                    cv.shape(ix, iy, sz(9.0), 0, ACCENT);
                    cv.shape(ix, iy, sz(8.0), 0, 0xff05_0a12);
                    cv.shape(ix, iy, sz(5.0), 0, TEXT);
                }
                Sym::You => cv.arrow(ix as f32, iy as f32, sz(9.0) as f32, 0.0, ACCENT, 0xff00_0000),
                Sym::Cross => {
                    cv.line([(ix - sz(8.0)) as f32, iy as f32], [(ix + sz(8.0)) as f32, iy as f32], 0xffff_ffff, 2);
                    cv.line([ix as f32, (iy - sz(8.0)) as f32], [ix as f32, (iy + sz(8.0)) as f32], 0xffff_ffff, 2);
                }
            }
            text(gx + sz(44.0), iy - row / 2, gw - sz(52.0), row, what, TEXT, 13.0, false, false);
        }
        text(gx + sz(14.0), gy + sz(40.0) + rows.len() as i32 * row, gw - sz(20.0), row, tr(LEGEND_KEYS), ACCENT, 12.0, false, false);
    }
    if let Some((t, _)) = &s.toast {
        cv.rect(mx + mw / 2 - sz(300.0), my + sz(14.0), sz(600.0), sz(34.0), 0xee0a_1220);
        text(mx + mw / 2 - sz(290.0), my + sz(14.0), sz(580.0), sz(34.0), t, ACCENT, 16.0, true, false);
    }
    if d.locs.is_empty() {
        text(mx + sz(20.0), my + sz(60.0), mw - sz(40.0), sz(30.0), tr("No locations.json beside the log: build it with map_locations.py"), 0xffff_8a2b, 16.0, true, false);
    }
    draw_texts(&mut cv, &texts);
    cv.px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_locations_json() {
        let t = r#"{"version": 1, "categories": {"a": 2}, "locations": [
            {"cat": "shops", "name": "Gun \"shop\" é", "x": -2143.33, "y": -5528.11, "z": 5.07, "conf": "high", "notes": "", "src": "x"},
            {"cat": "shops", "name": "no y", "x": 1},
            {"cat": "", "name": "no cat", "x": 1, "y": 2},
            {"cat": "landmarks", "name": "L", "x": 1e3, "y": -2, "z": null, "extra": [1, {"a": true}]}
        ]}"#;
        let v = parse_locations(t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "Gun \"shop\" é");
        assert_eq!(v[0].p, [-2143.33, -5528.11, 5.07]);
        assert_eq!(v[1].p, [1000.0, -2.0, 0.0]);
        assert!(parse_locations("not json").is_empty() && parse_locations("").is_empty());
    }

    #[test]
    fn altify_markers_have_their_own_group() {
        let t = r#"{"locations": [
            {"cat": "shops", "name": "A", "x": 1, "y": 2, "hidden": false},
            {"cat": "discoverables", "name": "B", "x": 3, "y": 4, "hidden": true, "conf": "low"},
            {"cat": "event triggers", "name": "C", "x": 5, "y": 6, "hidden": true}
        ]}"#;
        let v = parse_locations(t);
        assert_eq!(v.iter().map(|l| l.hidden).collect::<Vec<_>>(), [false, true, true]);
        let d = data_of(v, None);
        assert_eq!(d.hidden_cats.len(), 2);
        let s = St {
            loaded: true, mode: Mode::Map, center: [0.0; 2], zoom: 0, follow: false, sel: None, tab: 0, hidden: BTreeSet::new(), layer_row: 0,
            query: String::new(), results: Vec::new(), res_row: 0, done: BTreeSet::new(), pins: Vec::new(), measure: None, measure3: Vec::new(), player: None, toast: None, legend: false, edit: String::new(), last_cat: None,
        };
        let rows: Vec<String> = layer_rows(&d, &s).into_iter().map(|r| r.0).collect();
        assert_eq!(rows, ["", "shops", MY_PINS, GROUP, "discoverables", "event triggers"]);
        assert_eq!(style("discoverables").1, 4);
    }

    #[test]
    fn reads_the_base_picture() {
        let mut b = b"AMB1".to_vec();
        for v in [2u32, 1] {
            b.extend(v.to_le_bytes());
        }
        for v in [-10.0f32, -5.0, 10.0, 5.0] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0, 255]);
        let base = parse_base(&b).unwrap();
        assert_eq!((base.w, base.h, base.min, base.max), (2, 1, [-10.0, -5.0], [10.0, 5.0]));
        assert!(sample(&base, 1.0, 0.0) > 0.99 && sample(&base, 0.0, 0.0) < 0.01);
        assert!(parse_base(&b[..b.len() - 1]).is_none());
        assert!(parse_base(b"AMB2").is_none());
    }

    #[test]
    fn pins_and_settings() {
        assert_eq!(parse_pin("1.5,-2,3,My spot, with comma"), Some(([1.5, -2.0, 3.0], "My spot, with comma".into())));
        assert_eq!(parse_pin("1,2"), None);
        assert_eq!(parse_pin("1,nan,3,x"), None);
        assert_eq!(next_f_key(0x71, &|k| [0x72, 0x75].contains(&k)), 0x73);
        assert_eq!(next_f_key(0x7b, &|k| k == 0x70), 0x71);
        assert_eq!(next_f_key(0, &|_| false), 0x70);
    }

    fn st_empty() -> St {
        St::empty()
    }

    #[test]
    fn flat_map_paints_5000_markers_within_budget() {
        let _b = view3d::tests::BENCH.lock().unwrap_or_else(|p| p.into_inner());
        let d = Arc::new(data_of(view3d::tests::markers(5000, 6000.0), None));
        let mut s = st_empty();
        s.zoom = 6;
        s.player = Some(([0.0, 0.0, 10.0], 45.0));
        s.sel = Some(17);
        s.legend = true;
        let (w, h) = (1728, 972);
        let ms = view3d::tests::median_ms(|| {
            let px = paint_flat(&d, &s, w, h);
            assert_eq!(px.len(), (w * h) as usize);
        });
        println!("flat map, 5000 markers, {w}x{h}: {ms:.1} ms (budget {FLAT_BUDGET_MS} ms)");
        assert!(ms < FLAT_BUDGET_MS, "flat paint took {ms:.1} ms");
    }

    /// The flat map is painted only when something changed (a key, the player moved).
    const FLAT_BUDGET_MS: f64 = 25.0;

    #[test]
    fn bad_locations_files_do_not_panic() {
        for t in [
            "",
            "   ",
            "{",
            "[",
            r#"{"locations": ["#,
            r#"{"locations": 5}"#,
            "nul",
            r#"{"a":}"#,
            r#""\u12"#,
            r#"{"locations": [{"cat": "a", "x": "1", "y": 2}]}"#,
            "\u{feff}{\"locations\": []}",
            "-",
            "1e999",
            r#"{"locations": [1, "x", null, []]}"#,
        ] {
            let (v, _) = parse_locations_report(t);
            assert!(v.is_empty(), "{t:?}");
        }
        assert!(parse_locations_report("").1.is_none(), "an empty file is not an error");
        assert!(parse_locations_report("{").1.unwrap().contains("JSON"));
        assert!(parse_locations_report(r#"{"other": []}"#).1.unwrap().contains("locations"));
        // nested deeper than the reader goes
        let deep = format!(r#"{{"locations": {}{}}}"#, "[".repeat(100), "]".repeat(100));
        assert!(parse_locations_report(&deep).0.is_empty());
        // infinite numbers are skipped, not drawn
        assert!(parse_locations(r#"{"locations": [{"cat": "a", "x": 1e999, "y": 2}]}"#).is_empty());
        // escapes, a byte order mark, and a skipped entry reported
        let t = format!("\u{feff}{}", r#"{"locations": [{"cat": "a\r\n", "name": "xé\/", "x": 1, "y": 2}, {"cat": ""}]}"#);
        let (v, note) = parse_locations_report(&t);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].cat.as_str(), v[0].name.as_str()), ("a\r\n", "x\u{e9}/"));
        assert!(note.unwrap().contains("1 of 2"));
    }

    #[test]
    fn huge_locations_files_are_capped() {
        let one = r#"{"cat": "c", "name": "n", "x": 1, "y": 2},"#;
        let mut t = String::from(r#"{"locations": ["#);
        for _ in 0..MAX_LOCATIONS + 5 {
            t += one;
        }
        t.pop();
        t += "]}";
        let (v, note) = parse_locations_report(&t);
        assert_eq!(v.len(), MAX_LOCATIONS);
        assert!(note.unwrap().contains("only the first"));
    }

    #[test]
    fn base_pictures_that_lie() {
        let head = |w: u32, h: u32, box_: [f32; 4]| {
            let mut b = b"AMB1".to_vec();
            b.extend(w.to_le_bytes());
            b.extend(h.to_le_bytes());
            for v in box_ {
                b.extend(v.to_le_bytes());
            }
            b
        };
        // claims 4 G pixels, has none
        assert!(parse_base(&head(65536, 65536, [0.0, 0.0, 1.0, 1.0])).is_none());
        assert!(parse_base(&head(u32::MAX, u32::MAX, [0.0, 0.0, 1.0, 1.0])).is_none());
        assert!(parse_base(&head(0, 5, [0.0, 0.0, 1.0, 1.0])).is_none());
        let mut ok = head(1, 1, [0.0, 0.0, 1.0, 1.0]);
        ok.push(9);
        assert!(parse_base(&ok).is_some());
        let mut nan = head(1, 1, [f32::NAN, 0.0, 1.0, 1.0]);
        nan.push(9);
        assert!(parse_base(&nan).is_none());
        let mut inf = head(1, 1, [f32::NEG_INFINITY, 0.0, f32::INFINITY, 1.0]);
        inf.push(9);
        assert!(parse_base(&inf).is_none());
        assert!(parse_base(&[]).is_none() && parse_base(b"AMB1").is_none());
    }

    #[test]
    fn search_and_pins() {
        let d = data_of(
            parse_locations(
                r#"{"locations": [
            {"cat": "shops", "name": "Gun Shop", "x": 0, "y": 0},
            {"cat": "shops", "name": "Clothes", "x": 100, "y": 0},
            {"cat": "landmarks", "name": "Tower", "x": 5, "y": 5}
        ]}"#,
            ),
            None,
        );
        let mut s = st_empty();
        s.pins.push(([1.0, 1.0, 0.0], "my gun stash".into()));
        s.query = "gun".into();
        assert_eq!(search(&d, &s), vec![0, 3]);
        s.query = "SHOPS".into();
        assert_eq!(search(&d, &s), vec![1, 0], "categories match too, in any case; equal ranks by name");
        s.query.clear();
        assert!(search(&d, &s).is_empty());
        // nearest first, hidden layers left out, my pins included
        assert_eq!(nearest_shown(&d, &s, [0.0, 0.0]), vec![0, 3, 2, 1]);
        s.hidden.insert("shops".into());
        assert_eq!(nearest_shown(&d, &s, [0.0, 0.0]), vec![3, 2]);
        // pin indices past the end give nothing, never a panic
        assert!(pin(&d, &s, 99).is_none() && pin_ref(&d, &s, usize::MAX).is_none());
        assert_eq!(pin(&d, &s, 3).unwrap().0, MY_PINS);
        // done marks are counted per layer
        s.done.insert(done_key("shops", "Clothes"));
        let rows = layer_rows(&d, &s);
        assert_eq!(rows[0], (String::new(), 4, 1));
        assert!(rows.contains(&("shops".to_string(), 2, 1)));
        assert!(rows.contains(&(MY_PINS.to_string(), 1, 0)));
        // the kept copy follows the marks
        let d = Arc::new(d);
        let kept = layer_rows_kept(&d, &s);
        assert_eq!(*kept, rows);
        s.done.clear();
        MARKS.fetch_add(1, Ordering::Relaxed);
        assert_eq!(layer_rows_kept(&d, &s)[0], (String::new(), 4, 0));
    }

    #[test]
    fn search_keys_and_layers_keys() {
        let d = data_of(parse_locations(r#"{"locations": [{"cat": "shops", "name": "Gun Shop", "x": 0, "y": 0}]}"#), None);
        let mut s = st_empty();
        s.mode = Mode::Search;
        for vk in [0x47u16, 0x55, 0x4e] {
            key(&d, &mut s, vk, true);
        }
        assert_eq!(s.query, "gun");
        assert_eq!(s.results, vec![0]);
        key(&d, &mut s, 0x0d, false);
        assert_eq!((s.mode, s.sel), (Mode::Card, Some(0)));
        // the layers list: a row past the end (the data shrank on reload) is pulled back
        s.mode = Mode::Layers;
        s.layer_row = 50;
        key(&d, &mut s, 0x28, false);
        assert!(s.layer_row < layer_rows(&d, &s).len());
        key(&d, &mut s, 0x0d, false);
    }

    #[test]
    fn pin_and_settings_files_that_are_wrong() {
        for l in ["", ",,,", "1,2,3", "a,b,c,d", "inf,1,1,x", "1,2", "1;2;3;x"] {
            let p = parse_pin(l);
            assert!(p.is_none() || p.as_ref().is_some_and(|p| p.0.iter().all(|v| v.is_finite())), "{l:?}");
        }
        assert_eq!(parse_pin("1,2,3"), Some(([1.0, 2.0, 3.0], "Pin".into())));
        let mut s = st_empty();
        let before = KEY.load(Ordering::Relaxed);
        load_settings_text(&mut s, "key=0x10\nfollow=1\nhidden=a| b ||\n=\nnonsense\nkey=zz");
        assert_eq!(KEY.load(Ordering::Relaxed), before, "Shift is not a map key");
        assert!(s.follow);
        assert_eq!(s.hidden.iter().cloned().collect::<Vec<_>>(), ["a", "b"]);
        load_settings_text(&mut s, "key=0x7b");
        assert_eq!(KEY.load(Ordering::Relaxed), 0x7b);
        KEY.store(before, Ordering::Relaxed);
    }

    const MARKERS: &str = r#"{"version": 3, "locations": [
        {"id": "a1", "cat": "event starts", "name": "Car crash: start 1", "x": 100, "y": 100, "z": 3, "conf": "medium", "src": "carcrash 0x1", "hidden": true, "cmd": "/event start carcrash"},
        {"id": "a2", "cat": "interiors", "name": "Strip club", "x": 200, "y": 300, "z": 9, "hidden": true, "interior": true, "floor": 6.5, "entry": [210, 290, 4]},
        {"id": "a3", "cat": "interiors", "name": "No door", "x": 400, "y": 400, "z": 12, "hidden": true, "interior": true, "floor": 10},
        {"id": "a4", "cat": "minigame maps", "name": "Side map", "x": 500, "y": 500, "z": 20, "hidden": true, "interior": true, "floor": 20, "tp": false, "notes": "load it from the menu first"},
        {"id": "a5", "cat": "landmarks", "name": "Hill", "x": 600, "y": 600, "z": 50, "hidden": true, "cmd": "/tp Hill\nkill"},
        {"id": "a6", "cat": "shops", "name": "Shop", "x": 700, "y": 700, "z": 5, "cmd": "event start x", "entry": [1, 2]}
    ]}"#;

    #[test]
    fn reads_marker_fields() {
        let v = parse_locations(MARKERS);
        assert_eq!(v.len(), 6);
        assert_eq!((v[0].id.as_str(), v[0].cmd.as_str(), v[0].interior, v[0].tp), ("a1", "/event start carcrash", false, true));
        assert_eq!((v[1].interior, v[1].floor, v[1].entry), (true, Some(6.5), Some([210.0, 290.0, 4.0])));
        assert_eq!((v[2].floor, v[2].entry), (Some(10.0), None));
        assert!(!v[3].tp);
        // a command must be one chat line starting with /
        assert_eq!(v[4].cmd, "", "two lines are not run");
        assert_eq!(v[5].cmd, "", "not a chat command");
        assert_eq!(v[5].entry, None, "an entry needs three numbers");
        // older files without the new fields read as before
        let old = parse_locations(r#"{"locations": [{"cat": "a", "name": "b", "x": 1, "y": 2}]}"#);
        assert_eq!((old[0].id.as_str(), old[0].cmd.as_str(), old[0].interior, old[0].floor, old[0].tp), ("", "", false, None, true));
    }

    #[test]
    fn interiors_teleport_to_the_entry_unless_inside() {
        let v = parse_locations(MARKERS);
        let p = |i: usize| v[i].p;
        // a plain pin: where it is, inside or not
        assert_eq!(tp_target(Some(&v[0]), p(0), false).unwrap().0, [100.0, 100.0, 3.0]);
        assert_eq!(tp_target(Some(&v[0]), p(0), true).unwrap().0, [100.0, 100.0, 3.0]);
        // an interior: the entry outside, or its floor inside
        assert_eq!(tp_target(Some(&v[1]), p(1), false).unwrap().0, [210.0, 290.0, 4.0]);
        assert_eq!(tp_target(Some(&v[1]), p(1), true).unwrap().0, [200.0, 300.0, 6.5]);
        // no entry known: inside, and it says so
        let (to, note) = tp_target(Some(&v[2]), p(2), false).unwrap();
        assert_eq!(to, [400.0, 400.0, 10.0]);
        assert!(note.contains("no entry"));
        // a map that must load first: no teleport, the notes say how
        assert!(tp_target(Some(&v[3]), p(3), false).unwrap_err().contains("menu"));
        assert!(tp_target(Some(&v[3]), p(3), true).is_err());
        // your own pins and the crosshair go where they are
        assert_eq!(tp_target(None, [1.0, 2.0, 3.0], true).unwrap().0, [1.0, 2.0, 3.0]);
        // the jobs: I is on foot inside, H goes up over the entry
        assert!(matches!(tp_job(Some(&v[1]), p(1), "Strip club", 3), Ok(Job::Go(q, _)) if q == [200.0, 300.0, 6.5]));
        assert!(matches!(tp_job(Some(&v[1]), p(1), "Strip club", 1), Ok(Job::GoCar(q, _)) if q == [210.0, 290.0, 4.0]));
        assert!(matches!(tp_job(Some(&v[1]), p(1), "Strip club", 2), Ok(Job::Sky(q, n)) if q == [210.0, 290.0, 4.0] && n.contains("entry")));
    }

    #[test]
    fn marker_cards_show_the_command_and_run_it_on_x() {
        let d = data_of(parse_locations(MARKERS), None);
        let mut s = st_empty();
        s.player = Some(([100.0, 0.0, 0.0], 0.0));
        let (rows, keys) = card(&d, &s, 0, true);
        let row = |l: &str| rows.iter().find(|r| r.0 == l).map(|r| r.1.clone());
        assert_eq!(row("Command").as_deref(), Some("/event start carcrash"));
        assert_eq!(row("From you").as_deref(), Some("100 m  ·  N 0\u{b0}  ·  +3 m"));
        assert!(keys.iter().any(|k| k.0 == "X") && !keys.iter().any(|k| k.0 == "I"));
        let (rows, keys) = card(&d, &s, 1, true);
        assert!(rows.iter().any(|r| r.0 == "Interior" && r.1.contains("entry 210, 290, 4")));
        assert_eq!(keys.iter().map(|k| k.0).collect::<Vec<_>>(), ["T", "I", "V", "H", "M"]);
        let (_, keys) = card(&d, &s, 3, true);
        assert!(!keys.iter().any(|k| ["T", "I", "V"].contains(&k.0)), "no teleport to an unloaded map");
        // X runs the selected marker's command; nothing for a pin without one, and it says so
        s.sel = Some(0);
        assert!(matches!(key(&d, &mut s, 0x58, false), Some(Job::Run(c)) if c == "/event start carcrash"));
        s.sel = Some(2);
        assert!(key(&d, &mut s, 0x58, false).is_none());
        assert!(s.toast.as_ref().is_some_and(|t| t.0.contains("no trainer command")));
        // T on a map that must load first: a toast, no job
        s.sel = Some(3);
        s.toast = None;
        assert!(key(&d, &mut s, 0x54, false).is_none() && s.toast.is_some());
        // I and T on an interior
        s.sel = Some(1);
        assert!(matches!(key(&d, &mut s, 0x49, false), Some(Job::Go(q, _)) if q == [200.0, 300.0, 6.5]));
        assert!(matches!(key(&d, &mut s, 0x54, false), Some(Job::Go(q, _)) if q == [210.0, 290.0, 4.0]));
    }

    #[test]
    fn search_ranks_exact_then_prefix_then_inside_then_fuzzy() {
        assert_eq!(rank("car crash", "Car crash", "events", ""), Some(0));
        assert_eq!(rank("car", "Car crash: start 1", "events", ""), Some(1));
        assert_eq!(rank("crash", "Car crash: start 1", "events", ""), Some(2));
        assert_eq!(rank("rash", "Car crash: start 1", "events", ""), Some(3));
        assert_eq!(rank("event", "Car crash: start 1", "event starts", "/event start carcrash"), Some(4));
        assert_eq!(rank("starts", "Car crash", "event starts", ""), Some(5), "inside the layer name");
        assert_eq!(rank("carcrash", "Car crash: start 1", "events", "/event start carcrash"), Some(5), "the command");
        assert_eq!(rank("crsh", "Car crash", "events", ""), Some(6), "a letter missing");
        assert_eq!(rank("strip clob", "Strip club: cage", "scene spots", ""), Some(6));
        assert_eq!(rank("airportheist", "Airport heist finale", "missions", ""), Some(6), "spaces do not matter to a near miss");
        assert_eq!(rank("carcrsh", "Car crash: start 1", "events", ""), Some(6));
        assert_eq!(rank("carcrsh", "Car showroom", "landmarks", ""), Some(7), "two letters off ranks after one");
        assert_eq!(rank("xyz", "Car crash", "events", ""), None);
        assert_eq!(rank("cr", "Abc", "x", ""), None, "two letters are never fuzzy");
        assert_eq!(rank("   ", "Car crash", "events", ""), None);
        assert_eq!(rank("CAR", "car crash", "events", ""), Some(1), "any case");
        assert_eq!(fuzzy_dist(&['a', 'b', 'c'], &"xxabcxx".chars().collect::<Vec<_>>()), 0);
        assert_eq!(fuzzy_dist(&['a', 'b', 'c'], &[]), 3);
        // the list: best first, then shorter names, then by name
        let d = data_of(
            parse_locations(
                r#"{"locations": [
            {"cat": "events", "name": "Big car crash", "x": 1, "y": 1},
            {"cat": "events", "name": "Car crash: start 2", "x": 2, "y": 1, "cmd": "/event start carcrash"},
            {"cat": "events", "name": "Car crash", "x": 3, "y": 1},
            {"cat": "car parks", "name": "Lot", "x": 4, "y": 1},
            {"cat": "shops", "name": "Scar tattoo", "x": 5, "y": 1},
            {"cat": "shops", "name": "Cra", "x": 6, "y": 1}
        ]}"#,
            ),
            None,
        );
        let mut s = st_empty();
        s.query = "car".into();
        assert_eq!(search(&d, &s), vec![2, 1, 0, 4, 3, 5]);
        // at most MAX_HITS
        let many = data_of((0..MAX_HITS + 50).map(|i| Loc { name: format!("Car {i}"), ..parse_locations(r#"{"locations": [{"cat": "a", "x": 1, "y": 2}]}"#)[0].clone() }).collect(), None);
        assert_eq!(search(&many, &s).len(), MAX_HITS);
    }

    #[test]
    fn nearest_of_a_layer_and_again_the_next() {
        let d = data_of(
            parse_locations(
                r#"{"locations": [
            {"cat": "shops", "name": "far", "x": 900, "y": 0},
            {"cat": "shops", "name": "near", "x": 10, "y": 0},
            {"cat": "bars", "name": "nearest of all", "x": 1, "y": 0},
            {"cat": "shops", "name": "mid", "x": 300, "y": 0}
        ]}"#,
            ),
            None,
        );
        let mut s = st_empty();
        assert_eq!(nearest_of(&d, &s, "shops", [0.0, 0.0], None), Some(1));
        assert_eq!(nearest_of(&d, &s, "shops", [0.0, 0.0], Some(1)), Some(3));
        assert_eq!(nearest_of(&d, &s, "shops", [0.0, 0.0], Some(3)), Some(0));
        assert_eq!(nearest_of(&d, &s, "shops", [0.0, 0.0], Some(0)), Some(1), "round again");
        assert_eq!(nearest_of(&d, &s, "none", [0.0, 0.0], None), None);
        // N: from you, in the selected pin's layer; a hidden layer is shown again
        s.player = Some(([0.0, 0.0, 0.0], 0.0));
        s.hidden.insert("shops".into());
        s.sel = Some(0);
        key(&d, &mut s, 0x4e, false);
        assert_eq!(s.sel, Some(1));
        assert!(!s.hidden.contains("shops"));
        key(&d, &mut s, 0x4e, false);
        assert_eq!(s.sel, Some(3));
        assert!(s.toast.as_ref().is_some_and(|t| t.0.contains("shops: mid")), "{:?}", s.toast);
        // in the layers list, N on a layer row picks its nearest and goes back to the map
        s.mode = Mode::Layers;
        s.layer_row = layer_rows(&d, &s).iter().position(|r| r.0 == "bars").unwrap();
        key(&d, &mut s, 0x4e, false);
        assert_eq!((s.sel, s.mode, s.last_cat.as_deref()), (Some(2), Mode::Map, Some("bars")));
        // nothing selected: the last layer picked
        s.sel = None;
        key(&d, &mut s, 0x4e, false);
        assert_eq!(s.sel, Some(2));
        let mut fresh = st_empty();
        key(&d, &mut fresh, 0x4e, false);
        assert!(fresh.sel.is_none() && fresh.toast.is_some(), "N with nothing to go on says so");
    }

    #[test]
    fn chat_verbs_find_resolve_and_switch_layers() {
        let d = data_of(parse_locations(r#"{"locations": [
            {"id": "a1", "cat": "event starts", "name": "Car crash: start 1", "x": 100, "y": 100, "z": 3, "hidden": true, "cmd": "/event start carcrash"},
            {"id": "a2", "cat": "interiors", "name": "Strip club", "x": 200, "y": 300, "z": 9, "hidden": true, "interior": true, "floor": 6.5, "entry": [210, 290, 4]},
            {"id": "b1", "cat": "shops", "name": "Gun shop", "x": -50, "y": 0, "z": 1}
        ]}"#), None);
        let mut s = st_empty();
        assert_eq!(resolve(&d, &s, "A2"), Ok(1), "an id, any case");
        assert_eq!(resolve(&d, &s, "strip"), Ok(1));
        assert_eq!(resolve(&d, &s, "gun shp"), Ok(2), "a near miss");
        assert!(resolve(&d, &s, "zzzz").is_err());
        let f = find_text(&d, &s, "car");
        assert!(f.starts_with("1 pins match") && f.contains("[a1] Car crash: start 1 (event starts)") && f.contains("; /event start carcrash"), "{f}");
        assert_eq!(split_how("strip club inside"), ("strip club".into(), 3));
        assert_eq!(split_how("a1 vehicle"), ("a1".into(), 1));
        assert_eq!(split_how("gun shop"), ("gun shop".into(), 0));
        assert_eq!(match_layer(&d, "Shop"), Some("shops".into()));
        assert_eq!(match_layer(&d, "my"), Some(MY_PINS.into()));
        assert!(layer_switch(&d, &mut s, "shops off").ends_with("off") && s.hidden.contains("shops"));
        assert!(layers_text(&d, &s).contains("shops: 1, off"));
        assert!(layer_switch(&d, &mut s, "shops on").ends_with("on") && !s.hidden.contains("shops"));
        assert!(layer_switch(&d, &mut s, "nope off").contains("no layer named"));
        assert!(layer_switch(&d, &mut s, "shops").starts_with("usage"));
        // verbs that are not these leave /map to open or close
        assert!(chat_verb("").is_none() && chat_verb("reload").is_none());
        assert!(chat_verb("find").is_some_and(|t| t.starts_with("usage")));
    }

    #[test]
    fn pins_keep_their_names_and_settings_their_layers() {
        let pins = vec![([1.5, -2.0, 3.25], "Stash, by the pier".to_string()), ([4.0, 5.0, 6.0], "two\nlines".to_string())];
        let back = read_pins(&pins_text(&pins));
        assert_eq!(back, vec![([1.5, -2.0, 3.25], "Stash, by the pier".to_string()), ([4.0, 5.0, 6.0], "two lines".to_string())]);
        assert_eq!(new_pin_name(&back), "Pin 1");
        assert_eq!(new_pin_name(&[([0.0; 3], "Pin 1".into()), ([0.0; 3], "Pin 3".into())]), "Pin 2");
        // Y renames your pin: typed with the keyboard, Enter keeps it, Esc does not
        let d = data_of(parse_locations(r#"{"locations": [{"cat": "shops", "name": "Shop", "x": 1, "y": 1}]}"#), None);
        let mut s = st_empty();
        s.pins = back;
        s.sel = Some(0);
        key(&d, &mut s, 0x59, false);
        assert_eq!(s.mode, Mode::Map, "a shop is not yours to rename");
        assert!(s.toast.is_some());
        s.sel = Some(1);
        key(&d, &mut s, 0x59, false);
        assert_eq!((s.mode, s.edit.as_str()), (Mode::Name, "Stash, by the pier"));
        for _ in 0..30 {
            key(&d, &mut s, 0x08, false);
        }
        for (vk, shift) in [(0x48, true), (0x49, false), (0x4c, false), (0x4c, false), (0x20, false), (0x31, false)] {
            key(&d, &mut s, vk, shift);
        }
        assert_eq!(s.edit, "Hill 1");
        key(&d, &mut s, 0x0d, false);
        assert_eq!((s.mode, s.pins[0].1.as_str()), (Mode::Card, "Hill 1"));
        key(&d, &mut s, 0x59, false);
        key(&d, &mut s, 0x58, false);
        key(&d, &mut s, 0x1b, false);
        assert_eq!(s.pins[0].1, "Hill 1", "Esc keeps the old name");
        s.mode = Mode::Name;
        s.edit = "x".repeat(MAX_PIN_NAME);
        key(&d, &mut s, 0x41, false);
        assert_eq!(s.edit.len(), MAX_PIN_NAME);
        // altmap.txt: the hidden layers, legend and follow come back as they were saved
        let mut a = st_empty();
        a.hidden = ["event starts".to_string(), "mission spots".to_string()].into_iter().collect();
        a.legend = true;
        a.follow = true;
        let mut b = st_empty();
        let key_before = KEY.load(Ordering::Relaxed);
        load_settings_text(&mut b, &settings_text(&a));
        KEY.store(key_before, Ordering::Relaxed);
        assert_eq!((b.hidden, b.legend, b.follow), (a.hidden.clone(), true, true));
        // K turns the legend on and off
        let mut s = st_empty();
        key(&d, &mut s, 0x4b, false);
        assert!(s.legend);
        key(&d, &mut s, 0x4b, false);
        assert!(!s.legend);
        assert_eq!(legend_rows(true).len(), legend_rows(false).len() + 1);
    }

    #[test]
    fn headings_point_the_way_the_game_means() {
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5;
        assert!(near(heading_dir(0.0), [0.0, 1.0]), "0 is north");
        assert!(near(heading_dir(90.0), [-1.0, 0.0]), "90 is west (counter-clockwise)");
        assert!(near(heading_dir(270.0), [1.0, 0.0]));
        // the flat map's arrow points the same way: its tip is west of the centre at 90
        let mut cv = Canvas { w: 41, h: 41, px: vec![0; 41 * 41] };
        cv.arrow(20.0, 20.0, 12.0, 90.0, 0xffff_ffff, 0xffff_ffff);
        let lit = |x: i32, y: i32| cv.px[(y * 41 + x) as usize] != 0;
        assert!(lit(10, 20) && !lit(31, 20));
    }

    #[test]
    fn bearings() {
        let o = [0.0, 0.0, 0.0];
        assert_eq!(bearing(o, [0.0, 10.0, 0.0]), (0.0, "N"));
        assert_eq!(bearing(o, [10.0, 0.0, 0.0]), (90.0, "E"));
        assert_eq!(bearing(o, [0.0, -10.0, 0.0]), (180.0, "S"));
        assert_eq!(bearing(o, [-10.0, 0.0, 0.0]), (270.0, "W"));
        assert_eq!(bearing(o, [10.0, 10.0, 0.0]).1, "NE");
        assert_eq!(bearing(o, [-1.0, 10.0, 0.0]).1, "N", "354 degrees is still north");
        assert_eq!(metres(999.0), "999 m");
        assert_eq!(metres(1234.0), "1.23 km");
    }

    #[test]
    fn arrow_and_shapes_stay_inside() {
        let mut cv = Canvas { w: 20, h: 20, px: vec![0; 400] };
        cv.arrow(10.0, 10.0, 8.0, 45.0, 0xffff_ffff, 0xff00_0000);
        cv.shape(0, 0, 5, 3, 0xffff_0000);
        cv.line([-50.0, -50.0], [70.0, 70.0], 0xff00_ff00, 3);
        assert!(cv.px.iter().any(|&p| p == 0xffff_ffff));
    }
}
