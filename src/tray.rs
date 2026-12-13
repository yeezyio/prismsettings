use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SW_SHOWNORMAL, SetForegroundWindow, SetWindowLongPtrW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::PCWSTR;

use crate::app_icon::create_tray_hicon;
use crate::config::AppConfig;
use crate::engine::{ActiveMode, PrismEngine};
use crate::i18n::Strings;

const WM_TRAY_CALLBACK: u32 = 0x8000 + 41; // WM_APP + 41
const WM_TRAY_QUIT: u32 = 0x8000 + 42;
const WM_TRAY_SHOW: u32 = 0x8000 + 43;
const TRAY_ICON_ID: u32 = 1;

const TRAY_CLASS_NAME: &str = "PrismSettingsTrayClass\0";

/// If another PrismSettings instance is already running (for example, minimized to the system tray),
/// ask it to reopen/focus its main window and return `true`.
pub fn activate_existing_instance() -> bool {
    let class_name: Vec<u16> = TRAY_CLASS_NAME.encode_utf16().collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null()) {
            if !hwnd.0.is_null() {
                let _ = PostMessageW(Some(hwnd), WM_TRAY_SHOW, WPARAM(0), LPARAM(0));
                return true;
            }
        }
    }
    false
}

const CMD_SHOW: u32 = 1001;
const CMD_TOGGLE_MASTER: u32 = 1002;
const CMD_RESET_DESKTOP: u32 = 1003;
const CMD_EXIT: u32 = 1004;
const CMD_PRESET_BASE: u32 = 2000;

pub struct TrayService {
    hwnd: AtomicIsize,
}

impl TrayService {
    pub fn start(engine: Arc<PrismEngine>) -> Arc<Self> {
        let svc = Arc::new(Self {
            hwnd: AtomicIsize::new(0),
        });
        let bg_svc = Arc::clone(&svc);
        thread::Builder::new()
            .name("prism-tray".into())
            .spawn(move || bg_svc.run_loop(engine))
            .ok();
        svc
    }

    pub fn shutdown(&self) {
        let raw = self.hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_TRAY_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    fn run_loop(self: Arc<Self>, engine: Arc<PrismEngine>) {
        let class_name: Vec<u16> = TRAY_CLASS_NAME.encode_utf16().collect();
        let taskbar_msg_name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr())) };
        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map(|m| HINSTANCE(m.0))
                .unwrap_or(HINSTANCE(std::ptr::null_mut()))
        };

        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                Default::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }) else {
            log::warn!("Failed to create tray message window");
            return;
        };

        let hicon = create_tray_hicon();

        // Prepare notification area icon payload
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = hicon;
        let tip: Vec<u16> = "PrismSettings".encode_utf16().collect();
        for (dst, &src) in nid.szTip.iter_mut().zip(tip.iter()) {
            *dst = src;
        }

        let state = Box::new(TrayState {
            engine,
            nid,
            taskbar_created_msg,
        });
        let state_ptr = Box::into_raw(state);
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                state_ptr as isize,
            );
        }
        self.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);

        // Add icon to notification area
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        self.hwnd.store(0, Ordering::SeqCst);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if !hicon.is_invalid() {
                let _ = DestroyIcon(hicon);
            }
            let _ = DestroyWindow(hwnd);
            drop(Box::from_raw(state_ptr));
        }
    }
}

struct TrayState {
    engine: Arc<PrismEngine>,
    nid: NOTIFYICONDATAW,
    taskbar_created_msg: u32,
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut TrayState;

    if !ptr.is_null() {
        let state = unsafe { &mut *ptr };
        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_ADD, &state.nid);
            }
            return LRESULT(0);
        }
        match msg {
            WM_TRAY_CALLBACK => {
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    WM_LBUTTONDBLCLK | WM_LBUTTONUP => {
                        state.engine.notify_show_window();
                    }
                    WM_RBUTTONUP => {
                        show_tray_menu(hwnd, &state.engine);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_TRAY_SHOW => {
                state.engine.notify_show_window();
                return LRESULT(0);
            }
            WM_TRAY_QUIT => {
                unsafe {
                    PostQuitMessage(0);
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn show_tray_menu(hwnd: HWND, engine: &Arc<PrismEngine>) {
    let cfg = engine.config();
    let snap = engine.snapshot();
    let s = Strings::for_lang(cfg.language);

    let active_preset_id = match &snap.mode {
        ActiveMode::ManualOverride { preset_id, .. }
        | ActiveMode::AutoRule { preset_id, .. }
        | ActiveMode::LivePreview { preset_id, .. } => Some(preset_id.as_str()),
        _ => None,
    };

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        append_item(menu, CMD_SHOW, s.tray_show, false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append_item(menu, CMD_TOGGLE_MASTER, s.tray_enabled, cfg.enabled);
        if snap.manual_override_preset_id.is_some() {
            append_item(menu, CMD_RESET_DESKTOP, s.tray_reset_desktop, false);
        }
        // List presets directly for 1-click switching from system tray
        let preset_ids: Vec<String> = cfg.presets.iter().map(|p| p.id.clone()).collect();
        if !cfg.presets.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for (i, preset) in cfg.presets.iter().enumerate() {
                let checked = active_preset_id == Some(preset.id.as_str());
                let label = if cfg.global_preset_hotkeys_enabled {
                    if let Some(hk) = &preset.hotkey {
                        format!("{}\t{}", preset.name, hk.display_string())
                    } else {
                        preset.name.clone()
                    }
                } else {
                    preset.name.clone()
                };
                append_item(menu, CMD_PRESET_BASE + i as u32, &label, checked);
            }
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append_item(menu, CMD_EXIT, s.tray_exit, false);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        )
        .0 as u32;
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        match cmd {
            0 => {}
            CMD_SHOW => engine.notify_show_window(),
            CMD_TOGGLE_MASTER => engine.toggle_master_enabled(true),
            CMD_RESET_DESKTOP => engine.reset_to_auto(true),
            CMD_EXIT => engine.notify_exit_requested(),
            id if id >= CMD_PRESET_BASE => {
                let idx = (id - CMD_PRESET_BASE) as usize;
                if let Some(pid) = preset_ids.get(idx) {
                    engine.toggle_manual_override(pid, false);
                }
            }
            _ => {}
        }
    }
}

unsafe fn append_item(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: u32,
    label: &str,
    checked: bool,
) {
    let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    let _ = unsafe { AppendMenuW(menu, flags, id as usize, PCWSTR(wide.as_ptr())) };
}

/// Enable or disable Windows startup via HKCU\Software\Microsoft\Windows\CurrentVersion\Run.
pub fn set_launch_on_startup(enable: bool) {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let value_name: Vec<u16> = "PrismSettings\0".encode_utf16().collect();

    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return;
        }

        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                let _ = RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), Some(0), REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
        }

        let _ = RegCloseKey(hkey);
    }
}

/// Open the configuration directory in Windows Explorer.
pub fn open_config_folder() {
    let dir = AppConfig::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let path: Vec<u16> = dir
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}
