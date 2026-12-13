use std::borrow::Cow;
use std::collections::HashMap;
use std::mem::size_of;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use gpui::{AssetSource, RenderImage, SharedString};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use windows::Win32::Graphics::GdiPlus::{
    GdipCreateBitmapFromHICON, GdipCreateBitmapFromScan0, GdipDeleteGraphics, GdipDisposeImage,
    GdipDrawImageRectI, GdipGetImageGraphicsContext, GdipGraphicsClear, GdipSetInterpolationMode,
    GdiplusStartup, GdiplusStartupInput, GpBitmap, GpGraphics, InterpolationModeHighQualityBicubic,
};
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
use windows::core::PCWSTR;

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026200A;

/// Embedded crisp Lucide-style vector SVG icon asset source for GPUI.
pub struct PrismAssets;

impl AssetSource for PrismAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(icon_svg_bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

fn icon_svg_bytes(path: &str) -> Option<&'static [u8]> {
    // Authentic YeezyDS stroke-1.8 24x24 icon paths + matching utility glyphs
    let svg: &'static str = match path {
        "icons/prism.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 3 21 19 3 19 12 3"/><line x1="12" y1="3" x2="12" y2="19"/></svg>"##,
        "icons/sliders.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="21" x2="4" y2="14"/><line x1="4" y1="10" x2="4" y2="3"/><line x1="12" y1="21" x2="12" y2="12"/><line x1="12" y1="8" x2="12" y2="3"/><line x1="20" y1="21" x2="20" y2="16"/><line x1="20" y1="12" x2="20" y2="3"/><line x1="2" y1="14" x2="6" y2="14"/><line x1="10" y1="8" x2="14" y2="8"/><line x1="18" y1="16" x2="22" y2="16"/></svg>"##,
        "icons/layers.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 4 7v10l8 4 8-4V7l-8-4Z"/><path d="m4 7 8 4 8-4"/><path d="M12 11v10"/></svg>"##,
        "icons/keyboard.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2"/><line x1="6" y1="9" x2="6.01" y2="9"/><line x1="10" y1="9" x2="10.01" y2="9"/><line x1="14" y1="9" x2="14.01" y2="9"/><line x1="18" y1="9" x2="18.01" y2="9"/><line x1="6" y1="13" x2="6.01" y2="13"/><line x1="18" y1="13" x2="18.01" y2="13"/><line x1="8" y1="15" x2="16" y2="15"/></svg>"##,
        "icons/settings.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="5" width="14" height="14" rx="2.5"/><rect x="9" y="9" width="6" height="6" rx="1"/><path d="M9 2v3"/><path d="M12 2v3"/><path d="M15 2v3"/><path d="M9 19v3"/><path d="M12 19v3"/><path d="M15 19v3"/><path d="M2 9h3"/><path d="M2 12h3"/><path d="M2 15h3"/><path d="M19 9h3"/><path d="M19 12h3"/><path d="M19 15h3"/></svg>"##,
        "icons/eye.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7z"/><circle cx="12" cy="12" r="3"/></svg>"##,
        "icons/play.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="6 4 20 12 6 20 6 4"/></svg>"##,
        "icons/plus.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14"/><path d="M5 12h14"/></svg>"##,
        "icons/trash.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><line x1="10" y1="11" x2="10" y2="17"/><line x1="14" y1="11" x2="14" y2="17"/></svg>"##,
        "icons/copy.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg>"##,
        "icons/edit.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z"/></svg>"##,
        "icons/rotate-ccw.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7"/><path d="M3 4v5h5"/><circle cx="12" cy="12" r="3"/></svg>"##,
        "icons/monitor.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="3" width="20" height="14" rx="2"/><line x1="8" y1="21" x2="16" y2="21"/><line x1="12" y1="17" x2="12" y2="21"/></svg>"##,
        "icons/search.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><line x1="21" y1="21" x2="16.65" y2="16.65"/></svg>"##,
        "icons/sun.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><line x1="12" y1="2" x2="12" y2="4"/><line x1="12" y1="20" x2="12" y2="22"/><line x1="4.93" y1="4.93" x2="6.34" y2="6.34"/><line x1="17.66" y1="17.66" x2="19.07" y2="19.07"/><line x1="2" y1="12" x2="4" y2="12"/><line x1="20" y1="12" x2="22" y2="12"/><line x1="4.93" y1="19.07" x2="6.34" y2="17.66"/><line x1="17.66" y1="6.34" x2="19.07" y2="4.93"/></svg>"##,
        "icons/contrast.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 3v18"/><path d="M12 8h5"/><path d="M12 12h6"/><path d="M12 16h5"/></svg>"##,
        "icons/activity.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 19c4-1 8-12 18-14"/></svg>"##,
        "icons/droplet.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2.69l5.66 5.66a8 8 0 1 1-11.31 0z"/></svg>"##,
        "icons/thermometer.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 14.76V3.5a2.5 2.5 0 0 0-5 0v11.26a4.5 4.5 0 1 0 5 0z"/></svg>"##,
        "icons/bell.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>"##,
        "icons/info.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="12" y1="16" x2="12" y2="12"/><line x1="12" y1="8" x2="12.01" y2="8"/></svg>"##,
        "icons/power.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v9"/><path d="M7.5 6.5a7 7 0 1 0 9 0"/></svg>"##,
        "icons/globe.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><line x1="3" y1="12" x2="21" y2="12"/><path d="M12 3a13 13 0 0 1 0 18"/><path d="M12 3a13 13 0 0 0 0 18"/></svg>"##,
        "icons/folder.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>"##,
        "icons/folder-move.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/><path d="M9 14h6"/><path d="m12 11 3 3-3 3"/></svg>"##,
        "icons/refresh.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7"/><path d="M3 4v5h5"/></svg>"##,
        "icons/app.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="4"/><line x1="3" y1="9" x2="21" y2="9"/></svg>"##,
        "icons/chevron-down.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="5 9 12 16 19 9"/></svg>"##,
        "icons/chevron-right.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 5 16 12 9 19"/></svg>"##,
        "icons/check.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12 5 5 9-12"/></svg>"##,
        "icons/x.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6 18 18"/><path d="M18 6 6 18"/></svg>"##,
        "icons/minus.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="12" x2="19" y2="12"/></svg>"##,
        "icons/grip.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" stroke="none"><circle cx="9" cy="6" r="1.5"/><circle cx="15" cy="6" r="1.5"/><circle cx="9" cy="12" r="1.5"/><circle cx="15" cy="12" r="1.5"/><circle cx="9" cy="18" r="1.5"/><circle cx="15" cy="18" r="1.5"/></svg>"##,
        "icons/cpu.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="5" width="14" height="14" rx="2.5"/><rect x="9" y="9" width="6" height="6" rx="1"/><path d="M9 2v3"/><path d="M15 2v3"/><path d="M9 19v3"/><path d="M15 19v3"/><path d="M2 9h3"/><path d="M2 15h3"/><path d="M19 9h3"/><path d="M19 15h3"/></svg>"##,
        _ => return None,
    };
    Some(svg.as_bytes())
}

