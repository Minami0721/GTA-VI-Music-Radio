//! Step 3: a custom wheel icon. The wheel resolves a row's 64-bit icon key through the asset registry to a texture
//! slot index (`g_tex_mip_slots`, 16-byte entries {texture, refs, flags}) and draws that texture's view (+0x28).
//! Keep the streamed texture in its slot so the runtime can update its mips safely. The wheel may retain the same
//! view, so replace only its descriptor pointer (+0x18) with the descriptor of a separate custom texture.
//! We create our own texture with the title's creation thunk (larp's `tex_create_thunk(owner, desc, 1, 2, placement,
//! bind, 0, clear, 0, 0)`), placed over a buffer of ours holding 256x256 RGBA8 pixels in row-major layout (bind bit 5
//! -> D3D layout word 1 = linear, which larp uploads without detiling). Our row uses The Vault's icon key.
use crate::game::*;
use crate::{log, probe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Memory::{VirtualAlloc2, MemExtendedParameterAddressRequirements,
    MEM_ADDRESS_REQUIREMENTS, MEM_EXTENDED_PARAMETER, MEM_EXTENDED_PARAMETER_0, MEM_EXTENDED_PARAMETER_1,
    MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};

pub const FN_TLS_INIT: usize = 0x55db994;   // sub_1455DB994(): the calling thread's static TLS block
pub const G_TLS_INDEX: usize = 0x6e08b2c;   // u32: the title's static TLS slot
pub const FN_D3D_DESC: usize = 0xc4b010;    // tex_desc_to_d3d_desc_thunk(out[64], desc, bind, 1): writes 64 bytes, see SPARE
pub const FN_CREATE: usize = 0x5204e60;     // tex_create_thunk(owner, desc, cpu, mapping, placement, bind, gpu, clear, packed, existing) -> texture
pub const G_SLOTS: usize = 0x9c3e108;       // g_tex_mip_slots: pointer to the 16-byte slots
pub const VAULT_ICON_KEY: u64 = 0x718dc4e912037335;
pub const W: usize = 256; pub const H: usize = 256; pub const PIXELS: usize = W * H * 4;

/// Desired content: the base station texture or a cover.
pub static TEX: AtomicUsize = AtomicUsize::new(0);
pub static ICON_TEX: AtomicUsize = AtomicUsize::new(0);
// Original descriptor record of the stable view, restored when a song has no artwork.
static ICON_RECORD: AtomicUsize = AtomicUsize::new(0);
// The descriptor record keep() last left in the stable view (steer_view); 0 = the view is not written to again.
static VIEW_RECORD: AtomicUsize = AtomicUsize::new(0);
static WHEEL_VIEW: AtomicUsize = AtomicUsize::new(0);
static WHEEL_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
// Keep the base pixels alive, but create their texture only once the wheel's donor slot is loaded.
static ICON_BUF: AtomicUsize = AtomicUsize::new(0);
pub static SLOT_ENTRY: AtomicUsize = AtomicUsize::new(0);
pub static OLD_TEX: AtomicUsize = AtomicUsize::new(0);
pub static OLD_ROW_ICON: AtomicUsize = AtomicUsize::new(0);
/// Covers (art.rs): each its own pixel buffer and texture, kept for when the cover comes back (the next song of the
/// album). larp reads a texture's pixels when a view is made over them, at the next frame's submission at the latest;
/// once MAX_COVERS are kept, the one shown longest ago gets the new cover's pixels and a new texture over them (its
/// pixels were read MAX_COVERS covers ago, a minute or more). The buffer written is never the one on the wheel.
struct Cover { hash: u64, buf: usize, tex: usize, used: u64 }
struct Art {
    want: Option<Option<(u64, Vec<u8>)>>, // asked for, not shown yet: Some(None) = the Spotify icon
    shown: Option<u64>,                    // the cover on the wheel (None: the Spotify icon)
    covers: Vec<Cover>,
    uses: u64,
    at: Option<Instant>,
}
static ART: Mutex<Art> = Mutex::new(Art { want: None, shown: None, covers: Vec::new(), uses: 0, at: None });
const MAX_COVERS: usize = 32; // 8 MB of pixels
/// Covers go up at most this often.
const ART_EVERY: Duration = Duration::from_millis(250);

// VODKA caches the original descriptor slot used by the wheel. Keep its address and let the
// runtime's normal descriptor-copy method update both the title slot and its host mirror.
const G_DEVICE: usize = 0x8759d00;
const G_VIEW_STRIDE: usize = 0x75e7000;
const DEVICE_COPY_DESCRIPTORS_SIMPLE: usize = 0xc0;
const VODKA_VIEW_TAG: u32 = u32::from_le_bytes(*b"vVIE");
#[repr(C, align(32))]
#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewRecord([u64; 4]);
struct RecordPatch {
    slot: usize,
    original: ViewRecord,
    installed: ViewRecord,
}
static RECORD_PATCH: Mutex<Option<RecordPatch>> = Mutex::new(None);

struct SecondaryIcon {
    key: u64,
    pixels: usize,
    record: usize,
    donor: usize,
    view: usize,
    original: usize,
    patch: Option<RecordPatch>,
}

static SECONDARY: Mutex<Option<SecondaryIcon>> = Mutex::new(None);

#[inline] unsafe fn wq(a: usize, v: usize) { core::ptr::write_unaligned(a as *mut usize, v) }

/// Read-only readiness check (start-up from Larp\mods\): the texture slot table exists.
pub unsafe fn ready(image: usize) -> bool { rq(image + G_SLOTS) != 0 }

/// larp's `tls_ready`: the title's TLS block for this thread, made if its byte +8 is still 0.
unsafe fn tls_ready(image: usize) {
    // once per thread: the check below does not always see the block init made, and init must not run on every keep()
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) { return; }
    let array: usize;
    std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags));
    let block = rq(array + 8 * rd(image + G_TLS_INDEX) as usize);
    if block == 0 || rb(block + 8) == 0 {
        let init: unsafe extern "system" fn() -> usize = std::mem::transmute(image + FN_TLS_INIT);
        let b = init(); log(&format!("icon: tls_init -> {b:#x} (block was {block:#x})"));
    }
}

