//! 开局武器与盾牌随机战灰模块（复刻爬塔原版 `random_ashes.rs` 战灰池与自动替换逻辑）。
//! 零硬编码 RVA 依赖：通过 PE `.text` 特征码唯一匹配解析装备与移除函数，不调用 `rva::get()`；
//! 若未来版本特征码失效，则安全降级为将带随机战灰的武器/盾牌发入背包，绝不崩溃或误删原装备。

use std::sync::OnceLock;

use eldenring::cs::{
    EquipGameData, EquipInventoryData, EquipParamGem, GaitemHandle, ItemCategory, ItemId,
    PlayerGameData, SoloParamRepository,
};
use fromsoftware_shared::FromStatic;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

const _: () = assert!(std::mem::size_of::<GaitemHandle>() == 4);

/// 原版 `unrestricted-ashes.txt` 的 108 个非弓类通用武器战灰（适用于庆典小镰刀、调香瓶等）
pub const WEAPON_ASH_POOL: [i32; 108] = [
    10000, 10100, 10200, 10300, 10500, 10600, 10700, 10800, 10900, 11000, 11100, 11200, 11300,
    11400, 11500, 11600, 11800, 11900, 12000, 12200, 12300, 12400, 20000, 20100, 20200, 20300,
    20400, 20500, 20700, 20800, 20900, 21000, 21200, 21300, 21400, 21600, 21700, 21800, 21900,
    22000, 22100, 22200, 22400, 22500, 22600, 22700, 22800, 30000, 30100, 30200, 30500, 30600,
    30700, 30800, 31000, 50100, 50200, 50300, 50400, 50500, 50600, 50700, 50800, 50900, 60000,
    60100, 60200, 60300, 60400, 60500, 60600, 60700, 65000, 65100, 65200, 65300, 65400, 70000,
    70100, 70200, 80000, 80100, 80200, 85000, 200000, 200100, 400000, 401000, 402000, 403000,
    404000, 405000, 406000, 407000, 409000, 410000, 411000, 412000, 413000, 414000, 415000,
    416000, 417000, 418000, 419000, 422000, 505000, 800000,
];

/// 原版 `protected-ash-pools.tsv` 的 11 个盾牌专属战灰（已排除无战技 `30900`）
pub const SHIELD_ASH_POOL: [i32; 11] = [
    30000, 30100, 30200, 30500, 30600, 30700, 30800, 31000, 70100, 70200, 800000,
];

const DEFAULT_EQUIP_RVA: usize = 0x249160;
const EQUIP_SIG: &[u8] = &[
    0x40, 0x53, 0x55, 0x56, 0x57, 0x41, 0x56, 0x48, 0x81, 0xec, 0x90, 0x00, 0x00, 0x00,
];

const DEFAULT_REMOVE_RVA: usize = 0x24d1e0;
const REMOVE_SIG: &[u8] = &[
    0x48, 0x89, 0x5c, 0x24, 0x20, 0x89, 0x54, 0x24, 0x10, 0x55, 0x56, 0x57, 0x41, 0x56, 0x41, 0x57,
];

type EquipFn = unsafe extern "C" fn(*mut EquipGameData, i32, *const u32, u32, i32, i32, i32) -> usize;
type RemoveFn = unsafe extern "C" fn(*mut EquipInventoryData, u32, i32) -> usize;

