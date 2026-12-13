use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, OnceLock};

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetDC, HBITMAP, ReleaseDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowThreadProcessId,
    HICON, ICON_BIG, ICON_SMALL, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, LoadImageW,
    SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
};
use windows::core::{BOOL, PCWSTR};

// Pure flat YeezyDS brand colors — zero gradients, zero glows, zero shadows
const C_DARK: (f32, f32, f32) = (0.075, 0.075, 0.075); // #131313
const C_WHITE: (f32, f32, f32) = (1.000, 1.000, 1.000); // #FFFFFF
const C_BLUE: (f32, f32, f32) = (0.059, 0.596, 0.851); // #0F98D9

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = if (e1 - e0).abs() > 1e-9 {
        ((x - e0) / (e1 - e0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    t * t * (3.0 - 2.0 * t)
}

fn blend_over(
    dst: (f32, f32, f32, f32),
    src: (f32, f32, f32),
    src_a: f32,
) -> (f32, f32, f32, f32) {
    let sa = src_a.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return dst;
    }
    let out_a = sa + dst.3 * (1.0 - sa);
    if out_a <= 1e-6 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let inv = 1.0 / out_a;
    (
        (src.0 * sa + dst.0 * dst.3 * (1.0 - sa)) * inv,
        (src.1 * sa + dst.1 * dst.3 * (1.0 - sa)) * inv,
        (src.2 * sa + dst.2 * dst.3 * (1.0 - sa)) * inv,
        out_a,
    )
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-9 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

fn sd_triangle(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);
    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);

    let dot = |a: (f32, f32), b: (f32, f32)| a.0 * b.0 + a.1 * b.1;
    let cross = |a: (f32, f32), b: (f32, f32)| a.0 * b.1 - a.1 * b.0;
    let proj = |v: (f32, f32), e: (f32, f32)| {
        let t = (dot(v, e) / dot(e, e).max(1e-9)).clamp(0.0, 1.0);
        (v.0 - e.0 * t, v.1 - e.1 * t)
    };

    let pq0 = proj(v0, e0);
    let pq1 = proj(v1, e1);
    let pq2 = proj(v2, e2);

    let s = if cross(e0, (p2.0 - p0.0, p2.1 - p0.1)) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let d2 = dot(pq0, pq0).min(dot(pq1, pq1)).min(dot(pq2, pq2));
    let ms = (s * cross(e0, v0))
        .min(s * cross(e1, v1))
        .min(s * cross(e2, v2));
    if ms >= 0.0 { -d2.sqrt() } else { d2.sqrt() }
}

/// Pure flat minimalist Prism mark matching the YeezyDS sidebar brand icon:
/// crisp white geometric outline + vertical center spine, matte dark left half & flat brand-blue right half.
fn sample_tray_prism(x: f32, y: f32, px_size: f32) -> (f32, f32, f32, f32) {
    let aa = (1.0 / px_size).max(0.006);
    let mut col = (0.0, 0.0, 0.0, 0.0);

    let top = (0.0_f32, -0.335_f32);
    let bl = (-0.365_f32, 0.305_f32);
    let br = (0.365_f32, 0.305_f32);
    let r = 0.028_f32;
    let d_tri = sd_triangle(x, y, top, br, bl) - r;
    let sw = (1.85 / px_size).max(0.068);

    // Flat matte dark left half + flat YeezyDS brand-blue right half (readable on both dark & light taskbars)
    let inner_m = 1.0 - smoothstep(-aa, aa, d_tri + sw * 0.35);
    let right_m = smoothstep(-aa, aa, x);
    col = blend_over(col, C_DARK, inner_m * (1.0 - right_m));
    col = blend_over(col, C_BLUE, inner_m * right_m);

    // Crisp flat pure-white outline + vertical center spine
    let d_outline = d_tri.abs() - sw * 0.5;
    let d_spine = sd_segment(x, y, 0.0, top.1 - r * 0.3, 0.0, bl.1 + r) - sw * 0.42;
    let stroke_m = 1.0 - smoothstep(-aa, aa, d_outline.min(d_spine));
    col = blend_over(col, C_WHITE, stroke_m);

    col
}