/// Some renderer paths encode the GPU address in 40 bits. Normal Windows allocations
/// can be above that limit, even though they are valid CPU pointers.
fn alloc_pixels() -> usize {
    let mut range = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: 0x1_0000_0000usize as _,
        HighestEndingAddress: ((1usize << 40) - 1) as _,
        Alignment: 0,
    };
    let mut parameter = MEM_EXTENDED_PARAMETER {
        Anonymous1: MEM_EXTENDED_PARAMETER_0 { _bitfield: MemExtendedParameterAddressRequirements as u64 },
        Anonymous2: MEM_EXTENDED_PARAMETER_1 { Pointer: (&mut range as *mut MEM_ADDRESS_REQUIREMENTS).cast() },
    };
    unsafe {
        VirtualAlloc2(windows_sys::Win32::System::Threading::GetCurrentProcess(), std::ptr::null(), PIXELS,
            MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE, &mut parameter, 1) as usize
    }
}

/// Slot index for an icon key: the registry's packed value, high 16 bits.
unsafe fn slot_index(image: usize, key: u64) -> Option<usize> {
    let lookup: unsafe extern "system" fn(u64) -> usize = std::mem::transmute(image + probe::FN_LOOKUP);
    let slot = lookup(key); if slot == 0 { return None; }
    let v = rq(slot); Some(v >> 48)
}

/// The Vault icon's slot entry, once the game has given that icon a slot holding a texture. The game streams the icon
/// in when a wheel row with its key is first shown (our row, after install): until then the key's slot index is 0.
unsafe fn vault_entry(image: usize) -> Option<usize> {
    icon_entry(image, VAULT_ICON_KEY)
}

unsafe fn icon_entry(image: usize, key: u64) -> Option<usize> {
    let idx = slot_index(image, key)?;
    let slots = rq(image + G_SLOTS);
    if idx == 0 || slots == 0 { return None; }
    let e = slots + 16 * idx;
    if rq(e) == 0 { None } else { Some(e) }
}

/// rage_tex_desc: The Vault icon's class description with the format changed to R8G8B8A8_UNORM (0x1c) and the swizzle
/// byte (+8) zeroed: tex_desc_to_d3d_desc then writes layout word 0x100 (swizzle 0), larp's linear layout (rows aligned
/// to 256 bytes: our 1024-byte rows as they are). A nonzero swizzle gives 0x100|swizzle, tiled.
const DESC: [u8; 16] = [0x00, 0x01, 0x00, 0x01, 0x01, 0x00, 0x01, 0x1c, 0x00, 0x00, 0x01, 0x00, 0x40, 0x00, 0x00, 0x00];
const BIND: u64 = 8; // shader resource, as the mip sites pass it

/// Every buffer handed to title code is this big and zeroed past what it is known to use, so a title function that
/// reads or writes further than that stays inside it. tex_desc_to_d3d_desc writes 64 bytes (its last store is a zero
/// qword at +0x38), not the 56 this DLL gave it up to v0.3.0: the 8 bytes past the end zeroed whatever the compiler
/// put next on the stack. The rustc 1.93 builds put nothing that mattered there; the rustc 1.100 release build put our
/// wheel row there, and read address 0x8 a few lines later (the v0.3.0 crash as the game world loads, issue #1).
const SPARE: usize = 256;

/// The title wrote into the spare part of a buffer (past `used` bytes, all zeros before): logged once per call site.
fn spare_used(what: &str, buf: &[u8], used: usize) {
    if let Some(i) = buf[used..].iter().position(|&b| b != 0) {
        log(&format!("icon: {what} has bytes written past its first {used} (at +{:#x}); kept inside the spare room", used + i));
    }
}

