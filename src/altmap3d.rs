// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

//! Altify M.A.P map mode: the game's own 3D world is the map. Opening the map (3D view, the
//! default; G switches to the flat 2D view) pauses the game (time scale 0, or the game's pause,
//! or nothing: O cycles), freezes you and your vehicle, and flies a script camera that starts
//! high above you. The overlay window (altmap::render) draws see-through on top: pins projected
//! from the camera, the layers panel, search, the pin card, the measure line.
//!
//! Threads: the script thread (`frame`, from worldx::frame) owns the camera and every command;
//! the worker (altmap::tick) turns keys into requests in `FLY` and runs jobs (raycasts and
//! teleports go through scriptthread::call); the overlay thread paints from `POSE`, the last
//! camera pose, and only when it moved (altmap's GEN).
//!
//! Interiors: the camera is the focus of streaming (SET_FOCUS_POS_AND_VEL every frame) and the
//! interior around it is pinned in memory, so a building's real interior shows when you fly in.
//!
//! Projection: the camera's pose and field of view are known here, so pins are projected with
//! plain maths (no command per pin). The game's yaw direction and whether its field of view is
//! vertical are checked once against the game's own world-to-screen command.

use super::*;
use crate::brand::{self, Buf};
use crate::scriptthread::{native, to_v3, v3};
use std::collections::HashMap;
use std::sync::atomic::AtomicU8;
use std::time::Instant;

const CREATE_CAMERA: u64 = 0x15B9_93B9_A832_0786;
const DEFAULT_SCRIPTED_CAMERA: u64 = 0x0192_86A9;
const SET_CAM_ACTIVE: u64 = 0x9EC7_FF37_78D6_A435;
const RENDER_SCRIPT_CAMS: u64 = 0x1B6B_D1B0_CCD7_EE98;
const SET_CAM_COORD: u64 = 0x611B_6219_0611_82BE;
const SET_CAM_ROT: u64 = 0xF528_78E6_9C20_597E;
const SET_CAM_FOV: u64 = 0x7726_2BD6_D899_91A6;
const DESTROY_CAM: u64 = 0x2802_AEBA_B198_1F49;
const SET_FOCUS_POS_AND_VEL: u64 = 0x99BA_BF1D_DA09_1077;
const CLEAR_FOCUS: u64 = 0x1B6C_1041_7933_5083;
const GET_GAMEPLAY_CAM_ROT: u64 = 0xA7D6_A859_FDAD_2D4A;
const SET_TIME_SCALE: u64 = 0xAF7A_B7A9_697D_509F;
const SET_GAME_PAUSED: u64 = 0xD74E_21B5_0513_F772;
const FREEZE_ENTITY_POSITION: u64 = 0x294E_68AB_8261_0485;
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
const GET_SCREEN_COORD_FROM_WORLD_COORD: u64 = 0x3374_F139_34AF_2850;
const GET_INTERIOR_AT_COORDS: u64 = 0xA3B9_6F8F_322C_9361;
const PIN_INTERIOR_IN_MEMORY: u64 = 0x4097_FE97_42C2_CC15;
const UNPIN_INTERIOR: u64 = 0x7EB0_9FAA_F802_E5F4;
const GET_CONTROL_UNBOUND_NORMAL: u64 = 0x13AD_F63A_A47B_2F63;
const DISABLE_CONTROL_ACTION: u64 = 0xF863_0943_0166_4992;
/// Ground below a point (spawn::ground_z uses the same command).
const GROUND_Z: u64 = 0x9CE6_1954_D5D6_3565;
/// toggles.rs "Free camera": when it is on, its camera keeps rendering after the map.
const FREECAM_TOGGLE: usize = 35;

const fn input(s: &str) -> u64 {
    crate::actions::joaat(s) as u64
}
const LOOK_LR: u64 = input("INPUT_LOOK_LR");
const LOOK_UD: u64 = input("INPUT_LOOK_UD");
const SCROLL_UP: u64 = input("INPUT_CURSOR_SCROLL_UP");
const SCROLL_DOWN: u64 = input("INPUT_CURSOR_SCROLL_DOWN");
/// Game actions held off while the map camera flies.
const BLOCKED: [u64; 12] = [
    LOOK_LR,
    LOOK_UD,
    input("INPUT_ATTACK"),
    input("INPUT_AIM"),
    input("INPUT_NEXT_CAMERA"),
    input("INPUT_WEAPON_WHEEL_NEXT"),
    input("INPUT_WEAPON_WHEEL_PREV"),
    input("INPUT_SELECT_WEAPON"),
    input("INPUT_PHONE"),
    input("INPUT_ENTER"),
    input("INPUT_JUMP"),
    input("INPUT_SPRINT"),
];

/// Camera speeds (m/s); + / - or the mouse wheel step through them, Shift is 4x.
pub(super) const SPEEDS: [f32; 7] = [3.0, 10.0, 25.0, 60.0, 150.0, 400.0, 1000.0];

/// 3D view (true) or the flat 2D map.
pub(super) static VIEW3D: AtomicBool = AtomicBool::new(true);
/// How the game is held while the map is open: 0 time scale 0, 1 the game's pause, 2 not held.
pub(super) static PAUSE: AtomicU8 = AtomicU8::new(0);
/// Keys held down (the map swallows them, so the game's key state does not have them).
static HELD: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
/// Movement keys move the camera (off while typing a search or moving in the layers list).
pub(super) static MOVE_OK: AtomicBool = AtomicBool::new(true);
/// Found by `calibrate`: the game's yaw turns the other way than freecam's maths, and its field
/// of view is horizontal.
static FLIP: AtomicBool = AtomicBool::new(false);
static FOV_H: AtomicBool = AtomicBool::new(false);
static CALIBRATED: AtomicBool = AtomicBool::new(false);
/// The interior pinned around the camera (0 none), shown in the header.
static INTERIOR: AtomicU64 = AtomicU64::new(0);

pub(super) fn pause_label() -> &'static str {
    match PAUSE.load(Ordering::Relaxed) {
        0 => tr("time stopped"),
        1 => tr("game paused"),
        _ => tr("not paused"),
    }
}

pub(super) fn set_held(vk: u16, down: bool) {
    HELD[vk as usize & 0xff].store(down, Ordering::Relaxed);
}

pub(super) fn clear_held() {
    for h in &HELD {
        h.store(false, Ordering::Relaxed);
    }
}

fn held(vks: &[u16]) -> bool {
    vks.iter().any(|&v| HELD[v as usize & 0xff].load(Ordering::Relaxed))
}

// ---------------------------------------------------------------------------------------------
// camera maths (pure)

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cam {
    pub pos: [f32; 3],
    /// Degrees, the game's rotation order 2: pitch (x), roll (y), yaw (z).
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub fov: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Preset {
    Free,
    TopDown,
    Orbit,
    FirstPerson,
}

pub(super) fn preset_label(p: Preset) -> &'static str {
    match p {
        Preset::Free => tr("free flight"),
        Preset::TopDown => tr("top-down"),
        Preset::Orbit => tr("orbit"),
        Preset::FirstPerson => tr("first-person"),
    }
}

fn add(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(super) fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Forward, right and up of a camera; `flip` = the game's yaw turns the other way.
pub(super) fn basis(c: &Cam, flip: bool) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let s = if flip { -1.0 } else { 1.0 };
    let (y, p, r) = (c.yaw.to_radians(), c.pitch.to_radians(), c.roll.to_radians());
    let f = [s * y.sin() * p.cos(), y.cos() * p.cos(), p.sin()];
    let rh = [y.cos(), -s * y.sin(), 0.0];
    let u = cross(rh, f);
    let rr = [rh[0] * r.cos() + u[0] * r.sin(), rh[1] * r.cos() + u[1] * r.sin(), rh[2] * r.cos() + u[2] * r.sin()];
    let uu = [u[0] * r.cos() - rh[0] * r.sin(), u[1] * r.cos() - rh[1] * r.sin(), u[2] * r.cos() - rh[2] * r.sin()];
    (f, rr, uu)
}

/// The near plane: nothing closer to the lens than this (metres) is drawn.
pub(super) const NEAR: f32 = 0.3;

/// A world point on screen: (x, y) in 0..1 from the top left, and its depth in metres; None
/// behind the camera or nearer than NEAR.
pub(super) fn project(c: &Cam, flip: bool, fov_h: bool, aspect: f32, p: [f32; 3]) -> Option<[f32; 3]> {
    let (f, r, u) = basis(c, flip);
    let d = [p[0] - c.pos[0], p[1] - c.pos[1], p[2] - c.pos[2]];
    let z = dot(d, f);
    if !(z >= NEAR) {
        return None;
    }
    let t = (c.fov.to_radians() / 2.0).tan();
    let (tx, ty) = if fov_h { (t, t / aspect) } else { (t * aspect, t) };
    Some([0.5 + dot(d, r) / (z * tx) * 0.5, 0.5 - dot(d, u) / (z * ty) * 0.5, z])
}

/// A world segment on screen, cut at the near plane: a line from a point ahead of the camera to
/// one behind it ends where it crosses NEAR instead of flipping across the screen. None when the
/// whole segment is behind.
pub(super) fn project_segment(c: &Cam, flip: bool, fov_h: bool, aspect: f32, a: [f32; 3], b: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
    let (f, ..) = basis(c, flip);
    let depth = |p: [f32; 3]| dot([p[0] - c.pos[0], p[1] - c.pos[1], p[2] - c.pos[2]], f);
    let (za, zb) = (depth(a), depth(b));
    let cut = NEAR + 1e-3;
    if !(za >= cut || zb >= cut) {
        return None;
    }
    let at = |from: [f32; 3], to: [f32; 3], zf: f32, zt: f32| {
        let t = (cut - zf) / (zt - zf);
        [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t, from[2] + (to[2] - from[2]) * t]
    };
    let a2 = if za >= cut { a } else { at(a, b, za, zb) };
    let b2 = if zb >= cut { b } else { at(b, a, zb, za) };
    Some((project(c, flip, fov_h, aspect, a2)?, project(c, flip, fov_h, aspect, b2)?))
}

/// How much of a pin is drawn at a depth: its icon and label, its icon, a dot, or nothing.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub(super) enum Lod {
    Full,
    Icon,
    Dot,
    Cull,
}

/// Up to this deep a pin stands alone with its icon and may have a label.
pub(super) const LOD_FULL: f32 = 450.0;
/// Up to this deep pins are icons (grouped when they crowd); beyond, dots (grouped too).
pub(super) const LOD_ICON: f32 = 2500.0;
/// Beyond this nothing is drawn.
pub(super) const LOD_DOT: f32 = 9000.0;
/// Labels only this near.
pub(super) const LABEL_DEPTH: f32 = 1200.0;
/// Single icons drawn at most in one picture (the nearest); the rest are dots.
pub(super) const MAX_ICONS: usize = 600;
/// Labels at most in one picture.
pub(super) const MAX_LABELS: usize = 28;

pub(super) fn lod(depth: f32) -> Lod {
    match depth {
        d if !(d >= NEAR) => Lod::Cull,
        d if d < LOD_FULL => Lod::Full,
        d if d < LOD_ICON => Lod::Icon,
        d if d < LOD_DOT => Lod::Dot,
        _ => Lod::Cull,
    }
}

/// A pin on screen: its index, pixel position and depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Mk {
    pub i: usize,
    pub q: [f32; 2],
    pub depth: f32,
}

/// What the 3D picture draws of its pins, each list far to near (nearer drawn over farther).
#[derive(Debug, Default, PartialEq)]
pub(super) struct Plan {
    /// Pins drawn with their icon (indices into the input).
    pub singles: Vec<usize>,
    /// Pins drawn as a dot.
    pub dots: Vec<usize>,
    /// Groups of crowded pins: their members (the nearest first).
    pub groups: Vec<Vec<usize>>,
    /// Singles that get a label, the most important first.
    pub labels: Vec<usize>,
}

/// Far to near, ties by index: the order pins are painted in.
pub(super) fn depth_order(mk: &[Mk]) -> Vec<usize> {
    let mut v: Vec<usize> = (0..mk.len()).collect();
    v.sort_by(|&a, &b| mk[b].depth.total_cmp(&mk[a].depth).then(mk[a].i.cmp(&mk[b].i)));
    v
}

