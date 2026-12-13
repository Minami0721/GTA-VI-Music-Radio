//! Step 2: the v1 recipe in-process. Clone an idle wheel station (VCRR by default) into our own page as the "Spotify"
//! station, patch the wheel's UI entry (name donor row -> our hash, VCRR's icon) and rename it through the text system.
//! What the clone's music streams do is silence.rs's and inject.rs's business.
use crate::game::*;
use crate::log;
use std::sync::{Mutex, atomic::{AtomicU64, AtomicUsize, Ordering}};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, MEM_RESERVE,
    PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub const RC_HASH: u32 = 0xF60CF1EA;   // joaat("vip_radio_custom")
const SECOND_HASH: u32 = 0x2e2bf3a0; // second local-player station
pub const TEMPLATE: u32 = 0xa7e557a1;  // VCRR
pub const NAME_DONOR: u32 = 0xFD094486; // UI table row we repurpose (off-wheel station here)
pub const VAULT_KEY: u32 = 0x6c6e7c4a;  // text key of "The Vault", used to find a model for our text objects
pub const ST_SIZE: usize = 0x670; pub const AS_OFF: usize = 0x700; pub const AS_MAX: usize = 0x400; pub const ST_SLOT: usize = 0x61c;
pub const O_TAB: usize = 0x8; pub const O_TAB_CNT: usize = 0x10;
pub const NAME_MAX: usize = 0x100; pub const NAME_OFF: usize = 0xe00; // label buffer inside the clone page (radio_link.py writes it too)

pub const KNOWN_ENTRY: usize = 0x1a404dc7f0; // key table entry seen on every launch so far; verified before use
pub static CLONE: AtomicUsize = AtomicUsize::new(0);
pub static SECOND_CLONE: AtomicUsize = AtomicUsize::new(0);
pub static SECOND_ICON: AtomicU64 = AtomicU64::new(0);
pub static TEXT_OBJ: AtomicUsize = AtomicUsize::new(0);
static TEXT_ENTRY: AtomicUsize = AtomicUsize::new(0);
static LABELS_WRITTEN: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());

pub fn player_for(station: usize) -> Option<crate::player::Player> {
    if station == 0 { return None; }
    if station == CLONE.load(Ordering::Relaxed) { return Some(crate::player::Player::current()); }
    if station == SECOND_CLONE.load(Ordering::Relaxed) { return crate::player::Player::secondary(); }
    None
}

pub fn active_clone() -> usize {
    if crate::player::Player::secondary() == Some(crate::player::Player::active()) {
        SECOND_CLONE.load(Ordering::Relaxed)
    } else {
        CLONE.load(Ordering::Relaxed)
    }
}

#[inline] unsafe fn wq(a: usize, v: usize) { core::ptr::write_unaligned(a as *mut usize, v) }
#[inline] unsafe fn wd(a: usize, v: u32) { core::ptr::write_unaligned(a as *mut u32, v) }

fn find_in_list(r: usize, hash: u32) -> Option<(usize, usize)> {
    let n = station_count(r) as usize;
    (0..n).map(|i| (i, station_at(r, i))).find(|&(_, s)| s != 0 && station_hash(s) == hash)
}

// ---- read-only readiness checks (loaded by larp at process start from Larp\mods\: wait until these hold) ----

/// The station list is filled and holds our clone, or the template in the layout add_station expects.
pub unsafe fn template_ready(r: usize) -> bool {
    let count = station_count(r) as usize; let wheel = wheel_count(r) as usize;
    if !(100..255).contains(&count) || !(20..=24).contains(&wheel) { return false; }
    if find_in_list(r, RC_HASH).is_some() { return true; }
    match find_in_list(r, TEMPLATE) {
        Some((_, tpl)) => rq(tpl) == tpl && rq(tpl + 0x18) == tpl + 0x20 && rq(tpl + 0x190) == tpl + 0x198
            && rq(tpl + 0x268) == tpl + 0x270 && rq(tpl + ST_ASSET) != 0,
        None => false,
    }
}

