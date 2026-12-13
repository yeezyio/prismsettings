use std::ffi::c_void;
use std::mem::size_of;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateDCW, DISPLAY_DEVICEW, DeleteDC, EnumDisplayDevicesW, EnumDisplayMonitors,
    GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::core::{BOOL, PCWSTR};

use crate::config::ColorPreset;

/// Win32 GDI 256-entry RGB gamma ramp (`WORD[3][256]`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GammaRamp {
    pub red: [u16; 256],
    pub green: [u16; 256],
    pub blue: [u16; 256],
}

impl GammaRamp {
    pub fn identity() -> Self {
        let mut ch = [0u16; 256];
        for (i, slot) in ch.iter_mut().enumerate() {
            *slot = ((i as u32 * 65535) / 255) as u16;
        }
        Self {
            red: ch,
            green: ch,
            blue: ch,
        }
    }

    /// Build an RGB GammaRamp from a ColorPreset (brightness, contrast, gamma, color temperature, RGB fine gamma).
    pub fn from_preset(preset: &ColorPreset) -> Self {
        let p = preset.clamped();
        let (r_scale, g_scale, b_scale) = temperature_rgb_scales(p.temperature);

        let red = calculate_channel_lut(
            p.brightness,
            p.contrast,
            (p.gamma + p.rgb_gamma[0]).clamp(0.4, 2.8),
            r_scale,
        );
        let green = calculate_channel_lut(
            p.brightness,
            p.contrast,
            (p.gamma + p.rgb_gamma[1]).clamp(0.4, 2.8),
            g_scale,
        );
        let blue = calculate_channel_lut(
            p.brightness,
            p.contrast,
            (p.gamma + p.rgb_gamma[2]).clamp(0.4, 2.8),
            b_scale,
        );

        Self { red, green, blue }
    }

    /// Linearly interpolate between two gamma ramps (`t` in `0.0..=1.0`).
    pub fn lerp(&self, target: &Self, t: f64) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mut out = *self;
        for i in 0..256 {
            out.red[i] = lerp_u16(self.red[i], target.red[i], t);
            out.green[i] = lerp_u16(self.green[i], target.green[i], t);
            out.blue[i] = lerp_u16(self.blue[i], target.blue[i], t);
        }
        out
    }
}

fn lerp_u16(a: u16, b: u16, t: f64) -> u16 {
    let v = (a as f64) + ((b as f64) - (a as f64)) * t;
    v.round().clamp(0.0, u16::MAX as f64) as u16
}

/// Convert temperature slider `-100..=100` (cool -> warm) into RGB multipliers.
pub fn temperature_rgb_scales(temperature: i32) -> (f64, f64, f64) {
    let t = (temperature.clamp(-100, 100) as f64) / 100.0;
    if t > 0.0 {
        // Warmer: reduce blue and slightly green
        (1.0, 1.0 - 0.14 * t, 1.0 - 0.42 * t)
    } else if t < 0.0 {
        // Cooler: reduce red and slightly green
        let c = -t;
        (1.0 - 0.30 * c, 1.0 - 0.08 * c, 1.0)
    } else {
        (1.0, 1.0, 1.0)
    }
}

/// Calculate a 256-entry 16-bit LUT following standard Windows / NvAPI curve semantics,
/// with optional per-channel temperature scale.
pub fn calculate_channel_lut(
    brightness: f64,
    contrast: f64,
    gamma: f64,
    channel_scale: f64,
) -> [u16; 256] {
    const DATA_POINTS: usize = 256;

    let gamma = gamma.clamp(0.4, 2.8);
    let contrast = (contrast.clamp(0.0, 1.0) - 0.5) * 2.0;
    let brightness = (brightness.clamp(0.0, 1.0) - 0.5) * 2.0;

    let mut offset = if contrast > 0.0 {
        contrast * -25.4
    } else {
        contrast * -32.0
    };
    let range = (DATA_POINTS as f64 - 1.0) + offset * 2.0;
    offset += brightness * (range / 5.0);

    let mut result = [0u16; DATA_POINTS];
    let safe_range = if range.abs() < 1e-6 { 1.0 } else { range };

    for (i, slot) in result.iter_mut().enumerate() {
        let linear = ((i as f64 + offset) / safe_range).clamp(0.0, 1.0);
        let curved = linear.powf(1.0 / gamma);
        let scaled = (curved * channel_scale).clamp(0.0, 1.0);
        *slot = (scaled * u16::MAX as f64).round() as u16;
    }
    result
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    /// GDI device name, e.g. `\\.\DISPLAY1`
    pub device_name: String,
    /// Friendly model name if available, e.g. `ROG PG27AQDM` or `Generic PnP Monitor`
    pub friendly_name: String,
    pub is_primary: bool,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Effective Windows DPI scale factor for this monitor (e.g. 1.0 = 96 DPI, 1.75 = 168 DPI, 2.0 = 192 DPI)
    pub dpi_scale: f32,
}