static EQUIP_FN_ADDR: OnceLock<Option<usize>> = OnceLock::new();
static REMOVE_FN_ADDR: OnceLock<Option<usize>> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct PendingAshSwap {
    pub seed: u64,
    pub weapon_raw: i32,
    pub shield_raw: i32,
    pub wep_gem: i32,
    pub shield_gem: i32,
    pub old_weapon_handles: Vec<GaitemHandle>,
    pub old_shield_handles: Vec<GaitemHandle>,
    pub attempts: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapProgress {
    Waiting,
    Completed { equipped: bool, removed_old: usize },
    TimedOut,
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// 纯函数：依据 `seed` 与 `salt` 从战灰池确定性抽取一枚战灰 ID
pub fn roll_starting_ash(pool: &[i32], seed: u64, salt: u64) -> Option<i32> {
    if pool.is_empty() {
        return None;
    }
    let idx = (splitmix64(seed ^ salt) as usize) % pool.len();
    Some(pool[idx])
}

fn filter_installed_gems(pool: &[i32]) -> Vec<i32> {
    if let Ok(repo) = unsafe { SoloParamRepository::instance() } {
        let valid: Vec<i32> = pool
            .iter()
            .copied()
            .filter(|&id| repo.get::<EquipParamGem>(id as u32).is_some())
            .collect();
        if !valid.is_empty() {
            return valid;
        }
    }
    pool.iter().copied().filter(|&id| id < 400_000).collect()
}

fn pe_text_section(base: usize) -> Option<(usize, usize)> {
    let dos = unsafe { std::slice::from_raw_parts(base as *const u8, 0x40) };
    if dos[0] != b'M' || dos[1] != b'Z' {
        return None;
    }
    let lfanew = u32::from_le_bytes(dos[0x3c..0x40].try_into().ok()?) as usize;
    if !(0x40..=0x1000).contains(&lfanew) {
        return None;
    }
    let nt = unsafe { std::slice::from_raw_parts((base + lfanew) as *const u8, 0x18) };
    if nt[0..4] != [b'P', b'E', 0, 0] {
        return None;
    }
    let num_sections = u16::from_le_bytes(nt[6..8].try_into().ok()?) as usize;
    let opt_size = u16::from_le_bytes(nt[20..22].try_into().ok()?) as usize;
    let sec_base = base + lfanew + 0x18 + opt_size;
    let sections = unsafe { std::slice::from_raw_parts(sec_base as *const u8, num_sections * 40) };
    for chunk in sections.chunks_exact(40) {
        if chunk.starts_with(b".text\0") {
            let vsize = u32::from_le_bytes(chunk[8..12].try_into().ok()?) as usize;
            let vaddr = u32::from_le_bytes(chunk[12..16].try_into().ok()?) as usize;
            let raw_size = u32::from_le_bytes(chunk[16..20].try_into().ok()?) as usize;
            let len = if raw_size > 0 { vsize.min(raw_size) } else { vsize };
            return (len > 0x200).then_some((base + vaddr, len));
        }
    }
    None
}

fn find_unique_match(start: usize, len: usize, sig: &[u8]) -> Option<usize> {
    if sig.is_empty() || len < sig.len() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(start as *const u8, len) };
    let mut found: Option<usize> = None;
    for (offset, window) in bytes.windows(sig.len()).enumerate() {
        if window == sig {
            if found.is_some() {
                return None;
            }
            found = Some(start + offset);
        }
    }
    found
}

fn resolve_sig_fn(cache: &OnceLock<Option<usize>>, default_rva: usize, sig: &[u8]) -> Option<usize> {
    *cache.get_or_init(|| {
        let base = unsafe { GetModuleHandleW(None) }.map(|h| h.0 as usize).unwrap_or(0);
        if base == 0 {
            return None;
        }
        let (text_start, text_len) = pe_text_section(base)?;
        let text_end = text_start.saturating_add(text_len);
        let default_addr = base.wrapping_add(default_rva);
        if default_addr >= text_start && default_addr.saturating_add(sig.len()) <= text_end {
            let head = unsafe { std::slice::from_raw_parts(default_addr as *const u8, sig.len()) };
            if head == sig {
                return Some(default_addr);
            }
        }
        let win_start = default_addr.saturating_sub(0x40_000).max(text_start);
        let win_end = default_addr.saturating_add(0x40_000).min(text_end);
        if win_end > win_start
            && let Some(addr) = find_unique_match(win_start, win_end - win_start, sig)
        {
            return Some(addr);
        }
        find_unique_match(text_start, text_len, sig)
    })
}

fn resolve_equip_fn() -> Option<EquipFn> {
    resolve_sig_fn(&EQUIP_FN_ADDR, DEFAULT_EQUIP_RVA, EQUIP_SIG)
        .map(|addr| unsafe { std::mem::transmute::<usize, EquipFn>(addr) })
}

fn resolve_remove_fn() -> Option<RemoveFn> {
    resolve_sig_fn(&REMOVE_FN_ADDR, DEFAULT_REMOVE_RVA, REMOVE_SIG)
        .map(|addr| unsafe { std::mem::transmute::<usize, RemoveFn>(addr) })
}

pub(crate) fn is_unupgraded_base_weapon(item_id: ItemId, raw: i32) -> bool {
    item_id.category() == ItemCategory::Weapon && item_id.param_id() == raw as u32
}

fn collect_matching_weapons(data: &PlayerGameData, raw: i32) -> Vec<(u32, GaitemHandle)> {
    let inv = &data.equipment.equip_inventory_data.items_data;
    let key_cap = inv.key_items_capacity;
    inv.normal_entries()
        .iter()
        .enumerate()
        .filter_map(|(i, slot)| {
            let entry = slot.as_option()?;
            if entry.quantity > 0 && is_unupgraded_base_weapon(entry.item_id, raw) {
                Some((key_cap + i as u32, entry.gaitem_handle))
            } else {
                None
            }
        })
        .collect()
}

/// 当宿主已把开局白板武器与盾牌发入背包后，抽选随机战灰并派发附魔新件。
pub fn try_begin_upgrade(
    data: &PlayerGameData,
    seed: u64,
    weapon_raw: i32,
    shield_raw: i32,
    give_fn: impl Fn(i32, i32, i32),
) -> Option<PendingAshSwap> {
    let old_weapon_handles: Vec<GaitemHandle> = collect_matching_weapons(data, weapon_raw)
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    let old_shield_handles: Vec<GaitemHandle> = collect_matching_weapons(data, shield_raw)
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    if old_weapon_handles.is_empty() || old_shield_handles.is_empty() {
        return None;
    }

    let valid_wep = filter_installed_gems(&WEAPON_ASH_POOL);
    let valid_shd = filter_installed_gems(&SHIELD_ASH_POOL);
    let wep_gem = roll_starting_ash(&valid_wep, seed, 0x5745_5041_5348_0001)?;
    let shield_gem = roll_starting_ash(&valid_shd, seed, 0x5348_4441_5348_0002)?;

    give_fn(weapon_raw, 1, wep_gem);
    give_fn(shield_raw, 1, shield_gem);

    Some(PendingAshSwap {
        seed,
        weapon_raw,
        shield_raw,
        wep_gem,
        shield_gem,
        old_weapon_handles,
        old_shield_handles,
        attempts: 0,
    })
}

/// 轮询新发出的随机战灰武器/盾牌是否已入包，自动装入右手 1 / 左手 1 并清理旧白板件。
pub fn step_pending_swap(data: &mut PlayerGameData, swap: &mut PendingAshSwap) -> SwapProgress {
    swap.attempts = swap.attempts.saturating_add(1);

    let new_weapon = collect_matching_weapons(data, swap.weapon_raw)
        .into_iter()
        .find(|(_, h)| !swap.old_weapon_handles.contains(h));
    let new_shield = collect_matching_weapons(data, swap.shield_raw)
        .into_iter()
        .find(|(_, h)| !swap.old_shield_handles.contains(h));

    if let (Some((wep_idx, wep_handle)), Some((shd_idx, shd_handle))) = (new_weapon, new_shield) {
        let Some(equip_fn) = resolve_equip_fn() else {
            return SwapProgress::Completed {
                equipped: false,
                removed_old: 0,
            };
        };

        let equip_ptr = std::ptr::addr_of_mut!(data.equipment);
        unsafe {
            equip_fn(
                equip_ptr,
                1,
                (&wep_handle as *const GaitemHandle).cast::<u32>(),
                wep_idx,
                1,
                1,
                0,
            );
            equip_fn(
                equip_ptr,
                0,
                (&shd_handle as *const GaitemHandle).cast::<u32>(),
                shd_idx,
                1,
                1,
                0,
            );
        }

        let mut removed_old = 0usize;
        if let Some(remove_fn) = resolve_remove_fn() {
            let mut old_indices: Vec<u32> = collect_matching_weapons(data, swap.weapon_raw)
                .into_iter()
                .filter(|(_, h)| swap.old_weapon_handles.contains(h))
                .chain(
                    collect_matching_weapons(data, swap.shield_raw)
                        .into_iter()
                        .filter(|(_, h)| swap.old_shield_handles.contains(h)),
                )
                .map(|(idx, _)| idx)
                .collect();
            old_indices.sort_unstable_by(|a, b| b.cmp(a));
            old_indices.dedup();

            let inv_ptr = std::ptr::addr_of_mut!(data.equipment.equip_inventory_data);
            for idx in old_indices {
                unsafe {
                    remove_fn(inv_ptr, idx, 1);
                }
                removed_old += 1;
            }
        }

        return SwapProgress::Completed {
            equipped: true,
            removed_old,
        };
    }

    if swap.attempts >= 40 {
        SwapProgress::TimedOut
    } else {
        SwapProgress::Waiting
    }
}
