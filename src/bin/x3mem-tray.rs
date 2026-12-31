//! x3mem-tray: Windows system-tray icon that shows real and virtual memory and lets the user pick a
//! virtual-memory (page file) size from a menu, including the maximum x3mem allows.
//! Windows のシステムトレイ(右下、IME の近く)に常駐し、実メモリーと仮想メモリーを表示し、
//! 仮想メモリーの容量(候補と最大)をメニューで選べる。
//!
//! The tray never changes the page file itself. A choice runs the existing `x3mem apply --add-mib N --confirm`
//! (or `revert --confirm`) through the normal Windows administrator prompt (UAC), after a confirmation box.
//! A reboot is needed afterwards (same as `x3mem apply`). Not yet run on real Windows hardware.
#![cfg_attr(windows, windows_subsystem = "windows")] // GUI app: no console window opens

/// What the Windows edition allows for the added page file, in MiB (Home 128 GiB, Pro/Education 2 TiB,
/// Pro for Workstations and Enterprise 6 TiB). `edition_id` is the registry value EditionID; unknown editions get the Home limit.
fn edition_cap_mib(edition_id: &str) -> u32 {
    const GIB: u32 = 1024;
    let e = edition_id.to_ascii_lowercase();
    if e.contains("workstation") || e.starts_with("enterprise") {
        6144 * GIB
    } else if e.contains("core") {
        128 * GIB
    } else if e.contains("professional") || e.contains("education") {
        2048 * GIB
    } else {
        128 * GIB
    }
}

/// Largest additional size x3mem offers, in MiB. By installed RAM: under 8 GiB 2 x RAM (as before);
/// 8 GiB or more 128 GiB; 64 GiB or more 256 GiB; 128 GiB or more as far as the edition allows
/// (512 GiB and up, if CPU, board and OS support it). Always capped by the edition and x3mem's own limit.
fn max_add_mib(physical_mib: u64, edition_cap: u32) -> u32 {
    const GIB: u64 = 1024;
    let by_ram: u64 = if physical_mib >= 128 * GIB {
        u64::MAX
    } else if physical_mib >= 64 * GIB {
        256 * GIB
    } else if physical_mib >= 8 * GIB {
        128 * GIB
    } else {
        physical_mib.saturating_mul(2)
    };
    by_ram.min(edition_cap as u64).clamp(256, MAX_ADD_MIB as u64) as u32
}

/// x3mem.exe's own limit for `apply --add-mib` (6 TiB).
const MAX_ADD_MIB: u32 = 6 * 1024 * 1024;

/// Menu presets in MiB that fit under the maximum, ascending, ending with the maximum itself.
fn choices(physical_mib: u64, edition_cap: u32) -> Vec<u32> {
    let max = max_add_mib(physical_mib, edition_cap);
    let gib_list = [4u32, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096];
    let mut v: Vec<u32> = gib_list.into_iter().map(|g| g * 1024).filter(|&n| n < max).collect();
    v.push(max);
    v
}

/// Windows edition id from the registry (e.g. "Professional", "Core", "ProfessionalWorkstation").
fn parse_edition_id(reg_output: &str) -> String {
    reg_output
        .lines()
        .find(|l| l.trim_start().starts_with("EditionID"))
        .and_then(|l| l.split_whitespace().last())
        .unwrap_or("")
        .to_string()
}

/// Tooltip / menu header text from byte counts (virtual = page-file part of the commit limit).
fn status_text(phys_total: u64, phys_avail: u64, virt_total: u64, virt_avail: u64) -> (String, String) {
    const MIB: u64 = 1024 * 1024;
    (
        format!("実メモリー / Real: {} (空き {})", gib(phys_total / MIB), gib(phys_avail / MIB)),
        format!("仮想メモリー / Virtual: {} (空き {})", gib(virt_total / MIB), gib(virt_avail / MIB)),
    )
}

#[path = "../llmfit.rs"]
mod llmfit;
use llmfit::*;

fn apply_args(add_mib: u32) -> String {
    format!("apply --add-mib {add_mib} --confirm")
}