/// A texture of ours over `buf` (PIXELS bytes, filled before: the view's creation is when larp reads them). 0 = failed.
unsafe fn create_over(image: usize, buf: usize, key: u64) -> usize {
    let mut desc = [0u8; SPARE];
    desc[..DESC.len()].copy_from_slice(&DESC);
    let mut placement = [0u8; SPARE];
    placement[0x10..0x18].copy_from_slice(&(buf as u64).to_le_bytes());
    placement[0x18..0x20].copy_from_slice(&(PIXELS as u64).to_le_bytes());
    let mut clear = [0u8; SPARE];
    let create: unsafe extern "system" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64 = std::mem::transmute(image + FN_CREATE);
    let t = create(key, desc.as_mut_ptr() as u64, 1, 2, placement.as_mut_ptr() as u64, BIND, 0,
                   clear.as_mut_ptr() as u64, 0, 0) as usize;
    // once: what the title does with them is the same for every texture
    static CHECKED: std::sync::Once = std::sync::Once::new();
    CHECKED.call_once(|| { spare_used("desc", &desc, DESC.len()); spare_used("placement", &placement, 48); spare_used("clear", &clear, 16); });
    t
}

/// The game's draw path (image+0x3a0c3) reads texture+0x28 -> view+0x18 -> descriptor record.
unsafe fn view_record(texture: usize) -> usize {
    if texture == 0 { return 0; }
    let view = rq(texture + 0x28);
    if view == 0 { 0 } else { rq(view + 0x18) }
}

unsafe fn read_record(at: usize) -> Option<ViewRecord> {
    if !probe::readable(at, std::mem::size_of::<ViewRecord>()) || rd(at) != VODKA_VIEW_TAG { return None; }
    Some(std::ptr::read_unaligned(at as *const ViewRecord))
}

unsafe fn copy_record(image: usize, from: *const ViewRecord, to: usize) -> bool {
    if rd(image + G_VIEW_STRIDE) as usize != std::mem::size_of::<ViewRecord>() { return false; }
    let device = rq(image + G_DEVICE);
    if !probe::readable(device, 8) { return false; }
    let copy_slot = rq(device) + DEVICE_COPY_DESCRIPTORS_SIMPLE;
    if !probe::readable(copy_slot, 8) { return false; }
    let target = rq(copy_slot);
    if !probe::readable(target, 1) { return false; }
    let copy: unsafe extern "system" fn(usize, u32, usize, usize, u32) = std::mem::transmute(target);
    copy(device, 1, to, from as usize, 0); // CBV/SRV/UAV heap
    true
}

unsafe fn copy_wheel_record(image: usize, slot: usize, source: usize) -> bool {
    let Ok(mut patch) = RECORD_PATCH.lock() else { return false; };
    apply_record(image, slot, source, &mut patch)
}

unsafe fn apply_record(image: usize, slot: usize, source: usize, patch: &mut Option<RecordPatch>) -> bool {
    let (Some(current), Some(wanted)) = (read_record(slot), read_record(source)) else { return false; };
    if current == wanted { return true; }
    let original = match patch.as_ref() {
        Some(p) if p.slot == slot && p.installed == current => p.original,
        _ => current,
    };
    if !copy_record(image, source as *const ViewRecord, slot) || read_record(slot) != Some(wanted) { return false; }
    log(&format!("icon: copied custom descriptor {source:#x} into wheel slot {slot:#x}"));
    *patch = Some(RecordPatch { slot, original, installed: wanted });
    true
}

unsafe fn restore_wheel_record(image: usize, slot: usize) {
    let Ok(mut patch) = RECORD_PATCH.try_lock() else { return; };
    restore_record(image, slot, &mut patch);
}

unsafe fn restore_record(image: usize, slot: usize, patch: &mut Option<RecordPatch>) {
    let Some(p) = patch.take() else { return; };
    if p.slot == slot && read_record(slot) == Some(p.installed) {
        copy_record(image, &p.original, slot);
    }
}

unsafe fn install_secondary() {
    let key = crate::setup::SECOND_ICON.load(Ordering::Acquire);
    if key == 0 { return; }
    let Ok(mut icon) = SECONDARY.lock() else { return; };
    if icon.is_some() { return; }
    let pixels = alloc_pixels();
    if pixels == 0 { return; }
    let data = include_bytes!("../../assets/netease.rgba");
    std::ptr::copy_nonoverlapping(data.as_ptr(), pixels as *mut u8, PIXELS);
    *icon = Some(SecondaryIcon { key, pixels, record: 0, donor: 0, view: 0, original: 0, patch: None });
}

