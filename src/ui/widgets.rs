use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, AnyView, App, Bounds, Context, CursorStyle, FontWeight,
    MouseButton, MouseDownEvent, PathBuilder, Pixels, RenderImage, Rgba, ScrollHandle,
    SharedString, Window, canvas, div, ease_out_quint, img, point, prelude::*, px, quad, rgb, size,
    svg,
};

use crate::config::ColorPreset;
use crate::display::GammaRamp;
use crate::ui::text_input::{
    ActiveTextLayoutSlot, TextEditState, TextInputStyle, render_active_text_canvas,
};
use crate::ui::theme::{self, c, ca};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SliderId {
    Brightness,
    Contrast,
    Gamma,
    Vibrance,
    Temperature,
    RedGamma,
    GreenGamma,
    BlueGamma,
    TransitionMs,
    OsdDurationMs,
    OsdScalePercent,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ComboId {
    RuleBindingPreset { rule_id: String, binding_id: String },
    RuleMonitor(String),
    DefaultMonitor,
    OsdPosition,
    Language,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollId {
    PresetsList,
    Editor,
    Rules,
    RuleDrawer,
    Hotkeys,
    Settings,
    Picker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnVariant {
    /// White pill CTA (`#FFFFFF` bg, `#131313` fg)
    Primary,
    /// Elevated dark pill (`#1F1F1F` bg, `#E3E3E3` fg)
    Secondary,
    /// Brand blue CTA (`#0F98D9` bg, `#FFFFFF` fg)
    Tonal,
    /// Deep brand blue soft (`#004B6F` bg, `#C9E6FF` fg)
    TonalSoft,
    /// Soft danger pill (subtle crimson hover)
    DangerSoft,
    /// Active danger confirmation pill (`#93000A` bg, `#FFB4AB` fg)
    Danger,
}

pub type SliderBoundsMap = Rc<RefCell<HashMap<SliderId, Bounds<Pixels>>>>;
pub type ComboBoundsMap = Rc<RefCell<HashMap<ComboId, Bounds<Pixels>>>>;
pub type ScrollBoundsMap = Rc<RefCell<HashMap<ScrollId, Bounds<Pixels>>>>;

/// YeezyDS floating tooltip view rendered natively by GPUI on hover with smooth fade & glide entrance.
struct YeezyTooltip {
    text: SharedString,
}

impl Render for YeezyTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(260.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(9.0))
            .bg(c(theme::BG_ELEV))
            .border_1()
            .border_color(ca(0xFFFFFF, 0.13))
            .shadow_lg()
            .text_xs()
            .line_height(px(16.0))
            .text_color(c(theme::FG_SECONDARY))
            .font_family("Segoe UI")
            .child(self.text.clone())
            .with_animation(
                "yds-tooltip-in",
                Animation::new(Duration::from_millis(165)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(delta).mt(px(5.0 * (1.0 - delta))),
            )
    }
}

/// Helper builder for GPUI `.tooltip(...)` using YeezyDS styling.
pub fn yds_tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_window, cx| {
        let t = text.clone();
        cx.new(move |_| YeezyTooltip { text: t }).into()
    }
}

/// Compact circled `i` help badge with smooth hover glow and animated YeezyDS tooltip.
pub fn yds_info_tip(
    id: impl Into<SharedString>,
    text: &'static str,
    hover_t: f32,
    on_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let h = hover_t.clamp(0.0, 1.0);
    let bg = lerp_rgba(ca(0x000000, 0.0), ca(theme::BRAND_BLUE_LIGHT, 0.16), h);
    let rim = lerp_rgba(ca(0x000000, 0.0), ca(theme::BRAND_BLUE_LIGHT, 0.34), h);
    let fg = lerp_rgba(c(theme::FG_MUTED), c(theme::BRAND_BLUE_LIGHT), h);
    div()
        .id(id.into())
        .size(px(18.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(bg)
        .border_1()
        .border_color(rim)
        .flex()
        .items_center()
        .justify_center()
        .cursor(CursorStyle::PointingHand)
        .on_hover(move |&hovered, window, cx| on_hover(hovered, window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(yds_tooltip(text))
        .child(icon_svg_rgba("icons/info.svg", 15.5, fg))
        .into_any_element()
}

/// Stroke-only 24x24 SVG glyph matching YeezyDS Icon.
pub fn icon_svg(path: &'static str, sz: f32, color: u32) -> AnyElement {
    icon_svg_rgba(path, sz, c(color))
}

/// Stroke-only 24x24 SVG glyph with an interpolated `Rgba` color.
pub fn icon_svg_rgba(path: &'static str, sz: f32, color: Rgba) -> AnyElement {
    svg()
        .path(path)
        .size(px(sz))
        .flex_shrink_0()
        .text_color(color)
        .into_any_element()
}

/// Flat minimalist Prism brand icon (matching the app & system tray icon 1:1).
pub fn brand_prism_icon(sz: f32) -> AnyElement {
    img(crate::app_icon::brand_mark_render_image())
        .size(px(sz))
        .flex_shrink_0()
        .into_any_element()
}

/// Native Windows `.exe` process icon with clean YeezyDS fallback.
pub fn process_icon_view(icon: Option<Arc<RenderImage>>, sz: f32) -> AnyElement {
    if let Some(render_img) = icon {
        img(render_img)
            .size(px(sz))
            .flex_shrink_0()
            .rounded(px(4.0))
            .into_any_element()
    } else {
        div()
            .size(px(sz))
            .flex_shrink_0()
            .rounded(px(4.0))
            .bg(c(theme::BG_ELEV))
            .flex()
            .items_center()
            .justify_center()
            .child(icon_svg("icons/app.svg", sz - 4.0, theme::FG_MUTED))
            .into_any_element()
    }
}

/// Smoothly interpolate two GPUI `Rgba` colors (preserving alpha).
pub fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Crisp anti-aliased vector chevron that smoothly rotates from right (`0.0`) to down (`1.0`).
pub fn rotating_chevron(open_t: f32, sz: f32, color: Rgba) -> AnyElement {
    let t = open_t.clamp(0.0, 1.0);
    div()
        .size(px(sz))
        .flex_shrink_0()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let cx = (bounds.origin.x + bounds.size.width * 0.5).to_f64() as f32;
                    let cy = (bounds.origin.y + bounds.size.height * 0.5).to_f64() as f32;
                    let angle = t * std::f32::consts::FRAC_PI_2;
                    let (sin_a, cos_a) = angle.sin_cos();
                    let arm = sz * 0.25;
                    let rot = |x: f32, y: f32| {
                        point(
                            px(cx + x * cos_a - y * sin_a),
                            px(cy + x * sin_a + y * cos_a),
                        )
                    };
                    let mut pb = PathBuilder::stroke(px(1.65));
                    pb.move_to(rot(-arm * 0.55, -arm));
                    pb.line_to(rot(arm * 0.55, 0.0));
                    pb.line_to(rot(-arm * 0.55, arm));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// YeezyDS `Button`: rounded `10px`, smooth animated hover glow & zero-shift tactile press shrink.
#[allow(clippy::too_many_arguments)]
pub fn yds_button(
    id: impl Into<SharedString>,
    label: impl Into<String>,
    trailing_icon: Option<&'static str>,
    variant: BtnVariant,
    hover_t: f32,
    press_t: f32,
    tooltip: Option<&'static str>,
    on_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
    on_press: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_click: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let h = hover_t.clamp(0.0, 1.0);
    let p = press_t.clamp(0.0, 1.0);
    let (base_bg, hover_bg, press_bg, rim_hover, fg) = match variant {
        BtnVariant::Primary => (
            c(theme::ACTION_BG),
            c(0xEAEAEA),
            c(theme::ACTION_BG_HOVER),
            ca(0xFFFFFF, 0.35),
            theme::ACTION_FG,
        ),
        BtnVariant::Secondary => (
            c(theme::BG_ELEV),
            c(0x2C2C2C),
            c(0x181818),
            ca(0xFFFFFF, 0.14),
            theme::FG_SECONDARY,
        ),
        BtnVariant::Tonal => (
            c(theme::BRAND_BLUE),
            c(0x21ADF2),
            c(0x0B7DB5),
            ca(theme::BRAND_BLUE_LIGHT, 0.45),
            theme::FG_PRIMARY,
        ),
        BtnVariant::TonalSoft => (
            c(theme::BRAND_BLUE_DEEP),
            c(0x006394),
            c(0x003B59),
            ca(theme::BRAND_BLUE_LIGHT, 0.32),
            theme::BRAND_BLUE_SOFT,
        ),
        BtnVariant::DangerSoft => (
            ca(theme::DANGER_BG, 0.35),
            ca(theme::DANGER_BG, 0.62),
            ca(theme::DANGER_BG, 0.82),
            ca(theme::DANGER_FG, 0.28),
            theme::DANGER_FG,
        ),
        BtnVariant::Danger => (
            c(theme::DANGER_BG),
            c(0xB8000F),
            c(0x750008),
            ca(theme::DANGER_FG, 0.35),
            theme::DANGER_FG,
        ),
    };

    let bg = lerp_rgba(lerp_rgba(base_bg, hover_bg, h), press_bg, p);
    let rim = lerp_rgba(
        ca(0x000000, 0.0),
        rim_hover,
        (h * (1.0 - p * 0.45)).clamp(0.0, 1.0),
    );
    let inset_v = p * 1.4;
    let inset_h = p * 1.6;
    let radius = (10.0 - p * 1.0).max(8.0);

    div()
        .id(id.into())
        .h(px(32.0))
        .flex_shrink_0()
        .py(px(inset_v))
        .px(px(inset_h))
        .cursor(CursorStyle::PointingHand)
        .flex()
        .items_center()
        .justify_center()
        .when_some(tooltip, |d, tip| d.tooltip(yds_tooltip(tip)))
        .on_hover(move |&hovered, window, cx| on_hover(hovered, window, cx))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_press(window, cx);
        })
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            div()
                .h_full()
                .px(px((13.0 - inset_h).max(10.0)))
                .rounded(px(radius))
                .bg(bg)
                .border_1()
                .border_color(rim)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(16.0))
                        .pb(px(3.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(fg))
                        .child(label.into()),
                )
                .when_some(trailing_icon, |d, ic| d.child(icon_svg(ic, 16.5, fg))),
        )
        .into_any_element()
}

/// Paint a YeezyDS pill switch with GPU sub-pixel floating-point precision (zero layout pixel stepping).
fn switch_pill_canvas(t: f32, h: f32, p: f32) -> AnyElement {
    let t = t.clamp(0.0, 1.0);
    let h = h.clamp(0.0, 1.0);
    let p = p.clamp(0.0, 1.0);
    let base_bg = lerp_rgba(c(theme::BG_ELEV), c(theme::BRAND_BLUE), t);
    let hover_bg = lerp_rgba(c(0x2F2F2F), c(0x22AEF2), t);
    let bg = lerp_rgba(base_bg, hover_bg, h);
    let rim_target = lerp_rgba(ca(0xFFFFFF, 0.22), ca(theme::BRAND_BLUE_LIGHT, 0.55), t);
    let rim = lerp_rgba(ca(0x000000, 0.0), rim_target, h);

    div()
        .w(px(38.0))
        .h(px(21.0))
        .flex_shrink_0()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let x0 = bounds.origin.x.to_f64() as f32;
                    let y0 = bounds.origin.y.to_f64() as f32;
                    let w = bounds.size.width.to_f64() as f32;
                    let bh = bounds.size.height.to_f64() as f32;
                    if w < 10.0 || bh < 10.0 {
                        return;
                    }

                    // 1. Track pill with smooth animated fill & hover rim
                    window.paint_quad(quad(
                        Bounds::new(point(px(x0), px(y0)), size(px(w), px(bh))),
                        px(bh * 0.5),
                        bg,
                        px(if rim.a > 0.01 { 1.0 } else { 0.0 }),
                        rim,
                        Default::default(),
                    ));

                    // 2. Sub-pixel circular thumb with subtle grounding shadow
                    let diam = 16.0 - p * 0.7;
                    let travel = (w - 21.0).max(0.0); // 38 - 21 = 17.0
                    let cx = x0 + bh * 0.5 + t * travel;
                    let cy = y0 + bh * 0.5;
                    let tx = cx - diam * 0.5;
                    let ty = cy - diam * 0.5;

                    window.paint_quad(quad(
                        Bounds::new(
                            point(px(tx), px(ty + 0.9)),
                            size(px(diam), px(diam)),
                        ),
                        px(diam * 0.5),
                        ca(0x000000, 0.26),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));

                    window.paint_quad(quad(
                        Bounds::new(point(px(tx), px(ty)), size(px(diam), px(diam))),
                        px(diam * 0.5),
                        c(theme::FG_PRIMARY),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// YeezyDS `Switch`: smooth sub-pixel GPU animated pill toggle with hover glow & tactile press.
#[allow(clippy::too_many_arguments)]
pub fn yds_switch(
    id: impl Into<SharedString>,
    anim_t: f32,
    hover_t: f32,
    press_t: f32,
    tooltip: Option<&'static str>,
    on_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
    on_press: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_toggle: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .w(px(38.0))
        .h(px(21.0))
        .flex_shrink_0()
        .cursor(CursorStyle::PointingHand)
        .when_some(tooltip, |d, tip| d.tooltip(yds_tooltip(tip)))
        .on_hover(move |&hovered, window, cx| on_hover(hovered, window, cx))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_press(window, cx);
        })
        .on_click(move |_, window, cx| on_toggle(window, cx))
        .child(switch_pill_canvas(anim_t, hover_t, press_t))
        .into_any_element()
}

/// YeezyDS `ToggleRow`: Sub-pixel Animated Switch + smoothly highlighted label + optional info badge.
#[allow(clippy::too_many_arguments)]
pub fn yds_toggle_row(
    id: impl Into<SharedString>,
    label: impl Into<String>,
    anim_t: f32,
    hover_t: f32,
    press_t: f32,
    info_badge: Option<AnyElement>,
    on_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
    on_press: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_toggle: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id_s: SharedString = id.into();
    let t = anim_t.clamp(0.0, 1.0);
    let h = hover_t.clamp(0.0, 1.0);
    let label_col = lerp_rgba(c(theme::FG_SECONDARY), c(theme::FG_PRIMARY), h.max(t * 0.6));

    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .id(SharedString::from(format!("tr-{id_s}")))
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor(CursorStyle::PointingHand)
                .on_hover(move |&hovered, window, cx| on_hover(hovered, window, cx))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_press(window, cx);
                })
                .on_click(move |_, window, cx| on_toggle(window, cx))
                .child(switch_pill_canvas(anim_t, hover_t, press_t))
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(16.0))
                        .pb(px(2.5))
                        .text_color(label_col)
                        .child(label.into()),
                ),
        )
        .when_some(info_badge, |d, badge| d.child(badge))
        .into_any_element()
}