// ============================================================================
// Windows Native Process .exe Icon Extractor -> GPUI RenderImage (32x32 BGRA)
// ============================================================================

static GDIPLUS_INIT: OnceLock<bool> = OnceLock::new();

fn ensure_gdiplus() -> bool {
    *GDIPLUS_INIT.get_or_init(|| {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()).0 == 0 }
    })
}

/// Caches extracted Windows `.exe` icons as GPU-ready `RenderImage` textures.
pub struct ProcessIconCache {
    by_path: HashMap<String, Option<Arc<RenderImage>>>,
    running_paths: HashMap<String, String>,
}

impl ProcessIconCache {
    pub fn new() -> Self {
        Self {
            by_path: HashMap::new(),
            running_paths: crate::monitor::running_exe_paths_map(),
        }
    }

    pub fn refresh_running_paths(&mut self) {
        self.running_paths = crate::monitor::running_exe_paths_map();
    }

    /// Resolve and cache the native Windows icon for a process by saved path or running exe name.
    pub fn get_icon(&mut self, exe_name: &str, saved_path: Option<&str>) -> Option<Arc<RenderImage>> {
        let resolved_path: String = if let Some(p) = saved_path {
            if !p.is_empty() && std::path::Path::new(p).exists() {
                p.to_string()
            } else {
                let key = crate::config::normalize_process_key(exe_name);
                self.running_paths.get(&key)?.clone()
            }
        } else {
            let key = crate::config::normalize_process_key(exe_name);
            self.running_paths.get(&key)?.clone()
        };

        let cache_key = resolved_path.to_lowercase();
        if let Some(cached) = self.by_path.get(&cache_key) {
            return cached.clone();
        }

        let extracted = extract_exe_icon_bgra(&resolved_path, 32).and_then(|bgra| {
            let img = RgbaImage::from_raw(32, 32, bgra)?;
            Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
        });
        self.by_path.insert(cache_key, extracted.clone());
        extracted
    }
}