/// Files the tray installs next to each other (the signed updater and its public key come from the same folder).
const INSTALL_FILES: [&str; 4] = ["x3mem-tray.exe", "x3mem.exe", "x3mem-update.exe", "x3mem.pub"];
/// Files the updater leaves behind; removed on uninstall.
const LEFTOVER_FILES: [&str; 3] = ["x3mem.previous", "x3mem.pending", "x3mem.update.lock"];
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Install folder, the same place as x3mem's own installer.exe: %LOCALAPPDATA%\Programs\x3mem.
fn programs_dir(local_app_data: &str) -> std::path::PathBuf {
    std::path::Path::new(local_app_data).join("Programs").join("x3mem")
}

/// True when `exe_dir` is the install folder (case-insensitive, ignores a trailing separator).
fn is_install_dir(exe_dir: &str, local_app_data: &str) -> bool {
    let norm = |s: &str| s.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    norm(exe_dir) == norm(&programs_dir(local_app_data).to_string_lossy())
}

/// A path is only put into a command line when it holds no character that cmd.exe treats specially.
fn safe_for_cmd(p: &str) -> bool {
    !p.is_empty() && !p.contains(['"', '&', '%', '^', '|', '<', '>', '\n', '\r'])
}

/// The quoted value for the Run key, or None when the path is not safe to quote.
fn run_value(exe: &str) -> Option<String> {
    safe_for_cmd(exe).then(|| format!("\"{exe}\""))
}