/// YeezyDS collapsible row (`#1F1F1F` rounded pill bar) with animated chevron, hover glow, & press feedback.
#[allow(clippy::too_many_arguments)]
pub fn yds_collapsing_header(
    id: impl Into<SharedString>,
    label: impl Into<String>,
    open_t: f32,
    hover_t: f32,
    press_t: f32,
    info_badge: Option<AnyElement>,
    on_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
    on_press: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_toggle: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id_s: SharedString = id.into();
    let h = hover_t.clamp(0.0, 1.0);
    let p = press_t.clamp(0.0, 1.0);
    let ot = open_t.clamp(0.0, 1.0);
    let bg = lerp_rgba(
        lerp_rgba(c(theme::BG_ELEV), c(0x2B2B2B), h),
        c(0x181818),
        p,
    );
    let rim = lerp_rgba(
        ca(0x000000, 0.0),
        ca(0xFFFFFF, 0.12),
        (h * (1.0 - p * 0.4)).clamp(0.0, 1.0),
    );
    let chev_col = lerp_rgba(c(theme::FG_MUTED), c(theme::FG_SECONDARY), h.max(ot * 0.65));
    let inset_v = p * 1.1;
    let inset_h = p * 1.4;

    div()
        .id(id_s)
        .w_full()
        .h(px(30.0))
        .flex_shrink_0()
        .py(px(inset_v))
        .px(px(inset_h))
        .cursor(CursorStyle::PointingHand)
        .flex()
        .items_center()
        .on_hover(move |&hovered, window, cx| on_hover(hovered, window, cx))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_press(window, cx);
        })
        .on_click(move |_, window, cx| on_toggle(window, cx))
        .child(
            div()
                .size_full()
                .px(px((12.0 - inset_h).max(9.0)))
                .rounded(px((10.0 - p * 0.8).max(8.5)))
                .bg(bg)
                .border_1()
                .border_color(rim)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .line_height(px(16.0))
                                .pb(px(3.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(lerp_rgba(
                                    c(theme::FG_SECONDARY),
                                    c(theme::FG_PRIMARY),
                                    h.max(ot * 0.5),
                                ))
                                .child(label.into()),
                        )
                        .when_some(info_badge, |d, badge| d.child(badge)),
                )
                .child(rotating_chevron(ot, 16.0, chev_col)),
        )
        .into_any_element()
}

