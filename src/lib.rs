//! 黄金树爬塔（Erdtree Tower）独立玩法扩展插件（Demo）：调香师职业（Perfumer）。
//! 基于 Erdtree Tower Plugin SDK v1 (`erdtree_tower_api_v1.h`)，`scope = TOWER_SCOPE_GAMEPLAY`。
//! 兼容黄金树爬塔 2.6.0 / 2.6.1（v145 / v146）与艾尔登法环本体 2.6.x / 2.7.0 / 2.7.1 / 2.7.2.0（零硬编码 RVA，特征码扫描叠加挂钩）。

mod damage_hook;
mod hud;
mod starting_ash;

use std::ffi::{CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use eldenring::cs::{
    CSFeManHudState, CSFeManImp, FieldInsHandle, ItemCategory, ItemId, PlayerGameData, WorldChrMan,
};
use fromsoftware_shared::{FromStatic, NonEmptyIteratorExt};

use hud::PerfumerHudState;

const API_VERSION: u32 = 1;
const SCOPE_GAMEPLAY: u32 = 1;
const TOWER_OK: i32 = 0;
const TOWER_ERR_INVALID_ARG: i32 = -1;

// 基础职业索引（Class::PLAYABLE 中 2 = 影刃）
const BASE_CLASS_SAMURAI: u8 = 2;

// 调香师开局核心装备与香药 ID
const PERFUMER_BOTTLE_RAW: i32 = 61_500_000; // 火花调香瓶
const PERFUMER_SHIELD_RAW: i32 = 30_010_000; // 调香师盾
const PERFUMER_HOOD_RAW: u32 = 90_000; // 调香师风帽
const PERFUMER_EXTRA_ARMOR_IDS: [u32; 3] = [90_100, 90_200, 90_300]; // 长袍、手套、腰巾
const PERFUMER_TALISMAN: u32 = 2220; // 调香师护符

const PERFUMER_EMPTY_BOTTLE: u32 = 9_510; // 空调香瓶
const AROMATIC_UPLIFTING: u32 = 3_500; // 振奋香
const AROMATIC_SPARK: u32 = 3_510; // 火花香
const AROMATIC_IRONJAR: u32 = 3_520; // 铁壶香
const AROMATIC_BLOODBOIL: u32 = 3_550; // 狂热香
const AROMATIC_POISON: u32 = 3_580; // 毒雾香
const AROMATIC_ACID: u32 = 3_610; // 酸雾香

const AROMATIC_IDS: [u32; 6] = [
    AROMATIC_UPLIFTING,
    AROMATIC_SPARK,
    AROMATIC_POISON,
    AROMATIC_ACID,
    AROMATIC_IRONJAR,
    AROMATIC_BLOODBOIL,
];

const REFILL_TARGETS: [(u32, i32); 4] = [
    (PERFUMER_EMPTY_BOTTLE, 10),
    (AROMATIC_UPLIFTING, 3),
    (AROMATIC_SPARK, 5),
    (AROMATIC_POISON, 4),
];

// 原版宿主 items::give 单批限制 <= 2 项（v142 回退使用）；v145 起按 2 件自动分批发放 4 种初始香药
static STARTING_ITEMS: [[i32; 3]; 2] = [
    [PERFUMER_BOTTLE_RAW, 1, -1],
    [(0x1000_0000 | PERFUMER_HOOD_RAW) as i32, 1, -1],
];

static STARTING_ITEMS_V145: [[i32; 3]; 4] = [
    [(0x4000_0000 | PERFUMER_EMPTY_BOTTLE) as i32, 10, -1],
    [(0x4000_0000 | AROMATIC_UPLIFTING) as i32, 3, -1],
    [(0x4000_0000 | AROMATIC_SPARK) as i32, 5, -1],
    [(0x4000_0000 | AROMATIC_POISON) as i32, 4, -1],
];

const TOWER_CLASS_REPLACE_KIT: u32 = 1;
const TOWER_CLASS_DISABLE_BASE_PASSIVE: u32 = 2;
const ID_PERFUMER_CLASS: &str = "tyh050828.perfumer:perfumer";

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TowerClassRulesV1 {
    pub flags: u32,
    pub weapons: [u32; 6],
    pub ammo: [u32; 4],
    pub ammo_count: [u32; 4],
    pub armor: [u32; 4],
    pub spells: [u32; 2],
}

fn perfumer_class_rules() -> TowerClassRulesV1 {
    TowerClassRulesV1 {
        flags: TOWER_CLASS_REPLACE_KIT | TOWER_CLASS_DISABLE_BASE_PASSIVE,
        weapons: [PERFUMER_SHIELD_RAW as u32, PERFUMER_BOTTLE_RAW as u32, 0, 0, 0, 0],
        ammo: [0; 4],
        ammo_count: [0; 4],
        armor: [
            PERFUMER_HOOD_RAW,
            PERFUMER_EXTRA_ARMOR_IDS[0],
            PERFUMER_EXTRA_ARMOR_IDS[1],
            PERFUMER_EXTRA_ARMOR_IDS[2],
        ],
        spells: [0; 2],
    }
}

const PERFUMER_ART_RGBA: &[u8] = include_bytes!("../assets/perfumer-art.rgba");

const ID_EMBER_ENDLESS_SATCHEL: &str = "tyh050828.perfumer:endless_satchel";
const ID_EMBER_SECRET_BLEND: &str = "tyh050828.perfumer:secret_blend";
const ID_EMBER_BLAZING_MIST: &str = "tyh050828.perfumer:blazing_mist";
const ID_EMBER_SUBLIME_AROMA: &str = "tyh050828.perfumer:sublime_aroma";
const ID_EMBER_AROMA_HARMONY: &str = "tyh050828.perfumer:aroma_harmony";

const KEY_PERFUMER_SEED: &str = "tyh050828.perfumer:seed";
const KEY_KIT_SEED: &str = "tyh050828.perfumer:kit_seed";
const KEY_ASH_SEED: &str = "tyh050828.perfumer:ash_seed";

const BIT_ENDLESS_SATCHEL: u32 = 1 << 0;
const BIT_SECRET_BLEND: u32 = 1 << 1;
const BIT_BLAZING_MIST: u32 = 1 << 2;
const BIT_SUBLIME_AROMA: u32 = 1 << 3;
const BIT_AROMA_HARMONY: u32 = 1 << 4;

const AROMATIC_MASK_ALL: u8 = (1u8 << AROMATIC_IDS.len()) - 1;
const HARMONY_ATK_PER_KIND_PCT: u16 = 10;
const HARMONY_DEF_PER_KIND_PCT: u16 = 8;

const BASE_RESONANCE_MS: u64 = 12_000;
const BASE_RESONANCE_BONUS_PCT: u16 = 20;
const BLAZING_RESONANCE_MS: u64 = 18_000;
const BLAZING_RESONANCE_BONUS_PCT: u16 = 35;

const SUBLIME_RESTORE_CD_MS: u64 = 1_500;
const SUBLIME_REFUND_CD_MS: u64 = 5_000;

#[repr(C)]
pub struct TowerModDesc {
    pub id: *const c_char,
    pub version: *const c_char,
    pub name: *const c_char,
    pub author: *const c_char,
    pub scope: u32,
}

#[repr(C)]
pub struct TowerEmberDef {
    pub id: *const c_char,
    pub name: *const c_char,
    pub effect: *const c_char,
    pub quality: u8,
    pub class_mask: u8,
    pub weight: u16,
}

#[repr(C)]
pub struct TowerClassDef {
    pub id: *const c_char,
    pub name: *const c_char,
    pub role: *const c_char,
    pub passive_name: *const c_char,
    pub passive_desc: *const c_char,
    pub base_class_index: u8,
    pub starting_talisman: u32,
    pub starting_items: *const [i32; 3],
    pub starting_item_count: u32,
}

#[repr(C)]
pub struct TowerBossAffixDef {
    pub id: *const c_char,
    pub title: *const c_char,
    pub desc: *const c_char,
    pub weight: u16,
    pub hp_rate: f32,
    pub atk_rate: f32,
    pub damage_cut_rate: f32,
}

#[repr(C)]
pub struct TowerEventDef {
    pub id: *const c_char,
    pub title: *const c_char,
    pub desc: *const c_char,
    pub weight: u16,
    pub min_act: u8,
}

#[repr(C)]
pub struct TowerShopItemDef {
    pub id: *const c_char,
    pub item_kind: u8,
    pub item_id: i32,
    pub price: i32,
    pub quantity: i16,
    pub weight: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TowerRunSnapshot {
    pub active: u8,
    pub in_combat: u8,
    pub act: u8,
    pub base_class_index: u8,
    pub node_id: u32,
    pub seed: u64,
    pub player_hp: i32,
    pub player_max_hp: i32,
    pub player_fp: i32,
    pub player_max_fp: i32,
}

#[repr(C)]
pub struct TowerTickContext {
    pub snapshot: TowerRunSnapshot,
    pub uptime_ms: u64,
}

#[repr(C)]
pub struct TowerRunContext {
    pub snapshot: TowerRunSnapshot,
}

#[repr(C)]
pub struct TowerRoomContext {
    pub snapshot: TowerRunSnapshot,
    pub room_kind: u8,
    pub cleared: u8,
    pub custom_event_id: *const c_char,
}

#[repr(C)]
pub struct TowerHitContext {
    pub target_is_player: u8,
    pub attacker_is_player: u8,
    pub damage: i32,
    pub hp_before: i32,
}

#[repr(C)]
pub struct TowerHooksV1 {
    pub on_tick: Option<extern "C" fn(*const TowerTickContext)>,
    pub on_run_start: Option<extern "C" fn(*const TowerRunContext)>,
    pub on_room_enter: Option<extern "C" fn(*const TowerRoomContext)>,
    pub on_room_clear: Option<extern "C" fn(*const TowerRoomContext)>,
    pub on_damage_hit: Option<extern "C" fn(*const TowerHitContext)>,
    pub on_player_dodge: Option<extern "C" fn(*const TowerTickContext)>,
}

#[repr(C)]
pub struct TowerPluginApiV1 {
    pub api_version: u32,
    pub struct_size: u32,
    pub register_mod: extern "C" fn(*const TowerModDesc) -> i32,
    pub log_message: extern "C" fn(i32, *const c_char),
    pub register_ember: extern "C" fn(i32, *const TowerEmberDef) -> i32,
    pub register_class: extern "C" fn(i32, *const TowerClassDef) -> i32,
    pub register_boss_affix: extern "C" fn(i32, *const TowerBossAffixDef) -> i32,
    pub register_event: extern "C" fn(i32, *const TowerEventDef) -> i32,
    pub register_shop_item: extern "C" fn(i32, *const TowerShopItemDef) -> i32,
    pub register_hooks: extern "C" fn(i32, *const TowerHooksV1) -> i32,
    pub give_item: extern "C" fn(i32, i32, i32) -> i32,
    pub apply_player_speffect: extern "C" fn(i32) -> i32,
    pub remove_player_speffect: extern "C" fn(i32) -> i32,
    pub show_notice: extern "C" fn(*const c_char, u32) -> i32,
    pub has_custom_ember: extern "C" fn(*const c_char) -> i32,
    pub grant_custom_ember: extern "C" fn(*const c_char) -> i32,
    pub get_custom_state: extern "C" fn(*const c_char, *mut c_char, u32) -> i32,
    pub set_custom_state: extern "C" fn(*const c_char, *const c_char) -> i32,
    pub query_run_snapshot: extern "C" fn(*mut TowerRunSnapshot) -> i32,
    pub register_fmg_text: extern "C" fn(i32, *const c_char) -> i32,
    pub register_image: Option<extern "C" fn(i32, *const c_char, *const u8, u32, u32) -> i32>,
    pub set_ember_icon: Option<extern "C" fn(i32, *const c_char, *const c_char) -> i32>,
    pub set_class_art: Option<extern "C" fn(i32, *const c_char, *const c_char) -> i32>,
    pub set_class_rules: Option<extern "C" fn(i32, *const c_char, *const TowerClassRulesV1) -> i32>,
    pub register_class_hooks: Option<extern "C" fn(i32, *const c_char, *const TowerHooksV1) -> i32>,
    pub get_custom_class_id: Option<extern "C" fn(*mut c_char, u32) -> i32>,
}

static HOST_API: AtomicUsize = AtomicUsize::new(0);
static MOD_HANDLE: AtomicI32 = AtomicI32::new(-1);
static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static HAS_CLASS_RULES: AtomicBool = AtomicBool::new(false);

fn active_custom_class_id() -> Option<String> {
    if !HAS_CLASS_RULES.load(Ordering::Acquire) {
        return None;
    }
    let api = api_ref()?;
    let getter = api.get_custom_class_id?;
    let mut buf = [0u8; 96];
    let rc = getter(buf.as_mut_ptr() as *mut c_char, buf.len() as u32);
    if rc <= 0 {
        return None;
    }
    let len = (rc as usize).min(buf.len() - 1);
    std::str::from_utf8(&buf[..len]).ok().map(str::to_owned)
}

// 战斗钩子快路径原子快照（禁止在伤害回调里拿重锁或读写游戏世界对象）
static RNG_STATE: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static WAS_ACTIVE: AtomicBool = AtomicBool::new(false);
static OWNER_BITS: AtomicU64 = AtomicU64::new(0);
static EMBER_FLAGS: AtomicU32 = AtomicU32::new(0);
static USED_AROMATICS_MASK: AtomicU8 = AtomicU8::new(0);
static UPTIME_MS: AtomicU64 = AtomicU64::new(0);

static RESONANCE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static RESONANCE_MAX_MS: AtomicU64 = AtomicU64::new(BASE_RESONANCE_MS);
static RESONANCE_BONUS_PCT: AtomicU16 = AtomicU16::new(BASE_RESONANCE_BONUS_PCT);

static LAST_SUBLIME_RESTORE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_SUBLIME_REFUND_MS: AtomicU64 = AtomicU64::new(0);
static PENDING_STAMINA_ADD: AtomicI32 = AtomicI32::new(0);
static PENDING_FP_ADD: AtomicI32 = AtomicI32::new(0);
static PENDING_SPARK_REFILL: AtomicI32 = AtomicI32::new(0);

static RUNTIME: OnceLock<Mutex<RuntimeState>> = OnceLock::new();

#[derive(Default)]
struct RuntimeState {
    confirmed_run: bool,
    not_perfumer_run: bool,
    kit_granted: bool,
    last_room_kind: u8,
    last_refill_node: Option<(u64, u8, u32)>,
    last_counts: Option<[u64; 6]>,
    skip_consume_check: bool,
    harmony_room_key: Option<(u64, u8, u32)>,
    used_aromatics_mask: u8,
    ash_granted: bool,
    pending_ash_swap: Option<starting_ash::PendingAshSwap>,
}

fn runtime_state() -> &'static Mutex<RuntimeState> {
    RUNTIME.get_or_init(|| Mutex::new(RuntimeState::default()))
}

fn api_ref() -> Option<&'static TowerPluginApiV1> {
    let ptr = HOST_API.load(Ordering::Acquire) as *const TowerPluginApiV1;
    unsafe { ptr.as_ref() }
}