unsafe fn keep_secondary(image: usize) {
    let Ok(mut state) = SECONDARY.lock() else { return; };
    let Some(icon) = state.as_mut() else { return; };
    let entry = icon_entry(image, icon.key);
    let donor = entry.map_or(0, |e| rq(e));
    let view = if probe::readable(donor, 0x30) { rq(donor + 0x28) } else { 0 };
    if donor != icon.donor || view != icon.view {
        icon.donor = donor;
        icon.view = view;
        icon.original = 0;
        icon.record = 0;
        icon.patch = None;
    }
    if !probe::readable(view, 0x20) { return; }
    let slot = rq(view + 0x18);
    if slot == 0 || (icon.record != 0 && slot == icon.record) { return; }
    if icon.record == 0 {
        tls_ready(image);
        let texture = create_over(image, icon.pixels, icon.key);
        icon.record = view_record(texture);
        if icon.record == 0 { return; }
    }
    let initial = icon.original == 0;
    if apply_record(image, slot, icon.record, &mut icon.patch) || steer_view(view, slot, icon.record) == icon.record {
        icon.original = slot;
        if initial {
            let radio = radio_object(image);
            if radio != 0 { set_changed(radio); }
            log(&format!("icon: NetEase Music logo installed in wheel slot {slot:#x}"));
        }
    }
}

unsafe fn remove_secondary(image: usize) {
    let Ok(mut state) = SECONDARY.try_lock() else { return; };
    let Some(mut icon) = state.take() else { return; };
    if icon_entry(image, icon.key).is_some_and(|entry| rq(entry) == icon.donor)
        && probe::readable(icon.donor, 0x30) && rq(icon.donor + 0x28) == icon.view && probe::readable(icon.view, 0x20) {
        restore_record(image, icon.original, &mut icon.patch);
        steer_view(icon.view, icon.record, icon.original);
    }
}

/// Change only the descriptor we observed. A streaming update can change it on another thread.
unsafe fn steer_view(view: usize, left: usize, record: usize) -> usize {
    if left == 0 || view == 0 || !view.is_multiple_of(std::mem::align_of::<AtomicUsize>()) { return 0; }
    let slot = AtomicUsize::from_ptr((view + 0x18) as *mut usize);
    if record == 0 || record == left {
        return if slot.load(Ordering::Acquire) == left { left } else { 0 };
    }
    if slot.compare_exchange(left, record, Ordering::AcqRel, Ordering::Acquire).is_ok() { record } else { 0 }
}

/// art.rs: show this cover (`hash` of its pixels; 256x256 RGBA8, PIXELS bytes) on the wheel, or the Spotify icon again
/// (None). keep() does it.
pub fn show_art(cover: Option<(u64, Vec<u8>)>) {
    if cover.as_ref().is_some_and(|(_, p)| p.len() != PIXELS) { return; }
    if let Ok(mut a) = ART.lock() { a.want = Some(cover); }
}

/// What the wheel shows or is about to: the hash of a cover, or None for the Spotify icon. A cover that could not be
/// made is not shown, so art.rs asks for it again at its next read.
pub fn art_target() -> Option<u64> {
    let Ok(a) = ART.lock() else { return None };
    match &a.want { Some(w) => w.as_ref().map(|(h, _)| *h), None => a.shown }
}

/// The cover art.rs asked for, made into a texture keep() then puts in the slot (on keep()'s thread, as the install).
unsafe fn art(image: usize) {
    let icon = ICON_TEX.load(Ordering::SeqCst); if icon == 0 { return; }
    let Ok(mut a) = ART.lock() else { return };
    if a.at.is_some_and(|t| t.elapsed() < ART_EVERY) { return; }
    let Some(want) = a.want.take() else { return };
    a.at = Some(Instant::now());
    let Some((hash, px)) = want else {
        a.shown = None;
        if TEX.swap(icon, Ordering::SeqCst) != icon { log("icon: no cover: restored the station icon"); }
        return;
    };
    a.uses += 1;
    let now = a.uses;
    // a cover kept from before: its texture as it is
    if let Some(c) = a.covers.iter_mut().find(|c| c.tex != 0 && c.hash == hash) {
        c.used = now;
        let t = c.tex;
        a.shown = Some(hash);
        TEX.store(t, Ordering::SeqCst);
        log(&format!("icon: cover -> texture {t:#x} (kept)"));
        return;
    }
    let shown = TEX.load(Ordering::SeqCst);
    // a buffer without a texture first (a failed creation, or forget_textures)
    let slot = if let Some(i) = a.covers.iter().position(|c| c.tex == 0) {
        i
    } else if a.covers.len() < MAX_COVERS {
        let buf = alloc_pixels();
        if buf == 0 { log("icon: no memory for a cover"); return; }
        a.covers.push(Cover { hash: 0, buf, tex: 0, used: 0 });
        a.covers.len() - 1
    } else {
        // the one shown longest ago, never the one on the wheel
        match a.covers.iter().enumerate().filter(|(_, c)| c.tex != shown).min_by_key(|(_, c)| c.used) {
            Some((i, _)) => i,
            None => return,
        }
    };
    let c = &mut a.covers[slot];
    // the slot's old cover goes (a failed creation below leaves the slot empty, never with pixels it does not show)
    c.hash = 0; c.tex = 0;
    std::ptr::copy_nonoverlapping(px.as_ptr(), c.buf as *mut u8, PIXELS);
    let t = create_over(image, c.buf, VAULT_ICON_KEY);
    if t == 0 || view_record(t) == 0 { log("icon: cover texture/view not ready; not cached, the wheel keeps what it shows"); return; }
    *c = Cover { hash, buf: c.buf, tex: t, used: now };
    a.shown = Some(hash);
    TEX.store(t, Ordering::SeqCst);
    log(&format!("icon: cover -> texture {t:#x} (buffer {slot})"));
}