/// Render a razor-sharp 6x6 supersampled flat minimalist Prism icon (straight BGRA).
pub fn render_tray_icon_bgra(size: u32) -> Vec<u8> {
    let sz = size.clamp(16, 256) as usize;
    let mut out = vec![0u8; sz * sz * 4];
    const SS: usize = 6;
    let inv_ss = 1.0 / SS as f32;
    let inv_n = 1.0 / (SS * SS) as f32;
    let fsz = sz as f32;

    for py in 0..sz {
        for px in 0..sz {
            let mut ar = 0.0_f32;
            let mut ag = 0.0_f32;
            let mut ab = 0.0_f32;
            let mut aa = 0.0_f32;
            for sy in 0..SS {
                let ny = (py as f32 + (sy as f32 + 0.5) * inv_ss) / fsz - 0.5;
                for sx in 0..SS {
                    let nx = (px as f32 + (sx as f32 + 0.5) * inv_ss) / fsz - 0.5;
                    let (r, g, b, a) = sample_tray_prism(nx, ny, fsz);
                    ar += r * a;
                    ag += g * a;
                    ab += b * a;
                    aa += a;
                }
            }
            let a_avg = aa * inv_n;
            let (r_avg, g_avg, b_avg) = if a_avg > 1e-5 {
                (
                    ((ar * inv_n) / a_avg).clamp(0.0, 1.0),
                    ((ag * inv_n) / a_avg).clamp(0.0, 1.0),
                    ((ab * inv_n) / a_avg).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };
            let idx = (py * sz + px) * 4;
            out[idx] = (b_avg * 255.0).round() as u8;
            out[idx + 1] = (g_avg * 255.0).round() as u8;
            out[idx + 2] = (r_avg * 255.0).round() as u8;
            out[idx + 3] = (a_avg.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

static BRAND_MARK_IMAGE: OnceLock<Arc<RenderImage>> = OnceLock::new();

/// Cached high-DPI (96x96, 6x6 supersampled) flat minimalist Prism brand mark for GPUI in-app UI.
pub fn brand_mark_render_image() -> Arc<RenderImage> {
    Arc::clone(BRAND_MARK_IMAGE.get_or_init(|| {
        const SZ: u32 = 96;
        let bgra = render_tray_icon_bgra(SZ);
        let img = RgbaImage::from_raw(SZ, SZ, bgra).expect("valid 96x96 BGRA brand mark");
        Arc::new(RenderImage::new(smallvec![Frame::new(img)]))
    }))
}

/// Create a native DPI-aware Win32 `HICON` for the system tray (16px..40px on 100%..250% DPI).
pub fn create_tray_hicon() -> HICON {
    let native_sz = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
    let pixels = render_tray_icon_bgra(native_sz);
    bgra_to_hicon(&pixels, native_sz as i32)
}

fn bgra_to_hicon(pixels: &[u8], sz: i32) -> HICON {
    unsafe {
        let hdc = GetDC(None);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sz,
                biHeight: -sz,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color_bmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        ReleaseDC(None, hdc);

        let Ok(color_bmp) = color_bmp else {
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        }

        // Zeroed 1-bit monochrome AND mask so Windows honors full 32-bit alpha cleanly
        let row_bytes = ((sz as usize + 15) / 16) * 2;
        let mask_zeros = vec![0u8; row_bytes * sz as usize];
        let mask_bmp: HBITMAP = CreateBitmap(sz, sz, 1, 1, Some(mask_zeros.as_ptr() as *const c_void));

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        hicon
    }
}

/// Apply the embedded multi-resolution `1 ICON` (`assets/app.ico`) to our GPUI window's
/// `ICON_BIG` (Taskbar / Alt+Tab) and `ICON_SMALL` (Caption / Task Manager).
pub fn apply_app_icon_to_main_window() {
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let big_sz = GetSystemMetrics(SM_CXICON).clamp(32, 128);
        let small_sz = GetSystemMetrics(SM_CXSMICON).clamp(16, 64);

        let res_id = PCWSTR(1usize as *const u16);
        let big_icon = LoadImageW(
            Some(hmod.into()),
            res_id,
            IMAGE_ICON,
            big_sz,
            big_sz,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
        .ok()
        .map(|h| HICON(h.0));
        let small_icon = LoadImageW(
            Some(hmod.into()),
            res_id,
            IMAGE_ICON,
            small_sz,
            small_sz,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
        .ok()
        .map(|h| HICON(h.0));

        if big_icon.is_none() && small_icon.is_none() {
            return;
        }

        struct ApplyCtx {
            pid: u32,
            big: Option<HICON>,
            small: Option<HICON>,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = unsafe { &*(lparam.0 as *const ApplyCtx) };
            let mut win_pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
            }
            if win_pid == ctx.pid {
                let mut cls_buf = [0u16; 128];
                let len = unsafe { GetClassNameW(hwnd, &mut cls_buf) } as usize;
                let cls_name = String::from_utf16_lossy(&cls_buf[..len]);
                let is_helper = matches!(
                    cls_name.as_str(),
                    "PrismSettingsTrayClass" | "PrismSettingsOsdClass" | "IME" | "MSCTFIME UI"
                );
                if !is_helper {
                    if let Some(h) = ctx.big {
                        unsafe {
                            let _ = SendMessageW(
                                hwnd,
                                WM_SETICON,
                                Some(WPARAM(ICON_BIG as usize)),
                                Some(LPARAM(h.0 as isize)),
                            );
                        }
                    }
                    if let Some(h) = ctx.small {
                        unsafe {
                            let _ = SendMessageW(
                                hwnd,
                                WM_SETICON,
                                Some(WPARAM(ICON_SMALL as usize)),
                                Some(LPARAM(h.0 as isize)),
                            );
                        }
                    }
                }
            }
            BOOL(1)
        }

        let ctx = ApplyCtx {
            pid: std::process::id(),
            big: big_icon,
            small: small_icon,
        };
        let _ = EnumWindows(Some(enum_proc), LPARAM(&ctx as *const ApplyCtx as isize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_render_tray_icon_high_dpi_crisp() {
        for sz in [16u32, 24, 32] {
            let bgra = render_tray_icon_bgra(sz);
            assert_eq!(bgra.len(), (sz * sz * 4) as usize);
            assert_eq!(bgra[3], 0, "Top-left corner should be transparent");
            let center = ((sz as usize / 2) * sz as usize + (sz as usize / 2)) * 4;
            assert!(bgra[center + 3] > 240, "Prism center must be opaque at {sz}px");
        }
    }

    #[test]
    fn test_embedded_app_ico_valid() {
        let bytes = include_bytes!("../assets/app.ico");
        assert!(bytes.len() > 22);
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 0);
        assert_eq!(u16::from_le_bytes([bytes[2], bytes[3]]), 1);
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 7);
    }

    #[test]
    fn test_brand_mark_render_image_valid() {
        let bgra = render_tray_icon_bgra(96);
        assert_eq!(bgra.len(), 96 * 96 * 4);
        assert_eq!(bgra[3], 0, "Corner must be transparent");
        // Right facet (around x=0.14, y=0.12 -> px=61, py=60) must be flat YeezyDS brand blue (#0F98D9 in BGRA)
        let r_idx = (60 * 96 + 61) * 4;
        assert!(bgra[r_idx] > 180 && bgra[r_idx + 2] < 50 && bgra[r_idx + 3] > 240);
        // Left facet (around x=-0.14, y=0.12 -> px=35, py=60) must be flat matte dark (#131313)
        let l_idx = (60 * 96 + 35) * 4;
        assert!(bgra[l_idx] < 40 && bgra[l_idx + 1] < 40 && bgra[l_idx + 2] < 40 && bgra[l_idx + 3] > 240);
        // GPUI RenderImage wrapper caches cleanly
        let img = brand_mark_render_image();
        assert_eq!(img.frame_count(), 1);
    }
}