pub(crate) fn emit_log(msg: impl Into<String>) {
    let Some(api) = api_ref() else { return };
    let handle = MOD_HANDLE.load(Ordering::Acquire);
    if handle >= 0
        && let Ok(c) = CString::new(msg.into())
    {
        (api.log_message)(handle, c.as_ptr());
    }
}

fn show_notice(msg: &str, duration_ms: u32) {
    let Some(api) = api_ref() else { return };
    if let Ok(c) = CString::new(msg) {
        let _ = (api.show_notice)(c.as_ptr(), duration_ms);
    }
}

fn give_item(item_id: i32, quantity: i32, ash_of_war: i32) {
    let Some(api) = api_ref() else { return };
    let _ = (api.give_item)(item_id, quantity, ash_of_war);
}

fn has_ember(id: &str) -> bool {
    let Some(api) = api_ref() else { return false };
    let Ok(c) = CString::new(id) else {
        return false;
    };
    (api.has_custom_ember)(c.as_ptr()) == 1
}

fn has_state(key: &str) -> bool {
    get_state_string(key).is_some_and(|s| !s.is_empty())
}

fn get_state_string(key: &str) -> Option<String> {
    let api = api_ref()?;
    let ckey = CString::new(key).ok()?;
    let mut buf = [0u8; 64];
    let rc = (api.get_custom_state)(ckey.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len() as u32);
    if rc <= 0 {
        return None;
    }
    let len = (rc as usize).min(buf.len() - 1);
    std::str::from_utf8(&buf[..len]).ok().map(|s| s.trim().to_owned())
}

