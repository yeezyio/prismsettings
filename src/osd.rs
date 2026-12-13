use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread;
use std::time::Instant;

use parking_lot::Mutex;
use windows_numerics::Vector2;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_LINE_JOIN_ROUND, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1PathGeometry, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer, MSG,
    PostMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SetTimer, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::config::OsdPosition;
use crate::display::{MonitorInfo, enumerate_monitors};

const WM_OSD_SHOW: u32 = 0x8000 + 21; // WM_APP + 21
const WM_OSD_QUIT: u32 = 0x8000 + 22; // WM_APP + 22
const TIMER_ANIM_ID: usize = 1;

/// Logical 96-DPI base dimensions; scaled automatically by Per-Monitor DPI + user scale_percent.
const OSD_CARD_W: f32 = 352.0;
const OSD_CARD_H: f32 = 74.0;
const OSD_SHADOW_PAD: f32 = 12.0;
const OSD_BASE_WIDTH: f32 = OSD_CARD_W + OSD_SHADOW_PAD * 2.0;
const OSD_BASE_HEIGHT: f32 = OSD_CARD_H + OSD_SHADOW_PAD * 2.0;
const OSD_BASE_MARGIN: f32 = 18.0;

#[derive(Debug, Clone)]
pub struct OsdPayload {
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub accent_rgb: u32,
    pub position: OsdPosition,
    pub duration_ms: u32,
    pub scale_percent: u32,
    pub target_monitor: Option<MonitorInfo>,
}

pub struct OsdService {
    hwnd: AtomicIsize,
    pending: Mutex<Option<OsdPayload>>,
}

impl OsdService {
    pub fn start() -> Arc<Self> {
        let svc = Arc::new(Self {
            hwnd: AtomicIsize::new(0),
            pending: Mutex::new(None),
        });
        let bg = Arc::clone(&svc);
        thread::Builder::new()
            .name("prism-osd".into())
            .spawn(move || bg.run_window_loop())
            .ok();
        svc
    }

    pub fn show(&self, payload: OsdPayload) {
        *self.pending.lock() = Some(payload);
        let raw = self.hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_OSD_SHOW,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn shutdown(&self) {
        let raw = self.hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_OSD_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    fn run_window_loop(self: Arc<Self>) {
        let class_name: Vec<u16> = "PrismSettingsOsdClass\0".encode_utf16().collect();
        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map(|m| HINSTANCE(m.0))
                .unwrap_or(HINSTANCE(std::ptr::null_mut()))
        };

        let wc = WNDCLASSW {
            lpfnWndProc: Some(osd_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                OSD_BASE_WIDTH as i32,
                OSD_BASE_HEIGHT as i32,
                None,
                None,
                Some(hinstance),
                None,
            )
        };

        let Ok(hwnd) = hwnd else {
            log::warn!("Failed to create OSD window");
            return;
        };

        let d2d_ctx = D2dOsdContext::new();
        let state = Box::new(OsdWindowState::new(Arc::clone(&self), d2d_ctx));
        let state_ptr = Box::into_raw(state);
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                state_ptr as isize,
            );
        }
        self.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);

        if self.pending.lock().is_some() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_OSD_SHOW, WPARAM(0), LPARAM(0));
            }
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
            let _ = DestroyWindow(hwnd);
            drop(Box::from_raw(state_ptr));
        }
    }
}

struct D2dOsdContext {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
}

impl D2dOsdContext {
    fn new() -> Option<Self> {
        unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                minLevel: Default::default(),
            };
            let rt = d2d.CreateDCRenderTarget(&props).ok()?;
            Some(Self { d2d, dwrite, rt })
        }
    }
}

struct OsdWindowState {
    svc: Arc<OsdService>,
    d2d_ctx: Option<D2dOsdContext>,
    active_payload: Option<OsdPayload>,
    started_at: Option<Instant>,
    pos_x: i32,
    pos_y: i32,
    width: i32,
    height: i32,
    eff_scale: f32,
    slide_sign: f32,
    rendered_pixels: Vec<u8>,
}