/// Extract a crisp `size x size` straight-BGRA pixel buffer from any Windows `.exe` path via
/// `SHGetFileInfoW` + GDI+ `GdipCreateBitmapFromHICON`.
pub fn extract_exe_icon_bgra(exe_path: &str, size: i32) -> Option<Vec<u8>> {
    if !ensure_gdiplus() || exe_path.is_empty() {
        return None;
    }
    let wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut shfi = SHFILEINFOW::default();

    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            Default::default(),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if res == 0 || shfi.hIcon.is_invalid() {
        return None;
    }

    let stride = size * 4;
    let mut pixels = vec![0u8; (stride * size) as usize];
    let mut ok = false;

    unsafe {
        let mut src_bmp: *mut GpBitmap = std::ptr::null_mut();
        if GdipCreateBitmapFromHICON(shfi.hIcon, &mut src_bmp).0 == 0 && !src_bmp.is_null() {
            let mut dst_bmp: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                size,
                size,
                stride,
                PIXEL_FORMAT_32BPP_ARGB,
                Some(pixels.as_mut_ptr()),
                &mut dst_bmp,
            )
            .0 == 0
                && !dst_bmp.is_null()
            {
                let mut g: *mut GpGraphics = std::ptr::null_mut();
                if GdipGetImageGraphicsContext(dst_bmp as *mut _, &mut g).0 == 0 && !g.is_null() {
                    let _ = GdipGraphicsClear(g, 0x00000000);
                    let _ = GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                    if GdipDrawImageRectI(g, src_bmp as *mut _, 0, 0, size, size).0 == 0 {
                        ok = true;
                    }
                    let _ = GdipDeleteGraphics(g);
                }
                let _ = GdipDisposeImage(dst_bmp as *mut _);
            }
            let _ = GdipDisposeImage(src_bmp as *mut _);
        }
        let _ = DestroyIcon(shfi.hIcon);
    }

    if ok && pixels.chunks_exact(4).any(|p| p[3] > 0) {
        Some(pixels)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_windows_exe_icon() {
        let explorer = format!(
            "{}\\explorer.exe",
            std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string())
        );
        let bgra = extract_exe_icon_bgra(&explorer, 32);
        assert!(bgra.is_some(), "Should extract explorer.exe icon");
        let bytes = bgra.unwrap();
        assert_eq!(bytes.len(), 32 * 32 * 4);
        assert!(bytes.chunks_exact(4).any(|p| p[3] > 200));
    }

    #[test]
    fn test_svg_assets_loaded() {
        let assets = PrismAssets;
        for name in [
            "icons/prism.svg",
            "icons/sliders.svg",
            "icons/layers.svg",
            "icons/keyboard.svg",
            "icons/settings.svg",
            "icons/eye.svg",
            "icons/info.svg",
            "icons/folder-move.svg",
            "icons/grip.svg",
        ] {
            let loaded = assets.load(name).unwrap();
            assert!(loaded.is_some(), "Missing SVG icon {name}");
        }
    }
}
