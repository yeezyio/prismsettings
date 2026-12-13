use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetForegroundWindow, GetMessageW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, MSG, PostThreadMessageW,
    TranslateMessage, WM_HOTKEY, WM_QUIT,
};
use windows::core::{BOOL, PWSTR};

use crate::display::monitor_for_hwnd;
use crate::engine::PrismEngine;
use crate::hotkey::HotkeySpec;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

const WM_RELOAD_HOTKEYS: u32 = 0x8000 + 31; // WM_APP + 31

static HOOK_ENGINE: Mutex<Option<Arc<PrismEngine>>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub struct RunningProcess {
    pub exe_name: String,
    pub exe_path: Option<String>,
    pub window_title: Option<String>,
    pub has_window: bool,
}

/// Hosts Win32 `SetWinEventHook` foreground tracking and global `RegisterHotKey` on a dedicated
/// message-pump thread so both work reliably even when the main GPUI window is hidden to tray.
pub struct SystemMonitor {
    thread_id: Arc<AtomicU32>,
}

impl SystemMonitor {
    pub fn start(engine: Arc<PrismEngine>) -> Arc<Self> {
        *HOOK_ENGINE.lock() = Some(Arc::clone(&engine));
        let thread_id = Arc::new(AtomicU32::new(0));
        let tid_clone = Arc::clone(&thread_id);
        let eng_clone = Arc::clone(&engine);

        thread::Builder::new()
            .name("prism-win-monitor".into())
            .spawn(move || {
                let tid = unsafe { GetCurrentThreadId() };
                tid_clone.store(tid, Ordering::SeqCst);
                run_monitor_loop(eng_clone);
            })
            .ok();

        let monitor = Arc::new(Self { thread_id });

        let reload_tid = Arc::clone(&monitor.thread_id);
        engine.set_hotkey_reload_callback(move || {
            let tid = reload_tid.load(Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_RELOAD_HOTKEYS, WPARAM(0), LPARAM(0));
                }
            }
        });

        monitor
    }

    pub fn shutdown(&self) {
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        *HOOK_ENGINE.lock() = None;
    }
}

fn run_monitor_loop(engine: Arc<PrismEngine>) {
    // Register WinEvent hooks for foreground window changes and restore-from-minimize
    let hook_fg: HWINEVENTHOOK = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    let hook_min_end: HWINEVENTHOOK = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MINIMIZEEND,
            EVENT_SYSTEM_MINIMIZEEND,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    // Register initial deduplicated global hotkeys (routing happens dynamically in PrismEngine)
    let mut registered: HashMap<i32, HotkeySpec> = HashMap::new();
    reload_hotkeys(&engine, &mut registered);

    // Emit initial foreground state
    dispatch_current_foreground(&engine);

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_HOTKEY {
                let id = msg.wParam.0 as i32;
                if let Some(spec) = registered.get(&id).cloned() {
                    engine.on_hotkey_pressed(&spec);
                }
                continue;
            }
            if msg.message == WM_RELOAD_HOTKEYS {
                reload_hotkeys(&engine, &mut registered);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Cleanup hooks and hotkeys
    for id in registered.keys() {
        unsafe {
            let _ = UnregisterHotKey(None, *id);
        }
    }
    unsafe {
        if !hook_fg.is_invalid() {
            let _ = UnhookWinEvent(hook_fg);
        }
        if !hook_min_end.is_invalid() {
            let _ = UnhookWinEvent(hook_min_end);
        }
    }
}

fn reload_hotkeys(engine: &Arc<PrismEngine>, registered: &mut HashMap<i32, HotkeySpec>) {
    for id in registered.keys() {
        unsafe {
            let _ = UnregisterHotKey(None, *id);
        }
    }
    registered.clear();

    let cfg = engine.config();
    let mut next_id = 100i32;

    for hk in cfg.all_unique_hotkeys() {
        let id = next_id;
        next_id += 1;
        let ok = unsafe {
            RegisterHotKey(None, id, HOT_KEY_MODIFIERS(hk.win32_modifiers()), hk.vk).is_ok()
        };
        if ok {
            registered.insert(id, hk);
        } else {
            log::warn!(
                "Could not register hotkey {} (already in use)",
                hk.display_string()
            );
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let eng = HOOK_ENGINE.lock().clone();
    let Some(engine) = eng else {
        return;
    };
    let target_hwnd = if hwnd.0.is_null() {
        unsafe { GetForegroundWindow() }
    } else {
        hwnd
    };
    dispatch_hwnd(&engine, target_hwnd);
}

fn dispatch_current_foreground(engine: &Arc<PrismEngine>) {
    let hwnd = unsafe { GetForegroundWindow() };
    dispatch_hwnd(engine, hwnd);
}

fn dispatch_hwnd(engine: &Arc<PrismEngine>, hwnd: HWND) {
    if hwnd.0.is_null() {
        engine.on_foreground_changed(0, None, None, None);
        return;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        engine.on_foreground_changed(0, None, None, None);
        return;
    }
    let (exe_name, exe_path) = match query_process_info(pid) {
        Some((name, path)) => (Some(name), Some(path)),
        None => (None, None),
    };
    let mon = monitor_for_hwnd(hwnd.0 as isize);
    engine.on_foreground_changed(pid, exe_name, exe_path, mon);
}

/// Query `(exe_name, full_path)` for a given PID.
pub fn query_process_info(pid: u32) -> Option<(String, String)> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        let basename = full.rsplit(['\\', '/']).next()?.to_string();
        if basename.is_empty() {
            None
        } else {
            Some((basename, full))
        }
    }
}

/// Query executable filename (e.g. `GameApp.exe`) for a given PID.
pub fn query_process_exe_name(pid: u32) -> Option<String> {
    query_process_info(pid).map(|(name, _)| name)
}

/// Build a lookup map `lowercase_exe_stem -> full_exe_path` across currently running processes.
pub fn running_exe_paths_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    if let Some((name, path)) = query_process_info(entry.th32ProcessID) {
                        let key = crate::config::normalize_process_key(&name);
                        if !key.is_empty() {
                            map.entry(key).or_insert(path);
                        }
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }
    map
}