/// The wheel's UI table is there with the row patch_ui repurposes (or already ours).
pub unsafe fn ui_ready(r: usize) -> bool {
    let tab = rq(r + O_TAB); let n = (rd(r + O_TAB_CNT) & 0xffff) as usize;
    tab != 0 && (0..n).any(|i| { let h = rd(tab + i * 0x18); h == RC_HASH || h == NAME_DONOR })
}

/// The Vault's text entry is at the known address (no scan).
pub unsafe fn text_known() -> bool { text_at_known(VAULT_KEY).is_some() }

/// Clone the template into a fresh page and insert it at the end of the wheel. Returns the clone address.
pub unsafe fn add_station(r: usize) -> Result<usize, String> {
    add_clone(r, RC_HASH, &CLONE)
}

unsafe fn add_clone(r: usize, hash: u32, target: &AtomicUsize) -> Result<usize, String> {
    if let Some((i, s)) = find_in_list(r, hash) { target.store(s, Ordering::SeqCst); log(&format!("custom station already in the list at {i} ({s:#x})")); return Ok(s); }
    let (ti, tpl) = find_in_list(r, TEMPLATE).ok_or("template station (VCRR) not in the list")?;
    let ok = rq(tpl) == tpl && rq(tpl + 0x18) == tpl + 0x20 && rq(tpl + 0x190) == tpl + 0x198 && rq(tpl + 0x268) == tpl + 0x270;
    if !ok { return Err("template self pointers do not match the known layout".into()); }
    let count = station_count(r) as usize; let wheel = wheel_count(r) as usize;
    if !(100..255).contains(&count) || !(20..=24).contains(&wheel) { return Err(format!("unexpected count {count} / wheel {wheel}")); }
    let asset = rq(tpl + ST_ASSET);
    let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as usize;
    if page == 0 { return Err("VirtualAlloc failed".into()); }
    let st = std::slice::from_raw_parts_mut(page as *mut u8, ST_SIZE);
    st.copy_from_slice(std::slice::from_raw_parts(tpl as *const u8, ST_SIZE));
    let a = std::slice::from_raw_parts_mut((page + AS_OFF) as *mut u8, AS_MAX);
    a.copy_from_slice(std::slice::from_raw_parts(asset as *const u8, AS_MAX));
    let mut alen = AS_MAX;
    for k in 12..AS_MAX - 5 { if a[k] == 0x10 && a[k + 2] == 0xa0 && a[k + 3] == 0xaa && a[k + 4] == 0xaa { alen = k; break; } }
    for x in &mut a[alen..] { *x = 0; }
    // self pointers, asset pointer
    for (off, d) in [(0usize, 0usize), (0x18, 0x20), (0x190, 0x198), (0x268, 0x270)] { wq(page + off, page + d); }
    wq(page + ST_ASSET, page + AS_OFF);
    // The clone inherits VCRR's audio id. Leave it unassigned so the game gives our station a distinct id when first
    // selected; otherwise inject.rs's sound-id match replaces VCRR's own wave players too.
    core::ptr::write_unaligned((page + crate::inject::ST_SOUND_ID) as *mut u16, u16::MAX);
    // add3 resets: empty stream list, PS5 T3 resets shifted -8 from +0x330, no physical slot
    wd(page + 0x14, 0); st[0x20..0x120].fill(0);
    wq(page + 0x330, 0xffffffff); wd(page + 0x338, 0); wq(page + 0x340, 0x7f); wq(page + 0x348, 0x7f);
    st[0x350..0x360].fill(0); st[0x368..0x3a0].fill(0); wq(page + 0x3a0, 0xbff0000000000000);
    st[0x3e7..0x60a].fill(0); wd(page + ST_SLOT, 0xffffffff);
    // asset: our hash, no tracks, no refs
    wd(page + AS_OFF + 8, hash);
    if alen > 0x48 { wd(page + AS_OFF + 0x3c, 0); a[0x40..alen].fill(0); }
    wd(page + AS_OFF + 0x38, 0); wd(page + AS_OFF + 0x14, 0xffffffff); a[0x18..0x40].fill(0);
    wd(page + AS_OFF + 0x2c, 0xffffffff); // no stereo submix effect (0 is not "none"; matters once the station plays, item 3)
    log(&format!("clone page {page:#x} from template wheel[{ti}] {tpl:#x} (asset {alen:#x} bytes)"));
    target.store(page, Ordering::SeqCst);   // before the insert: the hook must already know it
    // list insert: list[count] = list[wheel]; count+1; list[wheel] = clone; wheel+1; changed
    let l = r + O_LIST;
    wq(l + 8 * count, rq(l + 8 * wheel)); wd(r + O_COUNT, (count + 1) as u32);
    wq(l + 8 * wheel, page); wd(r + O_WHEEL, (wheel + 1) as u32); wd(r + O_CHANGE, 1);
    log(&format!("custom station inserted at wheel slot {wheel}; count {count}->{}", count + 1));
    Ok(page)
}