/// The labels that fit: candidates in priority order, each a box [x0, y0, x1, y1]; a box that
/// would overlap one already taken, or that lies wholly off the screen, is skipped.
pub(super) fn declutter(boxes: &[[i32; 4]], w: i32, h: i32, max: usize) -> Vec<usize> {
    let mut taken: Vec<[i32; 4]> = Vec::new();
    let mut out = Vec::new();
    for (n, r) in boxes.iter().enumerate() {
        if out.len() >= max {
            break;
        }
        let on_screen = r[2] > 0 && r[3] > 0 && r[0] < w && r[1] < h;
        if !on_screen || taken.iter().any(|o| r[0] < o[2] && o[0] < r[2] && r[1] < o[3] && o[1] < r[3]) {
            continue;
        }
        taken.push(*r);
        out.push(n);
    }
    out
}

/// Level of detail for the pins on screen. Near pins and the selected one stand alone; farther
/// ones that crowd a `cell` px square (three or more) are one group; lone far pins are icons up to
/// LOD_ICON and dots beyond; at most MAX_ICONS icons (the nearest), the rest dots. Labels go to
/// the selected pin, then the nearest singles within LABEL_DEPTH, as many as fit without overlap.
pub(super) fn plan(mk: &[Mk], sel: Option<usize>, cell: f32, label_box: impl Fn(&Mk) -> [i32; 4], w: i32, h: i32) -> Plan {
    let order = depth_order(mk);
    let (mut alone, mut crowd): (Vec<usize>, Vec<usize>) = order.iter().partition(|&&n| lod(mk[n].depth) == Lod::Full || Some(mk[n].i) == sel);
    alone.retain(|&n| lod(mk[n].depth) != Lod::Cull || Some(mk[n].i) == sel);
    crowd.retain(|&n| lod(mk[n].depth) != Lod::Cull);
    let mut p = Plan::default();
    let pts: Vec<[f32; 2]> = crowd.iter().map(|&n| mk[n].q).collect();
    let mut lone: Vec<usize> = Vec::new();
    for g in cluster(&pts, cell) {
        if g.len() < 3 {
            lone.extend(g.iter().map(|&j| crowd[j]));
        } else {
            let mut m: Vec<usize> = g.iter().map(|&j| crowd[j]).collect();
            m.sort_by(|&a, &b| mk[a].depth.total_cmp(&mk[b].depth));
            p.groups.push(m);
        }
    }
    // far to near again (clustering kept the order within each cell only)
    lone.sort_by(|&a, &b| mk[b].depth.total_cmp(&mk[a].depth).then(mk[a].i.cmp(&mk[b].i)));
    let mut icons: Vec<usize> = alone;
    for n in lone {
        if lod(mk[n].depth) == Lod::Icon { icons.push(n) } else { p.dots.push(n) }
    }
    icons.sort_by(|&a, &b| mk[b].depth.total_cmp(&mk[a].depth).then(mk[a].i.cmp(&mk[b].i)));
    if icons.len() > MAX_ICONS {
        // the farthest go to dots; the selected pin always keeps its icon
        let mut cut = icons.len() - MAX_ICONS;
        let mut keep = Vec::with_capacity(MAX_ICONS + 1);
        for n in icons {
            if cut > 0 && Some(mk[n].i) != sel {
                p.dots.push(n);
                cut -= 1;
            } else {
                keep.push(n);
            }
        }
        icons = keep;
    }
    p.dots.sort_by(|&a, &b| mk[b].depth.total_cmp(&mk[a].depth).then(mk[a].i.cmp(&mk[b].i)));
    let mut cand: Vec<usize> = icons.iter().copied().filter(|&n| Some(mk[n].i) == sel).collect();
    let mut by_near: Vec<usize> = icons.iter().copied().filter(|&n| Some(mk[n].i) != sel && mk[n].depth < LABEL_DEPTH).collect();
    by_near.sort_by(|&a, &b| mk[a].depth.total_cmp(&mk[b].depth).then(mk[a].i.cmp(&mk[b].i)));
    cand.extend(by_near);
    let boxes: Vec<[i32; 4]> = cand.iter().map(|&n| label_box(&mk[n])).collect();
    p.labels = declutter(&boxes, w, h, MAX_LABELS).into_iter().map(|k| cand[k]).collect();
    p.singles = icons;
    p
}

/// `project` with the checked yaw direction and field of view, for a 16:9 screen.
pub(super) fn project_now(c: &Cam, p: [f32; 3]) -> Option<[f32; 3]> {
    project(c, FLIP.load(Ordering::Relaxed), FOV_H.load(Ordering::Relaxed), 16.0 / 9.0, p)
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn wrap180(a: f32) -> f32 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}

pub(super) fn lerp_cam(a: &Cam, b: &Cam, t: f32) -> Cam {
    let k = ease(t);
    Cam {
        pos: std::array::from_fn(|i| a.pos[i] + (b.pos[i] - a.pos[i]) * k),
        yaw: a.yaw + wrap180(b.yaw - a.yaw) * k,
        pitch: a.pitch + (b.pitch - a.pitch) * k,
        roll: a.roll + wrap180(b.roll - a.roll) * k,
        fov: a.fov + (b.fov - a.fov) * k,
    }
}

/// A camera looking at `p` from behind and above along heading `yaw`.
pub(super) fn looking_at(p: [f32; 3], yaw: f32, back: f32, up: f32) -> Cam {
    let flip = FLIP.load(Ordering::Relaxed);
    let probe = Cam { pos: p, yaw, pitch: 0.0, roll: 0.0, fov: 60.0 };
    let (f, ..) = basis(&probe, flip);
    let pos = [p[0] - f[0] * back, p[1] - f[1] * back, p[2] + up];
    Cam { pos, yaw, pitch: -(up.atan2(back).to_degrees()), roll: 0.0, fov: 60.0 }
}

/// Groups of screen points (pixels) that share a cell `cell` px wide: each group's indices.
pub(super) fn cluster(points: &[[f32; 2]], cell: f32) -> Vec<Vec<usize>> {
    let mut at: HashMap<(i32, i32), usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, p) in points.iter().enumerate() {
        let key = ((p[0] / cell).floor() as i32, (p[1] / cell).floor() as i32);
        match at.get(&key) {
            Some(&g) => groups[g].push(i),
            None => {
                at.insert(key, groups.len());
                groups.push(vec![i]);
            }
        }
    }
    groups
}

// ---------------------------------------------------------------------------------------------
// requests from the worker, the pose for the overlay

pub(super) struct Fly {
    pub preset: Preset,
    pub speed: usize,
    /// Orbit: (target, distance).
    pub orbit: Option<([f32; 3], f32)>,
    /// A flight: (from, to, 0..1).
    pub anim: Option<(Cam, Cam, f32)>,
}

pub(super) static FLY: Mutex<Fly> = Mutex::new(Fly { preset: Preset::Free, speed: 3, orbit: None, anim: None });
/// The camera's pose, last frame (None while not flying).
pub(super) static POSE: Mutex<Option<Cam>> = Mutex::new(None);

pub(super) fn fly() -> std::sync::MutexGuard<'static, Fly> {
    FLY.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) fn pose() -> Option<Cam> {
    *POSE.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) fn engaged() -> bool {
    pose().is_some()
}

/// Fly the camera to a pose.
pub(super) fn fly_to(to: Cam) {
    if let Some(from) = pose() {
        let mut f = fly();
        f.anim = Some((from, to, 0.0));
        if f.preset == Preset::Orbit {
            f.preset = Preset::Free;
            f.orbit = None;
        }
    }
}

/// Fly to look at a point.
pub(super) fn fly_to_point(p: [f32; 3]) {
    let yaw = pose().map_or(0.0, |c| c.yaw);
    fly_to(looking_at(p, yaw, 70.0, 55.0));
}

/// The pose a map opens at: high above and behind `p`.
fn start_pose(p: [f32; 3], yaw: f32) -> Cam {
    looking_at(p, yaw, 150.0, 180.0)
}

