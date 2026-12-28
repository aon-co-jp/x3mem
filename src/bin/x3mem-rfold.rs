//! x3mem-rfold: the RFold plugin (folding theory: MLA / quantization / MoE offload / SBM) shipped with x3mem.
//! `x3mem-rfold status|install|install-latest`. If aruaru-llm already installed it: "already installed".
//! RFold プラグインの状態確認・導入。aruaru-llm が先に入れていれば「既にインストール済み」と表示。
use x3mem::rfold_plugin as p;

fn main() {
    let sub = std::env::args().nth(1).unwrap_or_else(|| "status".into());
    let dir = p::default_dir();
    let choice = match sub.as_str() {
        "status" => {
            println!("{}\n({})", p::message(&p::status(&dir, p::PLUGIN_VERSION)), dir.display());
            return;
        }
        "check-update" => {
            match p::check_online() {
                Ok(v) => println!("Latest online: v{v} / オンライン最新: v{v}"),
                Err(e) => eprintln!("{e}"),
            }
            return;
        }
        "install-online" => {
            match p::install_online(&dir) {
                Ok(o) => println!("{}", o.message),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1)
                }
            }
            return;
        }
        "install" => p::Choice::IfMissing,
        "install-latest" => p::Choice::InstallLatest,
        _ => {
            println!("x3mem-rfold [status|install|install-latest|check-update|install-online]");
            return;
        }
    };
    match p::ensure(&dir, p::PLUGIN_VERSION, None, choice) {
        Ok(o) => println!("{}", o.message),
        Err(e) => {
            eprintln!("failed / 失敗: {e}");
            std::process::exit(1)
        }
    }
}