fn set_state_u64(key: &str, val: u64) {
    set_state_string(key, &val.to_string());
}

fn set_state_string(key: &str, val: &str) {
    let Some(api) = api_ref() else { return };
    if let (Ok(k), Ok(v)) = (CString::new(key), CString::new(val)) {
        let _ = (api.set_custom_state)(k.as_ptr(), v.as_ptr());
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn next_rand() -> u64 {
    let mut cur = RNG_STATE.load(Ordering::Relaxed);
    if cur == 0 {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x5eed_cafe_1234_5678, |d| d.as_nanos() as u64)
            ^ UPTIME_MS.load(Ordering::Relaxed).wrapping_add(1);
        let _ = RNG_STATE.compare_exchange(0, seed.max(1), Ordering::Relaxed, Ordering::Relaxed);
        cur = RNG_STATE.load(Ordering::Relaxed);
    }
    loop {
        let next = splitmix64(cur);
        match RNG_STATE.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(observed) => cur = observed,
        }
    }
}

/// 纯函数：根据香雾共振加成百分比缩放命中伤害
pub fn scale_resonance_damage(damage: i32, bonus_pct: u16) -> i32 {
    if damage <= 0 {
        return damage.max(0);
    }
    ((i64::from(damage) * i64::from(100 + bonus_pct)) / 100).max(1) as i32
}

/// 纯函数：根据是否持有「烈焰香雾」返回共振配置（持续毫秒, 增伤百分比）
pub fn resonance_params(blazing_mist: bool) -> (u64, u16) {
    if blazing_mist {
        (BLAZING_RESONANCE_MS, BLAZING_RESONANCE_BONUS_PCT)
    } else {
        (BASE_RESONANCE_MS, BASE_RESONANCE_BONUS_PCT)
    }
}

/// 纯函数：统计本次 tick 消耗了哪些种类的调香瓶道具（按 `AROMATIC_IDS` 位掩码返回）
pub fn consumed_aromatics_mask(prev: [u64; 6], cur: [u64; 6]) -> u8 {
    let mut mask = 0u8;
    for i in 0..AROMATIC_IDS.len() {
        if cur[i] < prev[i] {
            mask |= 1u8 << i;
        }
    }
    mask
}

/// 纯函数：统计已使用过的不同调香瓶道具种数（0..=6）
pub fn count_used_aromatics(mask: u8) -> u8 {
    (mask & AROMATIC_MASK_ALL).count_ones() as u8
}

/// 纯函数：根据已使用的不同香药种数返回「百香交响」的 (增伤%, 减伤%)
pub fn harmony_bonuses(used_kinds: u8) -> (u16, u16) {
    let n = u16::from(used_kinds.min(AROMATIC_IDS.len() as u8));
    (n * HARMONY_ATK_PER_KIND_PCT, n * HARMONY_DEF_PER_KIND_PCT)
}

/// 纯函数：根据当前房间键 `(seed, act, node_id)` 同步「百香交响」的本关计数，
/// 切回地图（`node_id == u32::MAX`）或进入下一关时自动清零。
pub fn sync_harmony_room(
    current_room: &mut Option<(u64, u8, u32)>,
    used_mask: &mut u8,
    seed: u64,
    act: u8,
    node_id: u32,
) -> bool {
    let next_room = (node_id != u32::MAX).then_some((seed, act, node_id));
    if *current_room != next_room {
        *current_room = next_room;
        if *used_mask != 0 {
            *used_mask = 0;
            return true;
        }
    }
    false
}

/// 纯函数：按减伤百分比缩放玩家受到的伤害（保留至少 1 点非零伤害）
pub fn scale_incoming_damage(damage: i32, defense_pct: u16) -> i32 {
    if damage <= 0 {
        return damage.max(0);
    }
    let def = defense_pct.min(80);
    if def == 0 {
        return damage;
    }
    ((i64::from(damage) * i64::from(100 - def)) / 100).max(1) as i32
}

fn try_take_cooldown(slot: &AtomicU64, now: u64, cooldown_ms: u64) -> bool {
    let mut prev = slot.load(Ordering::Acquire);
    loop {
        if prev != 0 && now.saturating_sub(prev) < cooldown_ms {
            return false;
        }
        match slot.compare_exchange_weak(prev, now.max(1), Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(observed) => prev = observed,
        }
    }
}

fn perfumer_damage_filter(
    target_handle: u64,
    _target_addr: usize,
    attacker_handle: Option<u64>,
    _hp_before: i32,
    damage: i32,
) -> Option<i32> {
    if !ACTIVE.load(Ordering::Acquire) || damage <= 0 {
        return None;
    }
    let owner = OWNER_BITS.load(Ordering::Acquire);
    if owner == 0 {
        return None;
    }

    let ember_flags = EMBER_FLAGS.load(Ordering::Acquire);
    let harmony_count = if (ember_flags & BIT_AROMA_HARMONY) != 0 {
        count_used_aromatics(USED_AROMATICS_MASK.load(Ordering::Acquire))
    } else {
        0
    };
    let (harmony_atk_pct, harmony_def_pct) = harmony_bonuses(harmony_count);

    // 玩家受击：应用「百香交响」减伤
    if target_handle == owner {
        if attacker_handle == Some(owner) || harmony_def_pct == 0 {
            return None;
        }
        let reduced = scale_incoming_damage(damage, harmony_def_pct);
        return (reduced != damage).then_some(reduced);
    }

    // 玩家造成伤害：叠加香雾共振与「百香交响」增伤
    if attacker_handle != Some(owner) {
        return None;
    }
    let now = UPTIME_MS.load(Ordering::Acquire);
    let until = RESONANCE_UNTIL_MS.load(Ordering::Acquire);
    let resonance_active = until != 0 && now < until;
    let resonance_pct = if resonance_active {
        if (ember_flags & BIT_SUBLIME_AROMA) != 0 {
            if try_take_cooldown(&LAST_SUBLIME_RESTORE_MS, now, SUBLIME_RESTORE_CD_MS) {
                PENDING_STAMINA_ADD.fetch_add(18, Ordering::Relaxed);
                PENDING_FP_ADD.fetch_add(10, Ordering::Relaxed);
            }
            if try_take_cooldown(&LAST_SUBLIME_REFUND_MS, now, SUBLIME_REFUND_CD_MS)
                && (next_rand() % 100) < 25
            {
                PENDING_SPARK_REFILL.fetch_add(1, Ordering::Relaxed);
            }
        }
        RESONANCE_BONUS_PCT.load(Ordering::Acquire)
    } else {
        0
    };

    let total_bonus_pct = resonance_pct.saturating_add(harmony_atk_pct);
    if total_bonus_pct == 0 {
        return None;
    }
    Some(scale_resonance_damage(damage, total_bonus_pct))
}

