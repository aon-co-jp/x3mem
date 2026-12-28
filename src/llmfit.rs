//! LLM fit judgement shared by the Windows tray and the macOS tool. Pure logic, no OS calls.
#![allow(dead_code)]

pub fn gib(mib: u64) -> String {
    format!("{:.1} GiB", mib as f64 / 1024.0)
}

/// Where a model of a given size would run, fastest first.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Fit {
    /// Fits in free VRAM (with working space).
    Vram,
    /// Fits in VRAM plus free real memory: layers are split, no disk paging.
    VramAndRam,
    /// Fits only if the virtual memory (page file) is used: loads, but pages to disk and is slow.
    NeedsVirtual,
    /// Does not fit even with the page file; `missing_mib` more would be needed.
    TooBig { missing_mib: u64 },
}

/// Working space on top of the weights (context cache, buffers): 10 %.
pub fn model_need_mib(model_mib: u64) -> u64 {
    model_mib + model_mib / 10
}

/// Judge a model of `model_mib` MiB against free VRAM, free real memory and free virtual memory (all MiB).
/// A rough guide: it does not know the quantisation scheme, the runtime or what else is running.
pub fn fit(model_mib: u64, vram_free: u64, ram_avail: u64, virt_avail: u64) -> Fit {
    let need = model_need_mib(model_mib);
    if need <= vram_free {
        Fit::Vram
    } else if need <= vram_free.saturating_add(ram_avail) {
        Fit::VramAndRam
    } else if need <= vram_free.saturating_add(ram_avail).saturating_add(virt_avail) {
        Fit::NeedsVirtual
    } else {
        Fit::TooBig { missing_mib: need - vram_free.saturating_add(ram_avail).saturating_add(virt_avail) }
    }
}

/// Extra page file to add so the model fits, rounded up to whole GiB, or None when it already fits or the
/// extra would exceed `max_add` (the tray's maximum for this PC).
pub fn recommended_add_mib(model_mib: u64, vram_free: u64, ram_avail: u64, virt_avail: u64, max_add: u32) -> Option<u32> {
    match fit(model_mib, vram_free, ram_avail, virt_avail) {
        Fit::TooBig { missing_mib } => {
            let rounded = missing_mib.div_ceil(1024) * 1024;
            (rounded <= max_add as u64).then_some(rounded.max(256) as u32)
        }
        _ => None,
    }
}

/// What this PC has, all sizes in MiB.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    /// GPU-side memory bandwidth in GB/s (assumed).
    pub gpu_gbps: f64,
    /// RAM bandwidth in GB/s when known (Apple unified memory); None = estimate from the CPU.
    pub ram_gbps: Option<f64>,
    pub ram_avail: u64,
    pub virt_avail: u64,
    /// Free VRAM of the first NVIDIA GPU; None when it could not be read.
    pub vram_free: Option<u64>,
    /// Windows "shared GPU memory": the part of system RAM the GPU driver may borrow. It is carved out
    /// of RAM, so it does not add capacity; it is only an estimate (half of RAM).
    pub shared_vram: u64,
    pub cores: u32,
    pub avx2: bool,
    pub avx512: bool,
}

/// Rough 4-bit model sizes in GiB (by parameter count; MoE models need all weights in memory).
/// (name, size GiB, GiB read per token). Dense models read everything; MoE models read only the active experts.
pub const MODELS: [(&str, f64, f64); 10] = [
    ("Llama 3.2 3B", 2.0, 2.0),
    ("Qwen2.5 7B", 4.7, 4.7),
    ("Llama 3.1 8B", 4.9, 4.9),
    ("gpt-oss 20B (MoE)", 13.0, 2.5),
    ("Qwen2.5 32B", 20.0, 20.0),
    ("Llama 3.3 70B", 43.0, 43.0),
    ("gpt-oss 120B (MoE)", 65.0, 3.5),
    ("Qwen3 235B-A22B (MoE)", 140.0, 13.0),
    ("Llama 3.1 405B", 230.0, 230.0),
    ("DeepSeek-R1 671B (MoE)", 400.0, 22.0),
];

/// Assumed memory bandwidths in GB/s. These are guesses, not measurements.
pub const VRAM_GBPS: f64 = 300.0;
pub const DISK_GBPS: f64 = 2.0;