/// The game let go of the texture we put in The Vault's slot: it released the slot (loading a save from the pause
/// menu does), gave the icon another slot, or put a texture of its own back. The slot's texture was ours, and it may
/// be freed by now, with the view we point at covers. In the logs of the save-load crash that view changed under us as
/// the slot was released, and the game went down a second or two after the old texture went into the new slot. So
/// nothing made before is used again: our textures are forgotten (their pixel buffers are ours and stay, for the next
/// ones), the cover on the wheel is asked for again from its buffer, and keep() makes a new texture once the icon is
/// loaded again. Textures the game did not free stay made and unused (a few, each over a buffer of ours).
unsafe fn forget_textures() {
    SLOT_ENTRY.store(0, Ordering::SeqCst);
    ICON_TEX.store(0, Ordering::SeqCst);
    TEX.store(0, Ordering::SeqCst);
    ICON_RECORD.store(0, Ordering::SeqCst);
    VIEW_RECORD.store(0, Ordering::SeqCst);
    WHEEL_VIEW.store(0, Ordering::SeqCst);
    WHEEL_ORIGINAL.store(0, Ordering::SeqCst);
    OLD_TEX.store(0, Ordering::SeqCst);
    if let Ok(mut p) = RECORD_PATCH.lock() { *p = None; }
    let Ok(mut a) = ART.lock() else { return };
    // art.rs reads a song's cover only in its first seconds: the one on the wheel goes up again over the new texture
    if a.want.is_none() {
        let mut again = None;
        if let Some(c) = a.covers.iter().find(|c| c.tex != 0 && Some(c.hash) == a.shown) {
            let mut px = vec![0u8; PIXELS];
            std::ptr::copy_nonoverlapping(c.buf as *const u8, px.as_mut_ptr(), PIXELS);
            again = Some((c.hash, px));
        }
        if again.is_some() { a.want = Some(again); }
    }
    a.shown = None;
    for c in a.covers.iter_mut() { c.hash = 0; c.tex = 0; }
}

/// How the game let go of our texture, if it did: `published` is the slot entry keep() put `icon` in (0: none yet),
/// `entry` The Vault's slot entry now and the texture in it.
fn let_go(published: usize, entry: Option<(usize, usize)>, donor: usize) -> Option<String> {
    if published == 0 { return None; }
    match entry {
        None => Some("The Vault's slot was released".to_string()),
        Some((ne, _)) if ne != published => Some(format!("The Vault's icon moved to slot entry {ne:#x}")),
        Some((ne, cur)) if cur != donor => Some(format!("the game put texture {cur:#x} in slot entry {ne:#x}")),
        Some(_) => None,
    }
}