pub struct SecondRow { row: usize, key: u32, icon: u64 }

/// Both entries used in dual mode were absent from the original wheel. The primary uses
/// the Vault label, and the secondary keeps the other stock label key for the native resolver.
pub unsafe fn second_row(r: usize) -> Option<SecondRow> {
    let tab = rq(r + O_TAB);
    let count = (rd(r + O_TAB_CNT) & 0xffff) as usize;
    if tab == 0 { return None; }
    let mut donor = None;
    let mut vault = None;
    for i in 0..count {
        let row = tab + i * 0x18;
        let hash = rd(row);
        if hash == NAME_DONOR { donor = Some(row); }
        if hash != NAME_DONOR && rd(row + 4) == VAULT_KEY {
            let on_wheel = (0..wheel_count(r) as usize).any(|i| {
                let station = station_at(r, i);
                station != 0 && station_hash(station) == hash
            });
            if !on_wheel { vault = Some(row); }
        }
    }
    let donor = donor?;
    Some(SecondRow { row: vault?, key: rd(donor + 4), icon: rq(donor + 8) as u64 })
}

pub unsafe fn add_second(r: usize, row: SecondRow, name: &str) -> Result<usize, String> {
    let primary = TEXT_OBJ.load(Ordering::Acquire);
    if primary == 0 { return Err("primary station has no text model".into()); }
    // A donor row can use a display key different from its station hash. The hash is
    // also registered for Thrillbilly in this title, so resolve it if the row key is unavailable.
    let entry = TEXT_ENTRY.load(Ordering::Relaxed);
    let vtable = rq(primary);
    let alternate_key = if row.key == NAME_DONOR { 0 } else { NAME_DONOR };
    let (key, model) = [row.key, alternate_key].into_iter()
        .find_map(|key| secondary_model(key, vtable, entry).map(|model| (key, model)))
        .ok_or("no independent native label for the NetEase station")?;
    let primary_row = wheel_row(r).ok_or("primary wheel row is unavailable")?;
    let clone = add_clone(r, SECOND_HASH, &SECOND_CLONE)?;
    write_label_objects(model, clone + NAME_OFF, name, false)?;
    wd(row.row, SECOND_HASH);
    wd(row.row + 4, key);
    let icon = if row.icon != 0 && row.icon != crate::icon::VAULT_ICON_KEY {
        SECOND_ICON.store(row.icon, Ordering::Release);
        row.icon
    } else {
        rq(primary_row + 8) as u64
    };
    wq(row.row + 8, icon as usize);
    set_changed(r);
    log(&format!("UI: second station {name} at row {:#x}, key {key:#x}, icon {icon:#x}", row.row));
    Ok(clone)
}