impl MonitorInfo {
    pub fn short_device(&self) -> String {
        self.device_name.trim_start_matches(r"\\.\").to_string()
    }

    pub fn display_label(&self) -> String {
        let scale_pct = (self.dpi_scale * 100.0).round() as i32;
        if self.friendly_name.is_empty() {
            format!(
                "{} ({}×{}, {}%)",
                self.short_device(),
                self.width,
                self.height,
                scale_pct
            )
        } else {
            format!(
                "{} — {} ({}×{}, {}%)",
                self.short_device(),
                self.friendly_name,
                self.width,
                self.height,
                scale_pct
            )
        }
    }
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetDeviceGammaRamp(hdc: HDC, lpramp: *mut c_void) -> BOOL;
    fn SetDeviceGammaRamp(hdc: HDC, lpramp: *const c_void) -> BOOL;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_slice(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

/// Enumerate all active Windows monitors with geometry and friendly names.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();

    unsafe extern "system" fn enum_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

        if unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _).as_bool() } {
            let device_name = from_wide_slice(&info.szDevice);
            let rect = info.monitorInfo.rcMonitor;
            let is_primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY

            let friendly_name = query_monitor_friendly_name(&device_name);
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let dpi_scale = if unsafe {
                GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            } && dpi_x >= 72
            {
                (dpi_x as f32 / 96.0).clamp(1.0, 4.0)
            } else {
                1.0
            };

            list.push(MonitorInfo {
                device_name,
                friendly_name,
                is_primary,
                left: rect.left,
                top: rect.top,
                width: rect.right - rect.left,
                height: rect.bottom - rect.top,
                dpi_scale,
            });
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut monitors as *mut _ as isize),
        );
    }

    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.device_name.cmp(&b.device_name))
    });
    monitors
}

fn query_monitor_friendly_name(device_name: &str) -> String {
    let wide = to_wide_null(device_name);
    let mut dd = DISPLAY_DEVICEW::default();
    dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
    let ok = unsafe { EnumDisplayDevicesW(PCWSTR(wide.as_ptr()), 0, &mut dd, 0).as_bool() };
    if ok {
        let name = from_wide_slice(&dd.DeviceString);
        if !name.trim().is_empty() {
            return name;
        }
    }
    String::new()
}

/// Find the GDI device name (`\\.\DISPLAYx`) of the monitor hosting `hwnd`.
pub fn monitor_for_hwnd(hwnd: isize) -> Option<String> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let hmon = MonitorFromWindow(HWND(hwnd as *mut c_void), MONITOR_DEFAULTTONEAREST);
        if hmon.0.is_null() {
            return None;
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _).as_bool() {
            let name = from_wide_slice(&info.szDevice);
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// Read the current Windows GDI gamma ramp for a display device.
pub fn get_gamma_ramp(device_name: &str) -> Result<GammaRamp> {
    let wide = to_wide_null(device_name);
    unsafe {
        let hdc = CreateDCW(PCWSTR::null(), PCWSTR(wide.as_ptr()), PCWSTR::null(), None);
        if hdc.is_invalid() {
            return Err(anyhow!("CreateDCW failed for {device_name}"));
        }
        let mut ramp = GammaRamp::identity();
        let ok = GetDeviceGammaRamp(hdc, &mut ramp as *mut GammaRamp as *mut c_void).as_bool();
        let _ = DeleteDC(hdc);
        if ok {
            Ok(ramp)
        } else {
            Err(anyhow!("GetDeviceGammaRamp failed for {device_name}"))
        }
    }
}

/// Apply a Windows GDI gamma ramp to a display device.
pub fn set_gamma_ramp(device_name: &str, ramp: &GammaRamp) -> Result<()> {
    let wide = to_wide_null(device_name);
    unsafe {
        let hdc = CreateDCW(PCWSTR::null(), PCWSTR(wide.as_ptr()), PCWSTR::null(), None);
        if hdc.is_invalid() {
            return Err(anyhow!("CreateDCW failed for {device_name}"));
        }
        let ok = SetDeviceGammaRamp(hdc, ramp as *const GammaRamp as *const c_void).as_bool();
        let _ = DeleteDC(hdc);
        if ok {
            Ok(())
        } else {
            Err(anyhow!("SetDeviceGammaRamp rejected ramp for {device_name}"))
        }
    }
    .with_context(|| format!("applying gamma ramp to {device_name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_neutral_lut_is_identity() {
        let lut = calculate_channel_lut(0.5, 0.5, 1.0, 1.0);
        assert_eq!(lut[0], 0);
        assert_eq!(lut[255], u16::MAX);
        assert!((lut[128] as i32 - 32896).abs() <= 2);
    }

    #[test]
    fn test_gamma_boost_lifts_midtones() {
        let neutral = calculate_channel_lut(0.5, 0.5, 1.0, 1.0);
        let lifted = calculate_channel_lut(0.5, 0.5, 2.0, 1.0);
        assert!(lifted[64] > neutral[64]);
        assert!(lifted[128] > neutral[128]);
    }

    #[test]
    fn test_temperature_scales() {
        let (r, g, b) = temperature_rgb_scales(100);
        assert!((r - 1.0).abs() < 1e-6);
        assert!(g < r);
        assert!(b < g);

        let (r2, g2, b2) = temperature_rgb_scales(-100);
        assert!((b2 - 1.0).abs() < 1e-6);
        assert!(r2 < b2);
        assert!(g2 <= b2);
    }

    #[test]
    fn test_enumerate_monitors_live() {
        let mons = enumerate_monitors();
        assert!(!mons.is_empty(), "Expected at least one connected monitor");
        assert!(mons.iter().any(|m| m.is_primary));
    }
}