/// Assumed RAM bandwidth from the CPU: ~3 GB/s per physical-ish core, 20..80, halved without AVX2.
pub fn cpu_gbps(cores: u32, avx2: bool) -> f64 {
    let bw = (cores as f64 / 2.0 * 3.0).clamp(20.0, 80.0);
    if avx2 { bw } else { bw / 2.0 }
}

/// Estimated tokens per second: each token reads the whole model once, from VRAM first, then RAM, then the page file.
pub fn tokens_per_sec(model_mib: u64, active_ratio: f64, sp: &Spec) -> f64 {
    let need = model_need_mib(model_mib) as f64;
    let v = (sp.vram_free.unwrap_or(0) as f64).min(need);
    let r = (sp.ram_avail as f64).min(need - v);
    let d = (need - v - r).max(0.0);
    let gb = |mib: f64| mib / 1024.0;
    let t = gb(v) / sp.gpu_gbps + gb(r) / sp.ram_gbps.unwrap_or_else(|| cpu_gbps(sp.cores, sp.avx2)) + gb(d) / DISK_GBPS;
    let t = t * active_ratio;
    if t <= 0.0 { 0.0 } else { 1.0 / t }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub name: &'static str,
    pub gib: f64,
    pub fit: Fit,
    pub tok_s: f64,
}

pub fn judge(name: &'static str, g: f64, active: f64, sp: &Spec) -> Pick {
    let m = (g * 1024.0) as u64;
    Pick { name, gib: g, fit: fit(m, sp.vram_free.unwrap_or(0), sp.ram_avail, sp.virt_avail), tok_s: tokens_per_sec(m, active / g, sp) }
}

/// Up to three different models, each bigger than the one before: the biggest that runs comfortably (>=10 tok/s), the biggest that is usable
/// (>=1 tok/s), and the biggest that fits at all (possibly very slow).
pub fn recommend(sp: &Spec) -> Vec<(&'static str, Pick)> {
    let mut all: Vec<Pick> = MODELS.iter().map(|(n, g, a)| judge(n, *g, *a, sp)).collect();
    all.sort_by(|a, b| a.gib.partial_cmp(&b.gib).unwrap());
    let mut out: Vec<(&'static str, Pick)> = Vec::new();
    for (label, min_tok) in [("快適 / comfortable", 10.0), ("実用 / usable", 1.0), ("最大 / largest that fits", 0.0)] {
        let best = all
            .iter()
            .rev()
            .find(|p| !matches!(p.fit, Fit::TooBig { .. }) && p.tok_s >= min_tok && out.last().map_or(true, |(_, q)| p.gib > q.gib));
        if let Some(p) = best {
            out.push((label, p.clone()));
        }
    }
    out
}

pub fn speed_word(t: f64) -> &'static str {
    if t >= 10.0 { "速い / fast" } else if t >= 3.0 { "使える / usable" } else if t >= 0.5 { "遅い / slow" } else { "ほぼ動かない / barely moves" }
}

pub fn fit_label(f: Fit, add_hint: Option<u32>) -> String {
    match f {
        Fit::Vram => "◎ VRAMに載る(速い) / fits in VRAM (fast)".to_string(),
        Fit::VramAndRam => "○ VRAM+実メモリーに載る / fits in VRAM + RAM".to_string(),
        Fit::NeedsVirtual => "△ 仮想メモリーを使えば載る(遅い) / fits with the page file (slow)".to_string(),
        Fit::TooBig { missing_mib } => match add_hint {
            Some(add) => format!(
                "× 今は載らない。仮想メモリーを +{} にすれば載る / does not fit now; add {} of page file",
                gib(add as u64),
                gib(add as u64)
            ),
            None => format!("× この PC の上限でも載らない(あと {}) / does not fit even at the maximum (short by {})", gib(missing_mib), gib(missing_mib)),
        },
    }
}

