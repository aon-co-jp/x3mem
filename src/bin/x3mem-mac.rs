//! x3mem-mac: will my LLM fit on this Apple Silicon Mac? (unified memory)
//! Read-only: it only reads `sysctl` / `vm_stat` and PRINTS the sysctl line you could run. It never changes anything.
//! `x3mem-mac --apply N --confirm` really runs `sudo sysctl iogpu.wired_limit_mb=N` (N = 0 reverts to the default);
//! `--apply recommended --confirm` uses the recommended value. Without --confirm it only shows what it would do.
//! `x3mem-mac [--limit-mb N]` pretends the GPU limit is N MiB, to see what a higher limit would allow.
#[path = "../llmfit.rs"]
mod llmfit;
use llmfit::*;
use std::process::Command;

fn sysctl(key: &str) -> Option<String> {
    let o = Command::new("sysctl").args(["-n", key]).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Free + inactive + speculative pages from `vm_stat`, in MiB (what macOS can hand out without swapping much).
fn free_mib(total_mib: u64) -> u64 {
    let out = match Command::new("vm_stat").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
        Err(_) => return total_mib / 2,
    };
    let page = out.split("page size of ").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|n| n.parse::<u64>().ok()).unwrap_or(16384);
    let count = |label: &str| -> u64 {
        out.lines().find(|l| l.starts_with(label)).and_then(|l| l.split(':').nth(1)).and_then(|v| v.trim().trim_end_matches('.').parse().ok()).unwrap_or(0)
    };
    let pages = count("Pages free") + count("Pages inactive") + count("Pages speculative");
    pages * page / (1024 * 1024)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let forced = args.iter().position(|a| a == "--limit-mb").and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<u64>().ok());
    let total = match sysctl("hw.memsize").and_then(|v| v.parse::<u64>().ok()) {
        Some(b) => b / (1024 * 1024),
        None => {
            eprintln!("macOS の sysctl が読めません。Apple Silicon の Mac で実行してください。\nCannot read sysctl: run this on an Apple Silicon Mac.");
            std::process::exit(2);
        }
    };
    let brand = sysctl("machdep.cpu.brand_string").unwrap_or_default();
    let cores = sysctl("hw.ncpu").and_then(|v| v.parse().ok()).unwrap_or(1u32);
    let cur = sysctl("iogpu.wired_limit_mb").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let limit = forced.unwrap_or(if cur == 0 { default_wired_limit_mib(total) } else { cur });
    let (gbps, known) = match apple_chip_gbps(&brand) {
        Some(g) => (g, true),
        None => (100.0, false),
    };
    if let Some(i) = args.iter().position(|a| a == "--apply") {
        let want = match args.get(i + 1).map(String::as_str) {
            Some("recommended") => Ok(recommended_wired_limit_mib(total)),
            Some(v) => v.parse::<u64>().map_err(|_| "--apply には MiB の数字か recommended を / give MiB or `recommended`".to_string()),
            None => Err("--apply の値がありません / missing value".to_string()),
        }
        .and_then(|v| validate_wired_limit(total, v));
        match want {
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
            Ok(v) => {
                println!("設定する値 / Value: iogpu.wired_limit_mb={v} ({}; 現在 / now {cur})", if v == 0 { "既定に戻す / default".to_string() } else { gib(v) });
                if !args.iter().any(|a| a == "--confirm") {
                    println!("実行しません。--confirm を付けると sudo で設定します(再起動で戻ります)。 / Not run. Add --confirm to set it with sudo (resets on reboot).");
                    return;
                }
                let st = Command::new("sudo").args(["sysctl", &format!("iogpu.wired_limit_mb={v}")]).status();
                match st {
                    Ok(s) if s.success() => println!("設定しました。読み戻し / Read back: {:?}。LLM アプリを再起動してください。 / Restart your LLM app.", sysctl("iogpu.wired_limit_mb")),
                    _ => {
                        eprintln!("失敗しました(sudo の許可が必要、または古い macOS は debug.iogpu.wired_limit)。 / Failed (needs sudo; older macOS uses debug.iogpu.wired_limit).");
                        std::process::exit(1);
                    }
                }
                return;
            }
        }
    }
    let free = free_mib(total);
    // macOS swap is dynamic on the SSD; assume up to the free disk is not knowable here, so count none.
    let sp = apple_spec(free, limit, 0, cores, gbps);
    println!("チップ / Chip: {}  メモリー / Memory: {}  空き / Free: {}", if brand.is_empty() { "不明 / unknown" } else { &brand }, gib(total), gib(free));
    println!(
        "GPU が使える上限 / GPU wired limit: {} ({})  帯域 / Bandwidth: {} GB/s{}",
        gib(limit),
        if forced.is_some() { "指定 / forced" } else if cur == 0 { "既定の推定 / default (estimated)" } else { "sysctl の値 / from sysctl" },
        gbps,
        if known { "" } else { " (チップ不明のため仮定 / assumed, chip unknown)" }
    );
    println!();
    print!("{}", fit_report(&sp, 0));
    let rec = recommended_wired_limit_mib(total);
    println!();
    println!("上限を上げる(再起動で戻ります。実行するかは自分で決めてください) / To raise the limit (resets on reboot; your call):");
    println!("  sudo sysctl iogpu.wired_limit_mb={rec}");
    println!("元に戻す / Revert: sudo sysctl iogpu.wired_limit_mb=0");
    println!("macOS 用に {} を残す計算です。上げすぎるとスワップで遅くなります。 / Leaves {} for macOS; too high causes swapping.", gib(mac_reserve_mib(total)), gib(mac_reserve_mib(total)));
}