/// A preset key (1 top-down, 2 orbit, 3 first-person, 4 free).
pub(super) fn set_preset(p: Preset, target: [f32; 3], player: Option<[f32; 3]>) {
    let Some(c) = pose() else { return };
    let mut f = fly();
    f.preset = p;
    f.orbit = None;
    match p {
        Preset::TopDown => {
            f.anim = Some((c, Cam { pitch: -89.5, roll: 0.0, pos: [c.pos[0], c.pos[1], c.pos[2].max(target[2] + 120.0)], ..c }, 0.0));
        }
        Preset::Orbit => {
            let d = dist3(c.pos, target).clamp(25.0, 2500.0);
            f.orbit = Some((target, d));
        }
        Preset::FirstPerson => {
            let at = player.unwrap_or(target);
            f.speed = 1;
            f.anim = Some((c, Cam { pos: [at[0], at[1], at[2] + 1.7], pitch: 0.0, roll: 0.0, fov: 60.0, ..c }, 0.0));
        }
        Preset::Free => {
            f.anim = Some((c, Cam { roll: 0.0, ..c }, 0.0));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// script thread

struct Eng {
    cam: u64,
    frozen: Vec<[u64; 2]>,
    /// The hold in force: 255 none, else PAUSE's value.
    paused: u8,
    interior: u64,
    frames: u32,
    last: Option<Instant>,
    prev_rot: Option<[f32; 3]>,
    wheel: (bool, bool),
    tries: u32,
}

static ENG: Mutex<Eng> = Mutex::new(Eng { cam: 0, frozen: Vec::new(), paused: 255, interior: 0, frames: 0, last: None, prev_rot: None, wheel: (false, false), tries: 0 });

fn f(x: f32) -> u64 {
    u64::from(x.to_bits())
}

fn fl(r: u64) -> f32 {
    f32::from_bits(r as u32)
}

/// Script-thread frame (worldx::frame).
pub fn frame() {
    let want = OPEN.load(Ordering::Relaxed) && VIEW3D.load(Ordering::Relaxed);
    let mut e = ENG.lock().unwrap_or_else(|p| p.into_inner());
    if !want {
        if e.cam != 0 || e.paused != 255 || !e.frozen.is_empty() {
            restore(&mut e);
        }
        return;
    }
    if e.cam == 0 && !enter(&mut e) {
        return;
    }
    drive(&mut e);
}

fn enter(e: &mut Eng) -> bool {
    let Some(r) = native(crate::scriptthread::PLAYER_PED_ID, &[]) else { return false };
    let ped = [r[0], r[1]];
    let Some(at) = native(GET_ENTITY_COORDS, &[ped[0], ped[1], 0]).map(|r| to_v3(&r)) else { return false };
    let cam = native(CREATE_CAMERA, &[DEFAULT_SCRIPTED_CAMERA, 0]).map_or(0, |r| r[0] & 0xffff_ffff);
    if cam == 0 || cam == 0xffff_ffff {
        crate::log!("altmap: map camera not created, flat map instead");
        VIEW3D.store(false, Ordering::Relaxed);
        bump();
        return false;
    }
    e.cam = cam;
    let veh = native(GET_VEHICLE_PED_IS_USING, &[ped[0], ped[1], 0]).map(|r| [r[0], r[1]]).filter(|v| v[0] != 0);
    e.frozen = std::iter::once(ped).chain(veh).collect();
    for h in &e.frozen {
        native(FREEZE_ENTITY_POSITION, &[h[0], h[1], 1]);
    }
    let yaw = native(GET_GAMEPLAY_CAM_ROT, &[2]).map_or(0.0, |r| to_v3(&r)[2]);
    let c = start_pose(at, if yaw.is_finite() { yaw } else { 0.0 });
    {
        let mut fl = fly();
        fl.preset = Preset::Free;
        fl.orbit = None;
        fl.anim = None;
    }
    *POSE.lock().unwrap_or_else(|p| p.into_inner()) = Some(c);
    apply(cam, &c);
    native(SET_CAM_ACTIVE, &[cam, 1]);
    native(RENDER_SCRIPT_CAMS, &[1, 0, 0, 1, 0, 0]);
    e.frames = 0;
    e.last = None;
    e.prev_rot = None;
    e.tries = 0;
    crate::log!("altmap: map mode, camera {cam:#x} over {at:?}");
    true
}

fn apply(cam: u64, c: &Cam) {
    let p = v3(c.pos);
    native(SET_CAM_COORD, &[cam, p[0], p[1], 0]);
    let r = v3([c.pitch, c.roll, c.yaw]);
    native(SET_CAM_ROT, &[cam, r[0], r[1], 2, 0]);
    native(SET_CAM_FOV, &[cam, f(c.fov)]);
    native(SET_FOCUS_POS_AND_VEL, &[p[0], p[1], 0, 0]);
}

fn hold(e: &mut Eng) {
    let want = PAUSE.load(Ordering::Relaxed);
    if e.paused != want {
        unhold(e);
        if want == 1 {
            native(SET_GAME_PAUSED, &[1]);
        }
        e.paused = want;
    }
    if want == 0 {
        native(SET_TIME_SCALE, &[f(0.0)]);
    }
}

fn unhold(e: &mut Eng) {
    match std::mem::replace(&mut e.paused, 255) {
        0 => {
            native(SET_TIME_SCALE, &[f(1.0)]);
        }
        1 => {
            native(SET_GAME_PAUSED, &[0]);
        }
        _ => {}
    }
}

fn restore(e: &mut Eng) {
    let cam = std::mem::take(&mut e.cam);
    let freecam = crate::toggles::is_on(FREECAM_TOGGLE);
    if cam != 0 {
        if !freecam {
            native(RENDER_SCRIPT_CAMS, &[0, 0, 0, 1, 0, 0]);
        }
        native(SET_CAM_ACTIVE, &[cam, 0]);
        native(DESTROY_CAM, &[cam, 0]);
        if !freecam {
            native(CLEAR_FOCUS, &[]);
        }
    }
    let pinned = std::mem::take(&mut e.interior);
    if pinned != 0 {
        native(UNPIN_INTERIOR, &[pinned]);
    }
    INTERIOR.store(0, Ordering::Relaxed);
    for h in std::mem::take(&mut e.frozen) {
        native(FREEZE_ENTITY_POSITION, &[h[0], h[1], 0]);
    }
    unhold(e);
    *POSE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    clear_held();
    bump();
    crate::log!("altmap: map mode off, game camera back");
}

/// Leave map mode now (before a teleport): from any thread.
pub(super) fn leave() {
    OPEN.store(false, Ordering::Relaxed);
    bump();
    crate::scriptthread::call(|| {
        let mut e = ENG.lock().unwrap_or_else(|p| p.into_inner());
        if e.cam != 0 || e.paused != 255 || !e.frozen.is_empty() {
            restore(&mut e);
        }
    });
}

fn drive(e: &mut Eng) {
    let now = Instant::now();
    let dt = e.last.replace(now).map_or(0.0, |t| (now - t).as_secs_f32()).min(0.1);
    e.frames += 1;
    hold(e);
    for c in BLOCKED {
        native(DISABLE_CONTROL_ACTION, &[0, c, 1]);
    }
    let flip = FLIP.load(Ordering::Relaxed);
    let sgn = if flip { -1.0 } else { 1.0 };
    let unbound = |c: u64| native(GET_CONTROL_UNBOUND_NORMAL, &[0, c]).map_or(0.0, |r| fl(r[0])).clamp(-1.0, 1.0);
    // look: the mouse (unbound look normals), else how far the game's own camera turned
    let (mut dyaw, mut dpitch) = (0.0f32, 0.0f32);
    let (mx, my) = (unbound(LOOK_LR), unbound(LOOK_UD));
    let rot = native(GET_GAMEPLAY_CAM_ROT, &[2]).map(|r| to_v3(&r)).filter(|r| r.iter().all(|v| v.is_finite()));
    if mx.abs() + my.abs() > 1e-4 {
        dyaw += mx * 9.0 * sgn;
        dpitch -= my * 7.0;
    } else if let (Some(r), Some(p)) = (rot, e.prev_rot) {
        dyaw += wrap180(r[2] - p[2]);
        dpitch += r[0] - p[0];
    }
    e.prev_rot = rot;
    // the wheel: speed
    let (up, down) = (unbound(SCROLL_UP) > 0.5, unbound(SCROLL_DOWN) > 0.5);
    {
        let mut fl = fly();
        if up && !e.wheel.0 {
            fl.speed = (fl.speed + 1).min(SPEEDS.len() - 1);
            bump();
        }
        if down && !e.wheel.1 {
            fl.speed = fl.speed.saturating_sub(1);
            bump();
        }
    }
    e.wheel = (up, down);
    let Some(mut c) = pose() else { return };
    let before = c;
    let mut fl = fly();
    let moving = MOVE_OK.load(Ordering::Relaxed);
    let k = |vks: &[u16]| if moving && held(vks) { 1.0f32 } else { 0.0 };
    let fast = if held(&[0x10, 0xa0, 0xa1]) { 4.0 } else { 1.0 };
    let speed = SPEEDS[fl.speed.min(SPEEDS.len() - 1)] * fast * dt;
    let (fwd, side, rise) = (k(&[0x57]) - k(&[0x53]), k(&[0x44]) - k(&[0x41]), k(&[0x45, 0x20]) - k(&[0x51, 0x11, 0xa2, 0xa3]));
    dyaw += (k(&[0x27]) - k(&[0x25])) * 90.0 * dt * sgn;
    dpitch += (k(&[0x26]) - k(&[0x28])) * 70.0 * dt;
    let droll = (k(&[0x43]) - k(&[0x5a])) * 60.0 * dt;
    if let Some((from, to, t)) = fl.anim {
        let t = t + dt / 1.1;
        c = lerp_cam(&from, &to, t);
        fl.anim = (t < 1.0).then_some((from, to, t));
        if (fwd, side, rise) != (0.0, 0.0, 0.0) {
            fl.anim = None;
        }
    } else {
        c.yaw = (c.yaw + dyaw).rem_euclid(360.0);
        c.pitch = (c.pitch + dpitch).clamp(-89.5, 89.5);
        c.roll = wrap180(c.roll + droll);
        match fl.preset {
            Preset::Orbit => {
                if let Some((target, mut d)) = fl.orbit {
                    // A / D go round, W / S in and out, Q / E lower and higher
                    c.yaw = (c.yaw + side * 50.0 * dt * sgn).rem_euclid(360.0);
                    c.pitch = (c.pitch - rise * 40.0 * dt).clamp(-89.0, 10.0);
                    d = (d * (1.0 - fwd * dt * 0.9 * fast)).clamp(8.0, 4000.0);
                    fl.orbit = Some((target, d));
                    let (f3, ..) = basis(&c, flip);
                    c.pos = add(target, f3, -d);
                }
            }
            p => {
                let (f3, r3, _) = basis(&c, flip);
                // top-down and first-person move level; free flight goes where it looks
                let ahead = if p == Preset::Free { f3 } else {
                    let n = f3[0].hypot(f3[1]).max(1e-3);
                    if p == Preset::TopDown {
                        let h = basis(&Cam { pitch: 0.0, roll: 0.0, ..c }, flip).0;
                        [h[0], h[1], 0.0]
                    } else {
                        [f3[0] / n, f3[1] / n, 0.0]
                    }
                };
                let r3 = [r3[0], r3[1], if p == Preset::Free { r3[2] } else { 0.0 }];
                c.pos = add(c.pos, ahead, fwd * speed);
                c.pos = add(c.pos, r3, side * speed);
                c.pos[2] += rise * speed;
            }
        }
    }
    drop(fl);
    if !c.pos.iter().all(|v| v.is_finite()) {
        c = before;
    }
    apply(e.cam, &c);
    if e.frames % 15 == 1 {
        interior(e, c.pos);
    }
    if !CALIBRATED.load(Ordering::Relaxed) && e.frames > 3 && e.tries < 200 {
        e.tries += 1;
        calibrate(&c);
    }
    if c != before {
        *POSE.lock().unwrap_or_else(|p| p.into_inner()) = Some(c);
        bump();
        crate::menu::poke();
    }
}

/// Pins the interior the camera is in, so it streams and shows.
fn interior(e: &mut Eng, p: [f32; 3]) {
    let v = v3(p);
    let id = native(GET_INTERIOR_AT_COORDS, &[v[0], v[1]]).map_or(0, |r| r[0] & 0xffff_ffff);
    if id == e.interior {
        return;
    }
    if e.interior != 0 {
        native(UNPIN_INTERIOR, &[e.interior]);
    }
    if id != 0 {
        native(PIN_INTERIOR_IN_MEMORY, &[id]);
    }
    e.interior = id;
    INTERIOR.store(id, Ordering::Relaxed);
    bump();
}

fn screen_of(p: [f32; 3]) -> Option<[f32; 2]> {
    let v = v3(p);
    let (mut x, mut y) = (0u64, 0u64);
    let ok = native(GET_SCREEN_COORD_FROM_WORLD_COORD, &[v[0], v[1], &raw mut x as u64, &raw mut y as u64])?[0] & 0xff != 0;
    let (x, y) = (fl(x), fl(y));
    (ok && x.is_finite() && y.is_finite()).then_some([x, y])
}

/// Which way the game's yaw turns and whether its field of view is vertical: a point ahead and
/// to the right under each guess, put on screen by the game itself. Needs a yaw that tells the
/// two apart (not facing north or south).
fn calibrate(c: &Cam) {
    if c.yaw.to_radians().sin().abs() < 0.5 || c.roll.abs() > 1.0 {
        return;
    }
    let aspect = 16.0 / 9.0;
    let mut best: Option<(f32, bool, bool)> = None;
    for flip in [false, true] {
        let (f3, r3, u3) = basis(c, flip);
        let p = add(add(add(c.pos, f3, 100.0), r3, 20.0), u3, 12.0);
        let Some(s) = screen_of(p) else { continue };
        for fov_h in [false, true] {
            let Some(m) = project(c, flip, fov_h, aspect, p) else { continue };
            let err = (s[0] - m[0]).abs() + (s[1] - m[1]).abs();
            if best.is_none_or(|b| err < b.0) {
                best = Some((err, flip, fov_h));
            }
        }
    }
    if let Some((err, flip, fov_h)) = best
        && err < 0.08
    {
        FLIP.store(flip, Ordering::Relaxed);
        FOV_H.store(fov_h, Ordering::Relaxed);
        CALIBRATED.store(true, Ordering::Relaxed);
        crate::log!("altmap: projection checked (yaw {}, fov {}, off by {err:.3})", if flip { "turned" } else { "as freecam" }, if fov_h { "horizontal" } else { "vertical" });
    }
}

fn ground_at(x: f32, y: f32, from: f32) -> Option<f32> {
    let at = v3([x, y, from]);
    let (mut z, mut n) = (0u64, [0u64; 4]);
    let hit = native(GROUND_Z, &[at[0], at[1], &raw mut z as u64, n.as_mut_ptr() as u64])?[0] & 0xff != 0;
    let z = fl(z);
    (hit && z.is_finite()).then_some(z)
}

/// Where the camera's centre ray meets the ground or a roof (script thread): marches out, then
/// halves the last step. Inside a building it looks for the floor under the ray instead.
fn ray_hit(from: [f32; 3], dir: [f32; 3]) -> Option<[f32; 3]> {
    let indoor = ground_at(from[0], from[1], 1500.0).is_some_and(|top| top > from[2] + 0.5);
    let at = |t: f32| add(from, dir, t);
    let hit = |p: [f32; 3]| if indoor { ground_at(p[0], p[1], p[2] + 1.0).is_some_and(|z| z >= p[2]) } else { ground_at(p[0], p[1], 1500.0).is_some_and(|z| z >= p[2]) };
    let (max, mut t0, mut t) = (if indoor { 80.0 } else { 4000.0 }, 0.0f32, 1.0f32);
    while t <= max {
        if hit(at(t)) {
            let mut t1 = t;
            for _ in 0..8 {
                let m = (t0 + t1) / 2.0;
                if hit(at(m)) { t1 = m } else { t0 = m }
            }
            let p = at(t1);
            let z = if indoor { ground_at(p[0], p[1], p[2] + 1.0) } else { ground_at(p[0], p[1], 1500.0) };
            return Some([p[0], p[1], z.unwrap_or(p[2])]);
        }
        t0 = t;
        t += if indoor { 0.5 } else { (t * 0.06).clamp(2.0, 60.0) };
    }
    None
}

/// The look-at point of a pose (from the worker): the ground hit, else 300 m ahead.
pub(super) fn look_at(c: Cam) -> ([f32; 3], bool) {
    let (dir, ..) = basis(&c, FLIP.load(Ordering::Relaxed));
    match crate::scriptthread::call(move || ray_hit(c.pos, dir)).flatten() {
        Some(p) => (p, true),
        None => (add(c.pos, dir, 300.0), false),
    }
}

/// Unload: give the game its camera back.
pub fn shutdown() {
    OPEN.store(false, Ordering::Relaxed);
    crate::scriptthread::call(|| {
        let mut e = ENG.lock().unwrap_or_else(|p| p.into_inner());
        if e.cam != 0 || e.paused != 255 || !e.frozen.is_empty() {
            restore(&mut e);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// overlay (see-through, premultiplied)

struct T {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: String,
    c: u32,
    size: f32,
    bold: bool,
    right: bool,
    center: bool,
}

/// Draws texts with GDI, then lays each one's coverage over the picture in its colour with a
/// soft shadow, so text reads on the see-through overlay.
fn draw_texts(px: &mut [u32], w: i32, h: i32, texts: &[T]) {
    if texts.is_empty() {
        return;
    }
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if !bmp.is_null() && !bits.is_null() {
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00ff_ffff);
            let face = wide(crate::lang::font("Segoe UI"));
            let mut fonts: HashMap<(i32, bool), HFONT> = HashMap::new();
            for t in texts {
                let font = *fonts.entry((t.size as i32, t.bold)).or_insert_with(|| {
                    CreateFontW(-(t.size as i32), 0, 0, 0, if t.bold { 700 } else { 500 }, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, ANTIALIASED_QUALITY as u32, 0, face.as_ptr())
                });
                SelectObject(dc, font);
                let s = wide(&t.s);
                let mut r = RECT { left: t.x, top: t.y, right: t.x + t.w, bottom: t.y + t.h };
                DrawTextW(dc, s.as_ptr(), (s.len() - 1) as i32, &mut r, if t.center { DT_CENTER } else if t.right { DT_RIGHT } else { DT_LEFT } | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
            GdiFlush();
            let cov = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
            let at = |x: i32, y: i32| {
                let v = cov[(y * w + x) as usize];
                ((v >> 16 & 0xff).max(v >> 8 & 0xff).max(v & 0xff)) as f32 / 255.0
            };
            for pass in 0..2 {
                for t in texts {
                    for y in t.y.max(0)..(t.y + t.h).min(h) {
                        for x in t.x.max(0)..(t.x + t.w).min(w) {
                            let a = at(x, y);
                            if a <= 0.0 {
                                continue;
                            }
                            if pass == 0 {
                                if x + 1 < w && y + 1 < h {
                                    let i = ((y + 1) * w + x + 1) as usize;
                                    px[i] = brand::over_px(px[i], 0xff00_0000, a * 0.8);
                                }
                            } else {
                                let i = (y * w + x) as usize;
                                px[i] = brand::over_px(px[i], t.c, a * ((t.c >> 24) as f32 / 255.0));
                            }
                        }
                    }
                }
            }
            SelectObject(dc, old);
            for (_, font) in fonts {
                DeleteObject(font);
            }
            DeleteObject(bmp);
        }
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

/// Pin icons, kept: (style colour, kind, radius, done) -> (side, premultiplied pixels).
static ICONS: Mutex<Vec<((u32, u8, i32, bool), Arc<(i32, Vec<u32>)>)>> = Mutex::new(Vec::new());

/// kind 0 circle, 1 square, 2 diamond, 3 triangle, 4 the Altify marker (hidden things).
fn icon(col: u32, kind: u8, r: i32, done: bool) -> Arc<(i32, Vec<u32>)> {
    let key = (col, kind, r, done);
    let mut kept = ICONS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(k) = kept.iter().find(|k| k.0 == key) {
        return k.1.clone();
    }
    let side = r * 2 + 5;
    let mut px = vec![0u32; (side * side) as usize];
    let c = (side / 2) as f32 + 0.5;
    let mut b = Buf { px: &mut px, w: side, h: side };
    if kind == 4 {
        b.mark_in(c, c, r as f32 + 1.5, 0xff1a_0a14, 0xff1a_0a14, 0.85);
        let (c0, c1) = if done { (0xff6a_6470, 0xff4a_4450) } else { (col, brand::MAGENTA) };
        b.mark_in(c, c, r as f32, c0, c1, 1.0);
    } else {
        let inside = |x: f32, y: f32, r: f32| match kind {
            0 => x * x + y * y <= r * r,
            1 => x.abs() <= r * 0.85 && y.abs() <= r * 0.85,
            2 => x.abs() + y.abs() <= r,
            _ => y >= -r && y <= r * 0.8 && 2.0 * x.abs() <= y + r,
        };
        let fill = if done { 0xff4a_5260 } else { col };
        for y in 0..side {
            for x in 0..side {
                let (mut edge, mut body) = (0.0f32, 0.0f32);
                for sy in 0..4 {
                    for sx in 0..4 {
                        let (qx, qy) = (x as f32 + (sx as f32 + 0.5) / 4.0 - c, y as f32 + (sy as f32 + 0.5) / 4.0 - c);
                        if inside(qx, qy, r as f32 + 1.6) {
                            edge += 1.0 / 16.0;
                        }
                        if inside(qx, qy, r as f32) {
                            body += 1.0 / 16.0;
                        }
                    }
                }
                b.over(x, y, 0xff05_0a12, edge * 0.9);
                b.over(x, y, fill, body);
            }
        }
    }
    let out = Arc::new((side, px));
    kept.push((key, out.clone()));
    if kept.len() > 160 {
        kept.remove(0);
    }
    out
}

/// Group rings, kept: (colour, radius px, thickness in tenths of a px) -> sprite. Far pins form
/// hundreds of groups; drawing each ring pixel by pixel cost more than the rest of the picture.
static RINGS: Mutex<Vec<((u32, i32, i32), Arc<(i32, Vec<u32>)>)>> = Mutex::new(Vec::new());

fn ring_sprite(col: u32, r: i32, t: f32) -> Arc<(i32, Vec<u32>)> {
    let key = (col, r, (t * 10.0) as i32);
    let mut kept = RINGS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(k) = kept.iter().find(|k| k.0 == key) {
        return k.1.clone();
    }
    let side = (r + t.ceil() as i32 + 3) * 2 + 1;
    let mut px = vec![0u32; (side * side) as usize];
    let c = side as f32 / 2.0;
    ring(&mut Buf { px: &mut px, w: side, h: side }, c, c, r as f32, t, col, Some(0xd00a_1220));
    let out = Arc::new((side, px));
    kept.push((key, out.clone()));
    if kept.len() > 256 {
        kept.remove(0);
    }
    out
}

/// Group counts, kept: (digits, size px) -> (w, h, premultiplied pixels): one GDI text per
/// number and size, not one per group per picture.
type Sprite = Arc<(i32, i32, Vec<u32>)>;
static NUMBERS: Mutex<Vec<((String, i32), Sprite)>> = Mutex::new(Vec::new());

fn number_sprite(n: &str, size: f32) -> Sprite {
    let key = (n.to_string(), size as i32);
    if let Some(k) = NUMBERS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|k| k.0 == key) {
        return k.1.clone();
    }
    let (sw, sh) = ((size * 0.75 * n.len() as f32) as i32 + 8, (size * 1.6) as i32 + 2);
    let mut px = vec![0u32; (sw * sh) as usize];
    draw_texts(&mut px, sw, sh, &[T { x: 0, y: 0, w: sw, h: sh, s: n.to_string(), c: brand::TEXT, size, bold: true, right: false, center: true }]);
    let out = Arc::new((sw, sh, px));
    let mut kept = NUMBERS.lock().unwrap_or_else(|p| p.into_inner());
    kept.push((key, out.clone()));
    if kept.len() > 256 {
        kept.remove(0);
    }
    out
}

/// A premultiplied sprite over the picture at an opacity.
fn blit(px: &mut [u32], w: i32, h: i32, cx: i32, cy: i32, sprite: &(i32, Vec<u32>), a: f32) {
    let side = sprite.0;
    blit_wh(px, w, h, cx - side / 2, cy - side / 2, side, side, &sprite.1, a);
}

/// A premultiplied `sw` x `sh` sprite over the picture with its top left at (x0, y0).
#[allow(clippy::too_many_arguments)]
fn blit_wh(px: &mut [u32], w: i32, h: i32, x0: i32, y0: i32, sw: i32, sh: i32, sp: &[u32], a: f32) {
    let a8 = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
    if a8 == 0 || sp.len() < (sw * sh).max(0) as usize {
        return;
    }
    let (xs, xe) = ((-x0).max(0), sw.min(w - x0));
    for y in 0..sh {
        let ty = y0 + y;
        if ty < 0 || ty >= h || xs >= xe {
            continue;
        }
        let src = &sp[(y * sw + xs) as usize..(y * sw + xe) as usize];
        let dst = &mut px[(ty * w + x0 + xs) as usize..(ty * w + x0 + xe) as usize];
        for (d, &s) in dst.iter_mut().zip(src) {
            if s >> 24 != 0 {
                *d = brand::blend_pre(*d, s, a8);
            }
        }
    }
}

fn line(b: &mut Buf, a: [f32; 2], c2: [f32; 2], col: u32, t: f32, alpha: f32) {
    let n = ((c2[0] - a[0]).abs().max((c2[1] - a[1]).abs()) as i32).clamp(1, 6000);
    let r = (t / 2.0).max(0.5) as i32;
    for i in 0..=n {
        let k = i as f32 / n as f32;
        let (x, y) = ((a[0] + (c2[0] - a[0]) * k) as i32, (a[1] + (c2[1] - a[1]) * k) as i32);
        for dy in -r..=r {
            for dx in -r..=r {
                b.over(x + dx, y + dy, col, alpha * 0.5);
            }
        }
    }
}

/// Which way on screen (a unit vector, y down) the player faces: heading `hd` (the game's: 0 north,
/// counter-clockwise) 6 m ahead of `me`, projected. None when that is not readable on screen
/// (the camera looks along it, or it is behind).
pub(super) fn screen_heading(c: &Cam, flip: bool, fov_h: bool, aspect: f32, me: [f32; 3], hd: f32) -> Option<[f32; 2]> {
    let d = heading_dir(hd);
    let a = project(c, flip, fov_h, aspect, [me[0], me[1], me[2] + 1.0])?;
    let t = project(c, flip, fov_h, aspect, [me[0] + d[0] * 6.0, me[1] + d[1] * 6.0, me[2] + 1.0])?;
    let (dx, dy) = ((t[0] - a[0]) * aspect, t[1] - a[1]);
    let len = dx.hypot(dy);
    (len > 1e-4 && len.is_finite()).then(|| [dx / len, dy / len])
}

/// A filled triangle just outside a ring of radius `r` at `c`, pointing along `u`.
fn heading_arrow(b: &mut Buf, c: [f32; 2], u: [f32; 2], r: f32, col: u32) {
    let n = [-u[1], u[0]];
    let at = |along: f32, side: f32| [c[0] + u[0] * along + n[0] * side, c[1] + u[1] * along + n[1] * side];
    let (tip, l, rr) = (at(r * 2.6, 0.0), at(r * 1.1, r * 0.8), at(r * 1.1, -r * 0.8));
    tri(b, tip, l, rr, col);
}

/// A filled triangle (anti-aliased edges by 4x4 samples).
fn tri(b: &mut Buf, p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], col: u32) {
    let side = |a: [f32; 2], c: [f32; 2], q: [f32; 2]| (c[0] - a[0]) * (q[1] - a[1]) - (c[1] - a[1]) * (q[0] - a[0]);
    let area = side(p0, p1, p2);
    if area.abs() < 1e-3 {
        return;
    }
    let (x0, x1) = (p0[0].min(p1[0]).min(p2[0]).floor() as i32, p0[0].max(p1[0]).max(p2[0]).ceil() as i32);
    let (y0, y1) = (p0[1].min(p1[1]).min(p2[1]).floor() as i32, p0[1].max(p1[1]).max(p2[1]).ceil() as i32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let mut hit = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let q = [x as f32 + (sx as f32 + 0.5) / 4.0, y as f32 + (sy as f32 + 0.5) / 4.0];
                    let s = [side(p0, p1, q), side(p1, p2, q), side(p2, p0, q)];
                    if s.iter().all(|v| v * area >= 0.0) {
                        hit += 1;
                    }
                }
            }
            if hit > 0 {
                b.over(x, y, col, hit as f32 / 16.0);
            }
        }
    }
}

fn ring(b: &mut Buf, cx: f32, cy: f32, r: f32, t: f32, col: u32, fill: Option<u32>) {
    let o = r + t;
    for y in (cy - o - 1.0) as i32..=(cy + o + 1.0) as i32 {
        for x in (cx - o - 1.0) as i32..=(cx + o + 1.0) as i32 {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if let Some(fc) = fill {
                b.over(x, y, fc, (r - d + 0.5).clamp(0.0, 1.0) * ((fc >> 24) as f32 / 255.0));
            }
            let e = (t / 2.0 + 0.5 - (d - r - t / 2.0).abs()).clamp(0.0, 1.0);
            b.over(x, y, col, e);
        }
    }
}

/// The 3D map's overlay for the whole game window.
pub(super) fn paint(w: i32, h: i32) -> Vec<u32> {
    let d = data();
    let s = st();
    let cam = pose();
    let (preset, speed) = {
        let f = fly();
        (f.preset, f.speed)
    };
    paint_with(&d, &s, cam, preset, speed, w, h)
}

/// `paint` for given data, state and camera (the benchmark paints without the game).
pub(super) fn paint_with(d: &Arc<Data>, s: &St, cam: Option<Cam>, preset: Preset, speed: usize, w: i32, h: i32) -> Vec<u32> {
    let (flip, fov_h) = (FLIP.load(Ordering::Relaxed), FOV_H.load(Ordering::Relaxed));
    let k = (h as f32 / 1080.0).clamp(0.6, 2.5);
    let sz = |v: f32| (v * k) as i32;
    let mut px = vec![0u32; (w * h) as usize];
    let mut texts: Vec<T> = Vec::new();
    // cluster counts, centred
    let mut counts: Vec<T> = Vec::new();
    let mut text = |x: i32, y: i32, tw: i32, th: i32, s: &str, c: u32, size: f32, bold: bool, right: bool| texts.push(T { x, y, w: tw, h: th, s: s.to_string(), c, size: size * k, bold, right, center: false });
    let aspect = w as f32 / h as f32;
    let (head, foot) = (sz(62.0), sz(32.0));
    let left_w = sz(300.0);
    let card_w = sz(380.0);
    // pins: projected (cheap maths, no command per pin), then a level of detail plan
    if let Some(c) = cam {
        let mut mk: Vec<Mk> = Vec::new();
        let (bw, bh) = (w as f32 + 20.0, h as f32 + 20.0);
        for i in 0..d.locs.len() + s.pins.len() {
            let Some((cat, _, p)) = pin_ref(d, s, i) else { continue };
            if !visible_cat(s, cat) {
                continue;
            }
            let Some(q) = project(&c, flip, fov_h, aspect, p) else { continue };
            let (qx, qy) = (q[0] * w as f32, q[1] * h as f32);
            if qx < -20.0 || qy < -20.0 || qx > bw || qy > bh || (lod(q[2]) == Lod::Cull && Some(i) != s.sel) {
                continue;
            }
            mk.push(Mk { i, q: [qx, qy], depth: q[2] });
        }
        let fade = |depth: f32| (1.25 - depth / 5000.0).clamp(0.3, 1.0);
        let radius = |depth: f32| ((10.0 - depth / 700.0).clamp(4.5, 10.0) * k) as i32;
        let label_box = |m: &Mk| {
            let lx = m.q[0] as i32 + radius(m.depth) + sz(6.0);
            [lx, m.q[1] as i32 - sz(10.0), lx + sz(220.0), m.q[1] as i32 + sz(10.0)]
        };
        let pl = plan(&mk, s.sel, sz(30.0) as f32, label_box, w, h);
        let mut b = Buf { px: &mut px, w, h };
        let info = |n: usize| {
            let (cat, name, _) = pin_ref(d, s, mk[n].i).unwrap_or(("", "", [0.0; 3]));
            (cat, name, s.done.contains(&done_key(cat, name)), d.hidden_cats.contains(cat))
        };
        // far dots first, then the groups, then the icons, far to near
        for &n in &pl.dots {
            let (cat, _, done, _) = info(n);
            let col = if done { 0xff4a_5260 } else { style(cat).0 };
            let a = fade(mk[n].depth) * 0.9;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                b.over(mk[n].q[0] as i32 + dx, mk[n].q[1] as i32 + dy, col, a);
            }
        }
        for g in &pl.groups {
            let (mut cx, mut cy) = (0.0, 0.0);
            let mut by_cat: HashMap<&str, usize> = HashMap::new();
            for &n in g {
                cx += mk[n].q[0];
                cy += mk[n].q[1];
                *by_cat.entry(info(n).0).or_default() += 1;
            }
            let (cx, cy) = (cx / g.len() as f32, cy / g.len() as f32);
            let top = by_cat.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map_or("", |e| *e.0);
            let (col, _) = style(top);
            let r = (sz(11.0) as f32 + (g.len() as f32).sqrt() * k).round() as i32;
            let a = fade(mk[g[0]].depth);
            blit(b.px, w, h, cx as i32, cy as i32, &ring_sprite(brand::mix(col, 0xffff_ffff, 0.1) | 0xff00_0000, r, 2.5 * k), a);
            let n = number_sprite(&g.len().to_string(), (12.0 * k).round());
            blit_wh(b.px, w, h, cx as i32 - n.0 / 2, cy as i32 - n.1 / 2, n.0, n.1, &n.2, 1.0);
        }
        for &n in &pl.singles {
            let (cat, _, done, hidden) = info(n);
            let (col, kind) = style(cat);
            let r = radius(mk[n].depth);
            let sp = icon(col, if hidden { 4 } else { kind }, r, done);
            blit(b.px, w, h, mk[n].q[0] as i32, mk[n].q[1] as i32, &sp, fade(mk[n].depth));
            if Some(mk[n].i) == s.sel {
                ring(&mut b, mk[n].q[0], mk[n].q[1], r as f32 + 7.0 * k, 2.5 * k, brand::TEAL, None);
            }
        }
        // labels: the selected pin's first, then the nearest; none over another
        for &n in &pl.labels {
            let (_, name, done, hidden) = info(n);
            let mine = Some(mk[n].i) == s.sel;
            let a = fade(mk[n].depth);
            let [lx, ly, ..] = label_box(&mk[n]);
            let label = format!("{name}  {}", metres(mk[n].depth));
            let lc = if done { brand::DIM } else if hidden { brand::GOLD } else { brand::TEXT };
            text(lx, ly, sz(320.0), sz(20.0), &label, lc & 0x00ff_ffff | ((a * 255.0) as u32) << 24, if mine { 15.0 } else { 13.0 }, mine, false);
        }
        // measure line between the two marked points, cut where it passes behind the camera
        let ms: Vec<[f32; 2]> = s.measure3.iter().filter_map(|p| project(&c, flip, fov_h, aspect, *p)).map(|q| [q[0] * w as f32, q[1] * h as f32]).collect();
        for q in &ms {
            ring(&mut b, q[0], q[1], 5.0 * k, 2.0 * k, brand::VIOLET, Some(0xff8a_5cff));
        }
        if s.measure3.len() == 2
            && let Some((qa, qb)) = project_segment(&c, flip, fov_h, aspect, s.measure3[0], s.measure3[1])
        {
            line(&mut b, [qa[0] * w as f32, qa[1] * h as f32], [qb[0] * w as f32, qb[1] * h as f32], brand::VIOLET, 3.0 * k, 1.0);
        }
        if s.measure3.len() == 2 {
            let (a3, b3) = (s.measure3[0], s.measure3[1]);
            let flat = ((a3[0] - b3[0]).powi(2) + (a3[1] - b3[1]).powi(2)).sqrt();
            let msg = format!("{} {}  ·  {} {}  ·  {} {:+.0} m", tr("Distance"), metres(dist3(a3, b3)), tr("flat"), metres(flat), tr("height"), b3[2] - a3[2]);
            let at = ms.get(1).copied().unwrap_or([w as f32 / 2.0, h as f32 / 2.0]);
            text(at[0] as i32 + sz(12.0), at[1] as i32 + sz(6.0), sz(520.0), sz(24.0), &msg, brand::VIOLET | 0xff00_0000, 16.0, true, false);
        } else if s.measure3.len() == 1 {
            text(w / 2 + sz(16.0), h / 2 + sz(14.0), sz(420.0), sz(22.0), tr("R again marks the second point"), brand::VIOLET, 14.0, true, false);
        }
        // the crosshair: the camera's look-at point
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        let l = 9.0 * k;
        line(&mut b, [cx - l * 2.0, cy], [cx - l * 0.6, cy], 0xffff_ffff, 2.0 * k, 0.9);
        line(&mut b, [cx + l * 0.6, cy], [cx + l * 2.0, cy], 0xffff_ffff, 2.0 * k, 0.9);
        line(&mut b, [cx, cy - l * 2.0], [cx, cy - l * 0.6], 0xffff_ffff, 2.0 * k, 0.9);
        line(&mut b, [cx, cy + l * 0.6], [cx, cy + l * 2.0], 0xffff_ffff, 2.0 * k, 0.9);
        // you, and an arrow the way you face
        if let Some((me, hd)) = s.player
            && let Some(q) = project(&c, flip, fov_h, aspect, [me[0], me[1], me[2] + 1.0])
        {
            let (qx, qy) = (q[0] * w as f32, q[1] * h as f32);
            ring(&mut b, qx, qy, 7.0 * k, 3.0 * k, brand::TEAL, Some(0xc010_3040));
            if let Some(u) = screen_heading(&c, flip, fov_h, aspect, me, hd) {
                heading_arrow(&mut b, [qx, qy], u, 7.0 * k, brand::TEAL);
            }
            text(qx as i32 + sz(16.0), qy as i32 - sz(10.0), sz(200.0), sz(20.0), tr("You"), brand::TEAL, 13.0, true, false);
        }
    } else {
        text(w / 2 - sz(300.0), h / 2 - sz(20.0), sz(600.0), sz(40.0), tr("Starting the map camera..."), brand::TEXT, 18.0, true, false);
    }
    let mut b = Buf { px: &mut px, w, h };
    // header: the banner, the mark and the title
    b.banner(0, 0, w, head, 0.9);
    b.mark(head as f32 * 0.55, head as f32 * 0.47, head as f32 * 0.34);
    let tx = (head as f32 * 1.05) as i32;
    text(tx, sz(6.0), sz(420.0), sz(32.0), brand::MAP_TITLE, brand::TEXT, 27.0, true, false);
    text(tx + sz(2.0), sz(36.0), sz(520.0), sz(20.0), brand::MAP_SUB, brand::TEAL, 14.0, false, false);
    let pos = cam.map_or("-".into(), |c| format!("{:.0}, {:.0}, {:.0}  ·  {:.0}\u{b0}", c.pos[0], c.pos[1], c.pos[2], c.yaw));
    let indoor = if INTERIOR.load(Ordering::Relaxed) != 0 { format!("  ·  {}", tr("interior")) } else { String::new() };
    text(w - sz(720.0), sz(8.0), sz(700.0), sz(24.0), &format!("{}  ·  {:.0} m/s  ·  {}", preset_label(preset), SPEEDS[speed.min(SPEEDS.len() - 1)], pause_label()), brand::TEXT, 15.0, true, true);
    text(w - sz(720.0), sz(34.0), sz(700.0), sz(22.0), &format!("{} {pos}{indoor}", tr("camera")), brand::DIM, 13.0, false, true);
    // left panel: layers by group, counts, progress
    let (lx0, ly0) = (sz(12.0), head + sz(12.0));
    let lh = h - head - foot - sz(24.0);
    b.rect(lx0, ly0, left_w, lh, 0xd810_1828);
    b.rect(lx0, ly0, sz(3.0), lh, if s.mode == Mode::Layers { brand::TEAL } else { brand::EDGE });
    let (lx, lw, row) = (lx0 + sz(14.0), left_w - sz(24.0), sz(26.0));
    text(lx, ly0 + sz(6.0), lw, sz(28.0), tr("Layers"), brand::TEAL, 18.0, true, false);
    text(lx, ly0 + sz(6.0), lw, sz(28.0), if s.mode == Mode::Layers { tr("Enter show / hide") } else { tr("L to edit") }, brand::DIM, 12.0, false, true);
    let rows = layer_rows_kept(&d, &s);
    let fits = ((lh - sz(48.0)) / row).max(1) as usize;
    let first = s.layer_row.saturating_sub(fits.saturating_sub(3)).min(rows.len().saturating_sub(fits));
    for (n, (cat, count, done)) in rows.iter().enumerate().skip(first).take(fits) {
        let y = ly0 + sz(40.0) + (n - first) as i32 * row;
        if s.mode == Mode::Layers && n == s.layer_row {
            b.rect(lx0 + sz(5.0), y, left_w - sz(10.0), row, 0xff1e_3452);
        }
        if cat == GROUP {
            let on = d.hidden_cats.iter().any(|c| visible_cat(&s, c));
            b.mark_in((lx + sz(8.0)) as f32, (y + row / 2) as f32, 8.0 * k, brand::GOLD, brand::MAGENTA, if on { 1.0 } else { 0.4 });
            text(lx + sz(22.0), y, lw - sz(22.0), row, tr("Altify markers"), if on { brand::GOLD } else { brand::DIM }, 14.0, true, false);
            text(lx, y, lw, row, &count.to_string(), brand::DIM, 12.0, false, true);
            continue;
        }
        let on = if cat.is_empty() { s.hidden.is_empty() } else { !s.hidden.contains(cat) };
        if !cat.is_empty() {
            let (col, kind) = style(cat);
            let hidden = d.hidden_cats.contains(cat);
            let sp = icon(col, if hidden { 4 } else { kind }, sz(6.0), false);
            blit(b.px, w, h, lx + sz(8.0) + if hidden { sz(8.0) } else { 0 }, y + row / 2, &sp, if on { 1.0 } else { 0.35 });
        }
        let indent = if d.hidden_cats.contains(cat) { sz(30.0) } else { sz(22.0) };
        let label = if cat.is_empty() { tr("All layers").to_string() } else { cat.clone() };
        text(lx + indent, y, lw - indent - sz(110.0), row, &label, if on { brand::TEXT } else { brand::DIM }, 14.0, s.mode == Mode::Layers && n == s.layer_row, false);
        // progress: done of count
        let (bx, bw) = (lx + lw - sz(100.0), sz(46.0));
        b.rect(bx, y + row / 2 - sz(2.0), bw, sz(4.0), 0xff22_3048);
        if *count > 0 && *done > 0 {
            b.rect(bx, y + row / 2 - sz(2.0), (bw as f32 * *done as f32 / *count as f32) as i32, sz(4.0), brand::TEAL);
        }
        let right = if *done > 0 { format!("{done}/{count}") } else { count.to_string() };
        text(lx + lw - sz(50.0), y, sz(50.0), row, &right, if *done > 0 { brand::TEAL } else { brand::DIM }, 12.0, false, true);
    }
    // right side: search, or the pin card
    let (cx0, cy0) = (w - card_w - sz(12.0), head + sz(12.0));
    let (cx, cw) = (cx0 + sz(16.0), card_w - sz(30.0));
    if s.mode == Mode::Name {
        b.rect(cx0, cy0, card_w, sz(130.0), 0xe010_1828);
        b.rect(cx0, cy0, sz(3.0), sz(130.0), brand::TEAL);
        text(cx, cy0 + sz(8.0), cw, sz(28.0), tr("Pin name"), brand::TEAL, 18.0, true, false);
        b.rect(cx, cy0 + sz(42.0), cw, sz(34.0), 0xff1a_2838);
        text(cx + sz(10.0), cy0 + sz(42.0), cw - sz(20.0), sz(34.0), &format!("{}_", s.edit), brand::TEXT, 16.0, false, false);
        text(cx, cy0 + sz(84.0), cw, sz(22.0), tr("Enter keeps it, Esc leaves it as it was"), brand::DIM, 12.0, false, false);
    } else if s.mode == Mode::Search {
        let ch = h - head - foot - sz(24.0);
        b.rect(cx0, cy0, card_w, ch, 0xe010_1828);
        b.rect(cx0, cy0, sz(3.0), ch, brand::TEAL);
        text(cx, cy0 + sz(8.0), cw, sz(28.0), tr("Search"), brand::TEAL, 18.0, true, false);
        b.rect(cx, cy0 + sz(42.0), cw, sz(34.0), 0xff1a_2838);
        text(cx + sz(10.0), cy0 + sz(42.0), cw - sz(20.0), sz(34.0), &format!("{}_", s.query), brand::TEXT, 16.0, false, false);
        text(cx, cy0 + sz(80.0), cw, sz(22.0), &format!("{} {}", s.results.len(), tr("found")), brand::DIM, 12.0, false, false);
        let first = s.res_row.saturating_sub(12);
        for (n, &i) in s.results.iter().enumerate().skip(first).take(((ch - sz(110.0)) / sz(28.0)).max(1) as usize) {
            let Some((cat, name, _)) = pin(&d, &s, i) else { continue };
            let y = cy0 + sz(106.0) + (n - first) as i32 * sz(28.0);
            if n == s.res_row {
                b.rect(cx0 + sz(5.0), y, card_w - sz(10.0), sz(28.0), 0xff1e_3452);
            }
            let (col, kind) = style(&cat);
            let sp = icon(col, if d.hidden_cats.contains(&cat) { 4 } else { kind }, sz(6.0), false);
            blit(b.px, w, h, cx + sz(8.0), y + sz(14.0), &sp, 1.0);
            text(cx + sz(24.0), y, cw - sz(24.0), sz(28.0), &name, brand::TEXT, 13.0, n == s.res_row, false);
        }
    } else if let Some((cat, name, p)) = s.sel.and_then(|i| pin(&d, &s, i)) {
        let hidden = d.hidden_cats.contains(&cat);
        let full = s.mode == Mode::Card;
        let (rows, mut buttons) = card(&d, &s, s.sel.unwrap_or(usize::MAX), full);
        buttons.insert(buttons.iter().position(|b| b.0 == "M").unwrap_or(buttons.len()), ("F", tr("Fly to pin")));
        let ch = sz(56.0) + if hidden { sz(28.0) } else { 0 } + (rows.len() as i32 + i32::from(full)) * sz(25.0) + if full { sz(8.0) + sz(14.0) + buttons.len() as i32 * sz(35.0) } else { sz(30.0) } + sz(10.0);
        b.rect(cx0, cy0, card_w, ch, 0xe810_1828);
        b.rect(cx0, cy0, sz(3.0), ch, if hidden { brand::GOLD } else { brand::TEAL });
        let (col, kind) = style(&cat);
        let sp = icon(col, if hidden { 4 } else { kind }, sz(9.0), false);
        blit(b.px, w, h, cx + sz(10.0), cy0 + sz(26.0), &sp, 1.0);
        text(cx + sz(28.0), cy0 + sz(8.0), cw - sz(28.0), sz(36.0), &name, brand::TEXT, 18.0, true, false);
        let mut y = cy0 + sz(48.0);
        if hidden {
            // the "hidden" badge: the game's map does not show this
            b.rect(cx, y + sz(3.0), sz(78.0), sz(20.0), brand::GOLD);
            text(cx, y + sz(3.0), sz(78.0), sz(20.0), &format!("  {}", tr("HIDDEN")), 0xff1a_0a14, 12.0, true, false);
            text(cx + sz(88.0), y, cw - sz(88.0), sz(26.0), tr("Altify marker: not on the game's map"), brand::GOLD, 12.0, false, false);
            y += sz(28.0);
        }
        let rows = rows.into_iter().chain(cam.filter(|_| full).map(|c| (tr("From camera"), metres(dist3(c.pos, p)), Tone::Text)));
        for (label, v, tone) in rows {
            let c = match tone {
                Tone::Text => brand::TEXT,
                Tone::Dim => brand::DIM,
                Tone::Layer => col,
                Tone::Gold => brand::GOLD,
            };
            text(cx, y, sz(110.0), sz(24.0), label, brand::DIM, 13.0, false, false);
            text(cx + sz(112.0), y, cw - sz(112.0), sz(24.0), &v, c, 14.0, false, false);
            y += sz(25.0);
        }
        let _ = &name;
        if full {
            y += sz(8.0);
            for (key, what) in buttons.iter() {
                b.rect(cx, y, cw, sz(30.0), 0xff16_2a3a);
                b.rect(cx, y, sz(44.0), sz(30.0), if hidden { brand::GOLD } else { brand::TEAL });
                text(cx, y, sz(44.0), sz(30.0), &format!("  {key}"), 0xff05_1018, 14.0, true, false);
                text(cx + sz(54.0), y, cw - sz(54.0), sz(30.0), what, brand::TEXT, 14.0, true, false);
                y += sz(35.0);
            }
        } else {
            text(cx, y + sz(4.0), cw, sz(22.0), tr("Enter: the full card"), brand::DIM, 12.0, false, false);
        }
    }
    // the legend (K), bottom left beside the layers
    if s.legend {
        let rows = legend_rows(true);
        let (gw, row) = (sz(480.0), sz(24.0));
        let gh = sz(40.0) + (rows.len() as i32 + 1) * row;
        let (gx, gy) = (lx0 + left_w + sz(12.0), h - foot - gh - sz(12.0));
        b.rect(gx, gy, gw, gh, 0xe00a_1220);
        b.rect(gx, gy, sz(3.0), gh, brand::TEAL);
        text(gx + sz(14.0), gy + sz(6.0), gw, sz(26.0), tr("Legend"), brand::TEAL, 16.0, true, false);
        for (n, (sym, what)) in rows.iter().enumerate() {
            let (ix, iy) = (gx + sz(26.0), gy + sz(40.0) + n as i32 * row + row / 2);
            match sym {
                Sym::Shape(_) => {
                    for kind in 0..4u8 {
                        let sp = icon(brand::TEXT, kind, sz(4.0), false);
                        blit(b.px, w, h, ix - sz(12.0) + i32::from(kind) * sz(8.0), iy, &sp, 1.0);
                    }
                }
                Sym::Mark => blit(b.px, w, h, ix, iy, &icon(brand::GOLD, 4, sz(7.0), false), 1.0),
                Sym::Done => blit(b.px, w, h, ix, iy, &icon(brand::TEXT, 0, sz(6.0), true), 1.0),
                Sym::Group => {
                    ring(&mut b, ix as f32, iy as f32, 9.0 * k, 2.0 * k, brand::TEXT, Some(0xd00a_1220));
                    counts.push(T { x: ix - sz(9.0), y: iy - sz(9.0), w: sz(18.0), h: sz(18.0), s: "12".into(), c: brand::TEXT, size: 10.0 * k, bold: true, right: false, center: true });
                }
                Sym::Selected => {
                    blit(b.px, w, h, ix, iy, &icon(brand::TEXT, 0, sz(5.0), false), 1.0);
                    ring(&mut b, ix as f32, iy as f32, 9.0 * k, 2.0 * k, brand::TEAL, None);
                }
                Sym::You => {
                    ring(&mut b, ix as f32 - 3.0 * k, iy as f32 + 3.0 * k, 5.0 * k, 2.0 * k, brand::TEAL, Some(0xc010_3040));
                    heading_arrow(&mut b, [ix as f32 - 3.0 * k, iy as f32 + 3.0 * k], [0.707, -0.707], 5.0 * k, brand::TEAL);
                }
                Sym::Cross => {
                    line(&mut b, [ix as f32 - 9.0 * k, iy as f32], [ix as f32 + 9.0 * k, iy as f32], 0xffff_ffff, 2.0 * k, 0.9);
                    line(&mut b, [ix as f32, iy as f32 - 9.0 * k], [ix as f32, iy as f32 + 9.0 * k], 0xffff_ffff, 2.0 * k, 0.9);
                }
            }
            text(gx + sz(46.0), iy - row / 2, gw - sz(54.0), row, what, brand::TEXT, 13.0, false, false);
        }
        text(gx + sz(14.0), gy + sz(40.0) + rows.len() as i32 * row, gw - sz(20.0), row, tr(LEGEND_KEYS), brand::TEAL, 12.0, false, false);
    }
    // footer: keys, and the credit
    b.rect(0, h - foot, w, foot, 0xd80a_1220);
    b.rect(0, h - foot, w, sz(2.0), brand::EDGE);
    let hint = match s.mode {
        Mode::Search => tr("type to search  ·  Up / Down pick  ·  Enter fly to it  ·  Esc back"),
        Mode::Layers => tr("Up / Down move  ·  Enter / Space show or hide  ·  A show all  ·  N nearest of it  ·  Esc or L back"),
        Mode::Name => tr("type the name  ·  Enter keep  ·  Esc back"),
        _ => tr("WASD move  ·  Q / E down / up  ·  mouse or arrows look  ·  Z / C roll  ·  Shift fast  ·  + / - speed  ·  1 top-down  2 orbit  3 first-person  4 free  ·  Tab pin  ·  N nearest  ·  F fly to  ·  B back to you  ·  X command  ·  P pin  ·  R measure  ·  L layers  ·  / search  ·  K legend  ·  G flat  ·  O pause  ·  Esc exit"),
    };
    text(sz(14.0), h - foot, w - sz(170.0), foot, hint, brand::DIM, 12.0, false, false);
    b.mark((w - sz(104.0)) as f32, (h - foot / 2) as f32, 8.0 * k);
    text(w - sz(92.0), h - foot, sz(84.0), foot, brand::FOOTER, brand::TEAL, 13.0, true, false);
    if let Some((t, _)) = &s.toast {
        b.rect(w / 2 - sz(300.0), head + sz(14.0), sz(600.0), sz(34.0), 0xe80a_1220);
        b.rect(w / 2 - sz(300.0), head + sz(14.0), sz(3.0), sz(34.0), brand::TEAL);
        text(w / 2 - sz(288.0), head + sz(14.0), sz(580.0), sz(34.0), t, brand::TEAL, 15.0, true, false);
    }
    texts.extend(counts);
    draw_texts(&mut px, w, h, &texts);
    px
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn cam(yaw: f32, pitch: f32) -> Cam {
        Cam { pos: [0.0, 0.0, 0.0], yaw, pitch, roll: 0.0, fov: 60.0 }
    }

    #[test]
    fn basis_is_orthonormal_and_points_ahead() {
        for flip in [false, true] {
            for (y, p, r) in [(0.0, 0.0, 0.0), (37.0, -60.0, 0.0), (250.0, 80.0, 30.0)] {
                let c = Cam { roll: r, ..cam(y, p) };
                let (f, rr, u) = basis(&c, flip);
                for v in [f, rr, u] {
                    assert!((dot(v, v) - 1.0).abs() < 1e-4);
                }
                assert!(dot(f, rr).abs() < 1e-4 && dot(f, u).abs() < 1e-4 && dot(rr, u).abs() < 1e-4);
            }
        }
        let (f, r, u) = basis(&cam(0.0, 0.0), false);
        assert!((f[1] - 1.0).abs() < 1e-5 && (r[0] - 1.0).abs() < 1e-5 && (u[2] - 1.0).abs() < 1e-5, "yaw 0 looks north, right is east");
        let (f, ..) = basis(&cam(90.0, 0.0), false);
        assert!(f[0] > 0.99, "freecam's maths: yaw 90 looks east");
        let (f, ..) = basis(&cam(90.0, 0.0), true);
        assert!(f[0] < -0.99, "turned: yaw 90 looks west");
    }

    #[test]
    fn projects_like_a_camera() {
        let c = cam(0.0, 0.0);
        let mid = project(&c, false, false, 16.0 / 9.0, [0.0, 100.0, 0.0]).unwrap();
        assert!((mid[0] - 0.5).abs() < 1e-5 && (mid[1] - 0.5).abs() < 1e-5 && (mid[2] - 100.0).abs() < 1e-3);
        let right_up = project(&c, false, false, 16.0 / 9.0, [10.0, 100.0, 10.0]).unwrap();
        assert!(right_up[0] > 0.5 && right_up[1] < 0.5);
        assert!(project(&c, false, false, 1.0, [0.0, -10.0, 0.0]).is_none(), "behind");
        // at the top edge of a vertical 60 degree view
        let edge = project(&c, false, false, 1.0, [0.0, 100.0, 100.0 * 30f32.to_radians().tan()]).unwrap();
        assert!(edge[1].abs() < 1e-4);
        // straight down: north is up on screen
        let down = cam(0.0, -89.5);
        let north = project(&down, false, false, 1.0, [0.0, 10.0, -100.0]).unwrap();
        assert!(north[1] < 0.5);
    }

    #[test]
    fn a_camera_looking_at_a_point_has_it_in_the_middle() {
        for flip in [false, true] {
            for yaw in [0.0, 33.0, 90.0, 200.0, 359.0] {
                let probe = Cam { pos: [10.0, -20.0, 5.0], yaw, pitch: 0.0, roll: 0.0, fov: 60.0 };
                let (f, ..) = basis(&probe, flip);
                let target = [10.0, -20.0, 5.0];
                // looking_at reads FLIP: build the same pose by hand for both directions
                let (back, up) = (150.0f32, 180.0f32);
                let c = Cam { pos: [target[0] - f[0] * back, target[1] - f[1] * back, target[2] + up], yaw, pitch: -(up.atan2(back).to_degrees()), roll: 0.0, fov: 60.0 };
                let q = project(&c, flip, false, 16.0 / 9.0, target).unwrap();
                assert!((q[0] - 0.5).abs() < 1e-3 && (q[1] - 0.5).abs() < 1e-3, "flip {flip} yaw {yaw}: {q:?}");
                assert!((q[2] - back.hypot(up)).abs() < 0.5);
            }
        }
    }

    #[test]
    fn projection_edges_and_bad_numbers() {
        let c = cam(0.0, 0.0);
        let t = 30f32.to_radians().tan();
        // horizontal field of view: the right edge at x = 1
        let r = project(&c, false, true, 2.0, [100.0 * t, 100.0, 0.0]).unwrap();
        assert!((r[0] - 1.0).abs() < 1e-4 && (r[1] - 0.5).abs() < 1e-4);
        // vertical field of view on a 2:1 screen: the right edge is twice as far out
        let r = project(&c, false, false, 2.0, [200.0 * t, 100.0, 0.0]).unwrap();
        assert!((r[0] - 1.0).abs() < 1e-4);
        // too close to the lens and behind: nothing
        assert!(project(&c, false, false, 1.0, [0.0, 0.2, 0.0]).is_none());
        assert!(project(&c, false, false, 1.0, [0.0, 0.0, 0.0]).is_none());
        // NaN in a pin does not panic and gives nothing usable on screen
        assert!(project(&c, false, false, 1.0, [f32::NAN, 100.0, 0.0]).is_none_or(|q| !q[0].is_finite()));
        assert_eq!(wrap180(-190.0), 170.0);
        let a = cam(10.0, 5.0);
        assert_eq!(lerp_cam(&a, &cam(50.0, -5.0), 0.0), a);
        assert_eq!(lerp_cam(&a, &cam(50.0, -5.0), 7.0).yaw, 50.0, "past the end stays at the end");
    }

    // ---- map mode: the game is always given back ----

    use crate::scriptthread::mock;
    static SERIAL: Mutex<()> = Mutex::new(());

    fn game(id: u64, _: &[u64]) -> Option<[u64; 4]> {
        Some(match id {
            crate::scriptthread::PLAYER_PED_ID => [5, 6, 0, 0],
            GET_ENTITY_COORDS => {
                let v = v3([100.0, 200.0, 30.0]);
                [v[0], v[1], 0, 0]
            }
            CREATE_CAMERA => [7, 0, 0, 0],
            GET_VEHICLE_PED_IS_USING => [0; 4],
            _ => [0; 4],
        })
    }

    fn no_camera(id: u64, a: &[u64]) -> Option<[u64; 4]> {
        if id == CREATE_CAMERA { Some([0; 4]) } else { game(id, a) }
    }

    fn calls_of(calls: &[(u64, Vec<u64>)], id: u64) -> Vec<Vec<u64>> {
        calls.iter().filter(|c| c.0 == id).map(|c| c.1.clone()).collect()
    }

    fn reset() {
        OPEN.store(false, Ordering::Relaxed);
        VIEW3D.store(true, Ordering::Relaxed);
        PAUSE.store(0, Ordering::Relaxed);
        frame();
        *ENG.lock().unwrap_or_else(|p| p.into_inner()) = Eng { cam: 0, frozen: Vec::new(), paused: 255, interior: 0, frames: 0, last: None, prev_rot: None, wheel: (false, false), tries: 0 };
        *POSE.lock().unwrap_or_else(|p| p.into_inner()) = None;
        clear_held();
        mock::take();
    }

    fn engage(pause: u8) {
        reset();
        PAUSE.store(pause, Ordering::Relaxed);
        OPEN.store(true, Ordering::Relaxed);
        frame();
        frame();
        let e = ENG.lock().unwrap();
        assert_eq!(e.cam, 7);
        assert_eq!(e.paused, pause);
        assert_eq!(e.frozen, vec![[5, 6]]);
        drop(e);
        assert!(engaged());
    }

    fn assert_given_back(calls: &[(u64, Vec<u64>)], pause: u8, what: &str) {
        let e = ENG.lock().unwrap();
        assert!(e.cam == 0 && e.paused == 255 && e.frozen.is_empty(), "{what}: still holding");
        drop(e);
        assert!(!engaged(), "{what}: pose kept");
        assert!(calls_of(calls, RENDER_SCRIPT_CAMS).iter().any(|a| a[0] == 0), "{what}: script cameras still render");
        assert_eq!(calls_of(calls, DESTROY_CAM), vec![vec![7, 0]], "{what}");
        assert!(calls_of(calls, FREEZE_ENTITY_POSITION).contains(&vec![5, 6, 0]), "{what}: player still frozen");
        assert!(!calls_of(calls, CLEAR_FOCUS).is_empty(), "{what}: focus not cleared");
        let one = u64::from(1.0f32.to_bits());
        match pause {
            0 => assert_eq!(calls_of(calls, SET_TIME_SCALE).last(), Some(&vec![one]), "{what}: time still stopped"),
            1 => assert_eq!(calls_of(calls, SET_GAME_PAUSED).last(), Some(&vec![0]), "{what}: game still paused"),
            _ => assert!(calls_of(calls, SET_TIME_SCALE).is_empty() && calls_of(calls, SET_GAME_PAUSED).is_empty(), "{what}: touched the clock"),
        }
        // and nothing holds the game again on the next frames
        frame();
        frame();
        let after = mock::take();
        assert!(calls_of(&after, SET_TIME_SCALE).is_empty() && calls_of(&after, SET_GAME_PAUSED).is_empty() && calls_of(&after, CREATE_CAMERA).is_empty(), "{what}: held again");
    }

    #[test]
    fn closing_gives_the_game_back_in_every_way() {
        let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        mock::on(game);
        for pause in 0..3u8 {
            for how in ["esc", "flat", "unload", "teleport"] {
                engage(pause);
                let held = mock::take();
                match pause {
                    0 => assert!(calls_of(&held, SET_TIME_SCALE).contains(&vec![0]), "time stopped while open"),
                    1 => assert!(calls_of(&held, SET_GAME_PAUSED).contains(&vec![1])),
                    _ => {}
                }
                match how {
                    // Esc or the key: the worker clears OPEN, the next frame gives back
                    "esc" => OPEN.store(false, Ordering::Relaxed),
                    // G: the flat map while open
                    "flat" => VIEW3D.store(false, Ordering::Relaxed),
                    // plugin unload: `unloading` runs while the tick still does
                    "unload" => shutdown(),
                    // a teleport from the map
                    _ => leave(),
                }
                frame();
                let calls = mock::take();
                assert_given_back(&calls, pause, &format!("{how} (pause mode {pause})"));
            }
        }
        reset();
        mock::off();
    }

    #[test]
    fn changing_the_hold_while_open_undoes_the_old_one() {
        let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        mock::on(game);
        engage(0);
        mock::take();
        PAUSE.store(1, Ordering::Relaxed);
        frame();
        let calls = mock::take();
        assert_eq!(calls_of(&calls, SET_TIME_SCALE), vec![vec![u64::from(1.0f32.to_bits())]], "time runs again before the pause");
        assert_eq!(calls_of(&calls, SET_GAME_PAUSED), vec![vec![1]]);
        OPEN.store(false, Ordering::Relaxed);
        frame();
        let calls = mock::take();
        assert_eq!(calls_of(&calls, SET_GAME_PAUSED), vec![vec![0]]);
        assert!(calls_of(&calls, SET_TIME_SCALE).is_empty());
        reset();
        mock::off();
    }

    #[test]
    fn no_camera_means_the_flat_map_and_no_hold() {
        let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        mock::on(no_camera);
        reset();
        OPEN.store(true, Ordering::Relaxed);
        frame();
        frame();
        let calls = mock::take();
        assert!(!VIEW3D.load(Ordering::Relaxed), "fell back to the flat map");
        assert!(calls_of(&calls, SET_TIME_SCALE).is_empty() && calls_of(&calls, FREEZE_ENTITY_POSITION).is_empty());
        assert!(!engaged());
        reset();
        mock::off();
    }

    #[test]
    fn held_keys_are_let_go() {
        let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        set_held(0x57, true);
        set_held(0x1ff, true);
        assert!(held(&[0x57]));
        clear_held();
        assert!(!held(&[0x57, 0xff]));
    }

    // ---- projection, clipping, order, labels, level of detail ----

    #[test]
    fn points_behind_and_beside_are_culled() {
        for flip in [false, true] {
            for yaw in [0.0f32, 45.0, 135.0, 270.0] {
                let c = Cam { pos: [10.0, 20.0, 30.0], ..cam(yaw, -20.0) };
                let (f, r, u) = basis(&c, flip);
                let at = |a: f32, b: f32, z: f32| add(add(add(c.pos, f, z), r, a), u, b);
                assert!(project(&c, flip, false, 16.0 / 9.0, at(0.0, 0.0, -5.0)).is_none(), "behind");
                assert!(project(&c, flip, false, 16.0 / 9.0, at(3.0, 2.0, -0.01)).is_none(), "just behind");
                assert!(project(&c, flip, false, 16.0 / 9.0, at(0.0, 0.0, NEAR * 0.9)).is_none(), "inside the near plane");
                let q = project(&c, flip, false, 16.0 / 9.0, at(0.0, 0.0, NEAR * 1.1)).unwrap();
                assert!((q[0] - 0.5).abs() < 1e-3 && (q[1] - 0.5).abs() < 1e-3);
                // far to the side: projected, but off the screen (the painter drops it)
                let side = project(&c, flip, false, 16.0 / 9.0, at(500.0, 0.0, 10.0)).unwrap();
                assert!(side[0] > 1.0);
            }
        }
        assert_eq!(lod(-1.0), Lod::Cull);
        assert_eq!(lod(f32::NAN), Lod::Cull);
    }

    #[test]
    fn segments_are_cut_at_the_near_plane() {
        let c = cam(0.0, 0.0);
        let a = [10.0, 100.0, 0.0];
        // both ahead: as projected
        let (qa, qb) = project_segment(&c, false, false, 1.0, a, [-10.0, 50.0, 5.0]).unwrap();
        assert_eq!(Some(qa), project(&c, false, false, 1.0, a));
        assert!((qb[2] - 50.0).abs() < 1e-3);
        // one behind: that end moves to the near plane, on the same side of the screen as the
        // segment really runs (projecting the end behind would flip it to the other side)
        let behind = [-10.0, -100.0, 0.0];
        assert!(project(&c, false, false, 1.0, behind).is_none());
        let (qa, qb) = project_segment(&c, false, false, 1.0, a, behind).unwrap();
        assert_eq!(Some(qa), project(&c, false, false, 1.0, a));
        assert!((qb[2] - NEAR).abs() < 0.01, "cut at the near plane: {qb:?}");
        // the cut point is where the line meets y = NEAR: x = 10 - 20 * (100 - NEAR) / 200 ~ 0
        assert!((qb[0] - 0.5).abs() < 0.2);
        let (qc, _) = project_segment(&c, false, false, 1.0, behind, a).unwrap();
        assert_eq!(qc, qb, "either way round");
        // both behind: nothing
        assert!(project_segment(&c, false, false, 1.0, behind, [5.0, -3.0, 1.0]).is_none());
    }

    fn mk(i: usize, x: f32, y: f32, depth: f32) -> Mk {
        Mk { i, q: [x, y], depth }
    }

    #[test]
    fn pins_paint_far_to_near() {
        let m = [mk(0, 0.0, 0.0, 10.0), mk(1, 0.0, 0.0, 300.0), mk(2, 0.0, 0.0, 10.0), mk(3, 0.0, 0.0, 50.0)];
        assert_eq!(depth_order(&m), vec![1, 3, 0, 2], "far first; equal depths by index");
        let p = plan(&m, None, 30.0, |m| [m.q[0] as i32, 0, m.q[0] as i32 + 1, 1], 100, 100);
        assert_eq!(p.singles, vec![1, 3, 0, 2]);
    }

    #[test]
    fn labels_do_not_pile_up() {
        // the first box wins; one overlapping it is skipped; one beside it is kept
        let boxes = [[0, 0, 100, 20], [50, 10, 150, 30], [100, 0, 200, 20], [0, 20, 100, 40], [-300, 0, -1, 20], [10, 5, 20, 15]];
        assert_eq!(declutter(&boxes, 1000, 1000, 10), vec![0, 2, 3]);
        assert_eq!(declutter(&boxes, 1000, 1000, 2), vec![0, 2], "at most max");
        // a crowd: whatever is kept, no two boxes overlap
        let crowd: Vec<[i32; 4]> = (0..400).map(|i| {
            let (x, y) = ((i * 37 % 500) as i32, (i * 91 % 300) as i32);
            [x, y, x + 120, y + 20]
        }).collect();
        let kept = declutter(&crowd, 640, 360, 1000);
        for (n, &a) in kept.iter().enumerate() {
            for &b in &kept[n + 1..] {
                let (p, q) = (crowd[a], crowd[b]);
                assert!(!(p[0] < q[2] && q[0] < p[2] && p[1] < q[3] && q[1] < p[3]), "{p:?} {q:?}");
            }
        }
        // in the plan: the selected pin's label first even when far, then the nearest
        let m = [mk(0, 100.0, 100.0, 900.0), mk(1, 105.0, 100.0, 20.0), mk(2, 400.0, 100.0, 30.0), mk(3, 600.0, 100.0, 1500.0)];
        let p = plan(&m, Some(0), 30.0, |m| [m.q[0] as i32, m.q[1] as i32 - 10, m.q[0] as i32 + 100, m.q[1] as i32 + 10], 1000, 1000);
        assert_eq!(p.labels, vec![0, 2], "1 overlaps the selected pin's label; 3 is too far for one");
    }

    #[test]
    fn level_of_detail_by_distance() {
        assert_eq!([lod(10.0), lod(LOD_FULL + 1.0), lod(LOD_ICON + 1.0), lod(LOD_DOT + 1.0)], [Lod::Full, Lod::Icon, Lod::Dot, Lod::Cull]);
        let lbl = |m: &Mk| [m.q[0] as i32, m.q[1] as i32, m.q[0] as i32 + 10, m.q[1] as i32 + 10];
        // near pins stand alone even when crowded; mid ones group; far lone ones are dots
        let mut m: Vec<Mk> = (0..5).map(|i| mk(i, 10.0 + i as f32, 10.0, 100.0)).collect();
        m.extend((5..10).map(|i| mk(i, 200.0 + i as f32, 10.0, 1000.0)));
        m.push(mk(10, 500.0, 10.0, 1000.0));
        m.push(mk(11, 700.0, 10.0, 5000.0));
        m.push(mk(12, 900.0, 10.0, 5000.0));
        let p = plan(&m, None, 30.0, lbl, 1000, 1000);
        assert_eq!(p.groups, vec![vec![5, 6, 7, 8, 9]]);
        let mut singles = p.singles.clone();
        singles.sort();
        assert_eq!(singles, vec![0, 1, 2, 3, 4, 10]);
        assert_eq!(p.dots, vec![11, 12]);
        // the selected pin stands alone wherever it is
        let p = plan(&m, Some(7), 30.0, lbl, 1000, 1000);
        assert!(p.singles.contains(&7) && p.groups.iter().all(|g| !g.contains(&7)));
        // too many icons: the farthest become dots, the selected one stays an icon
        let many: Vec<Mk> = (0..MAX_ICONS + 100).map(|i| mk(i, (i * 40) as f32, 0.0, 10.0 + i as f32 * 0.5)).collect();
        let far = MAX_ICONS + 99;
        let p = plan(&many, Some(far), 30.0, lbl, 100_000, 1000);
        assert_eq!(p.singles.len(), MAX_ICONS);
        assert!(p.singles.contains(&far));
        assert_eq!(p.dots.len(), 100);
        assert!(p.dots.iter().all(|&n| many[n].depth > 10.0 + (MAX_ICONS as f32 - 100.0) * 0.5 - 1.0), "the dots are the far ones");
        assert!(p.labels.len() <= MAX_LABELS);
    }

    /// `n` markers spread over a square `side` m wide around the origin, in eight layers, two of
    /// them Altify markers; the same every run.
    pub(crate) fn markers(n: usize, side: f32) -> Vec<Loc> {
        let mut seed = 0x2545_f491_u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f32 / (1u64 << 53) as f32
        };
        let cats = ["missions", "mission spots", "collectibles", "shops", "events", "landmarks", "event starts", "unidentified"];
        (0..n)
            .map(|i| {
                let cat = cats[i % cats.len()];
                Loc {
                    cat: cat.into(),
                    name: format!("Marker {i} of {cat}"),
                    p: [(rnd() - 0.5) * side, (rnd() - 0.5) * side, rnd() * 60.0],
                    conf: "medium".into(),
                    notes: String::new(),
                    src: String::new(),
                    hidden: matches!(cat, "events" | "event starts"),
                    id: format!("{i:012x}"),
                    cmd: String::new(),
                    interior: false,
                    floor: None,
                    entry: None,
                    tp: true,
                }
            })
            .collect()
    }

    /// The median of nine timed runs after two warm-up runs, in milliseconds.
    pub(crate) fn median_ms(mut f: impl FnMut()) -> f64 {
        f();
        f();
        let mut t: Vec<f64> = (0..9)
            .map(|_| {
                let a = Instant::now();
                f();
                a.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        t.sort_by(f64::total_cmp);
        t[t.len() / 2]
    }

    /// One 3D overlay picture may take this long (it is redrawn at most about 30 times a second
    /// while the camera moves, on the overlay thread, not the game's).
    const PAINT_BUDGET_MS: f64 = 33.0;

    /// The two paint benchmarks run one at a time.
    pub(crate) static BENCH: Mutex<()> = Mutex::new(());

    #[test]
    fn paints_5000_markers_within_budget() {
        let _b = BENCH.lock().unwrap_or_else(|p| p.into_inner());
        let d = Arc::new(data_of(markers(5000, 6000.0), None));
        let mut s = St::empty();
        s.player = Some(([0.0, 0.0, 10.0], 30.0));
        s.sel = Some(42);
        s.mode = Mode::Card;
        s.legend = true;
        let (w, h) = (1920, 1080);
        let views = [
            ("above, looking down at the middle", Cam { pos: [0.0, -1800.0, 900.0], yaw: 0.0, pitch: -30.0, roll: 0.0, fov: 60.0 }),
            ("low, along the ground", Cam { pos: [0.0, -3200.0, 40.0], yaw: 0.0, pitch: -2.0, roll: 0.0, fov: 60.0 }),
            ("top-down from high", Cam { pos: [0.0, 0.0, 4000.0], yaw: 0.0, pitch: -89.5, roll: 0.0, fov: 60.0 }),
        ];
        for (what, c) in views {
            // how many of the 5000 this view has in front of it
            let seen = d.locs.iter().filter(|l| project(&c, false, false, w as f32 / h as f32, l.p).is_some_and(|q| (0.0..=1.0).contains(&q[0]) && (0.0..=1.0).contains(&q[1]))).count();
            let ms = median_ms(|| {
                let px = paint_with(&d, &s, Some(c), Preset::Free, 3, w, h);
                assert_eq!(px.len(), (w * h) as usize);
            });
            println!("3D overlay, 5000 markers ({seen} on screen), {what}, {w}x{h}: {ms:.1} ms (budget {PAINT_BUDGET_MS} ms)");
            assert!(ms < PAINT_BUDGET_MS, "{what}: {ms:.1} ms");
        }
    }

    #[test]
    fn flights_and_groups() {
        let a = cam(350.0, 0.0);
        let b = Cam { pos: [100.0, 0.0, 50.0], ..cam(10.0, -40.0) };
        let m = lerp_cam(&a, &b, 0.5);
        assert!((m.yaw - 360.0).abs() < 1e-3 || m.yaw.abs() < 1e-3, "the short way round: {}", m.yaw);
        assert_eq!(lerp_cam(&a, &b, 1.0).pos, b.pos);
        let l = looking_at([0.0, 0.0, 0.0], 0.0, 70.0, 70.0);
        assert!((l.pitch + 45.0).abs() < 1e-3 && l.pos[1] < 0.0);
        let g = cluster(&[[1.0, 1.0], [5.0, 5.0], [100.0, 1.0], [2.0, 9.0]], 30.0);
        assert_eq!(g, vec![vec![0, 1, 3], vec![2]]);
        assert_eq!(wrap180(270.0), -90.0);
    }
}