/// Enumerate currently running desktop applications (visible windows first) plus background processes.
pub fn list_running_processes() -> Vec<RunningProcess> {
    let mut by_exe: HashMap<String, RunningProcess> = HashMap::new();
    let self_pid = std::process::id();

    // 1. Enumerate visible top-level windows so real games/apps appear at the top with window titles
    let mut windowed: Vec<(String, String, String)> = Vec::new();
    unsafe extern "system" fn enum_win_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<(String, String, String)>) };
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let read = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if read <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..read as usize]);
        if let Some((exe, path)) = query_process_info(pid) {
            list.push((exe, path, title));
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(
            Some(enum_win_proc),
            LPARAM(&mut windowed as *mut _ as isize),
        );
    }

    let self_exe = query_process_exe_name(self_pid)
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    let ignored: HashSet<&str> = [
        "system",
        "registry",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "services.exe",
        "lsass.exe",
        "svchost.exe",
        "fontdrvhost.exe",
        "dwm.exe",
        "conhost.exe",
        "sihost.exe",
        "taskhostw.exe",
        "ctfmon.exe",
        "runtimebroker.exe",
        "searchhost.exe",
        "startmenuexperiencehost.exe",
        "shellexperiencehost.exe",
        "textinputhost.exe",
        "applicationframehost.exe",
    ]
    .into_iter()
    .collect();

    for (exe, path, title) in windowed {
        let key = exe.to_lowercase();
        if key == self_exe || ignored.contains(key.as_str()) {
            continue;
        }
        by_exe.entry(key).or_insert_with(|| RunningProcess {
            exe_name: exe,
            exe_path: Some(path),
            window_title: Some(title),
            has_window: true,
        });
    }

    // 2. Supplement with running user processes from Toolhelp snapshot
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    let key = exe.to_lowercase();
                    if !key.is_empty()
                        && key.ends_with(".exe")
                        && key != self_exe
                        && !ignored.contains(key.as_str())
                    {
                        by_exe.entry(key).or_insert_with(|| {
                            let path = query_process_info(entry.th32ProcessID).map(|(_, p)| p);
                            RunningProcess {
                                exe_name: exe,
                                exe_path: path,
                                window_title: None,
                                has_window: false,
                            }
                        });
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    let mut result: Vec<RunningProcess> = by_exe.into_values().collect();
    result.sort_by(|a, b| {
        b.has_window
            .cmp(&a.has_window)
            .then_with(|| a.exe_name.to_lowercase().cmp(&b.exe_name.to_lowercase()))
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_list_running_processes() {
        let procs = list_running_processes();
        assert!(!procs.is_empty(), "Should detect running processes");
    }
}
