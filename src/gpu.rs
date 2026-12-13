use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_void};
use std::mem::size_of;

use anyhow::{Result, anyhow};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCSTR, PCWSTR};

/// Reported GPU Digital Vibrance / Saturation backend status for UI diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuBackendInfo {
    NvidiaNvApi { displays_ready: usize },
    AmdAdl { displays_ready: usize },
    Unavailable,
}

impl GpuBackendInfo {
    pub fn is_available(&self) -> bool {
        !matches!(self, Self::Unavailable)
    }

    pub fn label(&self) -> String {
        match self {
            Self::NvidiaNvApi { displays_ready } => {
                format!("NVIDIA NvAPI ({displays_ready})")
            }
            Self::AmdAdl { displays_ready } => {
                format!("AMD ADL ({displays_ready})")
            }
            Self::Unavailable => "LUT Only (No DVC)".to_string(),
        }
    }
}

/// Unified GPU saturation / Digital Vibrance controller supporting NVIDIA NvAPI and AMD ADL.
pub struct GpuController {
    nvidia: Option<NvidiaNvApi>,
    amd: Option<AmdAdl>,
}

impl GpuController {
    pub fn initialize(display_devices: &[String]) -> Self {
        let nvidia = match NvidiaNvApi::init(display_devices) {
            Ok(nv) if !nv.displays.is_empty() => {
                log::info!("NVIDIA NvAPI initialized for {} display(s)", nv.displays.len());
                Some(nv)
            }
            Ok(_) => {
                log::info!("NVIDIA NvAPI loaded, but no NVIDIA-attached displays found");
                None
            }
            Err(err) => {
                log::info!("NVIDIA NvAPI not available: {err}");
                None
            }
        };

        // Initialize AMD ADL for any displays not handled by NVIDIA (or AMD-only machines)
        let remaining: Vec<String> = display_devices
            .iter()
            .filter(|d| {
                nvidia
                    .as_ref()
                    .map(|nv| !nv.displays.contains_key(*d))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();

        let amd = if !remaining.is_empty() {
            match AmdAdl::init(&remaining) {
                Ok(adl) if !adl.displays.is_empty() => {
                    log::info!("AMD ADL initialized for {} display(s)", adl.displays.len());
                    Some(adl)
                }
                Ok(_) => None,
                Err(err) => {
                    log::info!("AMD ADL not available: {err}");
                    None
                }
            }
        } else {
            None
        };

        Self { nvidia, amd }
    }

    pub fn info(&self) -> GpuBackendInfo {
        if let Some(nv) = &self.nvidia {
            return GpuBackendInfo::NvidiaNvApi {
                displays_ready: nv.displays.len(),
            };
        }
        if let Some(adl) = &self.amd {
            return GpuBackendInfo::AmdAdl {
                displays_ready: adl.displays.len(),
            };
        }
        GpuBackendInfo::Unavailable
    }

    /// Set Digital Vibrance / Saturation in user percentage `0..=100` (50 = neutral default).
    pub fn set_vibrance_percent(&mut self, device_name: &str, percent: i32) {
        let percent = percent.clamp(0, 100);
        if let Some(nv) = &mut self.nvidia {
            if nv.displays.contains_key(device_name) {
                if let Err(err) = nv.set_percent(device_name, percent) {
                    log::warn!("NvAPI set_vibrance({device_name}, {percent}%) failed: {err}");
                }
                return;
            }
        }
        if let Some(adl) = &mut self.amd {
            if adl.displays.contains_key(device_name) {
                if let Err(err) = adl.set_percent(device_name, percent) {
                    log::warn!("AMD ADL set_vibrance({device_name}, {percent}%) failed: {err}");
                }
            }
        }
    }

    /// Restore original Digital Vibrance / Saturation captured on startup for one display.
    pub fn reset_display(&mut self, device_name: &str) {
        if let Some(nv) = &mut self.nvidia {
            if nv.displays.contains_key(device_name) {
                let _ = nv.reset_display(device_name);
                return;
            }
        }
        if let Some(adl) = &mut self.amd {
            if adl.displays.contains_key(device_name) {
                let _ = adl.reset_display(device_name);
            }
        }
    }

    /// Restore original Digital Vibrance / Saturation for ALL tracked displays.
    pub fn reset_all(&mut self) {
        if let Some(nv) = &mut self.nvidia {
            nv.reset_all();
        }
        if let Some(adl) = &mut self.amd {
            adl.reset_all();
        }
    }
}

impl Drop for GpuController {
    fn drop(&mut self) {
        self.reset_all();
    }
}

// ============================================================================
// NVIDIA NvAPI dynamic loader (nvapi64.dll via nvapi_QueryInterface)
// ============================================================================

const NVAPI_ID_INITIALIZE: u32 = 0x0150E828;
const NVAPI_ID_UNLOAD: u32 = 0xD22BDD7E;
const NVAPI_ID_GET_ASSOCIATED_DISPLAY_HANDLE: u32 = 0x35C29134;
const NVAPI_ID_GET_DVC_INFO: u32 = 0x4085DE45;
const NVAPI_ID_SET_DVC_LEVEL: u32 = 0x172409B4;
const NVAPI_ID_GET_DVC_INFO_EX: u32 = 0x0E45002D;
const NVAPI_ID_SET_DVC_LEVEL_EX: u32 = 0x4A82C2B1;

type FnQueryInterface = unsafe extern "C" fn(u32) -> *const c_void;
type FnNvInitialize = unsafe extern "C" fn() -> i32;
type FnNvUnload = unsafe extern "C" fn() -> i32;
type FnNvGetDispHandle = unsafe extern "C" fn(*const c_char, *mut isize) -> i32;
type FnNvGetDvcInfo = unsafe extern "C" fn(isize, u32, *mut NvDisplayDvcInfo) -> i32;
type FnNvSetDvcLevel = unsafe extern "C" fn(isize, u32, i32) -> i32;
type FnNvGetDvcInfoEx = unsafe extern "C" fn(isize, u32, *mut NvDisplayDvcInfoEx) -> i32;
type FnNvSetDvcLevelEx = unsafe extern "C" fn(isize, u32, *mut NvDisplayDvcInfoEx) -> i32;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct NvDisplayDvcInfo {
    version: u32,
    current_level: i32,
    min_level: i32,
    max_level: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct NvDisplayDvcInfoEx {
    version: u32,
    current_level: i32,
    min_level: i32,
    max_level: i32,
    default_level: i32,
}

#[derive(Debug, Clone)]
struct NvDisplayState {
    handle: isize,
    use_ex: bool,
    min_level: i32,
    max_level: i32,
    default_level: i32,
    initial_level: i32,
    current_level: i32,
}

struct NvidiaNvApi {
    module: HMODULE,
    unload_fn: Option<FnNvUnload>,
    set_dvc_fn: Option<FnNvSetDvcLevel>,
    set_dvc_ex_fn: Option<FnNvSetDvcLevelEx>,
    displays: HashMap<String, NvDisplayState>,
}

// SAFETY: NvAPI handles are only accessed behind PrismEngine's mutex on Windows.
unsafe impl Send for NvidiaNvApi {}

impl NvidiaNvApi {
    fn init(display_devices: &[String]) -> Result<Self> {
        let dll_name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
        let module = unsafe { LoadLibraryW(PCWSTR(dll_name.as_ptr())) }
            .map_err(|e| anyhow!("LoadLibraryW(nvapi64.dll) failed: {e}"))?;

        let qi_ptr = unsafe {
            GetProcAddress(module, PCSTR(b"nvapi_QueryInterface\0".as_ptr()))
        };
        let Some(qi_raw) = qi_ptr else {
            unsafe { let _ = FreeLibrary(module); }
            return Err(anyhow!("nvapi_QueryInterface not exported"));
        };
        let query_interface: FnQueryInterface = unsafe { std::mem::transmute(qi_raw) };

        let init_ptr = unsafe { query_interface(NVAPI_ID_INITIALIZE) };
        if init_ptr.is_null() {
            unsafe { let _ = FreeLibrary(module); }
            return Err(anyhow!("NvAPI_Initialize not found"));
        }
        let init_fn: FnNvInitialize = unsafe { std::mem::transmute(init_ptr) };
        let status = unsafe { init_fn() };
        if status != 0 {
            unsafe { let _ = FreeLibrary(module); }
            return Err(anyhow!("NvAPI_Initialize returned error code {status}"));
        }

        let unload_fn: Option<FnNvUnload> = resolve_fn(query_interface, NVAPI_ID_UNLOAD);
        let get_disp_fn: Option<FnNvGetDispHandle> =
            resolve_fn(query_interface, NVAPI_ID_GET_ASSOCIATED_DISPLAY_HANDLE);
        let get_dvc_fn: Option<FnNvGetDvcInfo> = resolve_fn(query_interface, NVAPI_ID_GET_DVC_INFO);
        let set_dvc_fn: Option<FnNvSetDvcLevel> = resolve_fn(query_interface, NVAPI_ID_SET_DVC_LEVEL);
        let get_dvc_ex_fn: Option<FnNvGetDvcInfoEx> =
            resolve_fn(query_interface, NVAPI_ID_GET_DVC_INFO_EX);
        let set_dvc_ex_fn: Option<FnNvSetDvcLevelEx> =
            resolve_fn(query_interface, NVAPI_ID_SET_DVC_LEVEL_EX);

        let Some(get_disp) = get_disp_fn else {
            if let Some(unload) = unload_fn {
                unsafe { unload(); }
            }
            unsafe { let _ = FreeLibrary(module); }
            return Err(anyhow!("NvAPI_GetAssociatedNvidiaDisplayHandle not found"));
        };

        let mut displays = HashMap::new();
        for dev in display_devices {
            let Ok(c_dev) = CString::new(dev.as_str()) else {
                continue;
            };
            let mut handle: isize = 0;
            let st = unsafe { get_disp(c_dev.as_ptr(), &mut handle) };
            if st != 0 || handle == 0 {
                continue;
            }

            // Prefer DVCInfoEx (supports full range including <50% desaturation and reports default_level)
            if let (Some(get_ex), Some(_)) = (get_dvc_ex_fn, set_dvc_ex_fn) {
                let mut info = NvDisplayDvcInfoEx {
                    version: (size_of::<NvDisplayDvcInfoEx>() as u32) | (1 << 16),
                    current_level: 0,
                    min_level: 0,
                    max_level: 100,
                    default_level: 50,
                };
                let st_ex = unsafe { get_ex(handle, 0, &mut info) };
                if st_ex == 0 && info.max_level > info.min_level {
                    log::debug!(
                        "NvAPI DVCEx {dev}: cur={}, min={}, max={}, def={}",
                        info.current_level,
                        info.min_level,
                        info.max_level,
                        info.default_level
                    );
                    displays.insert(
                        dev.clone(),
                        NvDisplayState {
                            handle,
                            use_ex: true,
                            min_level: info.min_level,
                            max_level: info.max_level,
                            default_level: info.default_level,
                            initial_level: info.current_level,
                            current_level: info.current_level,
                        },
                    );
                    continue;
                }
            }

            // Fallback to classic GetDVCInfo (0..63 where 0 is neutral)
            if let (Some(get_legacy), Some(_)) = (get_dvc_fn, set_dvc_fn) {
                let mut info = NvDisplayDvcInfo {
                    version: (size_of::<NvDisplayDvcInfo>() as u32) | (1 << 16),
                    current_level: 0,
                    min_level: 0,
                    max_level: 63,
                };
                let st_leg = unsafe { get_legacy(handle, 0, &mut info) };
                if st_leg == 0 && info.max_level > info.min_level {
                    log::debug!(
                        "NvAPI DVC {dev}: cur={}, min={}, max={}",
                        info.current_level,
                        info.min_level,
                        info.max_level
                    );
                    displays.insert(
                        dev.clone(),
                        NvDisplayState {
                            handle,
                            use_ex: false,
                            min_level: info.min_level,
                            max_level: info.max_level,
                            default_level: info.min_level,
                            initial_level: info.current_level,
                            current_level: info.current_level,
                        },
                    );
                }
            }
        }

        Ok(Self {
            module,
            unload_fn,
            set_dvc_fn,
            set_dvc_ex_fn,
            displays,
        })
    }

    fn set_percent(&mut self, device_name: &str, percent: i32) -> Result<()> {
        let Some(state) = self.displays.get_mut(device_name) else {
            return Ok(());
        };
        let raw = map_percent_to_dvc(
            percent,
            state.min_level,
            state.default_level,
            state.max_level,
            state.use_ex,
        );
        if raw == state.current_level {
            return Ok(());
        }
        apply_nv_raw(
            state,
            raw,
            self.set_dvc_ex_fn,
            self.set_dvc_fn,
        )
    }

    fn reset_display(&mut self, device_name: &str) -> Result<()> {
        let Some(state) = self.displays.get_mut(device_name) else {
            return Ok(());
        };
        if state.current_level == state.initial_level {
            return Ok(());
        }
        let target = state.initial_level;
        apply_nv_raw(state, target, self.set_dvc_ex_fn, self.set_dvc_fn)
    }

    fn reset_all(&mut self) {
        let keys: Vec<String> = self.displays.keys().cloned().collect();
        for key in keys {
            let _ = self.reset_display(&key);
        }
    }
}

fn apply_nv_raw(
    state: &mut NvDisplayState,
    raw: i32,
    set_ex: Option<FnNvSetDvcLevelEx>,
    set_legacy: Option<FnNvSetDvcLevel>,
) -> Result<()> {
    let clamped = raw.clamp(state.min_level, state.max_level);
    if state.use_ex {
        if let Some(f) = set_ex {
            let mut info = NvDisplayDvcInfoEx {
                version: (size_of::<NvDisplayDvcInfoEx>() as u32) | (1 << 16),
                current_level: clamped,
                min_level: state.min_level,
                max_level: state.max_level,
                default_level: state.default_level,
            };
            let st = unsafe { f(state.handle, 0, &mut info) };
            if st != 0 {
                return Err(anyhow!("NvAPI_SetDVCLevelEx returned {st}"));
            }
            state.current_level = clamped;
            return Ok(());
        }
    }
    if let Some(f) = set_legacy {
        let st = unsafe { f(state.handle, 0, clamped) };
        if st != 0 {
            return Err(anyhow!("NvAPI_SetDVCLevel returned {st}"));
        }
        state.current_level = clamped;
        return Ok(());
    }
    Err(anyhow!("No NvAPI SetDVCLevel function pointer available"))
}

impl Drop for NvidiaNvApi {
    fn drop(&mut self) {
        self.reset_all();
        if let Some(unload) = self.unload_fn {
            unsafe {
                unload();
            }
        }
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

fn resolve_fn<T: Copy>(query_interface: FnQueryInterface, id: u32) -> Option<T> {
    let ptr = unsafe { query_interface(id) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

/// Maps UI percentage `0..=100` (50 = neutral default) to driver raw DVC integer.
pub fn map_percent_to_dvc(percent: i32, min: i32, default: i32, max: i32, use_ex: bool) -> i32 {
    let p = percent.clamp(0, 100);
    if !use_ex {
        // Legacy DVC 0..63 where 0 is neutral (50% in NVCP)
        if p <= 50 {
            return min;
        }
        let ratio = (p - 50) as f64 / 50.0;
        return (min as f64 + ratio * (max - min) as f64).round() as i32;
    }

    if p == 50 {
        default
    } else if p > 50 {
        let ratio = (p - 50) as f64 / 50.0;
        (default as f64 + ratio * (max - default) as f64).round() as i32
    } else {
        let ratio = p as f64 / 50.0;
        (min as f64 + ratio * (default - min) as f64).round() as i32
    }
}

// ============================================================================
// AMD ADL dynamic loader (atiadlxx.dll) for Saturation support on AMD GPUs
// ============================================================================

const ADL_DISPLAY_COLOR_SATURATION: c_int = 1 << 3;
const ADL_MAX_PATH: usize = 256;

type AdlMainMallocCallback = unsafe extern "C" fn(c_int) -> *mut c_void;
type FnAdl2Create =
    unsafe extern "C" fn(AdlMainMallocCallback, c_int, *mut *mut c_void) -> c_int;
type FnAdl2Destroy = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnAdl2NumAdapters = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type FnAdl2AdapterInfo = unsafe extern "C" fn(*mut c_void, *mut AdlAdapterInfo, c_int) -> c_int;
type FnAdl2DisplayInfo =
    unsafe extern "C" fn(*mut c_void, c_int, *mut c_int, *mut *mut AdlDisplayInfo, c_int) -> c_int;
type FnAdl2ColorGet = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    c_int,
    c_int,
    *mut c_int,
    *mut c_int,
    *mut c_int,
    *mut c_int,
    *mut c_int,
) -> c_int;
type FnAdl2ColorSet = unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_int) -> c_int;

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlAdapterInfo {
    size: c_int,
    adapter_index: c_int,
    str_udid: [c_char; ADL_MAX_PATH],
    bus_number: c_int,
    device_number: c_int,
    function_number: c_int,
    vendor_id: c_int,
    str_adapter_name: [c_char; ADL_MAX_PATH],
    str_display_name: [c_char; ADL_MAX_PATH],
    present: c_int,
    exist: c_int,
    str_driver_path: [c_char; ADL_MAX_PATH],
    str_driver_path_ext: [c_char; ADL_MAX_PATH],
    str_pnp_string: [c_char; ADL_MAX_PATH],
    os_display_index: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlDisplayId {
    display_logical_index: c_int,
    display_physical_index: c_int,
    display_logical_adapter_index: c_int,
    display_physical_adapter_index: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlDisplayInfo {
    display_id: AdlDisplayId,
    display_controller_index: c_int,
    str_display_name: [c_char; ADL_MAX_PATH],
    str_display_manufacturer_name: [c_char; ADL_MAX_PATH],
    display_type: c_int,
    display_output_type: c_int,
    display_connector: c_int,
    display_info_mask: c_int,
    display_info_value: c_int,
}

unsafe extern "C" fn adl_malloc(size: c_int) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let layout = std::alloc::Layout::from_size_align(size as usize, 8).unwrap();
    unsafe { std::alloc::alloc_zeroed(layout) as *mut c_void }
}

#[derive(Debug, Clone)]
struct AmdDisplayState {
    adapter_index: c_int,
    display_index: c_int,
    min_val: i32,
    max_val: i32,
    default_val: i32,
    initial_val: i32,
    current_val: i32,
}

struct AmdAdl {
    module: HMODULE,
    ctx: *mut c_void,
    destroy_fn: FnAdl2Destroy,
    color_set_fn: FnAdl2ColorSet,
    displays: HashMap<String, AmdDisplayState>,
}

unsafe impl Send for AmdAdl {}

impl AmdAdl {
    fn init(target_devices: &[String]) -> Result<Self> {
        let dll_name: Vec<u16> = "atiadlxx.dll\0".encode_utf16().collect();
        let module = unsafe { LoadLibraryW(PCWSTR(dll_name.as_ptr())) }
            .map_err(|e| anyhow!("LoadLibraryW(atiadlxx.dll) failed: {e}"))?;

        let create_fn: FnAdl2Create = load_symbol(module, b"ADL2_Main_Control_Create\0")?;
        let destroy_fn: FnAdl2Destroy = load_symbol(module, b"ADL2_Main_Control_Destroy\0")?;
        let num_fn: FnAdl2NumAdapters =
            load_symbol(module, b"ADL2_Adapter_NumberOfAdapters_Get\0")?;
        let info_fn: FnAdl2AdapterInfo = load_symbol(module, b"ADL2_Adapter_AdapterInfo_Get\0")?;
        let disp_fn: FnAdl2DisplayInfo = load_symbol(module, b"ADL2_Display_DisplayInfo_Get\0")?;
        let color_get_fn: FnAdl2ColorGet = load_symbol(module, b"ADL2_Display_Color_Get\0")?;
        let color_set_fn: FnAdl2ColorSet = load_symbol(module, b"ADL2_Display_Color_Set\0")?;

        let mut ctx: *mut c_void = std::ptr::null_mut();
        let st = unsafe { create_fn(adl_malloc, 1, &mut ctx) };
        if st != 0 || ctx.is_null() {
            unsafe { let _ = FreeLibrary(module); }
            return Err(anyhow!("ADL2_Main_Control_Create failed ({st})"));
        }

        let mut num_adapters: c_int = 0;
        if unsafe { num_fn(ctx, &mut num_adapters) } != 0 || num_adapters <= 0 {
            unsafe {
                destroy_fn(ctx);
                let _ = FreeLibrary(module);
            }
            return Err(anyhow!("No AMD ADL adapters"));
        }

        let mut adapters: Vec<AdlAdapterInfo> =
            vec![unsafe { std::mem::zeroed() }; num_adapters as usize];
        let buf_size = (adapters.len() * size_of::<AdlAdapterInfo>()) as c_int;
        if unsafe { info_fn(ctx, adapters.as_mut_ptr(), buf_size) } != 0 {
            unsafe {
                destroy_fn(ctx);
                let _ = FreeLibrary(module);
            }
            return Err(anyhow!("ADL2_Adapter_AdapterInfo_Get failed"));
        }

        let mut displays = HashMap::new();
        for adapter in &adapters {
            let disp_name = c_str_from_buf(&adapter.str_display_name);
            if !target_devices.iter().any(|d| d.eq_ignore_ascii_case(&disp_name)) {
                continue;
            }
            if displays.contains_key(&disp_name) {
                continue;
            }

            let mut num_disp: c_int = 0;
            let mut disp_ptr: *mut AdlDisplayInfo = std::ptr::null_mut();
            let st_d = unsafe { disp_fn(ctx, adapter.adapter_index, &mut num_disp, &mut disp_ptr, 0) };
            if st_d != 0 || disp_ptr.is_null() || num_disp <= 0 {
                continue;
            }

            let slice = unsafe { std::slice::from_raw_parts(disp_ptr, num_disp as usize) };
            for d in slice {
                // ADL_DISPLAY_DISPLAYINFO_DISPLAYCONNECTED (1) | DISPLAYMAPPED (2)
                if (d.display_info_value & 0x3) != 0x3 {
                    continue;
                }
                let mut cur = 0;
                let mut def = 100;
                let mut min_v = 0;
                let mut max_v = 200;
                let mut step = 1;
                let st_c = unsafe {
                    color_get_fn(
                        ctx,
                        adapter.adapter_index,
                        d.display_id.display_logical_index,
                        ADL_DISPLAY_COLOR_SATURATION,
                        &mut cur,
                        &mut def,
                        &mut min_v,
                        &mut max_v,
                        &mut step,
                    )
                };
                if st_c == 0 && max_v > min_v {
                    displays.insert(
                        disp_name.clone(),
                        AmdDisplayState {
                            adapter_index: adapter.adapter_index,
                            display_index: d.display_id.display_logical_index,
                            min_val: min_v,
                            max_val: max_v,
                            default_val: def,
                            initial_val: cur,
                            current_val: cur,
                        },
                    );
                    break;
                }
            }
        }

        Ok(Self {
            module,
            ctx,
            destroy_fn,
            color_set_fn,
            displays,
        })
    }

    fn set_percent(&mut self, device_name: &str, percent: i32) -> Result<()> {
        let Some(state) = self.displays.get_mut(device_name) else {
            return Ok(());
        };
        let raw = map_percent_to_dvc(
            percent,
            state.min_val,
            state.default_val,
            state.max_val,
            true,
        );
        if raw == state.current_val {
            return Ok(());
        }
        let st = unsafe {
            (self.color_set_fn)(
                self.ctx,
                state.adapter_index,
                state.display_index,
                ADL_DISPLAY_COLOR_SATURATION,
                raw,
            )
        };
        if st != 0 {
            return Err(anyhow!("ADL2_Display_Color_Set returned {st}"));
        }
        state.current_val = raw;
        Ok(())
    }

    fn reset_display(&mut self, device_name: &str) -> Result<()> {
        let Some(state) = self.displays.get_mut(device_name) else {
            return Ok(());
        };
        if state.current_val == state.initial_val {
            return Ok(());
        }
        let st = unsafe {
            (self.color_set_fn)(
                self.ctx,
                state.adapter_index,
                state.display_index,
                ADL_DISPLAY_COLOR_SATURATION,
                state.initial_val,
            )
        };
        if st == 0 {
            state.current_val = state.initial_val;
        }
        Ok(())
    }

    fn reset_all(&mut self) {
        let keys: Vec<String> = self.displays.keys().cloned().collect();
        for key in keys {
            let _ = self.reset_display(&key);
        }
    }
}

impl Drop for AmdAdl {
    fn drop(&mut self) {
        self.reset_all();
        unsafe {
            (self.destroy_fn)(self.ctx);
            let _ = FreeLibrary(self.module);
        }
    }
}

fn load_symbol<T: Copy>(module: HMODULE, name: &'static [u8]) -> Result<T> {
    let ptr = unsafe { GetProcAddress(module, PCSTR(name.as_ptr())) }
        .ok_or_else(|| anyhow!("Missing symbol {}", String::from_utf8_lossy(name)))?;
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

fn c_str_from_buf(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::enumerate_monitors;

    #[test]
    fn test_dvc_percent_mapping() {
        assert_eq!(map_percent_to_dvc(50, 0, 50, 100, true), 50);
        assert_eq!(map_percent_to_dvc(100, 0, 50, 100, true), 100);
        assert_eq!(map_percent_to_dvc(0, 0, 50, 100, true), 0);
        assert_eq!(map_percent_to_dvc(75, 0, 0, 63, false), 32);
    }

    #[test]
    fn test_gpu_controller_probe_hardware() {
        let mons = enumerate_monitors();
        let devs: Vec<String> = mons.into_iter().map(|m| m.device_name).collect();
        let ctrl = GpuController::initialize(&devs);
        println!("Detected GPU backend: {:?}", ctrl.info());
        // Should never panic on any GPU configuration
        let _ = ctrl.info().label();
    }
}
