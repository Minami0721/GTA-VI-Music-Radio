//! Controller skip: hold d-pad left (the radio wheel) and press B for Spotify's next song, X to go back (Circle and
//! Square on a DualSense). Read straight from the controller, only while the game window is in front: through XInput
//! (as larp reads it), or, for a DualSense, which is not an XInput device and which vodka reads over HID, from its HID
//! reports (hidpad.rs). link.rs acts on a press only while the game plays our station. `controller_skip = false` in
//! vi_radio.toml turns it off. The game sees the buttons too (with the wheel open X and B do nothing there).

use crate::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::WaitForSingleObject;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

// XINPUT_GAMEPAD wButtons (hidpad.rs reports a DualSense in the same layout)
pub(crate) const DPAD_LEFT: u16 = 0x0004;
pub(crate) const B: u16 = 0x2000;
pub(crate) const X: u16 = 0x4000;
pub(crate) const Y: u16 = 0x8000;
pub(crate) const A: u16 = 0x1000;
pub(crate) const LB: u16 = 0x0100;
pub(crate) const RB: u16 = 0x0200;
/// A press waits this long for link.rs (a busy tick can take a moment); older ones are dropped, never acted on late.
const FRESH: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);
/// An empty controller slot is slow to ask (XInput); empty ones are looked at this often.
const SCAN: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action { Next, Previous, Toggle }

const ACTIONS: [Action; 3] = [Action::Next, Action::Previous, Action::Toggle];

#[derive(Clone, Copy)]
struct Chord<T> { held: T, trigger: T }

fn pad_key(name: &str) -> Option<u16> {
    Some(match name {
        "dpadup" => 1, "dpaddown" => 2, "dpadleft" => DPAD_LEFT, "dpadright" => 8,
        "a" | "cross" => A, "b" | "circle" => B, "x" | "square" => X, "y" | "triangle" => Y,
        "lb" | "l1" => LB, "rb" | "r1" => RB,
        _ => return None,
    })
}

fn key_chord(value: &str) -> Option<Chord<i32>> {
    let (mods, key) = value.rsplit_once('+').map_or(("", value), |(m, k)| (m, k));
    let mut held = 0;
    for modifier in mods.split('+').filter(|s| !s.is_empty()) {
        let bit = match modifier { "ctrl" => 1, "alt" => 2, "shift" => 4, _ => return None };
        if held & bit != 0 { return None; }
        held |= bit;
    }
    let trigger = match key.as_bytes() {
        [c] if c.is_ascii_lowercase() => c.to_ascii_uppercase() as i32,
        [c] if c.is_ascii_digit() => *c as i32,
        _ => match key {
            "space" => 0x20, "left" => 0x25, "up" => 0x26, "right" => 0x27, "down" => 0x28,
            "home" => 0x24, "end" => 0x23, "pageup" => 0x21, "pagedown" => 0x22,
            _ => 0x6f + key.strip_prefix('f')?.parse::<i32>().ok().filter(|n| (1..=24).contains(n))?,
        },
    };
    Some(Chord { held, trigger })
}

fn pad_chord(value: &str) -> Option<Chord<u16>> {
    let (mods, key) = value.rsplit_once('+').map_or(("", value), |(m,k)| (m,k));
    let trigger = pad_key(key)?;
    let mut held = 0;
    for key in mods.split('+').filter(|s| !s.is_empty()) {
        let bit = pad_key(key)?;
        if bit == trigger || held & bit != 0 { return None; }
        held |= bit;
    }
    Some(Chord { held, trigger })
}

fn binding<T>(toml: &str, name: &str, default: &str, parse: fn(&str) -> Option<Chord<T>>) -> Option<Chord<T>> {
    let value = crate::link::toml_value(toml, name);
    let key = value.as_deref().map(|v| v.trim_matches(['"', '\''])).unwrap_or(default);
    if key == "off" { return None; }
    parse(key).or_else(|| {
        log(&format!("input: invalid {name} binding {key:?}; using {default}"));
        parse(default)
    })
}

static STOP: AtomicBool = AtomicBool::new(false);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static PRESSES: Mutex<Vec<(Instant, crate::player::Player, Action)>> = Mutex::new(Vec::new());

/// XINPUT_STATE
#[repr(C)]
#[derive(Default)]
struct State { packet: u32, buttons: u16, lt: u8, rt: u8, lx: i16, ly: i16, rx: i16, ry: i16 }
type GetState = unsafe extern "system" fn(u32, *mut State) -> u32;

fn presses() -> std::sync::MutexGuard<'static, Vec<(Instant, crate::player::Player, Action)>> { PRESSES.lock().unwrap_or_else(|p| p.into_inner()) }

