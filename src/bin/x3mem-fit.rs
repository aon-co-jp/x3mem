//! x3mem-fit: will my LLM fit? Reads this machine (Linux: /proc/meminfo, nvidia-smi), prints the report and
//! what each OS allows for virtual memory. Read-only; it changes nothing. `--platform windows|macos|linux|android|ios`
//! prints only the advice for that OS (unix and hpc also work in x3mem-guide) (phones cannot run this tool).
#[path = "../llmfit.rs"]
mod llmfit;
use llmfit::*;

fn meminfo(key: &str) -> Option<u64> {
    let t = std::fs::read_to_string("/proc/meminfo").ok()?;
    let l = t.lines().find(|l| l.starts_with(key))?;
    l.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb / 1024)
}

fn vram_free_mib() -> Option<u64> {
    let o = std::process::Command::new("nvidia-smi").args(["--query-gpu=memory.free", "--format=csv,noheader,nounits"]).output().ok()?;
    String::from_utf8_lossy(&o.stdout).lines().next()?.trim().parse().ok()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--platform") {
        let p = match args.get(i + 1).map(String::as_str) {
            Some("windows") => Platform::Windows,
            Some("macos") => Platform::MacOs,
            Some("linux") => Platform::Linux,
            Some("android") => Platform::Android,
            Some("ios") => Platform::Ios,
            Some("unix") => Platform::OtherUnix,
            Some("hpc") => Platform::Hpc,
            _ => {
                eprintln!("--platform windows|macos|linux|android|ios");
                std::process::exit(2);
            }
        };
        let a = vm_advice(p);
        println!("{}\n{}", a.ja, a.en);
        return;
    }
    let (Some(avail), Some(swap)) = (meminfo("MemAvailable:"), meminfo("SwapFree:")) else {
        eprintln!("/proc/meminfo が読めません(Linux 用)。 / Cannot read /proc/meminfo (Linux only).");
        std::process::exit(2);
    };
    let total = meminfo("MemTotal:").unwrap_or(avail);
    let sp = Spec {
        gpu_gbps: VRAM_GBPS,
        ram_gbps: None,
        ram_avail: avail,
        virt_avail: swap,
        vram_free: vram_free_mib(),
        shared_vram: 0,
        cores: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1),
        avx2: avx(false),
        avx512: avx(true),
    };
    // a swap file may be added up to about 4x RAM here (a conservative cap)
    print!("{}", fit_report(&sp, (total * 4).min(u32::MAX as u64) as u32));
    let a = vm_advice(Platform::Linux);
    println!("\n{}\n{}", a.ja, a.en);
}

#[cfg(target_arch = "x86_64")]
fn avx(five: bool) -> bool {
    if five { std::is_x86_feature_detected!("avx512f") } else { std::is_x86_feature_detected!("avx2") }
}
#[cfg(not(target_arch = "x86_64"))]
fn avx(_five: bool) -> bool {
    false
}