/// The text of the "will my LLM fit" report.
pub fn fit_report(sp: &Spec, max_add: u32) -> String {
    let v = sp.vram_free.unwrap_or(0);
    let mut out = format!(
        "空き実メモリー {} / 空き仮想メモリー {} / 空きVRAM {} / 共有GPUメモリー(推定) {} / CPU {}スレッド{}\n\
         Free RAM / page file / VRAM / shared GPU memory (estimate) / CPU threads{}\n\n",
        gib(sp.ram_avail),
        gib(sp.virt_avail),
        sp.vram_free.map(gib).unwrap_or_else(|| "不明(nvidia-smi なし)".into()),
        gib(sp.shared_vram),
        sp.cores,
        format!(" / AVX2 {} / AVX-512 {}", if sp.avx2 { "あり" } else { "なし" }, if sp.avx512 { "あり" } else { "なし" }),
        format!(" (AVX2 {}, AVX-512 {})", if sp.avx2 { "yes" } else { "no" }, if sp.avx512 { "yes" } else { "no" }),
    );
    out.push_str("おすすめ / Recommended\n");
    let rec = recommend(sp);
    if rec.is_empty() {
        out.push_str("  この PC では最小のモデルも載りません / not even the smallest model fits\n");
    }
    for (label, p) in &rec {
        out.push_str(&format!("  {label}: {} (約{} GiB, 約{:.1} トークン/秒, {})\n", p.name, p.gib, p.tok_s, speed_word(p.tok_s)));
    }
    out.push_str("\n全モデル / All models\n");
    let mut all: Vec<Pick> = MODELS.iter().map(|(n, g, a)| judge(n, *g, *a, sp)).collect();
    all.sort_by(|a, b| a.gib.partial_cmp(&b.gib).unwrap());
    for p in &all {
        let m = (p.gib * 1024.0) as u64;
        let hint = recommended_add_mib(m, v, sp.ram_avail, sp.virt_avail, max_add);
        out.push_str(&format!("  {} ({} GiB): {}\n", p.name, p.gib, fit_label(p.fit, hint)));
    }
    out.push_str(
        "\n注意 / Notes: 共有GPUメモリーは実メモリーの一部で、容量は増えません。速度は帯域の仮定値からの概算です(実測ではありません)。MoEは使う部分だけ読むとして計算しています。\n\
         Shared GPU memory is part of RAM and adds no capacity. Speeds are estimates from assumed bandwidths, not measurements.\n",
    );
    out
}

// ---- Apple Silicon unified memory ----

/// Memory the GPU may wire on Apple Silicon when `iogpu.wired_limit_mb` is 0 (system default), in MiB.
/// Community reports: about 75 % on Macs above 36 GiB (48 of 64 GiB, 96 of 128 GiB), about two thirds on smaller ones.
/// This is an estimate; the real value is read from `sysctl iogpu.wired_limit_mb` / Metal's
/// `recommendedMaxWorkingSetSize` when available.
pub fn default_wired_limit_mib(total_mib: u64) -> u64 {
    if total_mib <= 36 * 1024 { total_mib * 2 / 3 } else { total_mib * 3 / 4 }
}

/// Memory to leave for macOS and other programs when raising the wired limit, in MiB.
/// Community advice: 5 / 6 / 8 GiB on 16 / 24 / 32 GiB Macs, 8-40 GiB (about 10 %) above that.
pub fn mac_reserve_mib(total_mib: u64) -> u64 {
    const G: u64 = 1024;
    if total_mib <= 16 * G { 5 * G } else if total_mib <= 24 * G { 6 * G } else if total_mib <= 32 * G { 8 * G } else { (total_mib / 10).clamp(8 * G, 40 * G) }
}

/// Value for `sudo sysctl iogpu.wired_limit_mb=N`: total minus the reserve.
pub fn recommended_wired_limit_mib(total_mib: u64) -> u64 {
    total_mib.saturating_sub(mac_reserve_mib(total_mib))
}

/// Published peak memory bandwidth in GB/s by chip name (Apple's figures); None for unknown chips.
pub fn apple_chip_gbps(brand: &str) -> Option<f64> {
    let b = brand.to_ascii_lowercase();
    let table: [(&str, f64); 16] = [
        ("m4 max", 546.0), ("m4 pro", 273.0), ("m3 ultra", 819.0), ("m3 max", 400.0), ("m3 pro", 150.0),
        ("m2 ultra", 800.0), ("m2 max", 400.0), ("m2 pro", 200.0), ("m1 ultra", 800.0), ("m1 max", 400.0),
        ("m1 pro", 200.0), ("m4", 120.0), ("m3", 100.0), ("m2", 100.0), ("m1", 68.0), ("m5", 150.0),
    ];
    table.iter().find(|(k, _)| b.contains(k)).map(|(_, v)| *v)
}