/// YeezyDS `Select` trigger button (`#1F1F1F`, `10px` radius, smooth hover + press animation).
#[allow(clippy::too_many_arguments)]
pub fn yds_select(
    combo_id: ComboId,
    selected_label: impl Into<String>,
    is_open: bool,
    hover_t: f32,
    press_t: f32,
    combo_bounds: ComboBoundsMap,
    on_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
    on_press: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_click: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id_for_prepaint = combo_id.clone();
    let bounds_prepaint = Rc::clone(&combo_bounds);
    let text = selected_label.into();
    let h = hover_t.clamp(0.0, 1.0);
    let p = press_t.clamp(0.0, 1.0);

    let bg = if is_open {
        lerp_rgba(c(theme::BG_ELEV_HOVER), c(0x1E1E1E), p)
    } else {
        lerp_rgba(lerp_rgba(c(theme::BG_ELEV), c(0x2B2B2B), h), c(0x181818), p)
    };
    let rim = if is_open {
        c(theme::BRAND_BLUE)
    } else {
        lerp_rgba(ca(0x000000, 0.0), ca(theme::BRAND_BLUE_LIGHT, 0.30), h)
    };
    let inset_v = p * 1.1;
    let inset_h = p * 1.2;

    div()
        .id(SharedString::from(format!("sel-{combo_id:?}")))
        .relative()
        .h(px(32.0))
        .w_full()
        .py(px(inset_v))
        .px(px(inset_h))
        .cursor(CursorStyle::PointingHand)
        .on_hover(move |&hovered, window, cx| on_hover(hovered, window, cx))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_press(window, cx);
        })
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            canvas(
                move |bounds, _window, _cx| {
                    bounds_prepaint
                        .borrow_mut()
                        .insert(id_for_prepaint.clone(), bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .size_full()
                .rounded(px((10.0 - p * 0.8).max(8.5)))
                .bg(bg)
                .border_1()
                .border_color(rim)
                .flex()
                .items_center()
                .justify_between()
                .px(px((11.0 - inset_h).max(8.5)))
                .gap(px(6.0))
                .overflow_hidden()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.0))
                        .line_height(px(16.0))
                        .pb(px(2.0))
                        .text_color(c(theme::FG_PRIMARY))
                        .truncate()
                        .child(text),
                )
                .child(icon_svg(
                    "icons/chevron-down.svg",
                    16.0,
                    if is_open {
                        theme::BRAND_BLUE_LIGHT
                    } else {
                        theme::FG_MUTED
                    },
                )),
        )
        .into_any_element()
}