/// cmd.exe command line that removes the installed files after a short delay (the running exe cannot delete itself).
/// Only named files are deleted, and `rmdir` removes the folder only if it is empty.
fn uninstall_cmdline(dir: &str) -> Option<String> {
    if !safe_for_cmd(dir) {
        return None;
    }
    let mut s = String::from("ping -n 4 127.0.0.1 >nul");
    for f in INSTALL_FILES.iter().chain(LEFTOVER_FILES.iter()) {
        s.push_str(&format!(" & del /f /q \"{dir}\\{f}\""));
    }
    s.push_str(&format!(" & rmdir \"{dir}\""));
    Some(s)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_TRAY: u32 = WM_APP + 1;
    const TIMER_ID: usize = 1;
    const ID_QUIT: usize = 1;
    const ID_REVERT: usize = 2;
    const ID_UPDATE: usize = 3;
    const ID_INSTALL: usize = 4;
    const ID_UNINSTALL: usize = 5;
    const ID_FIT: usize = 6;
    const ID_BASE: usize = 100; // 100 + index into choices()
    const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// (physical_total, physical_avail, virtual_total, virtual_avail) in bytes.
    fn memory() -> (u64, u64, u64, u64) {
        // SAFETY: zeroed MEMORYSTATUSEX with dwLength set, as GlobalMemoryStatusEx requires.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) == 0 {
                return (0, 0, 0, 0);
            }
            (
                m.ullTotalPhys,
                m.ullAvailPhys,
                m.ullTotalPageFile.saturating_sub(m.ullTotalPhys),
                m.ullAvailPageFile.saturating_sub(m.ullAvailPhys),
            )
        }
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        // SAFETY: NOTIFYICONDATAW is plain data; zero is a valid starting value.
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        // SAFETY: loading the stock application icon.
        nid.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
        let (pt, pa, vt, va) = memory();
        let (p, v) = status_text(pt, pa, vt, va);
        let tip: Vec<u16> = format!("{p}\n{v}").encode_utf16().take(127).collect(); // szTip holds 128 u16
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        nid
    }

    fn show_menu(hwnd: HWND) {
        let (pt, pa, vt, va) = memory();
        let (real, virt) = status_text(pt, pa, vt, va);
        // SAFETY: standard Win32 menu calls on a menu created here and destroyed below.
        unsafe {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&real).as_ptr());
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&virt).as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            let list = choices(pt / (1024 * 1024), edition_cap());
            let last = list.len() - 1;
            for (i, mib) in list.iter().enumerate() {
                let label = if i == last {
                    format!("仮想メモリーを最大にする / Maximum: +{}", gib(*mib as u64))
                } else {
                    format!("仮想メモリーを +{} にする / Set +{}", gib(*mib as u64), gib(*mib as u64))
                };
                AppendMenuW(menu, MF_STRING, ID_BASE + i, wide(&label).as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, ID_REVERT, wide("元に戻す / Revert").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, ID_FIT, wide("LLMが載るか調べる / Will my LLM fit?").as_ptr());
            AppendMenuW(menu, MF_STRING, ID_UPDATE, wide("更新を確認 / Check for updates").as_ptr());
            if installed() {
                AppendMenuW(menu, MF_STRING, ID_UNINSTALL, wide("アンインストール / Uninstall").as_ptr());
            } else {
                AppendMenuW(menu, MF_STRING, ID_INSTALL, wide("インストール / Install").as_ptr());
            }
            AppendMenuW(menu, MF_STRING, ID_QUIT, wide("終了 / Quit").as_ptr());
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            SetForegroundWindow(hwnd); // required so the menu closes when the user clicks elsewhere
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, p.x, p.y, 0, hwnd, null());
            DestroyMenu(menu);
            if cmd > 0 {
                on_command(hwnd, cmd as usize, &list);
            }
        }
    }

    fn confirm(hwnd: HWND, text: &str) -> bool {
        // SAFETY: modal message box with NUL-terminated UTF-16 strings.
        unsafe {
            MessageBoxW(hwnd, wide(text).as_ptr(), wide("x3mem").as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2)
                == IDYES
        }
    }

    fn notify(hwnd: HWND, text: &str) {
        // SAFETY: modal message box with NUL-terminated UTF-16 strings.
        unsafe {
            MessageBoxW(hwnd, wide(text).as_ptr(), wide("x3mem").as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
    }

    /// Show a report as a text file in Notepad, so it can be selected with the mouse and copied.
    fn show_copyable(hwnd: HWND, text: &str) {
        let path = std::env::temp_dir().join("x3mem-llm-fit.txt");
        // A BOM and CRLF let every version of Notepad show Japanese and line breaks.
        let body = format!("\u{feff}{}\r\n", text.replace("\r\n", "\n").replace('\n', "\r\n"));
        if std::fs::write(&path, body).is_ok() && std::process::Command::new("notepad.exe").arg(&path).spawn().is_ok() {
            return;
        }
        notify(hwnd, text);
    }

    fn exe_dir() -> Option<PathBuf> {
        std::env::current_exe().ok()?.parent().map(|p| p.to_path_buf())
    }

    fn local_app_data() -> Option<String> {
        std::env::var("LOCALAPPDATA").ok()
    }

    /// True when this tray runs from %LOCALAPPDATA%\Programs\x3mem.
    fn installed() -> bool {
        match (exe_dir(), local_app_data()) {
            (Some(d), Some(l)) => is_install_dir(&d.to_string_lossy(), &l),
            _ => false,
        }
    }

    /// Start the signed updater (`x3mem-update.exe`, next to this tray) without a window.
    /// It checks GitHub and verifies the Ed25519 signature, SHA-256, OS/CPU and version before replacing x3mem.exe.
    /// Returns false when the updater is not there. The tray never downloads or runs anything itself.
    fn start_updater() -> bool {
        let Some(d) = exe_dir() else { return false };
        let updater = d.join("x3mem-update.exe");
        if !updater.exists() {
            return false;
        }
        std::process::Command::new(updater).creation_flags(NO_WINDOW).spawn().is_ok()
    }

    /// Add or remove the per-user "start with Windows" entry (no administrator needed).
    fn set_autostart(on: bool, exe: &Path) -> bool {
        let mut c = std::process::Command::new("reg");
        c.creation_flags(NO_WINDOW);
        if on {
            let Some(v) = run_value(&exe.to_string_lossy()) else { return false };
            c.args(["add", RUN_KEY, "/v", "X3memTray", "/t", "REG_SZ", "/f"]).raw_arg(format!("/d {v}"));
        } else {
            c.args(["delete", RUN_KEY, "/v", "X3memTray", "/f"]);
        }
        c.status().map(|s| s.success()).unwrap_or(false)
    }

    /// True when the per-user Run entry exists.
    fn autostart_on() -> bool {
        std::process::Command::new("reg")
            .creation_flags(NO_WINDOW)
            .args(["query", RUN_KEY, "/v", "X3memTray"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// Command line `x3mem-tray.exe --autostart on|off|status`: no window, no administrator. Returns true when handled.
    fn autostart_cli() -> bool {
        let a: Vec<String> = std::env::args().collect();
        if a.get(1).map(String::as_str) != Some("--autostart") {
            return false;
        }
        let me = std::env::current_exe().ok();
        let ok = match (a.get(2).map(String::as_str), me) {
            (Some("on"), Some(m)) => set_autostart(true, &m),
            (Some("off"), _) => set_autostart(false, Path::new("x3mem-tray.exe")),
            (Some("status"), _) => true,
            _ => {
                notify(null_mut(), "usage: x3mem-tray --autostart on|off|status");
                return true;
            }
        };
        notify(null_mut(), if !ok { "failed / 失敗しました" } else if autostart_on() { "autostart: ON / 自動起動: オン" } else { "autostart: OFF / 自動起動: オフ" });
        true
    }

    /// Make sure the tray starts with Windows. From the installed folder it is silent and repairs a missing entry.
    /// From anywhere else it asks once (a marker file remembers the answer) and registers this exe.
    fn ensure_autostart(hwnd: HWND) {
        let Ok(me) = std::env::current_exe() else { return };
        if installed() {
            if !autostart_on() {
                set_autostart(true, &me);
            }
            return;
        }
        if autostart_on() {
            return;
        }
        let Some(marker) = local_app_data().map(|l| Path::new(&l).join("x3mem-tray-asked")) else { return };
        if marker.exists() {
            return;
        }
        let _ = std::fs::write(&marker, b"asked");
        if confirm(hwnd, "Windows の起動時に x3mem を自動で常駐させますか?(いつでもメニューの「インストール」や --autostart off で変えられます)\nStart x3mem automatically with Windows? (Change it later with Install or --autostart off.)") {
            set_autostart(true, &me);
        }
    }

    /// Copy the tray and its sibling files into %LOCALAPPDATA%\Programs\x3mem and register autostart.
    fn install_here() -> Result<PathBuf, String> {
        let src = exe_dir().ok_or("no exe folder")?;
        let dst = programs_dir(&local_app_data().ok_or("no LOCALAPPDATA")?);
        std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
        // Replace an older install automatically: stop other running trays (not this one), then move the old
        // files aside (a running exe can be renamed but not overwritten) and delete them after the copy.
        let me = std::process::id().to_string();
        let _ = std::process::Command::new("taskkill")
            .creation_flags(NO_WINDOW)
            .args(["/F", "/IM", "x3mem-tray.exe", "/FI", &format!("PID ne {me}")])
            .status();
        std::thread::sleep(std::time::Duration::from_millis(500));
        for f in INSTALL_FILES.iter().chain(LEFTOVER_FILES.iter()) {
            let old = dst.join(f);
            if old.exists() {
                let aside = dst.join(format!("{f}.old"));
                let _ = std::fs::remove_file(&aside);
                if std::fs::rename(&old, &aside).is_err() {
                    let _ = std::fs::remove_file(&old);
                }
            }
        }
        for f in INSTALL_FILES {
            let from = src.join(f);
            if !from.exists() {
                continue;
            }
            let tmp = dst.join(format!(".{f}.{}.tmp", std::process::id()));
            std::fs::copy(&from, &tmp).map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, dst.join(f)).map_err(|e| { let _ = std::fs::remove_file(&tmp); e.to_string() })?;
        }
        let tray = dst.join("x3mem-tray.exe");
        if !tray.exists() {
            return Err("x3mem-tray.exe was not copied".into());
        }
        if !set_autostart(true, &tray) {
            return Err("could not register start-with-Windows".into());
        }
        for f in INSTALL_FILES.iter().chain(LEFTOVER_FILES.iter()) {
            let _ = std::fs::remove_file(dst.join(format!("{f}.old")));
        }
        Ok(dst)
    }

    /// Remove autostart and delete the installed files shortly after this process exits. Only the installed copy.
    fn uninstall_here() -> Result<(), String> {
        if !installed() {
            return Err("this is not the installed copy".into());
        }
        let dir = exe_dir().ok_or("no exe folder")?;
        let cmd = uninstall_cmdline(&dir.to_string_lossy()).ok_or("unsafe install path")?;
        set_autostart(false, &dir.join("x3mem-tray.exe")); // fine if the entry is already gone
        std::process::Command::new("cmd")
            .creation_flags(NO_WINDOW)
            .arg("/c")
            .raw_arg(format!("\"{cmd}\""))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Edition limit read from the registry (EditionID); the Home limit when unreadable.
    fn edition_cap() -> u32 {
        let out = std::process::Command::new("reg")
            .creation_flags(NO_WINDOW)
            .args([r"query", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "/v", "EditionID"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        edition_cap_mib(&parse_edition_id(&out))
    }

    /// Free VRAM of the first NVIDIA GPU in MiB, through nvidia-smi when it is installed.
    fn vram_free_mib() -> Option<u64> {
        let out = std::process::Command::new("nvidia-smi")
            .creation_flags(NO_WINDOW)
            .args(["--query-gpu=memory.free", "--format=csv,noheader,nounits"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).lines().next()?.trim().parse().ok()
    }

    fn run_x3mem(args: &str) {
        let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("x3mem.exe")));
        let Some(exe) = exe else { return };
        // SAFETY: "runas" shows the standard administrator prompt; strings are NUL-terminated UTF-16.
        unsafe {
            ShellExecuteW(null_mut(), wide("runas").as_ptr(), wide(&exe.to_string_lossy()).as_ptr(), wide(args).as_ptr(), null(), SW_HIDE); // no console window
        }
    }

    fn on_command(hwnd: HWND, id: usize, list: &[u32]) {
        match id {
            ID_QUIT => unsafe {
                DestroyWindow(hwnd);
            },
            ID_FIT => {
                let (pt, pa, _vt, va) = memory();
                const MIB: u64 = 1024 * 1024;
                let max_add = max_add_mib(pt / MIB, edition_cap());
                let sp = Spec {
                    ram_avail: pa / MIB,
                    virt_avail: va / MIB,
                    vram_free: vram_free_mib(),
                    shared_vram: pt / MIB / 2,
                    cores: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1),
                    avx2: std::is_x86_feature_detected!("avx2"),
                    avx512: std::is_x86_feature_detected!("avx512f"),
                    gpu_gbps: VRAM_GBPS,
                    ram_gbps: None,
                };
                show_copyable(hwnd, &fit_report(&sp, max_add));
            }
            ID_UPDATE => {
                if start_updater() {
                    notify(hwnd, "署名つきの更新の確認を始めました。新しい版があれば x3mem 本体が入れ替わります(トレイ自身は更新しません)。\nUpdate check started. A newer signed x3mem replaces x3mem.exe; the tray itself is not updated.");
                } else {
                    notify(hwnd, concat!("この版(x3mem ", env!("CARGO_PKG_VERSION"), ")には、自動更新がまだありません。そのまま使えます。\n新しい版を受け取ったら、その x3mem-tray.exe を起動して「インストール」を選ぶと置き換わります。\nAutomatic update is not available yet; you can keep using this version. To upgrade, run a newer x3mem-tray.exe and choose Install."));

                }
            }
            ID_INSTALL => {
                if confirm(hwnd, "x3mem を %LOCALAPPDATA%\\Programs\\x3mem に入れ、Windows の起動時に自動で始めます。古い版が入っていれば自動で置き換えます。続けますか?\nInstall x3mem into %LOCALAPPDATA%\\Programs\\x3mem and start it with Windows? An older installed version is replaced automatically.") {
                    match install_here() {
                        Ok(dir) => {
                            let _ = std::process::Command::new(dir.join("x3mem-tray.exe")).spawn();
                            notify(hwnd, "入れました。入れた版を起動して、この画面を閉じます。\nInstalled. Starting the installed copy and closing this one.");
                            unsafe {
                                DestroyWindow(hwnd);
                            }
                        }
                        Err(e) => notify(hwnd, &format!("入れられませんでした / Install failed: {e}")),
                    }
                }
            }
            ID_UNINSTALL => {
                if confirm(hwnd, "x3mem を削除し、自動起動をやめます。ページファイルを追加している場合は、先にメニューの「元に戻す」を実行してください。続けますか?\nRemove x3mem and stop autostart. If you added a page file, use Revert first. Continue?") {
                    match uninstall_here() {
                        Ok(()) => unsafe {
                            DestroyWindow(hwnd);
                        },
                        Err(e) => notify(hwnd, &format!("削除できませんでした / Uninstall failed: {e}")),
                    }
                }
            }
            ID_REVERT => {
                if confirm(hwnd, "仮想メモリーの追加設定を元に戻します。管理者の確認が出ます。再起動が必要です。続けますか?\nRevert the added page file? An administrator prompt appears and a reboot is needed.") {
                    run_x3mem("revert --confirm");
                }
            }
            n if n >= ID_BASE && n - ID_BASE < list.len() => {
                let mib = list[n - ID_BASE];
                if confirm(hwnd, &format!("ディスク上の仮想メモリーを +{} 追加します。管理者の確認が出ます。反映には再起動が必要です。続けますか?\nAdd {} of disk-backed virtual memory? An administrator prompt appears and a reboot is needed.", gib(mib as u64), gib(mib as u64))) {
                    run_x3mem(&apply_args(mib));
                }
            }
            _ => {}
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_TRAY if (lp as u32) == WM_LBUTTONUP || (lp as u32) == WM_RBUTTONUP => {
                show_menu(hwnd);
                0
            }
            WM_TIMER => {
                let nid = icon_data(hwnd);
                Shell_NotifyIconW(NIM_MODIFY, &nid);
                0
            }
            WM_DESTROY => {
                let nid = icon_data(hwnd);
                Shell_NotifyIconW(NIM_DELETE, &nid);
                KillTimer(hwnd, TIMER_ID);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    pub fn run() {
        if autostart_cli() {
            return;
        }
        // SAFETY: standard message-only window + tray icon setup; every pointer outlives its call.
        unsafe {
            let hinst = GetModuleHandleW(null());
            let class = wide("X3memTray");
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(proc);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(0, class.as_ptr(), wide("x3mem").as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null());
            if hwnd.is_null() {
                return;
            }
            Shell_NotifyIconW(NIM_ADD, &icon_data(hwnd));
            ensure_autostart(hwnd);
            start_updater(); // check for a newer signed x3mem at every start (does nothing if the updater is absent)
            SetTimer(hwnd, TIMER_ID, 5000, None); // refresh the figures every 5 s
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn main() {
    #[cfg(windows)]
    win::run();
    #[cfg(not(windows))]
    eprintln!("x3mem-tray is for Windows only / Windows 専用です");
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1024; // MiB per GiB
    const PRO: u32 = 2048 * 1024;
    const HOME: u32 = 128 * 1024;
    const WS: u32 = 6144 * 1024;

    #[test]
    fn edition_limits() {
        assert_eq!(edition_cap_mib("Core"), HOME);
        assert_eq!(edition_cap_mib("CoreSingleLanguage"), HOME);
        assert_eq!(edition_cap_mib("Professional"), PRO);
        assert_eq!(edition_cap_mib("Enterprise"), WS);
        assert_eq!(edition_cap_mib("Education"), PRO);
        assert_eq!(edition_cap_mib("ProfessionalWorkstation"), WS);
        assert_eq!(edition_cap_mib(""), HOME); // unknown: the safe limit
        assert_eq!(parse_edition_id("    EditionID    REG_SZ    Professional\r\n"), "Professional");
    }

    #[test]
    fn max_follows_ram_tiers_and_edition() {
        assert_eq!(max_add_mib(4 * G, PRO), 8 * 1024); // under 8 GiB: 2 x RAM
        assert_eq!(max_add_mib(8 * G, PRO), 128 * 1024);
        assert_eq!(max_add_mib(16 * G, HOME), 128 * 1024);
        assert_eq!(max_add_mib(32 * G, PRO), 128 * 1024);
        assert_eq!(max_add_mib(32 * G, HOME), 128 * 1024);
        assert_eq!(max_add_mib(64 * G, PRO), 256 * 1024);
        assert_eq!(max_add_mib(64 * G, HOME), 128 * 1024); // Home caps at 128 GiB
        assert_eq!(max_add_mib(128 * G, PRO), PRO);
        assert_eq!(max_add_mib(128 * G, WS), WS);
        assert_eq!(max_add_mib(128 * G, HOME), HOME);
        assert_eq!(max_add_mib(100, PRO), 256);
    }

    #[test]
    fn choices_end_with_max_and_stay_below_it() {
        let c = choices(32 * G, PRO);
        assert_eq!(c, vec![4096, 8192, 16384, 32768, 65536, 131072]);
        let big = choices(256 * G, WS);
        assert_eq!(*big.last().unwrap(), WS);
        assert!(big.contains(&(512 * 1024)) && big.contains(&(2048 * 1024)));
        assert_eq!(choices(4 * G, PRO), vec![4096, 8192]);
        assert!(big.windows(2).all(|w| w[0] < w[1]));
    }


    #[test]
    fn fit_picks_the_fastest_place_that_holds_the_model() {
        const G: u64 = 1024;
        // 7B 4-bit ~ 4.5 GiB; 8 GiB VRAM free
        assert_eq!(fit(4608, 8 * G, 20 * G, 50 * G), Fit::Vram);
        // 70B ~ 40 GiB; 8 GiB VRAM + 24 GiB free RAM = 32 < 44 needed; page file 100 GiB free
        assert_eq!(fit(40 * G, 8 * G, 24 * G, 100 * G), Fit::NeedsVirtual);
        // 70B with 48 GiB free RAM
        assert_eq!(fit(40 * G, 8 * G, 48 * G, 0), Fit::VramAndRam);
        // no GPU: 7B in 16 GiB RAM
        assert_eq!(fit(4608, 0, 16 * G, 0), Fit::VramAndRam);
    }

    #[test]
    fn too_big_reports_the_shortfall_and_a_page_file_size() {
        const G: u64 = 1024;
        // 130 GiB model needs 143 GiB; have 8 + 24 + 50 = 82 -> short 61 GiB
        let f = fit(130 * G, 8 * G, 24 * G, 50 * G);
        assert_eq!(f, Fit::TooBig { missing_mib: 61 * G });
        assert_eq!(recommended_add_mib(130 * G, 8 * G, 24 * G, 50 * G, 128 * 1024), Some(61 * 1024));
        // the PC's maximum is smaller than needed: no recommendation
        assert_eq!(recommended_add_mib(130 * G, 8 * G, 24 * G, 50 * G, 32 * 1024), None);
        // already fits: no recommendation
        assert_eq!(recommended_add_mib(4608, 8 * G, 0, 0, 128 * 1024), None);
    }

    fn spec(ram: u64, virt: u64, vram: Option<u64>, cores: u32, avx2: bool) -> Spec {
        Spec { ram_avail: ram * 1024, virt_avail: virt * 1024, vram_free: vram.map(|v| v * 1024), shared_vram: ram * 512, cores, avx2, avx512: false, gpu_gbps: VRAM_GBPS, ram_gbps: None }
    }

    #[test]
    fn recommends_up_to_three_distinct_models_biggest_first_by_tier() {
        // 24 GiB VRAM, 32 GiB RAM, 100 GiB page file, 16 threads
        let r = recommend(&spec(32, 100, Some(24), 16, true));
        assert_eq!(r.len(), 3);
        let names: Vec<_> = r.iter().map(|(_, p)| p.name).collect();
        let mut d = names.clone();
        d.sort();
        d.dedup();
        assert_eq!(d.len(), 3, "{names:?}");
        // comfortable <= usable <= largest in size
        assert!(r[0].1.gib <= r[1].1.gib && r[1].1.gib <= r[2].1.gib);
        assert!(r[0].1.tok_s >= 10.0);
        // nothing recommended is too big
        assert!(r.iter().all(|(_, p)| !matches!(p.fit, Fit::TooBig { .. })));
    }

    #[test]
    fn small_pc_gets_small_models_and_never_a_too_big_one() {
        let r = recommend(&spec(6, 8, None, 4, true));
        assert!(!r.is_empty());
        assert!(r.iter().all(|(_, p)| p.gib <= 14.0), "{r:?}");
    }

    #[test]
    fn page_file_makes_it_fit_but_slow() {
        let sp = spec(16, 100, None, 16, true);
        let p = judge("Llama 3.3 70B", 43.0, 43.0, &sp);
        assert_eq!(p.fit, Fit::NeedsVirtual);
        assert!(p.tok_s < 3.0);
        // no AVX2 is slower than AVX2
        let slow = tokens_per_sec(8 * 1024, 1.0, &spec(32, 0, None, 16, false));
        let fast = tokens_per_sec(8 * 1024, 1.0, &spec(32, 0, None, 16, true));
        assert!(slow < fast);
    }

    #[test]
    fn report_shows_recommendations_and_every_model() {
        let r = fit_report(&spec(16, 32, None, 8, true), 128 * 1024);
        for (name, _, _) in MODELS {
            assert!(r.contains(name), "{name}");
        }
        assert!(r.contains("おすすめ") && r.contains("不明"));
    }

    #[test]
    fn install_dir_detection() {
        let local = r"C:\Users\a b\AppData\Local";
        assert!(is_install_dir(r"C:\Users\a b\AppData\Local\Programs\x3mem", local));
        assert!(is_install_dir(r"c:\users\A B\appdata\local\programs\X3MEM\", local));
        assert!(!is_install_dir(r"F:\sandbox\x3mem-tray-build\target\release", local));
        assert!(!is_install_dir(r"C:\Users\a b\AppData\Local\Programs\x3mem-old", local));
    }

    #[test]
    fn unsafe_paths_never_reach_a_command_line() {
        for bad in ["C:\\a&calc", "C:\\a\"b", "C:\\%TEMP%", "C:\\a^b", "C:\\a|b", ""] {
            assert!(run_value(bad).is_none(), "{bad}");
            assert!(uninstall_cmdline(bad).is_none(), "{bad}");
        }
        assert_eq!(run_value(r"C:\Users\a b\x3mem-tray.exe").unwrap(), r#""C:\Users\a b\x3mem-tray.exe""#);
    }

    #[test]
    fn uninstall_deletes_only_named_files_and_an_empty_dir() {
        let c = uninstall_cmdline(r"C:\Users\a b\AppData\Local\Programs\x3mem").unwrap();
        assert!(c.starts_with("ping -n 4"));
        assert!(c.contains(r#"del /f /q "C:\Users\a b\AppData\Local\Programs\x3mem\x3mem-tray.exe""#));
        assert!(c.contains("x3mem.pub") && c.contains("x3mem.previous"));
        assert!(c.ends_with(r#"rmdir "C:\Users\a b\AppData\Local\Programs\x3mem""#));
        assert!(!c.contains("*") && !c.contains("rd /s") && !c.contains("rmdir /s"));
    }

    #[test]
    fn args_pass_x3mem_validation_shape() {
        assert_eq!(apply_args(8192), "apply --add-mib 8192 --confirm");
    }

    #[test]
    fn status_text_formats() {
        let g = 1024u64 * 1024 * 1024;
        let (r, v) = status_text(32 * g, 16 * g, 4 * g, 3 * g);
        assert!(r.contains("32.0 GiB") && r.contains("16.0 GiB"));
        assert!(v.contains("4.0 GiB"));
    }
}
