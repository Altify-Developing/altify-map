// Altify M.A.P, a worldsmith-expanded plugin (GPL-3.0-or-later).

//! The worldsmith modules altmap.rs and altmap3d.rs used, rebuilt on the plugin API (ws_api.rs)
//! so the ported map code keeps its `crate::menu::poke()`, `crate::scriptthread::native(..)`
//! and friends. Each answers through the host's table; nothing reaches into worldsmith itself.

use crate::ws_api::{self as api, host};

pub mod locate {
    /// The map code passes a game handle around; with the plugin API the host keeps the real one.
    #[derive(Clone, Copy, Default)]
    pub struct Game {
        pub base: u64,
    }
    pub static GAME: Game = Game { base: 0 };
}

pub mod log {
    use std::path::PathBuf;
    /// A file in the mod's data folder (mods\worldsmith), where worldsmith kept the map's files.
    pub fn beside(name: &str) -> Option<PathBuf> {
        let d = super::host()?.data_dir();
        (!d.as_os_str().is_empty()).then(|| d.join(name))
    }
}

pub mod lang {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// The host is asked again after this long (the menu language may change while playing).
    const FRESH: Duration = Duration::from_secs(2);

    struct Tr {
        at: Option<Instant>,
        /// English -> shown, for the current language.
        by_src: HashMap<&'static str, &'static str>,
        /// Translations leaked once each, so the map code keeps its `&'static str`; bounded by
        /// the map's few dozen strings per language.
        leaked: HashMap<String, &'static str>,
    }

    static CACHE: Mutex<Option<Tr>> = Mutex::new(None);

    /// The menu language's text for an English string. Kept for a moment: the pictures ask for
    /// dozens of strings on every paint, and each question is a call into the host.
    pub fn tr(s: &'static str) -> &'static str {
        let Some(h) = super::host() else { return s };
        {
            let mut c = CACHE.lock().unwrap_or_else(|p| p.into_inner());
            let t = c.get_or_insert_with(|| Tr { at: None, by_src: HashMap::new(), leaked: HashMap::new() });
            if t.at.is_none_or(|a| a.elapsed() > FRESH) {
                t.by_src.clear();
                t.at = Some(Instant::now());
            }
            if let Some(v) = t.by_src.get(s) {
                return v;
            }
        }
        // no lock of ours held while the host answers
        let shown = h.tr(s);
        let mut c = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        let t = c.get_or_insert_with(|| Tr { at: Some(Instant::now()), by_src: HashMap::new(), leaked: HashMap::new() });
        let v: &'static str = if shown == s { s } else { *t.leaked.entry(shown).or_insert_with_key(|t| Box::leak(t.clone().into_boxed_str())) };
        t.by_src.insert(s, v);
        v
    }

    pub fn font(default: &'static str) -> &'static str {
        static FONT: Mutex<Option<(Instant, String, &'static str)>> = Mutex::new(None);
        let Some(h) = super::host() else { return default };
        if let Some((at, _, leaked)) = FONT.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
            && at.elapsed() <= FRESH
        {
            return leaked;
        }
        let f = h.font();
        let mut cur = FONT.lock().unwrap_or_else(|p| p.into_inner());
        let leaked: &'static str = match cur.as_ref() {
            _ if f.is_empty() => default,
            Some((_, name, leaked)) if *name == f => leaked,
            // one leak per font change (a language switch)
            _ => Box::leak(f.clone().into_boxed_str()),
        };
        *cur = Some((Instant::now(), f, leaked));
        leaked
    }
}

pub mod worldx {
    pub fn on_off(on: bool) -> &'static str {
        super::lang::tr(if on { "on" } else { "off" })
    }
}

pub mod actions {
    pub const fn joaat(s: &str) -> u32 {
        crate::ws_api::joaat(s)
    }
}

pub mod menu {
    use crate::ws_api as api;
    /// The map's picture changed.
    pub fn poke() {
        if let Some(h) = super::host() {
            h.request_redraw();
        }
    }
    pub fn is_open() -> bool {
        super::host().is_some_and(|h| h.ui_state() & api::UI_MENU_OPEN != 0)
    }
    /// Whether the worldsmith menu or another plugin owns key `k`.
    pub fn taken(k: u16) -> bool {
        super::host().is_some_and(|h| h.key_taken(u32::from(k)))
    }
}

pub mod chat {
    pub fn typing() -> bool {
        super::host().is_some_and(|h| h.ui_state() & crate::ws_api::UI_CHAT_TYPING != 0)
    }
}

pub mod luaconsole {
    /// Another full-screen overlay (the Lua console plugin) is open.
    pub fn is_open() -> bool {
        super::host().is_some_and(|h| h.ui_state() & crate::ws_api::UI_OTHER_OVERLAY != 0)
    }
}

pub mod toggles {
    /// worldsmith's toggles are not visible to plugins: the map treats its free camera as off.
    pub fn is_on(_t: usize) -> bool {
        false
    }
}

pub mod game {
    use super::locate::Game;
    pub fn player_ped(_g: &Game) -> Result<u64, String> {
        super::host().and_then(|h| h.player()).map(|p| p.ped).filter(|&p| p != 0).ok_or_else(|| "no player".into())
    }
    /// The player's position (the only entity the map asks about).
    pub fn world_position(_ped: u64) -> Option<[f32; 3]> {
        super::host().and_then(|h| h.player()).map(|p| p.pos)
    }
}

pub mod vehx {
    use super::locate::Game;
    pub fn my_vehicle(_g: &Game) -> Option<u64> {
        super::host().and_then(|h| h.player()).map(|p| p.vehicle).filter(|&v| v != 0)
    }
}

pub mod spawn {
    use super::locate::Game;
    pub fn ground_z(_g: &Game, x: f32, y: f32, from_z: f32) -> Option<f32> {
        super::host()?.ground_z(x, y, from_z)
    }
}

pub mod teleports {
    use super::locate::Game;
    pub fn to_point(_g: &Game, p: [f32; 3], _what: &str) -> String {
        super::host().map_or_else(|| "no host".into(), |h| h.teleport(p, false))
    }
}

pub mod tpx {
    use super::locate::Game;
    pub fn tpv(_g: &Game, p: [f32; 3], _what: &str) -> String {
        super::host().map_or_else(|| "no host".into(), |h| h.teleport(p, true))
    }
    /// One chat line run by the trainer (a marker's command), and its reply.
    pub fn chat(line: &str) -> String {
        super::host().map_or_else(|| "no host".into(), |h| h.run_line(crate::ws_api::LINE_CHAT, line))
    }
    /// worldsmith's own `sky` / `skyv` (its tpx.rs stays in the host).
    pub fn sky(_g: &Game, car: bool) -> String {
        super::host().map_or_else(|| "no host".into(), |h| h.run_line(crate::ws_api::LINE_CHAT, if car { "skyv" } else { "sky" }))
    }
}

pub mod scriptthread {
    use std::sync::mpsc;
    use std::sync::{Mutex, atomic::AtomicBool, atomic::Ordering};
    use std::time::Duration;