fn disable_runtime_hooks() {
    ACTIVE.store(false, Ordering::Release);
    OWNER_BITS.store(0, Ordering::Release);
    EMBER_FLAGS.store(0, Ordering::Release);
    USED_AROMATICS_MASK.store(0, Ordering::Release);
    RESONANCE_UNTIL_MS.store(0, Ordering::Release);
    damage_hook::set_filter(None);
    hud::update(PerfumerHudState::default());
}

fn read_ember_flags() -> u32 {
    let mut f = 0;
    if has_ember(ID_EMBER_ENDLESS_SATCHEL) { f |= BIT_ENDLESS_SATCHEL; }
    if has_ember(ID_EMBER_SECRET_BLEND) { f |= BIT_SECRET_BLEND; }
    if has_ember(ID_EMBER_BLAZING_MIST) { f |= BIT_BLAZING_MIST; }
    if has_ember(ID_EMBER_SUBLIME_AROMA) { f |= BIT_SUBLIME_AROMA; }
    if has_ember(ID_EMBER_AROMA_HARMONY) { f |= BIT_AROMA_HARMONY; }
    f
}

fn count_goods(data: &PlayerGameData, param_id: u32) -> u64 {
    let Ok(target) = ItemId::new(ItemCategory::Goods, param_id) else {
        return 0;
    };
    let sum = |list: &[fromsoftware_shared::MaybeEmpty<eldenring::cs::EquipInventoryDataListEntry>]| {
        list.iter()
            .non_empty()
            .filter(|e| e.item_id == target)
            .map(|e| u64::from(e.quantity))
            .sum::<u64>()
    };
    let bag = &data.equipment.equip_inventory_data.items_data;
    let stored = data.storage.as_ref().map_or(0, |s| {
        sum(s.items_data.normal_entries())
            + sum(s.items_data.key_entries()).max(sum(s.items_data.multiplay_key_entries()))
    });
    sum(bag.normal_entries())
        + sum(bag.key_entries()).max(sum(bag.multiplay_key_entries()))
        + stored
}

fn read_aromatic_counts(data: &PlayerGameData) -> [u64; 6] {
    let mut counts = [0u64; 6];
    for (i, &id) in AROMATIC_IDS.iter().enumerate() {
        counts[i] = count_goods(data, id);
    }
    counts
}

fn detect_perfumer_inventory(world: &WorldChrMan) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(player) = world.main_player.as_ref() else {
            return false;
        };
        let Ok(hood) = ItemId::new(ItemCategory::Protector, PERFUMER_HOOD_RAW) else {
            return false;
        };
        let data = unsafe { player.player_game_data.as_ref() };
        let mut has_bottle = false;
        let mut has_hood = false;
        for entry in data.equipment.equip_inventory_data.items_data.items() {
            if entry.quantity == 0 {
                continue;
            }
            if entry.item_id.category() == ItemCategory::Weapon
                && (entry.item_id.param_id() / 100) * 100 == PERFUMER_BOTTLE_RAW as u32
            {
                has_bottle = true;
            } else if entry.item_id == hood {
                has_hood = true;
            }
            if has_bottle && has_hood {
                return true;
            }
        }
        false
    }))
    .unwrap_or(false)
}

fn is_combat_room(room_kind: u8) -> bool {
    matches!(room_kind, 1..=3)
}

fn is_refill_room(room_kind: u8) -> bool {
    matches!(room_kind, 1..=3 | 7)
}

/// 判定当前节点是否应触发不枯香囊补给：
/// 上游 v145 以 u32::MAX 作为空节点哨兵（node_id == 0 为第 0 号真实房间），
/// 同时允许断线重连后战斗中兜底触发。
pub fn should_refill_room(room_kind: u8, node_id: u32, in_combat: bool) -> bool {
    (is_refill_room(room_kind) || in_combat) && node_id != u32::MAX
}

/// 判断 `on_run_start` 是否属于跨幕切换（宿主在第 2 幕及之后会混洗 `snapshot.seed` 并再次触发该回调）
pub fn is_act_transition_start(act: u8) -> bool {
    act > 1
}

/// 判断当前快照是否应执行一次性第 1 幕开局初始化（旧宿主补装 / 起手随机战灰替换）
pub fn should_run_act1_setup(act: u8, already_done: bool) -> bool {
    act == 1 && !already_done
}

fn grant_starting_kit_if_needed(seed: u64, act: u8, kit_done: bool) {
    if !should_run_act1_setup(act, kit_done) {
        return;
    }
    give_item(PERFUMER_SHIELD_RAW, 1, -1);
    for &armor_id in &PERFUMER_EXTRA_ARMOR_IDS {
        give_item((0x1000_0000 | armor_id) as i32, 1, -1);
    }
    give_item((0x4000_0000 | PERFUMER_EMPTY_BOTTLE) as i32, 10, -1);
    give_item((0x4000_0000 | AROMATIC_UPLIFTING) as i32, 3, -1);
    give_item((0x4000_0000 | AROMATIC_SPARK) as i32, 5, -1);
    give_item((0x4000_0000 | AROMATIC_POISON) as i32, 4, -1);
    set_state_u64(KEY_KIT_SEED, seed);
    if let Ok(mut rt) = runtime_state().lock() {
        rt.kit_granted = true;
        rt.skip_consume_check = true;
    }
    show_notice("调香师开局装备与全套基础香药已发入背包", 4000);
}

fn refill_for_room_if_needed(
    data: &PlayerGameData,
    seed: u64,
    act: u8,
    node_id: u32,
    room_kind: u8,
    in_combat: bool,
) {
    if !should_refill_room(room_kind, node_id, in_combat) {
        return;
    }
    let key = (seed, act, node_id);
    if let Ok(mut rt) = runtime_state().lock() {
        if rt.last_refill_node == Some(key) {
            return;
        }
        rt.last_refill_node = Some(key);
        rt.skip_consume_check = true;
    } else {
        return;
    }

    let mut refilled = false;
    for &(id, min_qty) in &REFILL_TARGETS {
        let have = count_goods(data, id) as i32;
        if have < min_qty {
            give_item((0x4000_0000 | id) as i32, min_qty - have, -1);
            refilled = true;
        }
    }
    if refilled {
        hud::push_toast("不枯香囊 · 已补齐基础香药", [228, 198, 136]);
    }
}

fn reset_run_runtime_state() {
    if let Ok(mut rt) = runtime_state().lock() {
        *rt = RuntimeState::default();
    }
    USED_AROMATICS_MASK.store(0, Ordering::Release);
    RESONANCE_UNTIL_MS.store(0, Ordering::Release);
    RESONANCE_MAX_MS.store(BASE_RESONANCE_MS, Ordering::Release);
    RESONANCE_BONUS_PCT.store(BASE_RESONANCE_BONUS_PCT, Ordering::Release);
    LAST_SUBLIME_RESTORE_MS.store(0, Ordering::Release);
    LAST_SUBLIME_REFUND_MS.store(0, Ordering::Release);
    PENDING_STAMINA_ADD.store(0, Ordering::Relaxed);
    PENDING_FP_ADD.store(0, Ordering::Relaxed);
    PENDING_SPARK_REFILL.store(0, Ordering::Relaxed);
}

extern "C" fn hook_on_run_start(ctx: *const TowerRunContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if is_act_transition_start(ctx.snapshot.act) {
            if let Ok(mut rt) = runtime_state().lock() {
                rt.last_room_kind = 0;
                rt.skip_consume_check = true;
                rt.harmony_room_key = None;
                rt.used_aromatics_mask = 0;
                rt.pending_ash_swap = None;
            }
            USED_AROMATICS_MASK.store(0, Ordering::Release);
        } else {
            reset_run_runtime_state();
        }

        if ctx.snapshot.base_class_index != BASE_CLASS_SAMURAI {
            disable_runtime_hooks();
        }
    }));
}

