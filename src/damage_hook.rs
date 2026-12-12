//! 叠加式扣血前置钩子（与爬塔本体 `damage.rs` / 无缝联机 `2.0.3` 同点兼容）：
//! 通过扫描 `eldenring.exe` `.text` 节内唯一函数序言与相对锚点定位 `before_hp` 注入点，
//! 零版本硬编码 RVA，兼容艾尔登法环 `2.6.x` / `2.7.2.0` 等版本；若特征码不匹配则安全返回错误不崩溃。

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

use eldenring::cs::{ChrIns, FieldInsHandle};
use minhook::MinHook;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

const DEFAULT_FUNC_RVA: usize = 0x4489f0;
const HOOK_SITE_RVA: usize = 0x448b34;

const PROLOGUE: &[u8] = &[
    0x4c, 0x8b, 0xdc, 0x55, 0x53, 0x56, 0x57, 0x41, 0x56, 0x41, 0x57, 0x49, 0x8d, 0x6b, 0x88,
    0x48, 0x81, 0xec, 0x48, 0x01, 0x00, 0x00,
];
const ANCHOR_A: (usize, &[u8]) = (
    0x448a3c,
    &[0x83, 0xf8, 0x01, 0x75, 0x24, 0x48, 0x8b, 0xcb, 0x48, 0x8b, 0xf3],
);
const ANCHOR_B: (usize, &[u8]) = (0x448a65, &[0x33, 0xf6]);
const ANCHOR_C: (usize, &[u8]) = (
    0x448b6c,
    &[
        0xf7, 0xda, 0xf3, 0x0f, 0x11, 0x4c, 0x24, 0x28, 0x88, 0x4c, 0x24, 0x20, 0x49, 0x8b, 0xcd,
        0xe8,
    ],
);
const SITE_SIG: &[u8] = &[0x41, 0x8b, 0x96, 0x28, 0x02, 0x00, 0x00, 0x45, 0x0f, 0xb6, 0xcc];

pub type DamageFilter = fn(
    target_handle: u64,
    target_addr: usize,
    attacker_handle: Option<u64>,
    hp_before: i32,
    damage: i32,
) -> Option<i32>;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FILTER: AtomicUsize = AtomicUsize::new(0);

pub fn set_filter(filter: Option<DamageFilter>) {
    FILTER.store(filter.map_or(0, |f| f as usize), Ordering::Release);
}

unsafe extern "C" fn before_hp(module: usize, packet: usize, hp: i32, attacker: usize) {
    let filter = FILTER.load(Ordering::Acquire);
    if filter == 0 || module == 0 || packet == 0 || hp <= 0 {
        return;
    }
    let target = unsafe { ((module + 8) as *const *const ChrIns).read_unaligned() };
    let Some(chr) = (unsafe { target.as_ref() }) else {
        return;
    };
    let damage = unsafe { ((packet + 0x228) as *const i32).read_unaligned() };
    if damage <= 0 {
        return;
    }
    let target_handle =
        unsafe { std::ptr::read_unaligned((&chr.field_ins_handle as *const FieldInsHandle).cast::<u64>()) };
    let attacker_handle = if attacker == 0 {
        None
    } else {
        Some(unsafe { ((attacker + 8) as *const u64).read_unaligned() })
    };
    let callback: DamageFilter = unsafe { std::mem::transmute(filter) };
    if let Some(new_damage) = catch_unwind(AssertUnwindSafe(|| {
        callback(target_handle, target as usize, attacker_handle, hp, damage)
    }))
    .ok()
    .flatten()
    {
        let clamped = new_damage.clamp(0, damage.saturating_mul(20));
        if clamped != damage {
            unsafe { ((packet + 0x228) as *mut i32).write_unaligned(clamped) };
        }
    }
}