impl OsdWindowState {
    fn new(svc: Arc<OsdService>, d2d_ctx: Option<D2dOsdContext>) -> Self {
        Self {
            svc,
            d2d_ctx,
            active_payload: None,
            started_at: None,
            pos_x: 0,
            pos_y: 0,
            width: OSD_BASE_WIDTH as i32,
            height: OSD_BASE_HEIGHT as i32,
            eff_scale: 1.0,
            slide_sign: -1.0,
            rendered_pixels: Vec::new(),
        }
    }

    fn show_pending(&mut self, hwnd: HWND) {
        let Some(payload) = self.svc.pending.lock().take() else {
            return;
        };

        let mon = payload.target_monitor.clone().unwrap_or_else(|| {
            let list = enumerate_monitors();
            list.into_iter()
                .find(|m| m.is_primary)
                .unwrap_or(MonitorInfo {
                    device_name: String::new(),
                    friendly_name: String::new(),
                    is_primary: true,
                    left: 0,
                    top: 0,
                    width: 1920,
                    height: 1080,
                    dpi_scale: 1.0,
                })
        });

        let user_mult = (payload.scale_percent.clamp(75, 250) as f32) / 100.0;
        let eff_scale = (mon.dpi_scale.clamp(1.0, 4.0) * user_mult).clamp(0.75, 5.0);

        let w = (OSD_BASE_WIDTH * eff_scale).round() as i32;
        let h = (OSD_BASE_HEIGHT * eff_scale).round() as i32;
        let margin = (OSD_BASE_MARGIN * eff_scale).round() as i32;
        let shadow_px = (OSD_SHADOW_PAD * eff_scale).round() as i32;
        let taskbar_pad = (44.0 * mon.dpi_scale).round() as i32;

        let (x, y, slide_sign) = match payload.position {
            OsdPosition::TopRight => (
                mon.left + mon.width - w - margin + shadow_px,
                mon.top + margin - shadow_px,
                -1.0,
            ),
            OsdPosition::TopLeft => (
                mon.left + margin - shadow_px,
                mon.top + margin - shadow_px,
                -1.0,
            ),
            OsdPosition::BottomRight => (
                mon.left + mon.width - w - margin + shadow_px,
                mon.top + mon.height - h - margin - taskbar_pad + shadow_px,
                1.0,
            ),
            OsdPosition::BottomLeft => (
                mon.left + margin - shadow_px,
                mon.top + mon.height - h - margin - taskbar_pad + shadow_px,
                1.0,
            ),
        };

        self.pos_x = x;
        self.pos_y = y;
        self.width = w;
        self.height = h;
        self.eff_scale = eff_scale;
        self.slide_sign = slide_sign;
        self.rendered_pixels = render_osd_pargb_d2d(self.d2d_ctx.as_ref(), &payload, w, h, eff_scale);
        self.active_payload = Some(payload);
        self.started_at = Some(Instant::now());

        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetTimer(Some(hwnd), TIMER_ANIM_ID, 8, None);
        }
        let y_off = (self.slide_sign * 12.0 * eff_scale).round() as i32;
        self.paint_frame(hwnd, 0.05, y_off);
    }

    fn on_timer(&mut self, hwnd: HWND) {
        let (Some(started), Some(payload)) = (self.started_at, &self.active_payload) else {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return;
        };

        let elapsed = started.elapsed().as_secs_f32() * 1000.0;
        let fade_in = 180.0_f32;
        let hold = payload.duration_ms.clamp(800, 8000) as f32;
        let fade_out = 240.0_f32;
        let total = fade_in + hold + fade_out;

        if elapsed >= total {
            self.active_payload = None;
            self.started_at = None;
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return;
        }

        let (alpha, slide_px) = if elapsed < fade_in {
            let t = (elapsed / fade_in).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            (ease, self.slide_sign * (1.0 - ease) * 12.0 * self.eff_scale)
        } else if elapsed < fade_in + hold {
            (1.0, 0.0)
        } else {
            let t = ((elapsed - fade_in - hold) / fade_out).clamp(0.0, 1.0);
            let ease = t * t * (3.0 - 2.0 * t);
            (1.0 - ease, self.slide_sign * ease * 8.0 * self.eff_scale)
        };

        self.paint_frame(hwnd, alpha, slide_px.round() as i32);
    }

    fn paint_frame(&self, hwnd: HWND, alpha: f32, y_offset: i32) {
        if self.width <= 0
            || self.height <= 0
            || self.rendered_pixels.len() != (self.width * self.height * 4) as usize
        {
            return;
        }
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.width,
                    biHeight: -self.height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            if let Ok(hbmp) = hbmp {
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(
                        self.rendered_pixels.as_ptr(),
                        bits as *mut u8,
                        self.rendered_pixels.len(),
                    );
                }
                let old = SelectObject(mem_dc, hbmp.into());
                let dst = POINT {
                    x: self.pos_x,
                    y: self.pos_y + y_offset,
                };
                let sz = SIZE {
                    cx: self.width,
                    cy: self.height,
                };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen_dc),
                    Some(&dst),
                    Some(&sz),
                    Some(mem_dc),
                    Some(&src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(mem_dc, old);
                let _ = DeleteObject(hbmp.into());
            }
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
    }
}