/// A Spec for an Apple Silicon Mac: the GPU and CPU share one pool, so "VRAM" is the GPU-wired part of it
/// and counts once, not twice. `free_mib` is free memory now, `wired_limit_mib` the GPU limit in force.
pub fn apple_spec(free_mib: u64, wired_limit_mib: u64, swap_free_mib: u64, cores: u32, gbps: f64) -> Spec {
    // The model can use at most the GPU limit with the GPU; the rest of free memory is reachable by the CPU.
    let gpu_part = wired_limit_mib.min(free_mib);
    Spec {
        gpu_gbps: gbps,
        ram_gbps: Some(gbps),
        ram_avail: free_mib.saturating_sub(gpu_part),
        virt_avail: swap_free_mib,
        vram_free: Some(gpu_part),
        shared_vram: 0,
        cores,
        avx2: true,
        avx512: false,
    }
}

/// Check a requested `iogpu.wired_limit_mb` value. 0 (back to the system default) is always allowed; otherwise it must
/// be at least half of memory and no more than total minus the reserve, so macOS is never starved.
pub fn validate_wired_limit(total_mib: u64, requested: u64) -> Result<u64, String> {
    if requested == 0 {
        return Ok(0);
    }
    let (lo, hi) = (total_mib / 2, recommended_wired_limit_mib(total_mib));
    if requested < lo || requested > hi {
        return Err(format!("{requested} MiB is outside {lo}..={hi} MiB for this Mac / この Mac では {lo}〜{hi} MiB の範囲にしてください"));
    }
    Ok(requested)
}

#[cfg(test)]
mod apple_tests {
    use super::*;

    #[test]
    fn reserve_and_limit_follow_the_published_advice() {
        const G: u64 = 1024;
        assert_eq!(recommended_wired_limit_mib(16 * G), 11 * G);
        assert_eq!(recommended_wired_limit_mib(32 * G), 24 * G);
        assert_eq!(recommended_wired_limit_mib(128 * G), 128 * G - 128 * G / 10);
        // 512 GiB machine leaves 40 GiB, as in the 472 GiB example
        assert_eq!(recommended_wired_limit_mib(512 * G), 472 * G);
        assert_eq!(default_wired_limit_mib(64 * G), 48 * G);
        assert_eq!(default_wired_limit_mib(128 * G), 96 * G);
    }

    #[test]
    fn wired_limit_is_bounded() {
        const G: u64 = 1024;
        assert_eq!(validate_wired_limit(64 * G, 0), Ok(0));
        assert_eq!(validate_wired_limit(64 * G, 56 * G - 1024 * 6 / 10), Ok(56 * G - 1024 * 6 / 10));
        assert!(validate_wired_limit(64 * G, 64 * G).is_err());
        assert!(validate_wired_limit(64 * G, 8 * G).is_err());
    }

    #[test]
    fn chip_bandwidth_matches_the_longest_name_first() {
        assert_eq!(apple_chip_gbps("Apple M4 Max"), Some(546.0));
        assert_eq!(apple_chip_gbps("Apple M3 Ultra"), Some(819.0));
        assert_eq!(apple_chip_gbps("Apple M2 Pro"), Some(200.0));
        assert_eq!(apple_chip_gbps("Apple M4"), Some(120.0));
        assert_eq!(apple_chip_gbps("Intel Core i9"), None);
    }

    #[test]
    fn apple_memory_counts_once() {
        const G: u64 = 1024;
        // 64 GiB Mac, 60 GiB free, default GPU limit 48 GiB: 70B (43*1.1 = 47.3) runs fully on the GPU side
        let sp = apple_spec(60 * G, 48 * G, 20 * G, 12, 400.0);
        assert_eq!(sp.vram_free, Some(48 * G));
        assert_eq!(sp.ram_avail, 12 * G);
        let p = judge("Llama 3.3 70B", 43.0, 43.0, &sp);
        assert_eq!(p.fit, Fit::Vram);
        assert!(p.tok_s > 5.0 && p.tok_s < 10.0, "{}", p.tok_s);
        // 128 GiB Mac, 110 GiB free: the 120B MoE (71.5 GiB with working space) is split at a 56 GiB limit
        // but runs entirely on the GPU side once the limit is raised to 100 GiB
        let low = judge("gpt-oss 120B (MoE)", 65.0, 3.5, &apple_spec(110 * G, 56 * G, 0, 12, 400.0));
        let high = judge("gpt-oss 120B (MoE)", 65.0, 3.5, &apple_spec(110 * G, 100 * G, 0, 12, 400.0));
        assert_eq!(low.fit, Fit::VramAndRam);
        assert_eq!(high.fit, Fit::Vram);
    }
}

// ---- Which operating systems let the user enlarge virtual memory? ----