    pub const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
    const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
    pub use crate::ws_api::{to_v3, v3};

    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());
    /// Set while the host calls our tick (jobs are taken); cleared at unload.
    static TICKING: AtomicBool = AtomicBool::new(false);

    /// Script thread only (the plugin's tick, or a job run from it).
    pub fn native(id: u64, args: &[u64]) -> Option<[u64; 4]> {
        #[cfg(test)]
        if let Some(r) = mock::call(id, args) {
            return r;
        }
        super::host()?.native(id, args).ok()
    }

    /// Tests: natives answered and recorded on this thread, so the map mode's camera and hold
    /// can be checked without a game.
    #[cfg(test)]
    pub mod mock {
        use std::cell::RefCell;
        type Answer = fn(u64, &[u64]) -> Option<[u64; 4]>;
        thread_local! {
            static ON: RefCell<Option<Answer>> = const { RefCell::new(None) };
            static CALLS: RefCell<Vec<(u64, Vec<u64>)>> = const { RefCell::new(Vec::new()) };
        }
        pub fn on(answer: Answer) {
            ON.with(|o| *o.borrow_mut() = Some(answer));
            take();
        }
        pub fn off() {
            ON.with(|o| *o.borrow_mut() = None);
        }
        pub fn take() -> Vec<(u64, Vec<u64>)> {
            CALLS.with(|c| std::mem::take(&mut *c.borrow_mut()))
        }
        pub(super) fn call(id: u64, args: &[u64]) -> Option<Option<[u64; 4]>> {
            let f = ON.with(|o| *o.borrow())?;
            CALLS.with(|c| c.borrow_mut().push((id, args.to_vec())));
            Some(f(id, args))
        }
    }

    pub fn on_script_thread() -> bool {
        super::host().is_some_and(|h| h.on_script_thread())
    }

    /// Runs `f` on the game script thread (the plugin's next tick) and waits up to 5 s for it.
    pub fn call<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
        if on_script_thread() {
            return Some(f());
        }
        if super::host().is_none() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        QUEUE.lock().unwrap_or_else(|p| p.into_inner()).push(Box::new(move || {
            let _ = tx.send(f());
        }));
        let r = rx.recv_timeout(Duration::from_secs(5)).ok();
        if r.is_none() && !TICKING.load(Ordering::Relaxed) {
            QUEUE.lock().unwrap_or_else(|p| p.into_inner()).clear();
        }
        r
    }

    /// The plugin's tick: queued jobs first.
    pub fn drain() {
        TICKING.store(true, Ordering::Relaxed);
        let jobs = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|p| p.into_inner()));
        for j in jobs {
            crate::guard("map job", j);
        }
    }

    pub fn stop() {
        TICKING.store(false, Ordering::Relaxed);
        QUEUE.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// A command on the player (`ent` the player ped) or the vehicle they use (`ent` that vehicle).
    pub fn entity_cmd(_base: u64, ent: u64, id: u64, rest: &[u64]) -> Option<[u64; 4]> {
        let car = super::host().and_then(|h| h.player()).is_some_and(|p| p.vehicle != 0 && p.vehicle == ent);
        let rest = rest.to_vec();
        call(move || {
            let me = native(PLAYER_PED_ID, &[])?;
            let e = if car { native(GET_VEHICLE_PED_IS_USING, &[me[0], me[1]])? } else { me };
            let mut a = vec![e[0], e[1]];
            a.extend(rest);
            native(id, &a)
        })
        .flatten()
    }
}

#[allow(dead_code)]
pub(crate) fn _keep() {
    let _ = api::ABI_VERSION;
}