/// UI table row: NAME_DONOR's row -> our hash, text key VAULT_KEY, icon = the template's. Idempotent.
pub unsafe fn patch_ui(r: usize) -> Result<(), String> {
    let tab = rq(r + O_TAB); let n = (rd(r + O_TAB_CNT) & 0xffff) as usize;
    let mut ours = None; let mut icon = 0usize;
    for i in 0..n {
        let e = tab + i * 0x18; let h = rd(e);
        if h == TEMPLATE { icon = rq(e + 8); }
        if h == RC_HASH || h == NAME_DONOR { ours = Some(e); }
    }
    let e = ours.ok_or("neither our row nor the donor row in the UI table")?;
    wd(e, RC_HASH); wd(e + 4, VAULT_KEY); if icon != 0 { wq(e + 8, icon); }
    wd(r + O_CHANGE, 0x00010001);
    log(&format!("UI row {:#x}: hash {RC_HASH:#x}, key {VAULT_KEY:#x}, icon {icon:#x}", e));
    Ok(())
}

pub unsafe fn wheel_row(r: usize) -> Option<usize> {
    if r == 0 { return None; }
    let tab = rq(r + O_TAB);
    let count = (rd(r + O_TAB_CNT) & 0xffff) as usize;
    if tab == 0 { return None; }
    (0..count).map(|i| tab + i * 0x18).find(|&row| rd(row) == RC_HASH)
}

/// Find the text key table entry {u32 key, u32 0, u64 obj} for VAULT_KEY whose obj -> {vtable, char* "The Vault"}.
unsafe fn find_text_obj(key: u32) -> Option<usize> {
    if let Some(obj) = text_at_known(key) { log("text object found at the known address"); return Some(obj); }
    log("text object: known address did not match, scanning");
    find_text_scan(key)
}

/// The key-table entry at KNOWN_ENTRY (seen there on every launch so far), if it is `key`'s and its object holds The
/// Vault's (or our) text.
unsafe fn text_at_known(key: u32) -> Option<usize> {
    let e = copy::<16>(KNOWN_ENTRY)?;
    if u32::from_le_bytes(e[0..4].try_into().ok()?) != key || u32::from_le_bytes(e[4..8].try_into().ok()?) != 0 { return None; }
    let obj = usize::from_le_bytes(e[8..16].try_into().ok()?);
    let obj = vault_text_obj(obj)?;
    TEXT_ENTRY.store(KNOWN_ENTRY, Ordering::Relaxed);
    Some(obj)
}

/// `N` bytes at `a` in this process, copied with ReadProcessMemory: None (not a fault inside the game) when that
/// memory is not there or was freed meanwhile. This runs while the game is still loading and freeing memory: a
/// VirtualQuery check followed by a plain read could still fault in between.
unsafe fn copy<const N: usize>(a: usize) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    let mut got = 0usize;
    let ok = ReadProcessMemory(GetCurrentProcess(), a as *const _, out.as_mut_ptr() as *mut _, N, &mut got);
    (ok != 0 && got == N).then_some(out)
}

/// `obj` if it is a text object {vtable, char*} whose string is The Vault's (or, renamed already, ours).
unsafe fn vault_text_obj(obj: usize) -> Option<usize> {
    if obj <= 0x10000 { return None; }
    let sp = usize::from_le_bytes(copy::<8>(obj + 8)?);
    if sp <= 0x10000 { return None; }
    const LABELS: [&[u8]; 2] = [b"The Vault\0", "藏金窟\0".as_bytes()];
    let s = copy::<14>(sp)?;
    LABELS.iter().any(|label| s.starts_with(label)).then_some(obj)
}

/// The Vault's text entry is somewhere in memory (a scan: see find_text_scan). For hosts that do not keep it at
/// KNOWN_ENTRY (vodka): lib.rs wait_ready asks this, a few seconds apart, instead of waiting for the address.
pub unsafe fn text_scan_finds() -> bool { find_text_scan(VAULT_KEY).is_some() }

/// Every private region, for the entry {key, 0, obj} whose obj holds The Vault's (or our) text. The regions are copied
/// out in chunks with ReadProcessMemory, which fails on memory the game frees while we read (this runs while the game
/// is still loading) instead of faulting inside the game process.
unsafe fn find_text_scan(key: u32) -> Option<usize> {
    find_text_scan_with(key, |obj| vault_text_obj(obj).is_some())
}