/// What a user (not an app developer) can do about virtual memory on each OS.
pub struct VmAdvice {
    /// Can the user enlarge the memory that a model can use by changing a setting?
    pub settable: bool,
    pub ja: &'static str,
    pub en: &'static str,
}

pub fn vm_advice(p: Platform) -> VmAdvice {
    match p {
        Platform::Windows => VmAdvice {
            settable: true,
            ja: "ページファイルを増やせます(x3mem-tray / x3mem apply)。載るようになりますが、ディスクに載った分は遅いです。",
            en: "The page file can be enlarged (x3mem-tray / x3mem apply). The model loads, but the part on disk is slow.",
        },
        Platform::MacOs => VmAdvice {
            settable: true,
            ja: "スワップは自動です。GPU が使える上限を iogpu.wired_limit_mb で上げられます(x3mem-mac --apply)。",
            en: "Swap is automatic. The GPU's share can be raised with iogpu.wired_limit_mb (x3mem-mac --apply).",
        },
        Platform::OtherUnix => VmAdvice {
            settable: true,
            ja: "swapon / swapctl でスワップを足せます(root)。GPU は使えないことが多いです。",
            en: "Add swap with swapon / swapctl (root). The GPU is often unusable.",
        },
        Platform::Hpc => VmAdvice {
            settable: false,
            ja: "共有ノードのスワップは変えられません。スケジューラーで大きいメモリー/GPU のノードを要求してください。",
            en: "Swap on shared nodes cannot be changed. Request a bigger memory/GPU node from the scheduler.",
        },
        Platform::Linux => VmAdvice {
            settable: true,
            ja: "swap ファイルや zram を足せます(x3mem の zram 機能、または fallocate+mkswap+swapon)。root が要ります。",
            en: "Add a swap file or zram (x3mem's zram feature, or fallocate+mkswap+swapon). Needs root.",
        },
        Platform::Android => VmAdvice {
            settable: false,
            ja: "通常はユーザー設定で変えられません。一部の機種は「RAM 拡張」(メーカーの仮想メモリー)の設定があり、root があれば zram/swap を変えられますが、機種ごとに違い、x3mem では未対応です。",
            en: "Not normally user-settable. Some phones have a vendor 'RAM expansion' setting, and with root zram/swap can be changed, but it differs per device and x3mem does not support it yet.",
        },
        Platform::Ios | Platform::IpadOs => VmAdvice {
            settable: false,
            ja: "iPhone/iPad にはスワップがなく、ユーザーが仮想メモリーを変える方法もありません。アプリごとのメモリー上限があり、開発者が「増加したメモリー上限」の権限を付けた場合だけ増えます。小さいモデルを選んでください。",
            en: "iPhone/iPad have no swap and no user setting for virtual memory. Each app has a memory limit, raised only if its developer adds the increased-memory-limit entitlement. Pick a smaller model.",
        },
    }
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn only_desktop_oses_are_settable() {
        for p in [Platform::Windows, Platform::MacOs, Platform::Linux] {
            assert!(vm_advice(p).settable);
        }
        for p in [Platform::Android, Platform::Ios] {
            let a = vm_advice(p);
            assert!(!a.settable && !a.ja.is_empty() && !a.en.is_empty());
        }
    }
}

// ---- Where can the virtual memory be changed? ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    MacOs,
    Android,
    Ios,
    IpadOs,
    /// FreeBSD, OpenBSD, Solaris and other Unix.
    OtherUnix,
    /// Shared supercomputer / cluster nodes (scheduler-managed).
    Hpc,
}

/// How far a user can go in making a bigger model run by changing memory settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A tool can set it (admin/sudo needed).
    Tool,
    /// Only with root, or only through the maker's own setting.
    RootOrVendor,
    /// No user setting; only an app entitlement (developer side) raises the per-app limit.
    AppEntitlementOnly,
}

pub fn parse_platform(s: &str) -> Option<Platform> {
    Some(match s.to_ascii_lowercase().as_str() {
        "windows" | "win" => Platform::Windows,
        "linux" => Platform::Linux,
        "mac" | "macos" => Platform::MacOs,
        "android" => Platform::Android,
        "ios" | "iphone" => Platform::Ios,
        "ipados" | "ipad" => Platform::IpadOs,
        "unix" | "freebsd" | "bsd" => Platform::OtherUnix,
        "hpc" | "cluster" | "supercomputer" => Platform::Hpc,
        _ => return None,
    })
}