/// YeezyDS Slider + editable monospace numeric pill input with real text selection & smooth hover.
#[allow(clippy::too_many_arguments)]
pub fn yds_slider_row(
    slider_id: SliderId,
    icon: Option<&'static str>,
    label: impl Into<String>,
    info_badge: Option<AnyElement>,
    value_text: impl Into<String>,
    active_edit: Option<(&TextEditState, ActiveTextLayoutSlot)>,
    value_hover_t: f32,
    normalized: f32,
    default_normalized: f32,
    is_modified: bool,
    disabled_hint: Option<&str>,
    bounds_map: SliderBoundsMap,
    on_start_drag: impl Fn(f32, &mut Window, &mut gpui::App) + 'static,
    on_reset: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_value_hover: impl Fn(bool, &mut Window, &mut gpui::App) + 'static,
    on_value_mouse_down: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let pct = normalized.clamp(0.0, 1.0);
    let def_pct = default_normalized.clamp(0.0, 1.0);
    let disabled = disabled_hint.is_some();
    let label_str = label.into();
    let is_editing_value = active_edit.is_some();
    let static_val = if let Some(hint) = disabled_hint {
        hint.to_string()
    } else {
        value_text.into()
    };

    let bounds_prepaint = Rc::clone(&bounds_map);
    let bounds_click = Rc::clone(&bounds_map);

    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(10.0))
        .h(px(26.0))
        .w_full()
        .when(disabled, |d| d.opacity(0.45))
        // Icon + Label + optional info badge (double-click label to reset)
        .child(
            div()
                .w(px(138.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(5.0))
                .overflow_hidden()
                .child(
                    div()
                        .id(SharedString::from(format!("sl-lbl-{slider_id:?}")))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .overflow_hidden()
                        .when(!disabled, |d| d.cursor(CursorStyle::PointingHand))
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            if !disabled && ev.click_count >= 2 {
                                cx.stop_propagation();
                                on_reset(window, cx);
                            }
                        })
                        .when_some(icon, |d, ic| {
                            d.child(icon_svg(
                                ic,
                                16.5,
                                if is_modified && !disabled {
                                    theme::BRAND_BLUE_LIGHT
                                } else {
                                    theme::FG_MUTED
                                },
                            ))
                        })
                        .child(
                            div()
                                .text_size(px(13.0))
                                .line_height(px(16.0))
                                .pb(px(3.5))
                                .text_color(if is_modified && !disabled {
                                    c(theme::FG_PRIMARY)
                                } else {
                                    c(theme::FG_TERTIARY)
                                })
                                .truncate()
                                .child(label_str),
                        ),
                )
                .when_some(info_badge, |d, badge| d.child(badge)),
        )
        // YeezyDS pill track (`#1F1F1F` rail, `#0F98D9` fill, pure `#FFFFFF` thumb)
        .child(
            div()
                .id(SharedString::from(format!("sl-trk-{slider_id:?}")))
                .flex_1()
                .h(px(24.0))
                .when(!disabled, |d| d.cursor(CursorStyle::PointingHand))
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    cx.stop_propagation();
                    if disabled {
                        return;
                    }
                    if let Some(b) = bounds_click.borrow().get(&slider_id).copied() {
                        let w = b.size.width.to_f64() as f32;
                        if w > 1.0 {
                            let rel =
                                ((ev.position.x - b.origin.x).to_f64() as f32 / w).clamp(0.0, 1.0);
                            on_start_drag(rel, window, cx);
                        }
                    }
                })
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            bounds_prepaint.borrow_mut().insert(slider_id, bounds);
                        },
                        move |bounds, _, window, _cx| {
                            let x0 = bounds.origin.x.to_f64() as f32;
                            let y0 = bounds.origin.y.to_f64() as f32;
                            let w = bounds.size.width.to_f64() as f32;
                            let h = bounds.size.height.to_f64() as f32;
                            if w < 10.0 || h < 6.0 {
                                return;
                            }

                            let rail_h = 5.0_f32;
                            let rail_y = y0 + (h - rail_h) * 0.5;

                            // Rail
                            window.paint_quad(quad(
                                Bounds::new(point(px(x0), px(rail_y)), size(px(w), px(rail_h))),
                                px(3.0),
                                c(theme::BG_ELEV),
                                px(0.0),
                                gpui::transparent_black(),
                                Default::default(),
                            ));

                            // Subtle neutral tick
                            let def_x = x0 + w * def_pct;
                            window.paint_quad(quad(
                                Bounds::new(
                                    point(px(def_x - 0.5), px(rail_y - 2.0)),
                                    size(px(1.0), px(rail_h + 4.0)),
                                ),
                                px(0.5),
                                ca(theme::FG_FAINT, 0.7),
                                px(0.0),
                                gpui::transparent_black(),
                                Default::default(),
                            ));

                            // Brand blue fill
                            let fill_w = (w * pct).clamp(0.0, w);
                            if fill_w > 0.5 {
                                window.paint_quad(quad(
                                    Bounds::new(
                                        point(px(x0), px(rail_y)),
                                        size(px(fill_w), px(rail_h)),
                                    ),
                                    px(3.0),
                                    c(theme::BRAND_BLUE),
                                    px(0.0),
                                    gpui::transparent_black(),
                                    Default::default(),
                                ));
                            }

                            // Pure white circular thumb (matches YeezyDS Switch thumb!)
                            let knob = 14.0_f32;
                            let kx = (x0 + w * pct - knob * 0.5).clamp(x0, x0 + w - knob);
                            let ky = y0 + (h - knob) * 0.5;
                            window.paint_quad(quad(
                                Bounds::new(point(px(kx), px(ky)), size(px(knob), px(knob))),
                                px(7.0),
                                c(theme::FG_PRIMARY),
                                px(0.0),
                                gpui::transparent_black(),
                                Default::default(),
                            ));
                        },
                    )
                    .size_full(),
                ),
        )
        // Editable YeezyDS pill-input numeric box with smooth hover transition
        .child({
            let vh = if disabled { 0.0 } else { value_hover_t.clamp(0.0, 1.0) };
            let box_bg = if is_editing_value {
                c(theme::BG_ELEV_HOVER)
            } else {
                lerp_rgba(c(theme::BG_ELEV), c(0x2B2B2B), vh)
            };
            let box_rim = if is_editing_value {
                c(theme::BRAND_BLUE)
            } else {
                lerp_rgba(ca(0x000000, 0.0), ca(theme::BRAND_BLUE_LIGHT, 0.30), vh)
            };
            div()
                .id(SharedString::from(format!("sl-val-{slider_id:?}")))
                .w(px(62.0))
                .h(px(26.0))
                .flex_shrink_0()
                .px(px(7.0))
                .rounded(px(9.0))
                .bg(box_bg)
                .border_1()
                .border_color(box_rim)
                .when(!disabled, |d| {
                    d.cursor(CursorStyle::IBeam)
                        .on_hover(move |&hovered, window, cx| on_value_hover(hovered, window, cx))
                })
                .flex()
                .items_center()
                .justify_end()
                .font_family("Consolas")
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_editing_value {
                    c(theme::FG_PRIMARY)
                } else if is_modified && !disabled {
                    c(theme::BRAND_BLUE_LIGHT)
                } else {
                    lerp_rgba(c(theme::FG_SECONDARY), c(theme::FG_PRIMARY), vh)
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    cx.stop_propagation();
                    if !disabled {
                        on_value_mouse_down(ev, window, cx);
                    }
                })
                .child(if let Some((edit, slot)) = active_edit {
                    render_active_text_canvas(
                        edit,
                        TextInputStyle {
                            font_family: "Consolas",
                            font_size: 12.5,
                            weight: FontWeight::MEDIUM,
                            color: theme::FG_PRIMARY,
                            align_right: true,
                            optical_y_lift: 0.0,
                        },
                        slot,
                    )
                } else {
                    div().child(static_val).into_any_element()
                })
        })
        .into_any_element()
}