unsafe fn find_text_scan_with(key: u32, valid: impl Fn(usize) -> bool) -> Option<usize> {
    const CHUNK: usize = 1 << 20;
    let proc = GetCurrentProcess();
    let mut buf = vec![0u8; CHUNK + 16];
    let mut a = 0usize; let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    while a < 0x7fff_ffff_0000 {
        if VirtualQuery(a as *const _, &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) == 0 { break; }
        let base = mbi.BaseAddress as usize; let size = mbi.RegionSize;
        if mbi.State == MEM_COMMIT && mbi.Type == MEM_PRIVATE && (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) == 0 && size <= (512 << 20) {
            let mut off = 0usize;
            while off < size {
                // 16 bytes more than the step, so an entry across a chunk edge is whole in one of them
                let want = (size - off).min(CHUNK + 16);
                let mut got = 0usize;
                ReadProcessMemory(proc, (base + off) as *const _, buf.as_mut_ptr() as *mut _, want, &mut got); // partial copies count
                let mut i = 0usize;
                while i + 16 <= got {
                    let p = buf.as_ptr().add(i);
                    if core::ptr::read_unaligned(p as *const u32) == key && core::ptr::read_unaligned(p.add(4) as *const u32) == 0 {
                        let obj = core::ptr::read_unaligned(p.add(8) as *const usize);
                        if valid(obj) {
                            TEXT_ENTRY.store(base + off + i, Ordering::Relaxed);
                            return Some(obj);
                        }
                    }
                    i += 8; // entries are 8-aligned
                }
                off += CHUNK;
            }
        }
        a = base + size;
    }
    None
}

unsafe fn secondary_model(key: u32, vtable: usize, entry: usize) -> Option<usize> {
    if key == 0 || key == VAULT_KEY { return None; }
    let mut region: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    let info_size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
    if entry == 0 || VirtualQuery(entry as *const _, &mut region, info_size) == 0 { return None; }
    let allocation = region.AllocationBase;
    // Localized names are in nearby chunks of the same arena. On VODKA, the Thrillbilly
    // entry lies in a different committed region from the Vault entry.
    let mut address = (allocation as usize).max(entry.saturating_sub(4 << 20)) & !7;
    let limit = entry + (4 << 20);
    let mut table = vec![0u8; (1 << 20) + 8];
    while address < limit {
        if VirtualQuery(address as *const _, &mut region, info_size) == 0 || region.AllocationBase != allocation { break; }
        let end = (region.BaseAddress as usize + region.RegionSize).min(limit);
        if end <= address { break; }
        if region.State != MEM_COMMIT || region.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
            address = end;
            continue;
        }
        while address < end {
            let want = (end - address).min(table.len());
            let mut read = 0;
            ReadProcessMemory(GetCurrentProcess(), address as *const _, table.as_mut_ptr().cast(), want, &mut read);
            for at in (0..read.saturating_sub(15)).step_by(8) {
                if u64::from_le_bytes(table[at..at+8].try_into().unwrap()) != u64::from(key) { continue; }
                let obj = usize::from_le_bytes(table[at+8..at+16].try_into().unwrap());
                if copy::<8>(obj).map(usize::from_le_bytes) == Some(vtable) && text_string(obj).is_some() {
                    return Some(obj);
                }
            }
            if want == table.len() { address += want - 8; } else { address = end; }
        }
    }
    None
}

/// The text heap can contain separate locale/UI copies of the station label. Collect objects
/// sharing the verified text vtable and exact donor label, including copies not in the key table.
unsafe fn text_string(obj: usize) -> Option<String> {
    let ptr = usize::from_le_bytes(copy::<8>(obj + 8)?);
    let bytes = copy::<128>(ptr)?;
    let end = bytes.iter().position(|&b| b == 0)?;
    if end == 0 { return None; }
    let value = std::str::from_utf8(&bytes[..end]).ok()?;
    (!value.chars().any(char::is_control)).then(|| value.to_owned())
}