#[unsafe(naked)]
unsafe extern "C" fn entry() {
    core::arch::naked_asm!(
        "pushfq",
        "sub rsp, 0xc8",
        "mov [rsp+0x20], rax",
        "mov [rsp+0x28], rcx",
        "mov [rsp+0x30], rdx",
        "mov [rsp+0x38], r8",
        "mov [rsp+0x40], r9",
        "mov [rsp+0x48], r10",
        "mov [rsp+0x50], r11",
        "movdqu [rsp+0x60], xmm0",
        "movdqu [rsp+0x70], xmm1",
        "movdqu [rsp+0x80], xmm2",
        "movdqu [rsp+0x90], xmm3",
        "movdqu [rsp+0xa0], xmm4",
        "movdqu [rsp+0xb0], xmm5",
        "mov rcx, r15",
        "mov rdx, r14",
        "mov r8d, ebx",
        "mov r9, rsi",
        "call {}",
        "movdqu xmm0, [rsp+0x60]",
        "movdqu xmm1, [rsp+0x70]",
        "movdqu xmm2, [rsp+0x80]",
        "movdqu xmm3, [rsp+0x90]",
        "movdqu xmm4, [rsp+0xa0]",
        "movdqu xmm5, [rsp+0xb0]",
        "mov rax, [rsp+0x20]",
        "mov rcx, [rsp+0x28]",
        "mov rdx, [rsp+0x30]",
        "mov r8, [rsp+0x38]",
        "mov r9, [rsp+0x40]",
        "mov r10, [rsp+0x48]",
        "mov r11, [rsp+0x50]",
        "add rsp, 0xc8",
        "popfq",
        "jmp qword ptr [rip+{}]",
        sym before_hp,
        sym ORIGINAL,
    );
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
            let len = vsize.min(raw_size).max(vsize);
            return (len > 0x200).then_some((base + vaddr, len));
        }
    }
    None
}

fn check_relative(func: usize, target_rva: usize, expected: &[u8]) -> bool {
    let delta = target_rva as isize - DEFAULT_FUNC_RVA as isize;
    let Some(addr) = func.checked_add_signed(delta) else {
        return false;
    };
    let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, expected.len()) };
    slice == expected
}

fn validate_func(func: usize) -> Option<usize> {
    let head = unsafe { std::slice::from_raw_parts(func as *const u8, PROLOGUE.len()) };
    if head != PROLOGUE {
        return None;
    }
    if !check_relative(func, ANCHOR_A.0, ANCHOR_A.1)
        || !check_relative(func, ANCHOR_B.0, ANCHOR_B.1)
        || !check_relative(func, ANCHOR_C.0, ANCHOR_C.1)
    {
        return None;
    }
    let delta = HOOK_SITE_RVA as isize - DEFAULT_FUNC_RVA as isize;
    let site = func.checked_add_signed(delta)?;
    let bytes = unsafe { std::slice::from_raw_parts(site as *const u8, SITE_SIG.len()) };
    if bytes == SITE_SIG || (bytes[0] == 0xe9 && bytes[5..] == SITE_SIG[5..]) {
        Some(site)
    } else {
        None
    }
}

pub unsafe fn install() -> Result<(), String> {
    let base = unsafe { GetModuleHandleW(None) }
        .map(|h| h.0 as usize)
        .unwrap_or(0);
    if base == 0 {
        return Err("游戏主模块句柄获取失败".into());
    }

    let site = if let Some(s) = validate_func(base + DEFAULT_FUNC_RVA) {
        s
    } else {
        let Some((text_start, text_len)) = pe_text_section(base) else {
            return Err("未找到游戏 .text 节，已降级为安全模式".into());
        };
        let text = unsafe { std::slice::from_raw_parts(text_start as *const u8, text_len) };
        let mut found = None;
        for (idx, win) in text.windows(PROLOGUE.len()).enumerate() {
            if win == PROLOGUE
                && let Some(s) = validate_func(text_start + idx)
            {
                found = Some(s);
                break;
            }
        }
        found.ok_or_else(|| "扣血函数特征码未匹配，已降级为安全模式".to_string())?
    };

    let orig = unsafe { MinHook::create_hook(site as *mut c_void, entry as *mut c_void) }
        .map_err(|e| format!("create_hook 失败: {e:?}"))?;
    ORIGINAL.store(orig as usize, Ordering::Release);
    unsafe { MinHook::enable_hook(site as *mut c_void) }
        .map_err(|e| format!("enable_hook 失败: {e:?}"))?;
    Ok(())
}