/// Keep our texture in The Vault's slot (lib.rs calls this a few times a second): swap it in once the game has
/// streamed the icon in; once the game lets go of it (forget_textures), a new one when the icon is loaded again.
pub unsafe fn keep(image: usize) {
    keep_secondary(image);
    if ICON_BUF.load(Ordering::SeqCst) == 0 { return; }
    tls_ready(image);
    // checked before anything goes through our texture, which may be freed once the game has let go of it
    let entry = vault_entry(image).map(|ne| (ne, rq(ne)));
    let e = SLOT_ENTRY.load(Ordering::SeqCst);
    if let Some(why) = let_go(e, entry, OLD_TEX.load(Ordering::SeqCst)) {
        forget_textures();
        log(&format!("icon: {why}; a new texture goes in once the icon is loaded again"));
        return;
    }
    let Some((ne, cur)) = entry else { return };
    if !probe::readable(cur, 0x30) { return; }
    let view = rq(cur + 0x28);
    if !probe::readable(view, 0x20) { return; }
    let donor_record = rq(view + 0x18);
    if donor_record == 0 { return; }
    let left = VIEW_RECORD.load(Ordering::SeqCst);
    if e != 0 && (WHEEL_VIEW.load(Ordering::SeqCst) != view || donor_record != left) {
        forget_textures();
        log("icon: the donor view changed; rebinding on the next frame");
        return;
    }
    if ICON_TEX.load(Ordering::SeqCst) == 0 {
        // A non-null texture from startup need not be usable when the wheel starts streaming. Create it at the
        // same point we can actually publish it, after the game's original slot has finished loading.
        let buf = ICON_BUF.load(Ordering::SeqCst);
        let t = create_over(image, buf, VAULT_ICON_KEY);
        if t == 0 { log("icon: texture creation failed after the wheel loaded; disabling icon"); ICON_BUF.store(0, Ordering::SeqCst); return; }
        let record = view_record(t);
        if record == 0 { log("icon: base texture view not ready; disabling icon"); ICON_BUF.store(0, Ordering::SeqCst); return; }
        ICON_RECORD.store(record, Ordering::SeqCst);
        ICON_TEX.store(t, Ordering::SeqCst);
        TEX.store(t, Ordering::SeqCst);
        // Publish the base by itself first. A cover already queued during startup must not be created and cached
        // in the same tick as the initial texture/slot setup (the first cover could otherwise stay blank forever).
        if let Ok(mut a) = ART.lock() { a.at = Some(Instant::now()); }
        log(&format!("icon: wheel loaded; texture {t:#x} created over pixels {buf:#x}"));
        // the first texture only: one made after a world reload is laid out the same
        static DUMPED: std::sync::Once = std::sync::Once::new();
        DUMPED.call_once(|| probe::dump(image, t, 0x70, "icon: texture"));
    }
    art(image);
    let content = TEX.load(Ordering::SeqCst);
    let t = ICON_TEX.load(Ordering::SeqCst);
    let record = if content == t { ICON_RECORD.load(Ordering::SeqCst) } else { view_record(content) };
    let copied = copy_wheel_record(image, donor_record, record);
    if e == 0 {
        let now = if copied { donor_record } else { steer_view(view, donor_record, record) };
        if now == 0 { return; }
        WHEEL_VIEW.store(view, Ordering::SeqCst);
        WHEEL_ORIGINAL.store(donor_record, Ordering::SeqCst);
        VIEW_RECORD.store(now, Ordering::SeqCst);
        OLD_TEX.store(cur, Ordering::SeqCst);
        SLOT_ENTRY.store(ne, Ordering::SeqCst);
        let radio = radio_object(image);
        if radio != 0 { set_changed(radio); }
        log(&format!("icon: wheel texture {cur:#x} in slot {ne:#x}; view {view:#x} uses descriptor {now:#x}"));
    } else if !copied && left != record {
        let now = steer_view(view, left, record);
        if now != 0 { VIEW_RECORD.store(now, Ordering::SeqCst); }
    }
}

/// A valid legacy/custom RGBA file wins; missing or broken overrides use the embedded PNG.
fn load_pixels(path: &std::path::Path, player: crate::player::Player) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(data) if data.len() == PIXELS => return data,
        Ok(data) => log(&format!("icon: {} has {} bytes, want {PIXELS}; using built-in icon", path.display(), data.len())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
        Err(e) => log(&format!("icon: {}: {e}; using built-in icon", path.display())),
    }
    // Match the optional icon_rgba.bin format and avoid WinRT decoder initialization at game startup.
    let pixels: &[u8; PIXELS] = match player {
        crate::player::Player::QqMusic => include_bytes!("../../assets/qqmusic.rgba"),
        crate::player::Player::NetEase => include_bytes!("../../assets/netease.rgba"),
        crate::player::Player::Spotify => include_bytes!("../../assets/icon.rgba"),
    };
    pixels.to_vec()
}

