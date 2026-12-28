//! x3mem-tray: Windows system-tray icon that shows real and virtual memory and lets the user pick a
//! virtual-memory (page file) size from a menu, including the maximum x3mem allows.
//! Windows のシステムトレイ(右下、IME の近く)に常駐し、実メモリーと仮想メモリーを表示し、
//! 仮想メモリーの容量(候補と最大)をメニューで選べる。
//!
//! The tray never changes the page file itself. A choice runs the existing `x3mem apply --add-mib N --confirm`
//! (or `revert --confirm`) through the normal Windows administrator prompt (UAC), after a confirmation box.
//! A reboot is needed afterwards (same as `x3mem apply`). Not yet run on real Windows hardware.

/// Largest additional size x3mem offers: 2 x physical RAM (total 3 x RAM), within x3mem's own 256..=1048576 MiB.
fn max_add_mib(physical_mib: u64) -> u32 {
    (physical_mib.saturating_mul(2)).clamp(256, 1_048_576) as u32
}

/// Menu presets in MiB that fit under the maximum, ascending, ending with the maximum itself.
fn choices(physical_mib: u64) -> Vec<u32> {
    let max = max_add_mib(physical_mib);
    let mut v: Vec<u32> = [4096u32, 8192, 16384, 32768, 65536, 131072, 262144].into_iter().filter(|&n| n < max).collect();
    v.push(max);
    v
}

fn gib(mib: u64) -> String {
    format!("{:.1} GiB", mib as f64 / 1024.0)
}

/// Tooltip / menu header text from byte counts (virtual = page-file part of the commit limit).
fn status_text(phys_total: u64, phys_avail: u64, virt_total: u64, virt_avail: u64) -> (String, String) {
    const MIB: u64 = 1024 * 1024;
    (
        format!("実メモリー / Real: {} (空き {})", gib(phys_total / MIB), gib(phys_avail / MIB)),
        format!("仮想メモリー / Virtual: {} (空き {})", gib(virt_total / MIB), gib(virt_avail / MIB)),
    )
}

fn apply_args(add_mib: u32) -> String {
    format!("apply --add-mib {add_mib} --confirm")
}

#[cfg(windows)]
mod win {
    use super::*;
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
    const ID_BASE: usize = 100; // 100 + index into choices()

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
            let list = choices(pt / (1024 * 1024));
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

    fn run_x3mem(args: &str) {
        let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("x3mem.exe")));
        let Some(exe) = exe else { return };
        // SAFETY: "runas" shows the standard administrator prompt; strings are NUL-terminated UTF-16.
        unsafe {
            ShellExecuteW(null_mut(), wide("runas").as_ptr(), wide(&exe.to_string_lossy()).as_ptr(), wide(args).as_ptr(), null(), SW_SHOWNORMAL);
        }
    }

    fn on_command(hwnd: HWND, id: usize, list: &[u32]) {
        match id {
            ID_QUIT => unsafe {
                DestroyWindow(hwnd);
            },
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

    #[test]
    fn max_is_twice_ram_within_limits() {
        assert_eq!(max_add_mib(32 * 1024), 65536);
        assert_eq!(max_add_mib(100), 256);
        assert_eq!(max_add_mib(u64::MAX), 1_048_576);
    }

    #[test]
    fn choices_end_with_max_and_stay_below_it() {
        let c = choices(32 * 1024);
        assert_eq!(c, vec![4096, 8192, 16384, 32768, 65536]);
        let big = choices(256 * 1024); // max 524288: all presets fit below it
        assert_eq!(big, vec![4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288]);
        let small = choices(4096); // max 8192
        assert_eq!(small, vec![4096, 8192]);
        assert!(c.windows(2).all(|w| w[0] < w[1]));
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