/// The presses waiting for link.rs, oldest first, with when each was made; each is handed out once.
pub fn take() -> Vec<(Instant, crate::player::Player, Action)> {
    presses().drain(..).filter(|(t, _, _)| fresh(*t)).collect()
}

/// A press made at `t` may still be acted on (link.rs checks again right before it skips).
pub fn fresh(t: Instant) -> bool { t.elapsed() < FRESH }

/// A press is waiting (link.rs then ticks at once).
pub fn pending() -> bool { presses().iter().any(|(t, _, _)| fresh(*t)) }

pub fn start() {
    let mut t = match THREAD.lock() { Ok(t) => t, Err(_) => return };
    // an unload has begun (vi_link_stop): nothing new starts (checked under the lock stop() takes)
    if t.is_some() || crate::QUIT.load(Ordering::SeqCst) { return; }
    STOP.store(false, Ordering::SeqCst);
    match std::thread::Builder::new().name("vi_radio pad".into()).spawn(run) {
        Ok(h) => { *t = Some(h); }
        Err(e) => log(&format!("pad: thread spawn failed: {e}")),
    }
}

/// Stop the thread and wait for it (up to 5 s). true = gone.
pub fn stop() -> bool {
    STOP.store(true, Ordering::SeqCst);
    let h = match THREAD.lock() { Ok(mut t) => t.take(), Err(_) => return false };
    let Some(h) = h else { return true };
    use std::os::windows::io::AsRawHandle;
    if unsafe { WaitForSingleObject(h.as_raw_handle() as _, 5000) } != WAIT_OBJECT_0 {
        log("pad: thread did not stop within 5 s");
        if let Ok(mut t) = THREAD.lock() { *t = Some(h); }
        return false;
    }
    let _ = h.join();
    true
}

/// XInput, loaded here (no import of ours, so no load failure where it is missing); run() frees it when it ends.
fn xinput() -> Option<(HMODULE, GetState)> {
    for name in ["xinput1_4.dll", "xinput9_1_0.dll"] {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let m = LoadLibraryW(w.as_ptr());
            if m.is_null() { continue; }
            if let Some(f) = GetProcAddress(m, b"XInputGetState\0".as_ptr()) {
                return Some((m, std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(f)));
            }
            FreeLibrary(m);
        }
    }
    None
}

/// The foreground window belongs to this process (the game), so a press meant for another window is not taken.
fn game_in_front() -> bool {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() { return false; }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        pid == std::process::id()
    }
}

/// The skips a controller's new reading asks for: X / B pressed since the last one (`last`), with d-pad left held.
fn pad_actions(last: u16, now: u16, bindings: [Option<Chord<u16>>; 3]) -> impl Iterator<Item = Action> {
    ACTIONS.into_iter().zip(bindings).filter_map(move |(action, bind)| {
        let bind = bind?;
        (now & bind.held == bind.held && (now & !last) & bind.trigger != 0).then_some(action)
    })
}

/// Queues the skips a new reading asks for (only while the game window is in front).
fn note(events: impl Iterator<Item = Action>, front: bool) {
    if !front { return; }
    let mut events = events.peekable();
    if events.peek().is_none() { return; }
    let player = crate::player::Player::active();
    let mut p = presses();
    p.retain(|(t, _, _)| fresh(*t));
    p.extend(events.map(|action| (Instant::now(), player, action)));
}

fn key_down(key: i32) -> bool { unsafe { GetAsyncKeyState(key) < 0 } }

fn key_actions(keys: &[Option<Chord<i32>>; 3], last: &mut [bool; 3], front: bool) {
    let mods = i32::from(key_down(0x11)) | (i32::from(key_down(0x12)) << 1) | (i32::from(key_down(0x10)) << 2);
    let pressed = std::array::from_fn::<_, 3, _>(|i| keys[i].is_some_and(|bind| key_down(bind.trigger)));
    note((0..3).filter(|&i| pressed[i] && !last[i] && keys[i].is_some_and(|k| mods == k.held)).map(|i| ACTIONS[i]), front);
    *last = pressed;
}

