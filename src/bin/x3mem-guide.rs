//! x3mem-guide <windows|linux|mac|android|ios|ipad>: where can virtual memory be changed to run a bigger LLM?
#[path = "../llmfit.rs"]
mod llmfit;
use llmfit::*;

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match parse_platform(&arg) {
        Some(p) => println!("{}", platform_guide(p)),
        None => {
            eprintln!("使い方 / Usage: x3mem-guide <windows|linux|mac|android|ios|ipad>");
            for p in [Platform::Windows, Platform::Linux, Platform::MacOs, Platform::Android, Platform::Ios, Platform::IpadOs, Platform::OtherUnix, Platform::Hpc] {
                println!("{}\n", platform_guide(p));
            }
            std::process::exit(2);
        }
    }
}