unsafe fn label_objects(model: usize, vault: bool) -> Vec<(usize, usize)> {
    let original = rq(model + 8);
    let table = rq(model);
    let mut labels = vec![(model, original)];
    let original_text = if vault { None } else { text_string(model) };
    let mut region: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    let n = VirtualQuery(model as *const _, &mut region, std::mem::size_of::<MEMORY_BASIC_INFORMATION>());
    if n == 0 || region.State != MEM_COMMIT { return labels; }
    let base = region.BaseAddress as usize;
    let limit = base + region.RegionSize;
    let allocation = region.AllocationBase;
    // The localized string storage and objects share the game's text allocation, but the
    // object copies may be in separate committed regions between the string and keyed object.
    let mut start = base;
    if VirtualQuery(original as *const _, &mut region, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) != 0
        && region.AllocationBase == allocation {
        let before = region.BaseAddress as usize;
        if before < base && limit - before <= 32 << 20 { start = before; }
    }
    let mut bytes = vec![0u8; 1 << 20];
    while start < limit {
        if VirtualQuery(start as *const _, &mut region, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) == 0 { break; }
        let end = ((region.BaseAddress as usize) + region.RegionSize).min(limit);
        if end <= start { break; }
        if region.AllocationBase != allocation || region.State != MEM_COMMIT || region.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
            start = end;
            continue;
        }
        while start < end {
            let want = (end - start).min(bytes.len());
            let mut read = 0;
            ReadProcessMemory(GetCurrentProcess(), start as *const _, bytes.as_mut_ptr().cast(), want, &mut read);
            for offset in (0..read.saturating_sub(15)).step_by(8) {
                let obj = start + offset;
                let vtable = usize::from_le_bytes(bytes[offset..offset+8].try_into().unwrap());
                if obj == model || vtable != table { continue; }
                let text = usize::from_le_bytes(bytes[offset+8..offset+16].try_into().unwrap());
                if text != original && if vault { vault_text_obj(obj).is_none() }
                    else { original_text.is_none() || text_string(obj) != original_text } { continue; }
                labels.push((obj, text));
            }
            start += want;
        }
    }
    labels
}

/// Keep the known key for the wheel's own resolver and redirect its verified language objects.
pub unsafe fn prepare_name(text: &str) -> Result<usize, String> {
    let clone = CLONE.load(Ordering::SeqCst);
    if clone == 0 { return Err("no clone".into()); }
    let obj = find_text_obj(VAULT_KEY).ok_or("text object for The Vault not found")?;
    let buf = clone + NAME_OFF;
    TEXT_OBJ.store(obj, Ordering::SeqCst);
    write_label_objects(obj, buf, text, true)?;
    Ok(buf)
}

unsafe fn write_label_objects(obj: usize, buf: usize, text: &str, vault: bool) -> Result<(), String> {
    write_name(buf, text);
    let mut written = LABELS_WRITTEN.lock().map_err(|e| e.to_string())?;
    let count = written.len();
    for (label, original) in label_objects(obj, vault) {
        let field = AtomicUsize::from_ptr((label + 8) as *mut usize);
        if field.compare_exchange(original, buf, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            written.push((label, original, buf));
        }
    }
    log(&format!("text: {} verified station label object(s) -> \"{text}\" at {buf:#x}", written.len() - count));
    Ok(())
}