/// Prepare the pixels and point our row at The Vault's icon key; keep() creates the texture once its slot is loaded.
#[no_mangle]
pub unsafe extern "system" fn vi_icon_install(_: *const u64) -> u32 {
    if !crate::build_ok() { return 1; }
    let image = match crate::find_image() { Some((b, _)) => b, None => return 1 };
    let r = radio_object(image); if r == 0 { return 2; }
    if ICON_BUF.load(Ordering::SeqCst) != 0 { log("icon: already installed or waiting for the wheel"); return 0; }
    let path = crate::our_dir().join("icon_rgba.bin");
    let data = load_pixels(&path, crate::player::Player::current());
    use sha2::{Digest, Sha256};
    log(&format!("icon: {} pixels SHA-256 {:x}", if path.is_file() { "override/fallback" } else { "built-in" }, Sha256::digest(&data)));
    // the title's thread-local block, as larp makes it before calling title code from its own threads
    tls_ready(image);
    // our row must exist before anything is made, so a failed try leaves nothing behind (lib.rs retries 8)
    let row = match crate::setup::wheel_row(r) { Some(x) => x, None => { log("icon: our UI row not found"); return 8; } };
    let buf = alloc_pixels();
    if buf == 0 { return 4; }
    std::ptr::copy_nonoverlapping(data.as_ptr(), buf as *mut u8, PIXELS);
    // the D3D description the title derives: word 11 is the layout; 0x100 = swizzle 0 = larp's linear rows
    let mut d3d = [0u32; SPARE / 4]; // the title writes 64 bytes (16 words); see SPARE
    let mut desc = [0u8; SPARE];
    desc[..DESC.len()].copy_from_slice(&DESC);
    let to_d3d: unsafe extern "system" fn(u64, u64, u64, u64) -> u64 = std::mem::transmute(image + FN_D3D_DESC);
    to_d3d(d3d.as_mut_ptr() as u64, desc.as_mut_ptr() as u64, BIND, 1);
    log(&format!("icon: d3d desc {:x?}", &d3d[..16]));
    if let Some(i) = d3d[16..].iter().position(|&w| w != 0) {
        log(&format!("icon: d3d desc has words written past its first 16 (word {}); kept inside the spare room", 16 + i));
    }
    spare_used("desc (d3d)", &desc, DESC.len());
    if d3d[11] != 0x100 { log("icon: layout word is not 0x100 (linear); not creating"); return 9; }
    ICON_BUF.store(buf, Ordering::SeqCst);
    // our wheel row: The Vault's icon key (showing the row is what makes the game stream that icon in)
    if rq(row + 8) != VAULT_ICON_KEY as usize { OLD_ROW_ICON.store(rq(row + 8), Ordering::SeqCst); }
    wq(row + 8, VAULT_ICON_KEY as usize); set_changed(r);
    install_secondary();
    log(&format!("icon: row {row:#x} icon key -> {VAULT_ICON_KEY:#x}"));
    // the slot: now if The Vault's icon is already loaded (a reload mid-game), else as soon as it is
    keep(image);
    if SLOT_ENTRY.load(Ordering::SeqCst) == 0 { log("icon: The Vault's icon not loaded yet; creating and swapping in ours once the wheel shows it"); }
    0
}