extern "C" fn hook_on_room_enter(ctx: *const TowerRoomContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut rt) = runtime_state().lock() {
            let rt = &mut *rt;
            rt.last_room_kind = ctx.room_kind;
            let s = &ctx.snapshot;
            sync_harmony_room(
                &mut rt.harmony_room_key,
                &mut rt.used_aromatics_mask,
                s.seed,
                s.act,
                s.node_id,
            );
            USED_AROMATICS_MASK.store(rt.used_aromatics_mask, Ordering::Release);
        }

        if is_combat_room(ctx.room_kind) && has_ember(ID_EMBER_SECRET_BLEND) {
            let pool = [AROMATIC_IRONJAR as i32, AROMATIC_BLOODBOIL as i32, AROMATIC_ACID as i32];
            let mix = ctx.snapshot.seed ^ u64::from(ctx.snapshot.node_id).wrapping_mul(7919);
            let idx = (mix as usize) % pool.len();
            give_item((0x4000_0000 | pool[idx] as u32) as i32, 1, -1);
            let label = match pool[idx] as u32 {
                AROMATIC_IRONJAR => "铁壶香",
                AROMATIC_BLOODBOIL => "狂热香",
                _ => "酸雾香",
            };
            hud::push_toast(format!("秘药调和 · 调制 {label} ×1"), [235, 206, 134]);
            show_notice(&format!("秘药调和：调制了 1 瓶高阶香药（{label}）"), 2800);
        }
    }));
}

extern "C" fn hook_on_room_clear(ctx: *const TowerRoomContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut rt) = runtime_state().lock() {
            rt.used_aromatics_mask = 0;
        }
        USED_AROMATICS_MASK.store(0, Ordering::Release);

        if is_combat_room(ctx.room_kind) && has_ember(ID_EMBER_ENDLESS_SATCHEL) {
            give_item((0x4000_0000 | AROMATIC_UPLIFTING) as i32, 1, -1);
            give_item((0x4000_0000 | AROMATIC_SPARK) as i32, 2, -1);
            give_item((0x4000_0000 | AROMATIC_POISON) as i32, 1, -1);
            hud::push_toast("不枯香囊·进阶：战后补香完成", [228, 198, 136]);
            show_notice("不枯香囊·进阶：已补充振奋香 ×1、火花香 ×2、毒雾香 ×1", 2800);
        }
    }));
}