pub fn change_level(p: Platform) -> Change {
    match p {
        Platform::Windows | Platform::Linux | Platform::MacOs | Platform::OtherUnix => Change::Tool,
        Platform::Hpc => Change::RootOrVendor,
        Platform::Android => Change::RootOrVendor,
        Platform::Ios | Platform::IpadOs => Change::AppEntitlementOnly,
    }
}

/// Plain-words guide (Japanese / English), based on web research of Dec 2026. Not a promise that a model will run.
pub fn platform_guide(p: Platform) -> &'static str {
    match p {
        Platform::Windows => "Windows: ページファイル(仮想メモリー)を x3mem-tray / x3mem で足せます。載れば動きますが、ディスクを使うので遅くなります。GPU があふれた分は共有GPUメモリー(実メモリーの一部)で、設定はできません。\nWindows: add a page file with x3mem-tray / x3mem. It loads but runs slowly from disk. GPU overflow uses shared GPU memory (part of RAM) and cannot be set.",
        Platform::Linux => "Linux: zram(圧縮メモリー)とスワップを x3mem で設定できます(root が必要)。VRAM スワップは実験で、実 GPU では未検証です。\nLinux: x3mem sets zram and swap (root needed). VRAM swap is experimental and unverified on a real GPU.",
        Platform::MacOs => "Mac: CPU と GPU は同じメモリー。GPU が使える上限を sysctl iogpu.wired_limit_mb で上げられます(x3mem-mac --apply)。メモリーは増えません。\nMac: one shared pool. Raise the GPU limit with sysctl iogpu.wired_limit_mb (x3mem-mac --apply); it adds no memory.",
        Platform::Android => "Android: 標準では zRAM(圧縮)のみ。ディスクへのスワップは標準にありません。Samsung の RAM Plus や Xiaomi のメモリー拡張のようにメーカーの設定で増やせる機種はあります。それ以外は root が必要で、zRAM は重みの圧縮がほぼ効かず効果が薄いという報告もあります。x3mem では変更できません。\nAndroid: stock has zRAM only, no disk swap. Some makers (Samsung RAM Plus, Xiaomi memory extension) let you extend it in Settings; otherwise root is needed, and model weights compress poorly in zRAM. x3mem cannot change it.",
        Platform::OtherUnix => "FreeBSD/OpenBSD などの Unix: スワップ領域を swapon / swapctl で足せます(root が必要)。GPU は使えないことが多く、CPU 実行になります。x3mem では変更できません。\nFreeBSD/OpenBSD and other Unix: add swap with swapon / swapctl (root needed). The GPU is often unusable, so expect CPU runs. x3mem cannot change it.",
        Platform::Hpc => "スパコン/共有クラスター: 共有ノードのスワップは利用者には変えられません。スケジューラーで必要なメモリーと GPU のノードを要求し(例 Slurm の --mem、--gres=gpu)、モデルは mmap で読み込みます。x3mem では変更できません。\nSupercomputer / shared cluster: users cannot change swap on shared nodes. Request a node with enough memory and GPUs from the scheduler (e.g. Slurm --mem, --gres=gpu) and mmap the model. x3mem cannot change it.",
        Platform::Ios | Platform::IpadOs => "iPhone/iPad: ディスクへのスワップがなく、アプリごとのメモリー上限を超えると強制終了されます。ユーザーが変えられる設定はありません。アプリ側(開発者)が increased-memory-limit の権限を使う方法だけで、機種により効果が違い、iPhone では約6GBで頭打ちの報告もあります。x3mem では変更できません。\niPhone/iPad: no disk swap; apps are killed above a per-app limit. No user setting; only the developer-side increased-memory-limit entitlement, which varies by model (iPhone reported capped near 6 GB). x3mem cannot change it.",
    }
}

#[cfg(test)]
mod platform_guide_tests {
    use super::*;

    #[test]
    fn who_can_change_what() {
        assert_eq!(change_level(Platform::Windows), Change::Tool);
        assert_eq!(change_level(Platform::MacOs), Change::Tool);
        assert_eq!(change_level(Platform::Android), Change::RootOrVendor);
        assert_eq!(change_level(parse_platform("iPad").unwrap()), Change::AppEntitlementOnly);
        assert_eq!(parse_platform("beos"), None);
        for p in [Platform::Windows, Platform::Linux, Platform::MacOs, Platform::Android, Platform::Ios, Platform::IpadOs] {
            assert!(platform_guide(p).contains('\n'));
        }
    }
}
