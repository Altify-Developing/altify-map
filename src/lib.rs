// Altify M.A.P, a worldsmith-expanded plugin (GPL-3.0-or-later). Built on code from
// "worldsmith by worldsmithh" (altmap.rs, altmap3d.rs, brand.rs): see the README's credits.

//! Altify M.A.P (Multi-layer Atlas & Pathfinder): the F2 map with its 3D map mode and the flat
//! map, layers, search, pins and teleports. Everything goes through the worldsmith plugin API
//! (ws_api.rs); shims.rs gives the ported map code the few worldsmith calls it used.

#![allow(dead_code, clippy::missing_safety_doc)]

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {
        if let Some(h) = $crate::ws_api::host() {
            h.log(&format!($($t)*));
        }
    };
}

pub mod altmap;
pub mod brand;
mod shims;
pub mod ws_api;

pub(crate) use shims::{actions, chat, lang, locate, log, luaconsole, menu, scriptthread, spawn, teleports, toggles, tpx, vehx, worldx};

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use ws_api::*;

/// Panics must not unwind into the host (extern "C"): caught here, logged once per place.
pub(crate) fn guard<R: Default>(what: &'static str, f: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|e| {
        static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
        if !seen.contains(&what) {
            seen.push(what);
            let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            log!("error: {what} panicked (caught): {msg}");
        }
        R::default()
    })
}