extern "C" fn hook_on_tick(ctx: *const TowerTickContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    UPTIME_MS.store(ctx.uptime_ms, Ordering::Relaxed);

    if ctx.snapshot.active == 0 {
        if WAS_ACTIVE.swap(false, Ordering::AcqRel) {
            reset_run_runtime_state();
        }
        disable_runtime_hooks();
        return;
    }
    WAS_ACTIVE.store(true, Ordering::Release);

    let _ = catch_unwind(AssertUnwindSafe(|| {
        let seed = ctx.snapshot.seed;
        let act = ctx.snapshot.act;
        let (is_perfumer, kit_done, ash_done, room_kind) = {
            let Ok(rt) = runtime_state().lock() else {
                return;
            };
            if rt.not_perfumer_run {
                return;
            }
            (
                rt.confirmed_run || has_state(KEY_PERFUMER_SEED),
                rt.kit_granted || has_state(KEY_KIT_SEED),
                rt.ash_granted || has_state(KEY_ASH_SEED),
                rt.last_room_kind,
            )
        };

        let Ok(world) = (unsafe { WorldChrMan::instance_mut() }) else {
            return;
        };

        if HAS_CLASS_RULES.load(Ordering::Acquire) {
            if !is_perfumer {
                match active_custom_class_id().as_deref() {
                    Some(ID_PERFUMER_CLASS) => {
                        set_state_u64(KEY_PERFUMER_SEED, seed);
                        if let Ok(mut rt) = runtime_state().lock() {
                            rt.confirmed_run = true;
                        }
                        show_notice("【调香师已就位】不枯香囊与香雾共振已激活", 4500);
                        emit_log(format!("perfumer v145 run confirmed seed={seed}"));
                    }
                    Some(_) => {
                        if let Ok(mut rt) = runtime_state().lock() {
                            rt.not_perfumer_run = true;
                        }
                        disable_runtime_hooks();
                        return;
                    }
                    None => {
                        if ctx.snapshot.in_combat != 0 {
                            if let Ok(mut rt) = runtime_state().lock() {
                                rt.not_perfumer_run = true;
                            }
                        }
                        disable_runtime_hooks();
                        return;
                    }
                }
            } else if let Ok(mut rt) = runtime_state().lock() {
                rt.confirmed_run = true;
            }
        } else if !is_perfumer {
            if ctx.snapshot.base_class_index != BASE_CLASS_SAMURAI {
                if let Ok(mut rt) = runtime_state().lock() {
                    rt.not_perfumer_run = true;
                }
                disable_runtime_hooks();
                return;
            }
            if detect_perfumer_inventory(world) {
                set_state_u64(KEY_PERFUMER_SEED, seed);
                if let Ok(mut rt) = runtime_state().lock() {
                    rt.confirmed_run = true;
                }
                show_notice("【调香师已就位】不枯香囊与香雾共振已激活", 4500);
                emit_log(format!("perfumer run detected seed={seed}"));
            } else {
                if ctx.snapshot.in_combat != 0 {
                    if let Ok(mut rt) = runtime_state().lock() {
                        rt.not_perfumer_run = true;
                    }
                    disable_runtime_hooks();
                }
                return;
            }
        }

        let Some(player) = world.main_player.as_mut() else {
            disable_runtime_hooks();
            return;
        };
        if player.chr_ins.chr_flags1c5.death_flag() || player.chr_ins.modules.data.hp <= 0 {
            ACTIVE.store(false, Ordering::Release);
            damage_hook::set_filter(None);
            return;
        }

        // v145 下武器、防具、护符与 4 种香药已由宿主原生发放；仅 v142 回退需补发余下装备
        let uses_class_rules = HAS_CLASS_RULES.load(Ordering::Acquire);
        if !uses_class_rules {
            grant_starting_kit_if_needed(seed, act, kit_done);
        }

        let data = unsafe { player.player_game_data.as_mut() };

        // 补齐起手武器（火花调香瓶）与盾牌（调香师盾）的原版随机战灰，并自动装入 R1/L1、清理白板旧件
        let pending_swap = runtime_state()
            .lock()
            .ok()
            .and_then(|mut rt| rt.pending_ash_swap.take());
        if let Some(mut swap) = pending_swap {
            if swap.seed == seed {
                match starting_ash::step_pending_swap(data, &mut swap) {
                    starting_ash::SwapProgress::Waiting => {
                        if let Ok(mut rt) = runtime_state().lock() {
                            rt.pending_ash_swap = Some(swap);
                        }
                    }
                    starting_ash::SwapProgress::Completed { equipped, removed_old } => {
                        emit_log(format!(
                            "perfumer starting ash ready seed={seed} wep_gem={} shd_gem={} equipped={equipped} removed_old={removed_old}",
                            swap.wep_gem, swap.shield_gem
                        ));
                        if equipped {
                            hud::push_toast("起手装备已附带随机战灰", [228, 198, 136]);
                        } else {
                            hud::push_toast("随机战灰装备已发入背包", [228, 198, 136]);
                        }
                    }
                    starting_ash::SwapProgress::TimedOut => {
                        emit_log(format!("perfumer starting ash swap timed out seed={seed}"));
                    }
                }
            }
        } else if should_run_act1_setup(act, ash_done)
            && ctx.snapshot.in_combat == 0
            && (uses_class_rules || kit_done || has_state(KEY_KIT_SEED))
            && let Some(swap) = starting_ash::try_begin_upgrade(
                data,
                seed,
                PERFUMER_BOTTLE_RAW,
                PERFUMER_SHIELD_RAW,
                give_item,
            )
        {
            set_state_u64(KEY_ASH_SEED, seed);
            emit_log(format!(
                "perfumer starting ash rolled seed={seed} wep_gem={} shd_gem={}",
                swap.wep_gem, swap.shield_gem
            ));
            if let Ok(mut rt) = runtime_state().lock() {
                rt.ash_granted = true;
                rt.pending_ash_swap = Some(swap);
            }
        }
        if uses_class_rules || kit_done || has_state(KEY_KIT_SEED) || act > 1 {
            refill_for_room_if_needed(
                data,
                seed,
                act,
                ctx.snapshot.node_id,
                room_kind,
                ctx.snapshot.in_combat != 0,
            );
        }

        // 处理「秘香升华」伤害钩子入队的精力、专注与火花香返还
        let stam_add = PENDING_STAMINA_ADD.swap(0, Ordering::AcqRel);
        let fp_add = PENDING_FP_ADD.swap(0, Ordering::AcqRel);
        if stam_add > 0 || fp_add > 0 {
            let v = &mut player.chr_ins.modules.data;
            if stam_add > 0 {
                v.stamina = (v.stamina + stam_add).min(v.max_stamina);
            }
            if fp_add > 0 {
                v.fp = (v.fp + fp_add).min(v.max_fp);
            }
        }
        let spark_add = PENDING_SPARK_REFILL.swap(0, Ordering::AcqRel);
        if spark_add > 0 {
            give_item((0x4000_0000 | AROMATIC_SPARK) as i32, spark_add, -1);
            if let Ok(mut rt) = runtime_state().lock() {
                rt.skip_consume_check = true;
            }
            hud::push_toast(
                format!("秘香升华 · 返还火花香 ×{spark_add}"),
                [245, 224, 148],
            );
        }

        let flags = read_ember_flags();
        let blazing = (flags & BIT_BLAZING_MIST) != 0;
        let sublime = (flags & BIT_SUBLIME_AROMA) != 0;
        let harmony = (flags & BIT_AROMA_HARMONY) != 0;

        // 实时检测香药消耗，触发香雾共振并记录本关不同调香瓶道具种类（用于「百香交响」）
        let cur_counts = read_aromatic_counts(data);
        let in_combat_window = ctx.snapshot.in_combat != 0 || is_combat_room(room_kind);
        let mut consumed_mask = 0u8;
        let mut new_kinds = 0u8;
        let mut used_mask = 0u8;
        if let Ok(mut rt) = runtime_state().lock() {
            let skip = std::mem::take(&mut rt.skip_consume_check);
            let (mut room_key, mut mask) = (rt.harmony_room_key, rt.used_aromatics_mask);
            sync_harmony_room(&mut room_key, &mut mask, seed, act, ctx.snapshot.node_id);
            rt.harmony_room_key = room_key;
            rt.used_aromatics_mask = mask;
            if !skip
                && in_combat_window
                && let Some(prev_counts) = rt.last_counts
            {
                consumed_mask = consumed_aromatics_mask(prev_counts, cur_counts);
                new_kinds = consumed_mask & !rt.used_aromatics_mask;
                if new_kinds != 0 {
                    rt.used_aromatics_mask |= consumed_mask;
                }
            }
            used_mask = rt.used_aromatics_mask;
            rt.last_counts = Some(cur_counts);
        }

        let triggered_resonance = consumed_mask != 0;
        let harmony_count = count_used_aromatics(used_mask);
        let (harmony_atk_pct, harmony_def_pct) = harmony_bonuses(harmony_count);

        if triggered_resonance {
            let (duration_ms, bonus_pct) = resonance_params(blazing);
            RESONANCE_MAX_MS.store(duration_ms, Ordering::Release);
            RESONANCE_BONUS_PCT.store(bonus_pct, Ordering::Release);
            RESONANCE_UNTIL_MS.store(ctx.uptime_ms.saturating_add(duration_ms), Ordering::Release);
            if harmony && new_kinds != 0 {
                hud::push_toast(
                    format!(
                        "百香交响 {harmony_count}/6 · 全伤 +{harmony_atk_pct}% / 减伤 +{harmony_def_pct}%（共振激活）"
                    ),
                    [184, 232, 156],
                );
            } else if blazing {
                hud::push_toast(
                    format!("烈焰香雾共振 · 全伤害 +{bonus_pct}% (18s)"),
                    [255, 168, 76],
                );
            } else {
                hud::push_toast(
                    format!("香雾共振激活 · 全伤害 +{bonus_pct}% (12s)"),
                    [245, 204, 110],
                );
            }
        }

        let owner_bits = unsafe {
            std::ptr::read_unaligned((&player.chr_ins.field_ins_handle as *const FieldInsHandle).cast::<u64>())
        };
        OWNER_BITS.store(owner_bits, Ordering::Release);
        EMBER_FLAGS.store(flags, Ordering::Release);
        USED_AROMATICS_MASK.store(used_mask, Ordering::Release);

        let hook_ok = HOOK_INSTALLED.load(Ordering::Acquire);
        if hook_ok {
            ACTIVE.store(true, Ordering::Release);
            damage_hook::set_filter(Some(perfumer_damage_filter));
        }

        let until_ms = RESONANCE_UNTIL_MS.load(Ordering::Acquire);
        let rem_ms = until_ms.saturating_sub(ctx.uptime_ms);
        let resonance_active = rem_ms > 0;
        let max_ms = RESONANCE_MAX_MS.load(Ordering::Acquire).max(1);
        let fe_visible = unsafe { CSFeManImp::instance() }
            .ok()
            .is_none_or(|fe| fe.hud_state != CSFeManHudState::HideAll);

        hud::update(PerfumerHudState {
            visible: fe_visible,
            resonance_active,
            resonance_remaining_tenths: ((rem_ms + 99) / 100).min(u64::from(u16::MAX)) as u16,
            resonance_max_tenths: ((max_ms + 99) / 100).min(u64::from(u16::MAX)) as u16,
            resonance_bonus_pct: RESONANCE_BONUS_PCT.load(Ordering::Acquire),
            blazing_mist: blazing,
            sublime_aroma: sublime,
            harmony_active: harmony,
            harmony_count,
            harmony_atk_pct,
            harmony_def_pct,
            hook_active: hook_ok,
        });
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn erdtree_tower_plugin_init(api: *const TowerPluginApiV1) -> i32 {
    let Some(api_ref) = (unsafe { api.as_ref() }) else {
        return TOWER_ERR_INVALID_ARG;
    };
    const BASE_V1_SIZE: usize = std::mem::offset_of!(TowerPluginApiV1, register_image);
    const ART_V1_SIZE: usize =
        std::mem::offset_of!(TowerPluginApiV1, set_class_art) + std::mem::size_of::<usize>();
    const CLASS_RULES_V1_SIZE: usize =
        std::mem::offset_of!(TowerPluginApiV1, get_custom_class_id) + std::mem::size_of::<usize>();

    if api_ref.api_version != API_VERSION || (api_ref.struct_size as usize) < BASE_V1_SIZE {
        return TOWER_ERR_INVALID_ARG;
    }

    let desc = TowerModDesc {
        id: c"tyh050828.perfumer".as_ptr(),
        version: c"1.1.5".as_ptr(),
        name: c"调香师职业（Demo）".as_ptr(),
        author: c"蓝波大人".as_ptr(),
        scope: SCOPE_GAMEPLAY,
    };
    let handle = (api_ref.register_mod)(&desc);
    if handle < 0 {
        return handle;
    }
    HOST_API.store(api as usize, Ordering::Release);
    MOD_HANDLE.store(handle, Ordering::Release);

    let supports_class_rules = (api_ref.struct_size as usize) >= CLASS_RULES_V1_SIZE
        && api_ref.set_class_rules.is_some()
        && api_ref.get_custom_class_id.is_some();

    let (items_ptr, items_len) = if supports_class_rules {
        (STARTING_ITEMS_V145.as_ptr(), STARTING_ITEMS_V145.len() as u32)
    } else {
        (STARTING_ITEMS.as_ptr(), STARTING_ITEMS.len() as u32)
    };

    let perfumer_class = TowerClassDef {
        id: c"tyh050828.perfumer:perfumer".as_ptr(),
        name: c"调香师 (Demo)".as_ptr(),
        role: c"元素调香 · 香瓶与香药".as_ptr(),
        passive_name: c"调香秘艺 / 香雾共振".as_ptr(),
        passive_desc: c"进房自动补全基础香药；使用香药后 12 秒内全伤害 +20%，携带全套调香师装备开局"
            .as_ptr(),
        base_class_index: BASE_CLASS_SAMURAI,
        starting_talisman: PERFUMER_TALISMAN,
        starting_items: items_ptr,
        starting_item_count: items_len,
    };
    let _ = (api_ref.register_class)(handle, &perfumer_class);

    if supports_class_rules && let Some(set_rules) = api_ref.set_class_rules {
        let rules = perfumer_class_rules();
        if set_rules(handle, c"tyh050828.perfumer:perfumer".as_ptr(), &rules) == TOWER_OK {
            HAS_CLASS_RULES.store(true, Ordering::Release);
        }
    }

    // 兼容未来 v143+ 宿主的自定义职业立绘接口（v142 因 struct_size 较小安全跳过）
    if (api_ref.struct_size as usize) >= ART_V1_SIZE
        && let (Some(reg_img), Some(set_art)) = (api_ref.register_image, api_ref.set_class_art)
    {
        if reg_img(
            handle,
            c"tyh050828.perfumer:class_art".as_ptr(),
            PERFUMER_ART_RGBA.as_ptr(),
            512,
            512,
        ) == TOWER_OK
        {
            let _ = set_art(
                handle,
                c"tyh050828.perfumer:perfumer".as_ptr(),
                c"tyh050828.perfumer:class_art".as_ptr(),
            );
        }
    }

    let class_mask = 1u8 << BASE_CLASS_SAMURAI;
    let embers = [
        TowerEmberDef {
            id: c"tyh050828.perfumer:endless_satchel".as_ptr(),
            name: c"不枯香囊·进阶".as_ptr(),
            effect: c"清理战斗房间后\n自动补充振奋香 ×1、火花香 ×2、毒雾香 ×1".as_ptr(),
            quality: 2,
            class_mask,
            weight: 60,
        },
        TowerEmberDef {
            id: c"tyh050828.perfumer:secret_blend".as_ptr(),
            name: c"秘药调和".as_ptr(),
            effect: c"进入战斗房间时\n随机调制 1 瓶高阶香药（铁壶 / 狂热 / 酸雾香）".as_ptr(),
            quality: 2,
            class_mask,
            weight: 55,
        },
        TowerEmberDef {
            id: c"tyh050828.perfumer:blazing_mist".as_ptr(),
            name: c"烈焰香雾".as_ptr(),
            effect: c"香雾共振全伤害加成提升至 +35%\n持续时间延长至 18 秒".as_ptr(),
            quality: 2,
            class_mask,
            weight: 50,
        },
        TowerEmberDef {
            id: c"tyh050828.perfumer:sublime_aroma".as_ptr(),
            name: c"秘香升华".as_ptr(),
            effect: c"香雾共振期间命中回复 18 精力与 10 专注（1.5s CD）\n有 25% 概率返还 1 瓶火花香（5s CD）"
                .as_ptr(),
            quality: 3,
            class_mask,
            weight: 35,
        },
        TowerEmberDef {
            id: c"tyh050828.perfumer:aroma_harmony".as_ptr(),
            name: c"百香交响".as_ptr(),
            effect: c"本关每使用 1 种不同调香瓶道具（共 6 种）\n获得全伤害 +10%、受击减伤 +8%（最高 +60% / 48%，下关重置）"
                .as_ptr(),
            quality: 3,
            class_mask,
            weight: 45,
        },
    ];
    for e in &embers {
        let _ = (api_ref.register_ember)(handle, e);
    }

    let shop_items = [
        (c"tyh050828.perfumer:bottle_chilling".as_ptr(), 0u8, 61_510_000, 1800, 1i16, 18u16),
        (c"tyh050828.perfumer:bottle_frenzy".as_ptr(), 0u8, 61_520_000, 1800, 1i16, 18u16),
        (c"tyh050828.perfumer:bottle_lightning".as_ptr(), 0u8, 61_530_000, 1800, 1i16, 18u16),
        (c"tyh050828.perfumer:bottle_poison".as_ptr(), 0u8, 61_540_000, 1800, 1i16, 18u16),
        (c"tyh050828.perfumer:aromatic_acid".as_ptr(), 3u8, 3_610, 350, 4i16, 22u16),
        (c"tyh050828.perfumer:aromatic_ironjar".as_ptr(), 3u8, 3_520, 500, 2i16, 22u16),
        (c"tyh050828.perfumer:aromatic_bloodboil".as_ptr(), 3u8, 3_550, 500, 2i16, 22u16),
    ];
    for (id, item_kind, item_id, price, quantity, weight) in shop_items {
        let def = TowerShopItemDef {
            id,
            item_kind,
            item_id,
            price,
            quantity,
            weight,
        };
        let _ = (api_ref.register_shop_item)(handle, &def);
    }

    let hooks = TowerHooksV1 {
        on_tick: Some(hook_on_tick),
        on_run_start: Some(hook_on_run_start),
        on_room_enter: Some(hook_on_room_enter),
        on_room_clear: Some(hook_on_room_clear),
        on_damage_hit: None,
        on_player_dodge: None,
    };
    let rc = (api_ref.register_hooks)(handle, &hooks);
    if rc < 0 {
        return rc;
    }

    match unsafe { damage_hook::install() } {
        Ok(()) => {
            HOOK_INSTALLED.store(true, Ordering::Release);
            emit_log("perfumer plugin v1.1.5 initialized (v145/v146 ClassRules + starting random ash + aroma harmony + before_hp hook)");
        }
        Err(e) => {
            HOOK_INSTALLED.store(false, Ordering::Release);
            emit_log(format!("perfumer plugin v1.1.5 safe fallback: {e}"));
        }
    }

    hud::start();
    TOWER_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_sdk_id(id: &str) -> bool {
        (2..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b':'))
            && !id.starts_with(['.', '_', '-', ':'])
            && !id.ends_with(['.', '_', '-', ':'])
    }

    #[test]
    fn sdk_ids_and_manifest_match_requirements() {
        assert!(valid_sdk_id("tyh050828.perfumer"));
        for id in [
            "tyh050828.perfumer:perfumer",
            "tyh050828.perfumer:class_art",
            ID_EMBER_ENDLESS_SATCHEL,
            ID_EMBER_SECRET_BLEND,
            ID_EMBER_BLAZING_MIST,
            ID_EMBER_SUBLIME_AROMA,
            ID_EMBER_AROMA_HARMONY,
            KEY_PERFUMER_SEED,
            KEY_KIT_SEED,
            KEY_ASH_SEED,
        ] {
            assert!(valid_sdk_id(id), "invalid id: {id}");
            assert!(id.contains(':'), "missing colon in {id}");
        }
        assert_eq!(std::mem::size_of::<TowerClassRulesV1>(), 21 * 4);
        let rules = perfumer_class_rules();
        assert_eq!(rules.flags, TOWER_CLASS_REPLACE_KIT | TOWER_CLASS_DISABLE_BASE_PASSIVE);
        assert!(
            rules
                .weapons
                .iter()
                .chain(&rules.armor)
                .all(|&id| id <= 0x0fff_ffff)
        );
        assert_eq!(STARTING_ITEMS.len(), 2);
        assert!(STARTING_ITEMS.len() <= 2, "host items::give rejects batches > 2");
        assert_eq!(STARTING_ITEMS_V145.len(), 4);
        assert_eq!(PERFUMER_ART_RGBA.len(), 512 * 512 * 4);

        let manifest = include_str!("../erdtree-tower-mod.json");
        assert!(manifest.contains("\"author\": \"蓝波大人\""));
        assert!(manifest.contains("\"asset\": \"perfumer_plugin.dll\""));
        assert!(manifest.contains("\"icon\": \"icon.png\""));
        assert!(manifest.contains("\"api_version\": 1"));
    }

    #[test]
    fn resonance_scaling_and_blazing_mist_work() {
        assert_eq!(resonance_params(false), (12_000, 20));
        assert_eq!(resonance_params(true), (18_000, 35));
        assert_eq!(scale_resonance_damage(1_000, 20), 1_200);
        assert_eq!(scale_resonance_damage(1_000, 35), 1_350);
        assert_eq!(scale_resonance_damage(0, 35), 0);
    }

    #[test]
    fn room_refill_handles_node_zero_and_sentinel() {
        assert!(should_refill_room(1, 0, false));
        assert!(should_refill_room(7, 0, false));
        assert!(!should_refill_room(1, u32::MAX, false));
        assert!(!should_refill_room(5, 0, false));
        assert!(should_refill_room(0, 0, true));
    }

    #[test]
    fn starting_ash_pools_and_roll_are_valid() {
        assert_eq!(starting_ash::WEAPON_ASH_POOL.len(), 108);
        assert_eq!(starting_ash::SHIELD_ASH_POOL.len(), 11);
        assert!(!starting_ash::WEAPON_ASH_POOL.contains(&30900));
        assert!(!starting_ash::WEAPON_ASH_POOL.contains(&91169));
        assert!(!starting_ash::SHIELD_ASH_POOL.contains(&30900));
        assert!(!starting_ash::SHIELD_ASH_POOL.contains(&91169));

        assert_eq!(starting_ash::roll_starting_ash(&[], 42, 1), None);
        let w1 = starting_ash::roll_starting_ash(&starting_ash::WEAPON_ASH_POOL, 12345, 0x5745_5041_5348_0001).unwrap();
        let w2 = starting_ash::roll_starting_ash(&starting_ash::WEAPON_ASH_POOL, 12345, 0x5745_5041_5348_0001).unwrap();
        assert_eq!(w1, w2);
        assert!(starting_ash::WEAPON_ASH_POOL.contains(&w1));

        let s1 = starting_ash::roll_starting_ash(&starting_ash::SHIELD_ASH_POOL, 12345, 0x5348_4441_5348_0002).unwrap();
        assert!(starting_ash::SHIELD_ASH_POOL.contains(&s1));
    }

    #[test]
    fn cross_act_guards_and_unupgraded_weapon_matching() {
        assert!(!is_act_transition_start(1));
        assert!(is_act_transition_start(2));
        assert!(is_act_transition_start(3));

        assert!(should_run_act1_setup(1, false));
        assert!(!should_run_act1_setup(1, true));
        assert!(!should_run_act1_setup(2, false));
        assert!(!should_run_act1_setup(3, false));

        let bottle_base = ItemId::new(ItemCategory::Weapon, PERFUMER_BOTTLE_RAW as u32).unwrap();
        let bottle_plus1 = ItemId::new(ItemCategory::Weapon, PERFUMER_BOTTLE_RAW as u32 + 1).unwrap();
        let bottle_plus15 = ItemId::new(ItemCategory::Weapon, PERFUMER_BOTTLE_RAW as u32 + 15).unwrap();
        let bottle_plus25 = ItemId::new(ItemCategory::Weapon, PERFUMER_BOTTLE_RAW as u32 + 25).unwrap();
        let bottle_infused = ItemId::new(ItemCategory::Weapon, PERFUMER_BOTTLE_RAW as u32 + 100).unwrap();
        let shield_base = ItemId::new(ItemCategory::Weapon, PERFUMER_SHIELD_RAW as u32).unwrap();
        let shield_plus5 = ItemId::new(ItemCategory::Weapon, PERFUMER_SHIELD_RAW as u32 + 5).unwrap();
        let hood = ItemId::new(ItemCategory::Protector, PERFUMER_HOOD_RAW).unwrap();
        let aromatic = ItemId::new(ItemCategory::Goods, AROMATIC_SPARK).unwrap();

        assert!(starting_ash::is_unupgraded_base_weapon(bottle_base, PERFUMER_BOTTLE_RAW));
        assert!(!starting_ash::is_unupgraded_base_weapon(bottle_plus1, PERFUMER_BOTTLE_RAW));
        assert!(!starting_ash::is_unupgraded_base_weapon(bottle_plus15, PERFUMER_BOTTLE_RAW));
        assert!(!starting_ash::is_unupgraded_base_weapon(bottle_plus25, PERFUMER_BOTTLE_RAW));
        assert!(!starting_ash::is_unupgraded_base_weapon(bottle_infused, PERFUMER_BOTTLE_RAW));

        assert!(starting_ash::is_unupgraded_base_weapon(shield_base, PERFUMER_SHIELD_RAW));
        assert!(!starting_ash::is_unupgraded_base_weapon(shield_plus5, PERFUMER_SHIELD_RAW));
        assert!(!starting_ash::is_unupgraded_base_weapon(hood, PERFUMER_HOOD_RAW as i32));
        assert!(!starting_ash::is_unupgraded_base_weapon(aromatic, AROMATIC_SPARK as i32));
    }

    #[test]
    fn aroma_harmony_tracks_distinct_consumables_and_scales_atk_def() {
        let prev = [3, 5, 4, 2, 1, 1];
        let cur = [2, 5, 3, 2, 2, 0];
        let mask = consumed_aromatics_mask(prev, cur);
        assert_eq!(mask, 0b100101);
        assert_eq!(count_used_aromatics(mask), 3);
        assert_eq!(count_used_aromatics(0), 0);
        assert_eq!(count_used_aromatics(0xFF), 6);

        assert_eq!(harmony_bonuses(0), (0, 0));
        assert_eq!(harmony_bonuses(1), (10, 8));
        assert_eq!(harmony_bonuses(3), (30, 24));
        assert_eq!(harmony_bonuses(6), (60, 48));
        assert_eq!(harmony_bonuses(9), (60, 48));

        assert_eq!(scale_incoming_damage(1_000, 0), 1_000);
        assert_eq!(scale_incoming_damage(1_000, 24), 760);
        assert_eq!(scale_incoming_damage(1_000, 48), 520);
        assert_eq!(scale_incoming_damage(1, 48), 1);
        assert_eq!(scale_incoming_damage(0, 48), 0);
        assert_eq!(scale_resonance_damage(1_000, 35 + 60), 1_950);

        let mut room_key = None;
        let mut used_mask = 0u8;
        assert!(!sync_harmony_room(&mut room_key, &mut used_mask, 42, 1, 0));
        used_mask = 0b000101;
        assert!(!sync_harmony_room(&mut room_key, &mut used_mask, 42, 1, 0));
        assert_eq!(used_mask, 0b000101);

        assert!(sync_harmony_room(&mut room_key, &mut used_mask, 42, 1, u32::MAX));
        assert_eq!(used_mask, 0);
        assert_eq!(room_key, None);

        assert!(!sync_harmony_room(&mut room_key, &mut used_mask, 42, 1, 1));
        used_mask = 0b000011;
        assert!(sync_harmony_room(&mut room_key, &mut used_mask, 42, 1, 2));
        assert_eq!(used_mask, 0);

        used_mask = 0b001000;
        assert!(sync_harmony_room(&mut room_key, &mut used_mask, 99, 2, 0));
        assert_eq!(used_mask, 0);
    }
}