pub unsafe fn restore_name() {
    let Ok(mut written) = LABELS_WRITTEN.try_lock() else { return; };
    for (obj, original, expected) in written.drain(..) {
        if !crate::probe::readable(obj, 16) { continue; }
        let field = AtomicUsize::from_ptr((obj + 8) as *mut usize);
        let _ = field.compare_exchange(expected, original, Ordering::AcqRel, Ordering::Acquire);
    }
}
pub unsafe fn write_name(buf: usize, text: &str) {
    let b = text.as_bytes(); let n = b.len().min(NAME_MAX - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), buf as *mut u8, n); std::ptr::write_bytes((buf + n) as *mut u8, 0, NAME_MAX - n);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_mode_keeps_two_dormant_wheel_rows() {
        unsafe {
            let mut radio = [0usize; 0x1000 / 8];
            let mut table = [0usize; 6];
            let r = radio.as_mut_ptr() as usize;
            let rows = table.as_mut_ptr() as usize;
            wq(r + O_TAB, rows);
            wd(r + O_TAB_CNT, 2);
            wd(rows, NAME_DONOR);
            wd(rows + 4, 0x1234ab);
            wq(rows + 8, 0xabcd);
            wd(rows + 0x18, 0x914c61b6);
            wd(rows + 0x1c, VAULT_KEY);
            let other = second_row(r).unwrap();
            assert_eq!((other.row, other.key, other.icon), (rows + 0x18, 0x1234ab, 0xabcd));
            patch_ui(r).unwrap();
            assert_eq!(rd(rows + 0x18), 0x914c61b6);
            assert_eq!(rd(rows + 0x1c), VAULT_KEY);
        }
    }

    #[test]
    fn dual_mode_resolves_the_second_key_in_another_committed_region() {
        use windows_sys::Win32::System::Memory::{VirtualFree, MEM_RELEASE};
        unsafe {
            let allocation = VirtualAlloc(std::ptr::null(), 0x4000, MEM_RESERVE, PAGE_NOACCESS) as usize;
            assert_ne!(allocation, 0);
            let key_page = VirtualAlloc(allocation as *const _, 0x1000, MEM_COMMIT, PAGE_READWRITE) as usize;
            let vault_page = VirtualAlloc((allocation + 0x2000) as *const _, 0x1000, MEM_COMMIT, PAGE_READWRITE) as usize;
            assert_eq!((key_page, vault_page), (allocation, allocation + 0x2000));
            let (model, text, vtable) = (key_page + 0x100, key_page + 0x200, 0x1234_5678);
            wq(key_page, NAME_DONOR as usize);
            wq(key_page + 8, model);
            wq(model, vtable);
            wq(model + 8, text);
            let name = "嗨土泥地俱乐部电台\0".as_bytes();
            std::ptr::copy_nonoverlapping(name.as_ptr(), text as *mut u8, name.len());
            assert_eq!(secondary_model(NAME_DONOR, vtable, vault_page), Some(model));
            assert_eq!(secondary_model(VAULT_KEY, vtable, vault_page), None);
            assert_eq!(secondary_model(NAME_DONOR, vtable + 8, vault_page), None);
            VirtualFree(allocation as *mut _, 0, MEM_RELEASE);
        }
    }

    /// find_text_scan (chunked ReadProcessMemory copies) sees an entry that crosses a chunk edge and one at the start of a
    /// later chunk, and finds nothing for a key that is not there.
    #[test]
    fn text_scan_finds_entries_around_chunk_edges() {
        unsafe {
            let size = 4usize << 20;
            let region = VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(region, 0);
            // Two UI copies of the same localized label share the game text vtable.
            let (obj, text) = (region + 0x2000, region + 0x3000);
            let data = "藏金窟\0".as_bytes();
            std::ptr::copy_nonoverlapping(data.as_ptr(), text as *mut u8, data.len());
            wq(obj, 0x1234_5678); wq(obj + 8, text);
            let second = obj + 0x30;
            wq(second, 0x1234_5678); wq(second + 8, text);
            // entries {key, 0, obj}: the first spans the 1 MiB edge (last 8 bytes of chunk 0 and first 8 of chunk 1)
            let entry_a = region + (1 << 20) - 8;
            wd(entry_a, 0x00a1_b2c3); wd(entry_a + 4, 0); wq(entry_a + 8, obj);
            let entry_b = region + (2 << 20);
            wd(entry_b, 0x00d4_e5f6); wd(entry_b + 4, 0); wq(entry_b + 8, obj);
            assert_eq!(find_text_scan(0x00a1_b2c3), Some(obj));
            assert_eq!(find_text_scan(0x00d4_e5f6), Some(obj));
            assert_eq!(find_text_scan(0x00ee_ee01), None);
            assert_eq!(label_objects(obj, true), vec![(obj, text), (second, text)]);
            windows_sys::Win32::System::Memory::VirtualFree(region as *mut _, 0, windows_sys::Win32::System::Memory::MEM_RELEASE);
        }
    }
}