fn run() {
    let toml = std::fs::read_to_string(crate::our_dir().join("vi_radio.toml")).unwrap_or_default();
    let enabled = |k| crate::link::toml_bool(&toml, k).unwrap_or(true);
    let pad = if enabled("controller_skip") {
        [binding(&toml,"pad_next","dpadleft+b",pad_chord), binding(&toml,"pad_previous","dpadleft+x",pad_chord),
         binding(&toml,"pad_pause","dpadleft+y",pad_chord)]
    } else { [None; 3] };
    let keys = if enabled("keyboard_shortcuts") {
        [binding(&toml,"key_next","ctrl+f8",key_chord), binding(&toml,"key_previous","ctrl+f7",key_chord),
         binding(&toml,"key_pause","ctrl+f9",key_chord)]
    } else { [None; 3] };
    let mut keys_last = keys.map(|key| key.is_some_and(|b| key_down(b.trigger)));
    let xi = if pad.iter().any(Option::is_some) { xinput() } else { None };
    if pad.iter().any(Option::is_some) && xi.is_none() { log("pad: XInput unavailable; DualSense HID is enabled"); }
    log("input: keyboard and controller shortcuts loaded from vi_radio.toml");
    let mut last = [0u16; 4];
    let mut connected = [false; 4];
    // a DualSense is not an XInput device and vodka reads it over HID (hidpad.rs); read here only while no XInput pad
    // is connected, or a pad seen both ways would skip twice for one press
    let mut hid: Option<crate::hidpad::Hid> = None;
    let mut hid_last: Option<u16> = None; // None: the first reading is the baseline
    let mut hid_err = String::new();
    let mut next_scan = Instant::now();
    while !STOP.load(Ordering::SeqCst) {
        let scan = Instant::now() >= next_scan;
        if scan { next_scan = Instant::now() + SCAN; }
        let front = game_in_front();
        if keys.iter().any(Option::is_some) { key_actions(&keys, &mut keys_last, front); }
        if let Some((_, get)) = xi {
            for i in 0..4 {
                if !connected[i] && !scan { continue; }
                let mut s = State::default();
                let ok = unsafe { get(i as u32, &mut s) } == 0;
                let now = if ok { s.buttons } else { 0 };
                if ok != connected[i] {
                    log(&format!("pad: controller {} {}", i + 1, if ok { "connected" } else { "gone" }));
                    connected[i] = ok;
                    // the first reading is the baseline: buttons already down then (held through a reconnect, or at
                    // start) are not new presses
                    last[i] = now;
                    continue;
                }
                note(pad_actions(last[i], now, pad), front);
                last[i] = now;
            }
        }
        if connected.iter().any(|&c| c) {
            if hid.take().is_some() { log("pad: an XInput controller is connected; the DualSense is no longer read over HID"); }
        } else if pad.iter().any(Option::is_some) {
            if hid.is_none() && scan {
                match crate::hidpad::Hid::open() {
                    Ok(Some(h)) => { hid = Some(h); hid_last = None; hid_err.clear(); }
                    Ok(None) => hid_err.clear(),
                    Err(e) => if e != hid_err { log(&format!("pad: DualSense found but not readable: {e}")); hid_err = e; },
                }
            }
            if let Some(h) = hid.as_mut() {
                match h.poll() {
                    Ok(Some(now)) => {
                        if let Some(prev) = hid_last { note(pad_actions(prev, now, pad), front); }
                        hid_last = Some(now);
                    }
                    Ok(None) => {}
                    Err(()) => { log("pad: the DualSense is gone"); hid = None; }
                }
            }
        }
        std::thread::sleep(POLL);
    }
    drop(hid); // cancels its pending read and closes the device before the DLL can be unloaded
    if let Some((module, _)) = xi { unsafe { FreeLibrary(module); } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configurable_chords_parse_and_disable() {
        let key = binding("key_pause = \"Shift+Alt+P\"", "key_pause", "ctrl+f9", key_chord).unwrap();
        assert_eq!((key.held, key.trigger), (6, i32::from(b'P')));
        assert!(binding("key_pause = \"off\"", "key_pause", "ctrl+f9", key_chord).is_none());
        let pad = pad_chord("dpadleft+triangle").unwrap();
        assert_eq!((pad.held, pad.trigger), (DPAD_LEFT, Y));
        assert!(pad_chord("x+square").is_none());
    }

    #[test]
    fn x_and_b_skip_only_with_dpad_left_held() {
        let bindings = ["dpadleft+b","dpadleft+x","dpadleft+y"].map(pad_chord);
        let v = |last, now| pad_actions(last, now, bindings).collect::<Vec<_>>();
        assert_eq!(v(0, X), vec![]);                                   // X alone: the game's
        assert_eq!(v(DPAD_LEFT, DPAD_LEFT | X), vec![Action::Previous]);
        assert_eq!(v(DPAD_LEFT, DPAD_LEFT | B), vec![Action::Next]);
        assert_eq!(v(DPAD_LEFT, DPAD_LEFT | Y), vec![Action::Toggle]);
        assert_eq!(v(0, DPAD_LEFT | X), vec![Action::Previous]);             // both in the same poll
        assert_eq!(v(DPAD_LEFT | X, DPAD_LEFT | X), vec![]);           // held: once, not every poll
        assert_eq!(v(X, DPAD_LEFT | X), vec![]);                       // X first, then the wheel: not a new press
        assert_eq!(v(DPAD_LEFT, DPAD_LEFT | X | B), vec![Action::Next, Action::Previous]);
    }
}