static STOP: AtomicBool = AtomicBool::new(false);
static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Sleeps `d` unless the plugin is unloading; false once it is.
pub(crate) fn nap(d: Duration) -> bool {
    let end = std::time::Instant::now() + d;
    while std::time::Instant::now() < end {
        if STOP.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    !STOP.load(Ordering::Relaxed)
}

struct Info(PluginInfo);
unsafe impl Sync for Info {}

static INFO: Info = Info(PluginInfo {
    abi_version: ABI_VERSION,
    size: std::mem::size_of::<PluginInfo>() as u32,
    name: cstr!("Altify M.A.P"),
    version: cstr!(env!("CARGO_PKG_VERSION")),
    description: cstr!("Multi-layer Atlas & Pathfinder: the F2 map, 3D map mode, layers, search, pins, teleports (/map, /mapkey)"),
    shutdown: Some(shutdown),
    unloading: Some(unloading),
});

unsafe extern "C" fn on_tick(_: *mut c_void) {
    guard("map jobs", scriptthread::drain);
    guard("map frame", altmap::frame);
}

/// Key downs the game got while the map was closed (their key ups go to the game too).
static LEDGER: KeyLedger = KeyLedger::new();
static FOCUS: FocusWatch = FocusWatch::new();

unsafe extern "C" fn on_key(_: *mut c_void, vk: u32, down: i32, alt: i32) -> i32 {
    i32::from(guard("map key", || LEDGER.filter(vk, down != 0, || altmap::on_key(vk as u16, down != 0, alt != 0))))
}

unsafe extern "C" fn on_draw(_: *mut c_void, frame: *mut Frame) -> i32 {
    guard("map draw", || {
        let Some(f) = (unsafe { frame.as_mut() }) else { return 0 };
        if f.bits.is_null() || f.width <= 0 || f.height <= 0 {
            return 0;
        }
        let Some((w, h, px)) = altmap::render(f.client_w, f.client_h) else { return 0 };
        i32::from(blit(f, w, h, &px))
    })
}

/// Copies a w x h picture into the middle of the host's frame; false (nothing drawn) when the
/// frame or the picture is not what it says.
fn blit(f: &mut Frame, w: i32, h: i32, px: &[u32]) -> bool {
    if f.bits.is_null() || f.width <= 0 || f.height <= 0 || w <= 0 || h <= 0 || px.len() < w as usize * h as usize {
        return false;
    }
    let (x0, y0) = ((f.width - w) / 2, (f.height - h) / 2);
    let dst = unsafe { std::slice::from_raw_parts_mut(f.bits, (f.width * f.height) as usize) };
    for y in 0..h {
        let ty = y0 + y;
        if ty < 0 || ty >= f.height {
            continue;
        }
        let (sx0, sx1) = ((-x0).max(0), w.min(f.width - x0));
        if sx0 >= sx1 {
            continue;
        }
        let s = (y * w + sx0) as usize..(y * w + sx1) as usize;
        let d = (ty * f.width + x0 + sx0) as usize;
        dst[d..d + s.len()].copy_from_slice(&px[s]);
    }
    true
}

unsafe extern "C" fn on_verb(_: *mut c_void, line: Str, sink: Sink, ctx: *mut c_void) -> i32 {
    let line = unsafe { line.to_string_lossy() };
    guard("map verb", || {
        let (verb, rest) = line.trim().split_once(char::is_whitespace).map_or((line.trim(), ""), |(v, r)| (v, r.trim()));
        let out = match verb.to_ascii_lowercase().as_str() {
            "map" if rest.eq_ignore_ascii_case("reload") => altmap::reload(),
            "map" => match altmap::chat_verb(rest) {
                Some(out) => out,
                None if rest.is_empty() => altmap::toggle(),
                None => format!("unknown /map {rest}: /map help"),
            },
            "mapkey" => {
                match rest {
                    "" | "show" => {}
                    "off" => altmap::cycle_key(false),
                    _ => altmap::cycle_key(true),
                }
                format!("{}: {}", lang::tr("Altify M.A.P key"), altmap::key_label())
            }
            _ => return 0,
        };
        reply(sink, ctx, &out);
        1
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn worldsmith_plugin_init(api: *const Api) -> *const PluginInfo {
    if !install(api, "Altify M.A.P") {
        return std::ptr::null();
    }
    let Some(h) = host() else { return std::ptr::null() };
    STOP.store(false, Ordering::SeqCst);
    h.on_tick(on_tick, std::ptr::null_mut());
    h.on_key(on_key, std::ptr::null_mut());
    h.on_overlay(on_draw, std::ptr::null_mut());
    h.add_verb("map", VERB_CHAT | VERB_DEVCMD, "open or close Altify M.A.P; find, nearest, go, run, layers, layer, hold, view, reload (/map help)", on_verb, std::ptr::null_mut());
    h.add_verb("mapkey", VERB_CHAT | VERB_DEVCMD, "next | off: the Altify M.A.P key", on_verb, std::ptr::null_mut());
    guard("map load", altmap::load);
    h.claim_key(u32::from(altmap::open_key()));
    *WORKER.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::thread::spawn(|| {
        // the locations are read here, not on the overlay thread at the first picture
        guard("map data", altmap::preload);
        while nap(Duration::from_millis(50)) {
            if let Some(h) = host()
                && FOCUS.lost(h.ui_state())
            {
                // key ups are not seen while another window has the keyboard
                LEDGER.clear();
                altmap::let_go();
            }
            guard("map tick", || altmap::tick(&locate::GAME));
        }
    }));
    log!("Altify M.A.P {} on worldsmith {}", env!("CARGO_PKG_VERSION"), h.host_version());
    &INFO.0
}

fn stop_worker() {
    STOP.store(true, Ordering::SeqCst);
    if let Some(t) = WORKER.lock().unwrap_or_else(|p| p.into_inner()).take() {
        let _ = t.join();
    }
}

/// Host unload, while our tick still runs: stop the worker, give the game its camera back.
unsafe extern "C" fn unloading() {
    stop_worker();
    guard("map shutdown", altmap::shutdown);
}

/// Host unload, no callback runs any more.
unsafe extern "C" fn shutdown() {
    stop_worker();
    scriptthread::stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_null_host() {
        assert!(unsafe { worldsmith_plugin_init(std::ptr::null()) }.is_null());
    }

    #[test]
    fn info_matches_this_abi() {
        assert!(compatible(INFO.0.abi_version));
        assert!(INFO.0.unloading.is_some() && INFO.0.shutdown.is_some());
    }

    #[test]
    fn blit_centres_and_clips() {
        let mut bits = vec![0u32; 16];
        let mut f = Frame { hdc: std::ptr::null_mut(), bits: bits.as_mut_ptr(), width: 4, height: 4, client_w: 4, client_h: 4 };
        assert!(blit(&mut f, 2, 2, &[1, 2, 3, 4]));
        assert_eq!(bits, [0, 0, 0, 0, 0, 1, 2, 0, 0, 3, 4, 0, 0, 0, 0, 0]);
        // a picture shorter than it says, a picture larger than the frame, a null frame
        assert!(!blit(&mut f, 2, 2, &[1, 2, 3]));
        let mut small = vec![0u32; 4];
        let mut g = Frame { hdc: std::ptr::null_mut(), bits: small.as_mut_ptr(), width: 2, height: 2, client_w: 2, client_h: 2 };
        assert!(blit(&mut g, 4, 4, &(0..16).collect::<Vec<u32>>()));
        assert_eq!(small, [5, 6, 9, 10]);
        let mut null = Frame { hdc: std::ptr::null_mut(), bits: std::ptr::null_mut(), width: 4, height: 4, client_w: 4, client_h: 4 };
        assert!(!blit(&mut null, 2, 2, &[1, 2, 3, 4]));
        assert_eq!(unsafe { on_draw(std::ptr::null_mut(), &mut null) }, 0);
    }

    #[test]
    fn shims_without_a_host() {
        assert_eq!(lang::tr("Layers"), "Layers");
        assert!(scriptthread::call(|| 1).is_none());
        assert!(shims::game::player_ped(&locate::GAME).is_err());
        assert!(!menu::taken(0x71));
    }
}