/// Minimal YeezyDS visible draggable scrollbar.
pub fn yds_scrollbar(
    scroll_id: ScrollId,
    handle: ScrollHandle,
    bounds_map: ScrollBoundsMap,
    on_start_drag: impl Fn(f32, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let bounds_prepaint = Rc::clone(&bounds_map);
    let bounds_click = Rc::clone(&bounds_map);
    let handle_paint = handle.clone();
    let handle_click = handle;

    div()
        .id(SharedString::from(format!("sb-{scroll_id:?}")))
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(8.0))
        .cursor(CursorStyle::PointingHand)
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let max_y = handle_click.max_offset().y.to_f64() as f32;
            if max_y <= 1.0 {
                return;
            }
            cx.stop_propagation();
            if let Some(b) = bounds_click.borrow().get(&scroll_id).copied() {
                let h = b.size.height.to_f64() as f32;
                if h > 4.0 {
                    let ratio = ((ev.position.y - b.origin.y).to_f64() as f32 / h).clamp(0.0, 1.0);
                    on_start_drag(ratio, window, cx);
                }
            }
        })
        .child(
            canvas(
                move |bounds, _window, _cx| {
                    bounds_prepaint.borrow_mut().insert(scroll_id, bounds);
                },
                move |bounds, _, window, _cx| {
                    let max_y = handle_paint.max_offset().y.to_f64() as f32;
                    if max_y <= 1.0 {
                        return;
                    }
                    let x0 = bounds.origin.x.to_f64() as f32;
                    let y0 = bounds.origin.y.to_f64() as f32;
                    let w = bounds.size.width.to_f64() as f32;
                    let track_h = bounds.size.height.to_f64() as f32;
                    if track_h < 12.0 {
                        return;
                    }

                    let viewport_h =
                        (handle_paint.bounds().size.height.to_f64() as f32).max(track_h);
                    let total_h = viewport_h + max_y;
                    let cur_y = (-handle_paint.offset().y.to_f64() as f32).clamp(0.0, max_y);

                    let thumb_h = ((viewport_h / total_h) * track_h).clamp(26.0, track_h - 6.0);
                    let avail = (track_h - thumb_h - 6.0).max(0.0);
                    let thumb_y = y0 + 3.0 + (cur_y / max_y) * avail;

                    window.paint_quad(quad(
                        Bounds::new(
                            point(px(x0 + 2.0), px(thumb_y)),
                            size(px((w - 4.0).max(4.0)), px(thumb_h)),
                        ),
                        px(3.0),
                        c(theme::BG_DIVIDER),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// OLED Black YeezyDS LUT curve canvas + tonal preview bar.
pub fn yds_lut_plot(preset: &ColorPreset) -> AnyElement {
    let ramp = GammaRamp::from_preset(preset);
    let channels_differ = ramp.red != ramp.green || ramp.green != ramp.blue;

    let sample = |ch: &[u16; 256]| -> Vec<(f32, f32)> {
        (0..=48)
            .map(|k| {
                let idx = ((k * 255) / 48).min(255);
                (idx as f32 / 255.0, ch[idx] as f32 / u16::MAX as f32)
            })
            .collect()
    };

    let red_pts = sample(&ramp.red);
    let green_pts = sample(&ramp.green);
    let blue_pts = sample(&ramp.blue);
    let swatches = build_preview_swatches(&ramp, preset.vibrance);

    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(12.0))
        .bg(c(theme::BG_PAGE))
        .child(
            div()
                .w_full()
                .h(px(74.0))
                .flex_shrink_0()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let pad = 6.0_f32;
                            let x0 = bounds.origin.x.to_f64() as f32 + pad;
                            let y0 = bounds.origin.y.to_f64() as f32 + pad;
                            let w = (bounds.size.width.to_f64() as f32 - pad * 2.0).max(8.0);
                            let h = (bounds.size.height.to_f64() as f32 - pad * 2.0).max(8.0);

                            for i in 1..4 {
                                let f = i as f32 / 4.0;
                                window.paint_quad(quad(
                                    Bounds::new(point(px(x0 + w * f), px(y0)), size(px(1.0), px(h))),
                                    px(0.0),
                                    ca(0xFFFFFF, 0.05),
                                    px(0.0),
                                    gpui::transparent_black(),
                                    Default::default(),
                                ));
                                window.paint_quad(quad(
                                    Bounds::new(point(px(x0), px(y0 + h * f)), size(px(w), px(1.0))),
                                    px(0.0),
                                    ca(0xFFFFFF, 0.05),
                                    px(0.0),
                                    gpui::transparent_black(),
                                    Default::default(),
                                ));
                            }

                            let mut diag =
                                PathBuilder::stroke(px(1.0)).dash_array(&[px(3.0), px(3.0)]);
                            diag.move_to(point(px(x0), px(y0 + h)));
                            diag.line_to(point(px(x0 + w), px(y0)));
                            if let Ok(path) = diag.build() {
                                window.paint_path(path, ca(theme::FG_FAINT, 0.5));
                            }

                            let map = |(nx, ny): (f32, f32)| {
                                point(px(x0 + nx * w), px(y0 + (1.0 - ny) * h))
                            };

                            let mut fill = PathBuilder::fill();
                            fill.move_to(point(px(x0), px(y0 + h)));
                            for &p in &green_pts {
                                fill.line_to(map(p));
                            }
                            fill.line_to(point(px(x0 + w), px(y0 + h)));
                            fill.close();
                            if let Ok(path) = fill.build() {
                                window.paint_path(path, ca(theme::BRAND_BLUE, 0.14));
                            }

                            if channels_differ {
                                paint_line(window, &red_pts, &map, 1.7, c(theme::ALERT_FG));
                                paint_line(window, &green_pts, &map, 1.7, c(theme::SUCCESS_FG));
                                paint_line(window, &blue_pts, &map, 1.7, c(theme::BRAND_BLUE_LIGHT));
                            } else {
                                paint_line(window, &green_pts, &map, 2.0, c(theme::BRAND_BLUE_LIGHT));
                            }
                        },
                    )
                    .size_full(),
                ),
        )
        .child(
            div()
                .flex()
                .w_full()
                .h(px(8.0))
                .flex_shrink_0()
                .rounded_full()
                .overflow_hidden()
                .children(swatches.into_iter().map(|col| div().flex_1().h_full().bg(rgb(col)))),
        )
        .into_any_element()
}

fn paint_line(
    window: &mut Window,
    pts: &[(f32, f32)],
    map: &impl Fn((f32, f32)) -> gpui::Point<Pixels>,
    width: f32,
    color: gpui::Rgba,
) {
    if pts.len() < 2 {
        return;
    }
    let mut b = PathBuilder::stroke(px(width));
    for (i, &p) in pts.iter().enumerate() {
        if i == 0 {
            b.move_to(map(p));
        } else {
            b.line_to(map(p));
        }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn build_preview_swatches(ramp: &GammaRamp, vibrance: i32) -> Vec<u32> {
    let base: [(u8, u8, u8); 12] = [
        (18, 20, 24),
        (52, 56, 62),
        (96, 102, 110),
        (152, 158, 166),
        (206, 210, 216),
        (244, 246, 250),
        (196, 74, 74),
        (214, 152, 62),
        (114, 158, 84),
        (68, 166, 178),
        (76, 126, 214),
        (158, 104, 214),
    ];
    let sat = (vibrance.clamp(0, 100) as f32) / 50.0;
    base.iter()
        .map(|&(r, g, b)| {
            let mut rf = ramp.red[r as usize] as f32 / u16::MAX as f32;
            let mut gf = ramp.green[g as usize] as f32 / u16::MAX as f32;
            let mut bf = ramp.blue[b as usize] as f32 / u16::MAX as f32;
            let luma = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
            rf = (luma + (rf - luma) * sat).clamp(0.0, 1.0);
            gf = (luma + (gf - luma) * sat).clamp(0.0, 1.0);
            bf = (luma + (bf - luma) * sat).clamp(0.0, 1.0);
            (((rf * 255.0).round() as u32) << 16)
                | (((gf * 255.0).round() as u32) << 8)
                | ((bf * 255.0).round() as u32)
        })
        .collect()
}