unsafe extern "system" fn osd_wnd_proc(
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
    } as *mut OsdWindowState;

    if !ptr.is_null() {
        let state = unsafe { &mut *ptr };
        match msg {
            WM_OSD_SHOW => {
                state.show_pending(hwnd);
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_TIMER => {
                state.on_timer(hwnd);
                return LRESULT(0);
            }
            WM_OSD_QUIT => {
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn d2d_color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

fn vec2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

/// Render a crisp YeezyDS toast notification into a 32-bit premultiplied BGRA pixel buffer
/// using native Windows Direct2D + DirectWrite (zero GDI+ blur or alpha fringing).
fn render_osd_pargb_d2d(
    ctx_opt: Option<&D2dOsdContext>,
    payload: &OsdPayload,
    w: i32,
    h: i32,
    scale: f32,
) -> Vec<u8> {
    let byte_len = (w * h * 4) as usize;
    let mut pixels = vec![0u8; byte_len];
    let Some(ctx) = ctx_opt else {
        return pixels;
    };

    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return pixels;
        };

        if !bits.is_null() {
            std::ptr::write_bytes(bits as *mut u8, 0, byte_len);
        }
        let old = SelectObject(mem_dc, hbmp.into());

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        if ctx.rt.BindDC(mem_dc, &bind_rect).is_ok() {
            draw_osd_card_d2d(ctx, payload, w as f32, h as f32, scale);
        }

        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, pixels.as_mut_ptr(), byte_len);
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
    }

    pixels
}

unsafe fn draw_osd_card_d2d(
    ctx: &D2dOsdContext,
    payload: &OsdPayload,
    w: f32,
    h: f32,
    scale: f32,
) {
    let s = |v: f32| v * scale;
    let rt = &ctx.rt;
    let accent = payload.accent_rgb & 0x00FFFFFF;

    unsafe {
        rt.BeginDraw();
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        rt.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        let pad = s(OSD_SHADOW_PAD);
        let card_rect = D2D_RECT_F {
            left: pad,
            top: pad,
            right: w - pad,
            bottom: h - pad,
        };
        let radius = s(16.0);
        let card_rr = D2D1_ROUNDED_RECT {
            rect: card_rect,
            radiusX: radius,
            radiusY: radius,
        };

        // 1. Soft multi-ring outer shadow so toast stands out cleanly over light & dark apps
        for &(expand, dy, alpha) in &[
            (7.0_f32, 3.0_f32, 0.05_f32),
            (4.5, 2.2, 0.09),
            (2.5, 1.4, 0.14),
            (1.0, 0.8, 0.18),
        ] {
            if let Ok(sh_brush) = rt.CreateSolidColorBrush(&d2d_color(0x000000, alpha), None) {
                let sh_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: card_rect.left - s(expand),
                        top: card_rect.top - s(expand) + s(dy),
                        right: card_rect.right + s(expand),
                        bottom: card_rect.bottom + s(expand) + s(dy),
                    },
                    radiusX: radius + s(expand * 0.6),
                    radiusY: radius + s(expand * 0.6),
                };
                rt.FillRoundedRectangle(&sh_rr, &sh_brush);
            }
        }

        // 2. YeezyDS Dark OLED card fill (subtle top-to-bottom depth gradient #1A1A1A -> #111111)
        let bg_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: d2d_color(0x1B1B1B, 0.97),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: d2d_color(0x111111, 0.97),
            },
        ];
        if let Ok(stop_col) =
            rt.CreateGradientStopCollection(&bg_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        {
            let lin_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: vec2(card_rect.left, card_rect.top),
                endPoint: vec2(card_rect.left, card_rect.bottom),
            };
            if let Ok(bg_brush) = rt.CreateLinearGradientBrush(&lin_props, None, &stop_col) {
                rt.FillRoundedRectangle(&card_rr, &bg_brush);
            }
        }

        // 3. Soft radial accent ambient glow on the left behind the Prism icon (clipped to card)
        let icon_cx = card_rect.left + s(34.0);
        let icon_cy = (card_rect.top + card_rect.bottom) * 0.5;
        if let Ok(card_geom) = ctx.d2d.CreateRoundedRectangleGeometry(&card_rr) {
            let glow_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: d2d_color(accent, 0.16),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: d2d_color(accent, 0.0),
                },
            ];
            if let Ok(g_col) =
                rt.CreateGradientStopCollection(&glow_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            {
                let rad_props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: vec2(icon_cx, icon_cy),
                    gradientOriginOffset: vec2(0.0, 0.0),
                    radiusX: s(110.0),
                    radiusY: s(58.0),
                };
                if let Ok(rad_brush) = rt.CreateRadialGradientBrush(&rad_props, None, &g_col) {
                    rt.FillGeometry(&card_geom, &rad_brush, None);
                }
            }
        }

        // 4. Crisp 1px neutral glass rim
        let rim_inset = s(0.5);
        let rim_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: card_rect.left + rim_inset,
                top: card_rect.top + rim_inset,
                right: card_rect.right - rim_inset,
                bottom: card_rect.bottom - rim_inset,
            },
            radiusX: radius - rim_inset,
            radiusY: radius - rim_inset,
        };
        if let Ok(rim_brush) = rt.CreateSolidColorBrush(&d2d_color(0xFFFFFF, 0.12), None) {
            rt.DrawRoundedRectangle(&rim_rr, &rim_brush, s(1.0).max(1.0), None);
        }

        // 5. Left icon halo circle + flat minimalist Prism mark (matching app & tray icon)
        let halo_r = s(18.5);
        let halo = D2D1_ELLIPSE {
            point: vec2(icon_cx, icon_cy),
            radiusX: halo_r,
            radiusY: halo_r,
        };
        if let Ok(halo_fill) = rt.CreateSolidColorBrush(&d2d_color(0x0C0C0C, 0.96), None) {
            rt.FillEllipse(&halo, &halo_fill);
        }
        if let Ok(halo_rim) = rt.CreateSolidColorBrush(&d2d_color(accent, 0.34), None) {
            rt.DrawEllipse(&halo, &halo_rim, s(1.0).max(1.0), None);
        }

        let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        let stroke_style: Option<ID2D1StrokeStyle> =
            ctx.d2d.CreateStrokeStyle(&stroke_props, None).ok();
        let sw = s(1.75).max(1.3);

        // Flat minimalist Prism triangle: matte dark left half + flat accent right half + white outline & spine
        let top = vec2(icon_cx, icon_cy - s(8.2));
        let br = vec2(icon_cx + s(8.6), icon_cy + s(6.6));
        let bl = vec2(icon_cx - s(8.6), icon_cy + s(6.6));
        let bm = vec2(icon_cx, icon_cy + s(6.6));

        if let Ok(dark_brush) = rt.CreateSolidColorBrush(&d2d_color(0x131313, 1.0), None) {
            if let Ok(left_geom) = create_triangle_geometry(&ctx.d2d, top, bm, bl) {
                rt.FillGeometry(&left_geom, &dark_brush, None);
            }
        }
        if let Ok(accent_brush) = rt.CreateSolidColorBrush(&d2d_color(accent, 1.0), None) {
            if let Ok(right_geom) = create_triangle_geometry(&ctx.d2d, top, br, bm) {
                rt.FillGeometry(&right_geom, &accent_brush, None);
            }
        }
        if let Ok(white_brush) = rt.CreateSolidColorBrush(&d2d_color(0xFFFFFF, 0.96), None) {
            if let Ok(tri_geom) = create_triangle_geometry(&ctx.d2d, top, br, bl) {
                rt.DrawGeometry(&tri_geom, &white_brush, sw, stroke_style.as_ref());
            }
            rt.DrawLine(top, bm, &white_brush, sw * 0.85, stroke_style.as_ref());
        }

        // 6. Auto-sized top-right badge pill (DirectWrite measured!)
        let mut badge_reserved_w = 0.0_f32;
        if !payload.badge.trim().is_empty() {
            if let Some(badge_fmt) =
                create_text_format(&ctx.dwrite, s(10.0), DWRITE_FONT_WEIGHT_SEMI_BOLD, true)
            {
                let wide: Vec<u16> = payload.badge.encode_utf16().collect();
                if let Ok(measure_layout) =
                    ctx.dwrite
                        .CreateTextLayout(&wide, &badge_fmt, s(140.0), s(24.0))
                {
                    let mut metrics = DWRITE_TEXT_METRICS::default();
                    let _ = measure_layout.GetMetrics(&mut metrics);
                    let pill_w = (metrics.width + s(18.0)).clamp(s(44.0), s(112.0));
                    let pill_h = s(20.0);
                    let pill_x = card_rect.right - s(14.0) - pill_w;
                    let pill_y = card_rect.top + s(14.0);
                    badge_reserved_w = pill_w + s(12.0);

                    let pill_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: pill_x,
                            top: pill_y,
                            right: pill_x + pill_w,
                            bottom: pill_y + pill_h,
                        },
                        radiusX: pill_h * 0.5,
                        radiusY: pill_h * 0.5,
                    };
                    if let Ok(p_fill) = rt.CreateSolidColorBrush(&d2d_color(accent, 0.16), None) {
                        rt.FillRoundedRectangle(&pill_rr, &p_fill);
                    }
                    if let Ok(p_rim) = rt.CreateSolidColorBrush(&d2d_color(accent, 0.30), None) {
                        rt.DrawRoundedRectangle(&pill_rr, &p_rim, s(1.0).max(1.0), None);
                    }
                    if let (Ok(draw_layout), Ok(p_fg)) = (
                        ctx.dwrite
                            .CreateTextLayout(&wide, &badge_fmt, pill_w, pill_h),
                        rt.CreateSolidColorBrush(&d2d_color(accent, 1.0), None),
                    ) {
                        rt.DrawTextLayout(
                            vec2(pill_x, pill_y - s(0.5)),
                            &draw_layout,
                            &p_fg,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                    }
                }
            }
        }

        // 7. Crisp DirectWrite Title + Subtitle with native ellipsis trimming
        let text_x = card_rect.left + s(64.0);
        let title_w = (card_rect.right - s(14.0) - badge_reserved_w - text_x).max(s(60.0));
        let sub_w = (card_rect.right - s(16.0) - text_x).max(s(80.0));

        if let (Some(title_fmt), Ok(title_brush)) = (
            create_text_format(&ctx.dwrite, s(15.0), DWRITE_FONT_WEIGHT_SEMI_BOLD, false),
            rt.CreateSolidColorBrush(&d2d_color(0xFFFFFF, 1.0), None),
        ) {
            if let Some(layout) =
                create_trimmed_layout(&ctx.dwrite, &title_fmt, &payload.title, title_w, s(24.0))
            {
                rt.DrawTextLayout(
                    vec2(text_x, card_rect.top + s(13.0)),
                    &layout,
                    &title_brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }

        if let (Some(sub_fmt), Ok(sub_brush)) = (
            create_text_format(&ctx.dwrite, s(12.0), DWRITE_FONT_WEIGHT_NORMAL, false),
            rt.CreateSolidColorBrush(&d2d_color(0xA6A6A6, 1.0), None),
        ) {
            if let Some(layout) =
                create_trimmed_layout(&ctx.dwrite, &sub_fmt, &payload.subtitle, sub_w, s(20.0))
            {
                rt.DrawTextLayout(
                    vec2(text_x, card_rect.top + s(40.0)),
                    &layout,
                    &sub_brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }

        let _ = rt.EndDraw(None, None);
    }
}

unsafe fn create_triangle_geometry(
    d2d: &ID2D1Factory,
    a: Vector2,
    b: Vector2,
    c: Vector2,
) -> windows::core::Result<ID2D1PathGeometry> {
    unsafe {
        let geom = d2d.CreatePathGeometry()?;
        let sink = geom.Open()?;
        sink.BeginFigure(a, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddLine(b);
        sink.AddLine(c);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(geom)
    }
}

unsafe fn create_text_format(
    dwrite: &IDWriteFactory,
    font_size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    centered: bool,
) -> Option<IDWriteTextFormat> {
    let family: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    let locale: Vec<u16> = "\0".encode_utf16().collect();
    unsafe {
        let fmt = dwrite
            .CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size.max(8.0),
                PCWSTR(locale.as_ptr()),
            )
            .ok()?;
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetTextAlignment(if centered {
            DWRITE_TEXT_ALIGNMENT_CENTER
        } else {
            DWRITE_TEXT_ALIGNMENT_LEADING
        });
        Some(fmt)
    }
}

unsafe fn create_trimmed_layout(
    dwrite: &IDWriteFactory,
    fmt: &IDWriteTextFormat,
    text: &str,
    max_w: f32,
    max_h: f32,
) -> Option<IDWriteTextLayout> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let layout = dwrite.CreateTextLayout(&wide, fmt, max_w, max_h).ok()?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        let sign = dwrite.CreateEllipsisTrimmingSign(fmt).ok();
        let _ = layout.SetTrimming(&trimming, sign.as_ref());
        Some(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_render_osd_pargb_scaled_4k_dpi() {
        let ctx = D2dOsdContext::new().expect("Direct2D + DirectWrite context should initialize");
        let scale = 1.75_f32;
        let w = (OSD_BASE_WIDTH * scale).round() as i32;
        let h = (OSD_BASE_HEIGHT * scale).round() as i32;
        let payload = OsdPayload {
            title: "Daylight Profile".to_string(),
            subtitle: "Ярк 0.54  ·  Кон 0.57  ·  Гам 1.35  ·  Нас 75%".to_string(),
            badge: "ТЕСТ".to_string(),
            accent_rgb: 0x8BCEFF,
            position: OsdPosition::TopRight,
            duration_ms: 2000,
            scale_percent: 100,
            target_monitor: None,
        };
        let px = render_osd_pargb_d2d(Some(&ctx), &payload, w, h, scale);
        assert_eq!(px.len(), (w * h * 4) as usize);
        let non_zero_alpha = px.chunks_exact(4).filter(|p| p[3] > 200).count();
        assert!(non_zero_alpha > (w * h / 3) as usize);
    }
}