/// Undo the swap (the texture itself stays; nothing frees it).
#[no_mangle]
pub unsafe extern "system" fn vi_icon_remove(_: *const u64) -> u32 {
    // never installed (icon decoding failed, or start-up stopped early, e.g. on another game build): touch nothing
    if TEX.load(Ordering::SeqCst) == 0 && SLOT_ENTRY.load(Ordering::SeqCst) == 0 && OLD_ROW_ICON.load(Ordering::SeqCst) == 0 { return 0; }
    let image = match crate::find_image() { Some((b, _)) => b, None => return 1 };
    remove_secondary(image);
    let r = radio_object(image); if r == 0 { return 2; }
    let view = WHEEL_VIEW.load(Ordering::SeqCst);
    let donor = OLD_TEX.load(Ordering::SeqCst);
    let e = SLOT_ENTRY.swap(0, Ordering::SeqCst);
    if e != 0 && vault_entry(image) == Some(e) && rq(e) == donor
        && probe::readable(donor, 0x30) && rq(donor + 0x28) == view && probe::readable(view, 0x20) {
        let original = WHEEL_ORIGINAL.load(Ordering::SeqCst);
        restore_wheel_record(image, original);
        steer_view(view, VIEW_RECORD.load(Ordering::SeqCst), original);
    }
    if let Some(row) = crate::setup::wheel_row(r) { let old = OLD_ROW_ICON.load(Ordering::SeqCst); if old != 0 { wq(row + 8, old); set_changed(r); } }
    log("icon: removed (slot + row restored)");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_the_game_let_go_of_is_noticed() {
        let (entry, ours, theirs) = (0x10, 0x50, 0x99);
        assert_eq!(let_go(0, None, 0), None, "nothing published yet");
        assert_eq!(let_go(0, Some((entry, theirs)), ours), None, "the first swap is still to come");
        assert_eq!(let_go(entry, Some((entry, ours)), ours), None, "ours is in place");
        assert!(let_go(entry, None, ours).unwrap().contains("released"));
        assert!(let_go(entry, Some((0x20, ours)), ours).unwrap().contains("moved"));
        assert!(let_go(entry, Some((entry, theirs)), ours).unwrap().contains("put texture 0x99"));
    }

    #[test]
    fn a_view_changed_under_us_is_not_written_again() {
        let (ours, cover, theirs) = (0x111usize, 0x222usize, 0x333usize);
        let mut view = [0usize, 0, 0, ours];
        let v = view.as_mut_ptr() as usize;
        unsafe {
            assert_eq!(steer_view(v, ours, cover), cover, "what we left there: the cover goes up");
            assert_eq!(view[3], cover);
            assert_eq!(steer_view(v, cover, cover), cover, "nothing to change");
            assert_eq!(steer_view(v, cover, 0), cover, "no record: unchanged");
            view[3] = theirs;
            assert_eq!(steer_view(v, cover, ours), 0, "changed under us: stop");
            assert_eq!(view[3], theirs, "and leave it as it is");
            assert_eq!(steer_view(v, 0, ours), 0, "stopped stays stopped");
            assert_eq!(view[3], theirs);
            assert_eq!(steer_view(0, ours, cover), 0, "no view");
        }
    }

    #[test]
    fn forgetting_drops_every_texture_and_shows_the_cover_again() {
        let shown: Vec<u8> = (0..PIXELS).map(|i| i as u8).collect();
        let older = vec![7u8; PIXELS];
        ICON_TEX.store(0x50, Ordering::SeqCst);
        TEX.store(0x60, Ordering::SeqCst);
        ICON_RECORD.store(0x70, Ordering::SeqCst);
        VIEW_RECORD.store(0x90, Ordering::SeqCst);
        SLOT_ENTRY.store(0x10, Ordering::SeqCst);
        {
            let mut a = ART.lock().unwrap();
            a.want = None;
            a.shown = Some(2);
            a.covers = vec![Cover { hash: 1, buf: older.as_ptr() as usize, tex: 0x80, used: 1 },
                            Cover { hash: 2, buf: shown.as_ptr() as usize, tex: 0x60, used: 2 }];
        }
        unsafe { forget_textures(); }
        assert_eq!([&ICON_TEX, &TEX, &ICON_RECORD, &VIEW_RECORD, &SLOT_ENTRY].map(|s| s.load(Ordering::SeqCst)), [0; 5]);
        let mut a = ART.lock().unwrap();
        assert_eq!(a.shown, None);
        assert!(a.covers.iter().all(|c| c.tex == 0 && c.hash == 0), "no cover texture is used again");
        assert_eq!(a.covers.len(), 2, "their buffers stay for the next covers");
        assert!(a.want == Some(Some((2, shown.clone()))), "the cover on the wheel goes up again");
        // as a fresh DLL has them (the buffers above are this test's)
        a.want = None;
        a.covers.clear();
    }

    #[test]
    fn cached_view_changes_content_without_replacing_its_identity() {
        // A draw already submitted with the old descriptor must still have its old content.
        let old_record = [11usize; 4];
        let new_record = [22usize; 4];
        let old = old_record.as_ptr() as usize;
        let new = new_record.as_ptr() as usize;
        let mut view = [0usize, 123, 456, old];
        let cached_view = view.as_mut_ptr() as usize;
        let queued_draw_record = view[3];
        unsafe {
            assert_eq!(steer_view(cached_view, old, new), new);
            assert_eq!(view, [0, 123, 456, new]);
            assert_eq!(*(queued_draw_record as *const usize), 11);
            assert_eq!(*(view[3] as *const usize), 22);
            assert_eq!(steer_view(cached_view, new, new), new);
            assert_eq!(steer_view(cached_view, new, 0), new);
            assert_eq!(steer_view(cached_view, new, old), old);
            assert_eq!(view[3], old);
        }
        assert_eq!(old_record, [11; 4]);
        assert_eq!(new_record, [22; 4]);
    }

    #[test]
    fn texture_backing_fits_in_the_console_address_field() {
        let address = alloc_pixels();
        assert!(address >= 0x1_0000_0000 && address + PIXELS <= 1usize << 40);
        unsafe {
            windows_sys::Win32::System::Memory::VirtualFree(address as *mut _, 0,
                windows_sys::Win32::System::Memory::MEM_RELEASE);
        }
    }

    #[test]
    fn embedded_icon_and_optional_overrides() {
        let dir = std::env::temp_dir().join(format!("vi-radio-icon-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _cleanup = Cleanup(dir.clone());
        let path = dir.join("icon_rgba.bin");
        use crate::player::Player;
        let load = |path: &std::path::Path| load_pixels(path, Player::QqMusic);
        let built_in = load(&path);
        assert_eq!(built_in.len(), PIXELS);
        let netease = load_pixels(&path, Player::NetEase);
        assert_ne!(built_in, netease);
        let spotify = load_pixels(&path, Player::Spotify);
        // SHA-256 of assets/icon.png's original RGBA pixels, identical to the legacy make_icon.py output.
        use sha2::{Digest, Sha256};
        assert_eq!(format!("{:x}", Sha256::digest(&built_in)),
            "b3fc5550ba0b11486868984c2cd0392622bc107f8c9f6e0c60d3ead049efbe29");
        assert_eq!(format!("{:x}", Sha256::digest(&netease)),
            "95da02b086afbf9ec0a255152a96531b9c5d1971d635f692c2ea81f701d64042");
        assert_eq!(format!("{:x}", Sha256::digest(&spotify)),
            "b019615b7fd3b1c23531c7cfd9be1d501642f887399d83e9c39d7dc759f34e97",
            "embedded decoder must preserve the working legacy icon byte for byte");
        assert!(built_in.iter().skip(3).step_by(4).any(|&a| a < 255), "icon transparency is preserved");
        let custom = vec![37; PIXELS];
        std::fs::write(&path, &custom).unwrap();
        assert_eq!(load(&path), custom, "valid custom icon wins unchanged");
        std::fs::write(&path, [1, 2, 3]).unwrap();
        assert_eq!(load(&path), built_in, "invalid size falls back");
        assert_eq!(load(&dir), built_in, "unreadable override falls back");
    }
}
