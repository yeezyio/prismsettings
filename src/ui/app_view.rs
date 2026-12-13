use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, CursorStyle, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathPromptOptions, Pixels, Point,
    RenderImage, ScrollEvent, ScrollHandle, SharedString, Window, WindowControlArea, canvas, div,
    point, prelude::*, px,
};
use uuid::Uuid;

use crate::config::{
    AppConfig, ColorPreset, Language, MonitorTarget, OsdPosition, ProcessPresetBinding,
    ProcessRule, normalize_process_name,
};
use crate::engine::{ActiveMode, EngineSnapshot, PrismEngine, UiEvent};
use crate::hotkey::HotkeySpec;
use crate::i18n::Strings;
use crate::icons::ProcessIconCache;
use crate::monitor::{RunningProcess, list_running_processes};
use crate::tray::{open_config_folder, set_launch_on_startup};
use crate::ui::text_input::{
    ActiveTextLayoutSlot, TextEditState, TextInputStyle, render_active_text_canvas,
};
use crate::ui::theme::{self, c, ca};
use crate::ui::widgets::{
    BtnVariant, ComboBoundsMap, ComboId, ScrollBoundsMap, ScrollId, SliderBoundsMap, SliderId,
    brand_prism_icon, icon_svg, icon_svg_rgba, lerp_rgba, process_icon_view, yds_button,
    yds_collapsing_header, yds_info_tip, yds_lut_plot, yds_scrollbar, yds_select, yds_slider_row,
    yds_switch, yds_toggle_row, yds_tooltip,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Presets,
    Rules,
    Hotkeys,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EditField {
    PresetName(String),
    RuleProcess(String),
    RulesSearch,
    SliderValue(SliderId),
    PickerSearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HotkeySlot {
    ToggleMaster,
    CyclePreset,
    RuleBinding { rule_id: String, binding_id: String },
    Preset(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PickerMode {
    AddNew,
    ReplaceRule(String),
}

#[derive(Debug, Clone)]
struct PresetContextMenu {
    preset_id: String,
    position: Point<Pixels>,
}

struct ComboOption {
    label: String,
    selected: bool,
    on_select: Box<dyn Fn(&mut PrismAppView, &mut Context<PrismAppView>)>,
}

#[derive(Clone, Copy)]
struct SwitchAnim {
    from: f32,
    to: f32,
    started: Instant,
}

impl SwitchAnim {
    const DURATION_SECS: f32 = 0.19;

    fn eval(&self) -> (f32, bool) {
        let u = (self.started.elapsed().as_secs_f32() / Self::DURATION_SECS).clamp(0.0, 1.0);
        if u >= 1.0 {
            return (self.to, true);
        }
        // Smooth cubic ease-out: silky initial glide, crisp deceleration
        let ease = 1.0 - (1.0 - u).powi(3);
        (self.from + (self.to - self.from) * ease, false)
    }
}

#[derive(Default, Clone, Copy)]
struct BtnAnimState {
    hover: f32,
    hover_target: f32,
    press: f32,
    press_target: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReorderScope {
    Presets,
    Rules,
    RuleBindings(String),
}

#[derive(Clone)]
struct ReorderDrag {
    scope: ReorderScope,
    dragged_id: String,
    label: String,
    icon: Option<Arc<RenderImage>>,
    origin_y: f32,
    current_pos: Point<Pixels>,
    active: bool,
    source_index: usize,
    target_index: usize,
}

type ReorderBoundsMap = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

pub struct PrismAppView {
    engine: Arc<PrismEngine>,
    config: AppConfig,
    snapshot: EngineSnapshot,
    icon_cache: RefCell<ProcessIconCache>,

    active_tab: NavTab,
    selected_preset_id: String,
    show_rgb_channels: bool,
    show_lut_curve: bool,

    // Processes tab: search filter + slide-over detail drawer
    selected_rule_id: Option<String>,
    rules_filter: String,

    // Running Process Picker Modal
    show_process_picker: bool,
    picker_mode: PickerMode,
    running_processes: Vec<RunningProcess>,
    picker_filter: String,

    // Scroll handles + visible draggable scrollbars
    presets_list_scroll: ScrollHandle,
    editor_scroll: ScrollHandle,
    rules_scroll: ScrollHandle,
    rule_drawer_scroll: ScrollHandle,
    hotkeys_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    picker_scroll: ScrollHandle,
    active_scroll_drag: Option<ScrollId>,
    scroll_bounds: ScrollBoundsMap,

    // Inline editing (text & direct numeric slider inputs with real selection)
    editing_field: Option<EditField>,
    edit_state: TextEditState,
    active_text_layout: ActiveTextLayoutSlot,
    selecting_text: bool,

    // Smooth inertial scrolling & frame-synced UI animations (0% idle CPU when settled)
    smooth_scrolls: HashMap<ScrollId, (f32, f32)>,
    switch_anims: HashMap<String, SwitchAnim>,
    btn_anims: HashMap<String, BtnAnimState>,
    rgb_anim: f32,
    lut_anim: f32,
    fade_slider_anim: f32,
    drawer_anim: f32,
    drawer_target: f32,
    picker_anim: f32,
    popup_anim: f32,
    tab_anim: f32,
    anim_frame_pending: bool,
    last_anim_tick: Instant,

    // Hotkey recording
    recording_hotkey: Option<HotkeySlot>,

    // Dropdown selector & RMB context menu
    open_combo: Option<ComboId>,
    combo_bounds: ComboBoundsMap,
    context_menu: Option<PresetContextMenu>,

    // Slider dragging
    active_drag: Option<SliderId>,
    slider_bounds: SliderBoundsMap,

    // Drag-and-drop list reordering (Presets, Processes, and Process Bound Presets)
    reorder_drag: Option<ReorderDrag>,
    reorder_bounds: ReorderBoundsMap,
    suppress_next_click: bool,

    // Two-step confirmation for config reset
    confirm_reset_config: bool,

    focus_handle: FocusHandle,
}

impl PrismAppView {
    pub fn new(engine: Arc<PrismEngine>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = engine.config();
        let snapshot = engine.snapshot();
        let selected_preset_id = config
            .ui_selected_preset_id
            .as_deref()
            .filter(|id| config.find_preset(id).is_some())
            .map(str::to_string)
            .or_else(|| config.presets.first().map(|p| p.id.clone()))
            .unwrap_or_default();
        let show_rgb_channels = config.ui_show_rgb_channels;
        let show_lut_curve = config.ui_show_lut_curve;
        let rgb_anim = if show_rgb_channels { 1.0 } else { 0.0 };
        let lut_anim = if show_lut_curve { 1.0 } else { 0.0 };
        let fade_slider_anim = if config.smooth_transition { 1.0 } else { 0.0 };

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let rx = engine.subscribe_ui();
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                let updated = this.update(cx, |view, cx| match msg {
                    UiEvent::StateChanged(snap) => {
                        view.snapshot = snap;
                        cx.notify();
                    }
                    UiEvent::ConfigChanged(cfg) => {
                        view.config = cfg;
                        view.show_rgb_channels = view.config.ui_show_rgb_channels;
                        view.show_lut_curve = view.config.ui_show_lut_curve;
                        if view.config.find_preset(&view.selected_preset_id).is_none() {
                            view.selected_preset_id = view
                                .config
                                .presets
                                .first()
                                .map(|p| p.id.clone())
                                .unwrap_or_default();
                        }
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            engine,
            config,
            snapshot,
            icon_cache: RefCell::new(ProcessIconCache::new()),
            active_tab: NavTab::Presets,
            selected_preset_id,
            show_rgb_channels,
            show_lut_curve,
            selected_rule_id: None,
            rules_filter: String::new(),
            show_process_picker: false,
            picker_mode: PickerMode::AddNew,
            running_processes: Vec::new(),
            picker_filter: String::new(),
            presets_list_scroll: ScrollHandle::new(),
            editor_scroll: ScrollHandle::new(),
            rules_scroll: ScrollHandle::new(),
            rule_drawer_scroll: ScrollHandle::new(),
            hotkeys_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            picker_scroll: ScrollHandle::new(),
            active_scroll_drag: None,
            scroll_bounds: Rc::new(RefCell::new(HashMap::new())),
            editing_field: None,
            edit_state: TextEditState::new(String::new(), false),
            active_text_layout: Rc::new(RefCell::new(None)),
            selecting_text: false,
            smooth_scrolls: HashMap::new(),
            switch_anims: HashMap::new(),
            btn_anims: HashMap::new(),
            rgb_anim,
            lut_anim,
            fade_slider_anim,
            drawer_anim: 0.0,
            drawer_target: 0.0,
            picker_anim: 1.0,
            popup_anim: 1.0,
            tab_anim: 1.0,
            anim_frame_pending: false,
            last_anim_tick: Instant::now(),
            recording_hotkey: None,
            open_combo: None,
            combo_bounds: Rc::new(RefCell::new(HashMap::new())),
            context_menu: None,
            active_drag: None,
            slider_bounds: Rc::new(RefCell::new(HashMap::new())),
            reorder_drag: None,
            reorder_bounds: Rc::new(RefCell::new(HashMap::new())),
            suppress_next_click: false,
            confirm_reset_config: false,
            focus_handle,
        }
    }

    fn s(&self) -> &'static Strings {
        Strings::for_lang(self.config.language)
    }

    fn save_config(&mut self, reload_hotkeys: bool, cx: &mut Context<Self>) {
        self.engine.update_config(self.config.clone(), reload_hotkeys);
        cx.notify();
    }

    fn selected_preset(&self) -> Option<&ColorPreset> {
        self.config
            .find_preset(&self.selected_preset_id)
            .or_else(|| self.config.presets.first())
    }

    fn scroll_handle_for(&self, id: ScrollId) -> &ScrollHandle {
        match id {
            ScrollId::PresetsList => &self.presets_list_scroll,
            ScrollId::Editor => &self.editor_scroll,
            ScrollId::Rules => &self.rules_scroll,
            ScrollId::RuleDrawer => &self.rule_drawer_scroll,
            ScrollId::Hotkeys => &self.hotkeys_scroll,
            ScrollId::Settings => &self.settings_scroll,
            ScrollId::Picker => &self.picker_scroll,
        }
    }

    fn set_scroll_ratio(&mut self, id: ScrollId, ratio: f32, cx: &mut Context<Self>) {
        self.smooth_scrolls.remove(&id);
        let handle = self.scroll_handle_for(id).clone();
        let max_y = handle.max_offset().y.to_f64() as f32;
        if max_y > 1.0 {
            let target = -(ratio.clamp(0.0, 1.0) * max_y);
            handle.set_offset(point(px(0.0), px(target)));
            cx.notify();
        }
    }

    fn schedule_anim_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.anim_frame_pending {
            return;
        }
        self.anim_frame_pending = true;
        self.last_anim_tick = Instant::now();
        let view = cx.entity().clone();
        window.on_next_frame(move |window, cx| {
            view.update(cx, |this, cx| {
                this.step_animations(window, cx);
            });
        });
    }

    fn step_animations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dt = self.last_anim_tick.elapsed().as_secs_f32().clamp(0.001, 0.05);
        self.last_anim_tick = Instant::now();
        self.anim_frame_pending = false;

        let mut keep_going = false;

        // 1. Smooth inertial scrolling
        let scroll_k = 1.0 - (-dt * 16.0).exp();
        let mut finished_scrolls = Vec::new();
        let ids: Vec<ScrollId> = self.smooth_scrolls.keys().copied().collect();
        for id in ids {
            let handle = self.scroll_handle_for(id).clone();
            let max_y = handle.max_offset().y.to_f64() as f32;
            if max_y <= 0.5 {
                finished_scrolls.push(id);
                continue;
            }
            if let Some((cur, target)) = self.smooth_scrolls.get_mut(&id) {
                *target = target.clamp(-max_y, 0.0);
                let diff = *target - *cur;
                if diff.abs() < 0.35 {
                    *cur = *target;
                    handle.set_offset(point(px(0.0), px(*cur)));
                    finished_scrolls.push(id);
                } else {
                    *cur += diff * scroll_k;
                    handle.set_offset(point(px(0.0), px(*cur)));
                    keep_going = true;
                }
            }
        }
        for id in finished_scrolls {
            self.smooth_scrolls.remove(&id);
        }

        // 2. Time-based cubic ease-out switches (exact wall-clock progression, zero frame-dt drift)
        let mut finished_sw = Vec::new();
        for (key, anim) in &self.switch_anims {
            let (_, done) = anim.eval();
            if done {
                finished_sw.push(key.clone());
            } else {
                keep_going = true;
            }
        }
        for k in finished_sw {
            self.switch_anims.remove(&k);
        }

        // 3. Process Detail Drawer slide-in / slide-out
        let drawer_diff = self.drawer_target - self.drawer_anim;
        if drawer_diff.abs() > 0.004 {
            let k = 1.0 - (-dt * 18.0).exp();
            self.drawer_anim += drawer_diff * k;
            keep_going = true;
        } else if self.drawer_anim != self.drawer_target {
            self.drawer_anim = self.drawer_target;
            if self.drawer_target < 0.5 {
                self.selected_rule_id = None;
            }
        } else if self.drawer_target < 0.5 && self.selected_rule_id.is_some() {
            self.selected_rule_id = None;
        }

        // 4. Process Picker modal entrance
        if self.show_process_picker && self.picker_anim < 0.996 {
            let k = 1.0 - (-dt * 18.0).exp();
            self.picker_anim += (1.0 - self.picker_anim) * k;
            if self.picker_anim >= 0.996 {
                self.picker_anim = 1.0;
            } else {
                keep_going = true;
            }
        }

        // 5. Dropdown & RMB popup entrance
        if (self.open_combo.is_some() || self.context_menu.is_some()) && self.popup_anim < 0.996 {
            let k = 1.0 - (-dt * 24.0).exp();
            self.popup_anim += (1.0 - self.popup_anim) * k;
            if self.popup_anim >= 0.996 {
                self.popup_anim = 1.0;
            } else {
                keep_going = true;
            }
        }

        // 6. Tab switch subtle fade + glide
        if self.tab_anim < 0.996 {
            let k = 1.0 - (-dt * 20.0).exp();
            self.tab_anim += (1.0 - self.tab_anim) * k;
            if self.tab_anim >= 0.996 {
                self.tab_anim = 1.0;
            } else {
                keep_going = true;
            }
        }

        // 7. Collapsible sections (RGB channels, Color Curve, Transition Speed)
        let col_k = 1.0 - (-dt * 12.5).exp();
        let rgb_target = if self.show_rgb_channels { 1.0 } else { 0.0 };
        if (rgb_target - self.rgb_anim).abs() > 0.002 {
            self.rgb_anim += (rgb_target - self.rgb_anim) * col_k;
            keep_going = true;
        } else {
            self.rgb_anim = rgb_target;
        }
        let lut_target = if self.show_lut_curve { 1.0 } else { 0.0 };
        if (lut_target - self.lut_anim).abs() > 0.002 {
            self.lut_anim += (lut_target - self.lut_anim) * col_k;
            keep_going = true;
        } else {
            self.lut_anim = lut_target;
        }
        let fade_target = if self.config.smooth_transition {
            1.0
        } else {
            0.0
        };
        if (fade_target - self.fade_slider_anim).abs() > 0.002 {
            self.fade_slider_anim += (fade_target - self.fade_slider_anim) * col_k;
            keep_going = true;
        } else {
            self.fade_slider_anim = fade_target;
        }

        // 8. Button hover glow & tactile press spring animations
        let hover_k = 1.0 - (-dt * 18.0).exp();
        let press_k = 1.0 - (-dt * 24.0).exp();
        let mut finished_btns = Vec::new();
        for (key, st) in &mut self.btn_anims {
            let hd = st.hover_target - st.hover;
            if hd.abs() > 0.004 {
                st.hover += hd * hover_k;
                keep_going = true;
            } else {
                st.hover = st.hover_target;
            }
            let pd = st.press_target - st.press;
            if pd.abs() > 0.004 {
                st.press += pd * press_k;
                keep_going = true;
            } else {
                st.press = st.press_target;
            }
            if st.hover_target == 0.0
                && st.press_target == 0.0
                && st.hover < 0.004
                && st.press < 0.004
            {
                finished_btns.push(key.clone());
            }
        }
        for k in finished_btns {
            self.btn_anims.remove(&k);
        }

        // 9. Auto-scroll active list when dragging near top/bottom viewport edge
        if let Some((scroll_id, vel)) = self.reorder_edge_scroll_vel() {
            let handle = self.scroll_handle_for(scroll_id).clone();
            let max_y = handle.max_offset().y.to_f64() as f32;
            let cur_y = handle.offset().y.to_f64() as f32;
            let next_y = (cur_y + vel * dt).clamp(-max_y, 0.0);
            if (next_y - cur_y).abs() > 0.05 {
                self.smooth_scrolls.remove(&scroll_id);
                handle.set_offset(point(px(0.0), px(next_y)));
                self.update_reorder_target();
                keep_going = true;
            }
        }

        cx.notify();
        if keep_going {
            self.schedule_anim_frame(window, cx);
        }
    }

    fn reorder_scroll_id(scope: &ReorderScope) -> ScrollId {
        match scope {
            ReorderScope::Presets => ScrollId::PresetsList,
            ReorderScope::Rules => ScrollId::Rules,
            ReorderScope::RuleBindings(_) => ScrollId::RuleDrawer,
        }
    }

    fn reorder_edge_scroll_vel(&self) -> Option<(ScrollId, f32)> {
        let drag = self.reorder_drag.as_ref().filter(|d| d.active)?;
        let sid = Self::reorder_scroll_id(&drag.scope);
        let handle = self.scroll_handle_for(sid);
        let max_y = handle.max_offset().y.to_f64() as f32;
        if max_y <= 1.0 {
            return None;
        }
        let b = handle.bounds();
        let top = b.origin.y.to_f64() as f32;
        let bottom = (b.origin.y + b.size.height).to_f64() as f32;
        let my = drag.current_pos.y.to_f64() as f32;
        let cur_y = handle.offset().y.to_f64() as f32;
        let zone = 28.0_f32;
        if my < top + zone && cur_y < -0.5 {
            let factor = ((top + zone - my) / zone).clamp(0.15, 1.5);
            Some((sid, 260.0 * factor))
        } else if my > bottom - zone && cur_y > -max_y + 0.5 {
            let factor = ((my - (bottom - zone)) / zone).clamp(0.15, 1.5);
            Some((sid, -260.0 * factor))
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_reorder_drag(
        &mut self,
        scope: ReorderScope,
        dragged_id: String,
        label: String,
        icon: Option<Arc<RenderImage>>,
        source_index: usize,
        pos: Point<Pixels>,
    ) {
        self.suppress_next_click = false;
        self.reorder_drag = Some(ReorderDrag {
            scope,
            dragged_id,
            label,
            icon,
            origin_y: pos.y.to_f64() as f32,
            current_pos: pos,
            active: false,
            source_index,
            target_index: source_index,
        });
    }

    fn update_reorder_target(&mut self) {
        let Some(ref mut drag) = self.reorder_drag else {
            return;
        };
        let keys: Vec<String> = match &drag.scope {
            ReorderScope::Presets => self
                .config
                .presets
                .iter()
                .map(|p| format!("preset:{}", p.id))
                .collect(),
            ReorderScope::Rules => self
                .config
                .rules
                .iter()
                .map(|r| format!("rule:{}", r.id))
                .collect(),
            ReorderScope::RuleBindings(rid) => self
                .config
                .rules
                .iter()
                .find(|r| &r.id == rid)
                .map(|r| {
                    r.bindings
                        .iter()
                        .map(|b| format!("bind:{}:{}", rid, b.id))
                        .collect()
                })
                .unwrap_or_default(),
        };
        let bounds_map = self.reorder_bounds.borrow();
        let my = drag.current_pos.y.to_f64() as f32;
        let mut target = keys.len();
        for (idx, k) in keys.iter().enumerate() {
            if let Some(b) = bounds_map.get(k) {
                let mid_y = (b.origin.y + b.size.height * 0.5).to_f64() as f32;
                if my < mid_y {
                    target = idx;
                    break;
                }
            }
        }
        drag.target_index = target;
    }

    fn commit_reorder_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.reorder_drag.take() else {
            return;
        };
        if !drag.active {
            return;
        }
        let changed = match drag.scope {
            ReorderScope::Presets => {
                if let Some(from) = self
                    .config
                    .presets
                    .iter()
                    .position(|p| p.id == drag.dragged_id)
                {
                    move_vec_item(&mut self.config.presets, from, drag.target_index)
                } else {
                    false
                }
            }
            ReorderScope::Rules => {
                if let Some(from) = self
                    .config
                    .rules
                    .iter()
                    .position(|r| r.id == drag.dragged_id)
                {
                    move_vec_item(&mut self.config.rules, from, drag.target_index)
                } else {
                    false
                }
            }
            ReorderScope::RuleBindings(ref rid) => {
                if let Some(rule) = self.config.rules.iter_mut().find(|r| &r.id == rid) {
                    if let Some(from) = rule.bindings.iter().position(|b| b.id == drag.dragged_id) {
                        move_vec_item(&mut rule.bindings, from, drag.target_index)
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        };
        if changed {
            self.save_config(false, cx);
        } else {
            cx.notify();
        }
    }

    fn render_reorder_ghost(&self, drag: &ReorderDrag, window: &Window) -> AnyElement {
        let win_sz = window.viewport_size();
        let win_w = win_sz.width.to_f64() as f32;
        let win_h = win_sz.height.to_f64() as f32;
        let ghost_w = match drag.scope {
            ReorderScope::Presets => 160.0_f32,
            ReorderScope::Rules => 240.0_f32,
            ReorderScope::RuleBindings(_) => 230.0_f32,
        };
        let ghost_h = 34.0_f32;
        let x = ((drag.current_pos.x.to_f64() as f32) - 24.0)
            .clamp(8.0, (win_w - ghost_w - 8.0).max(8.0));
        let y = ((drag.current_pos.y.to_f64() as f32) - ghost_h * 0.5)
            .clamp(36.0, (win_h - ghost_h - 8.0).max(36.0));

        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(ghost_w))
            .h(px(ghost_h))
            .px(px(10.0))
            .rounded(px(11.0))
            .bg(ca(theme::BG_ELEV, 0.96))
            .border_1()
            .border_color(ca(theme::BRAND_BLUE, 0.80))
            .shadow_lg()
            .flex()
            .items_center()
            .gap(px(8.0))
            .overflow_hidden()
            .child(icon_svg("icons/grip.svg", 15.0, theme::BRAND_BLUE_LIGHT))
            .when_some(drag.icon.clone(), |d, ic| {
                d.child(process_icon_view(Some(ic), 18.0))
            })
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.0))
                    .line_height(px(16.0))
                    .pb(px(2.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(theme::FG_PRIMARY))
                    .truncate()
                    .child(drag.label.clone()),
            )
            .into_any_element()
    }

    fn btn_anim(&self, key: &str) -> (f32, f32) {
        self.btn_anims
            .get(key)
            .map(|st| (st.hover, st.press))
            .unwrap_or((0.0, 0.0))
    }

    fn set_btn_hover(
        &mut self,
        key: impl Into<String>,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        let entry = self.btn_anims.entry(key).or_default();
        entry.hover_target = if hovered { 1.0 } else { 0.0 };
        if !hovered {
            entry.press_target = 0.0;
        }
        self.schedule_anim_frame(window, cx);
    }

    fn set_btn_press(
        &mut self,
        key: impl Into<String>,
        pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        let entry = self.btn_anims.entry(key).or_default();
        if pressed {
            // Ensure even fast taps show a crisp tactile press dip & spring-back
            entry.press = entry.press.max(0.55);
            entry.press_target = 1.0;
        } else {
            entry.press_target = 0.0;
        }
        self.schedule_anim_frame(window, cx);
    }

    fn release_all_btn_presses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut any = false;
        for st in self.btn_anims.values_mut() {
            if st.press_target > 0.5 || st.press > 0.01 {
                st.press_target = 0.0;
                any = true;
            }
        }
        if any {
            self.schedule_anim_frame(window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<String>,
        trailing_icon: Option<&'static str>,
        variant: BtnVariant,
        tooltip: Option<&'static str>,
        on_click: impl Fn(&mut PrismAppView, &mut Window, &mut Context<PrismAppView>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_s: SharedString = id.into();
        let key = id_s.to_string();
        let (h, p) = self.btn_anim(&key);
        let k_hov = key.clone();
        let k_prs = key.clone();
        let k_clk = key;
        let v_hov = cx.entity().clone();
        let v_prs = cx.entity().clone();
        let v_clk = cx.entity().clone();

        yds_button(
            id_s,
            label,
            trailing_icon,
            variant,
            h,
            p,
            tooltip,
            move |hovered, window, cx| {
                v_hov.update(cx, |this, cx| {
                    this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                });
            },
            move |window, cx| {
                v_prs.update(cx, |this, cx| {
                    this.set_btn_press(k_prs.clone(), true, window, cx);
                });
            },
            move |window, cx| {
                v_clk.update(cx, |this, cx| {
                    this.set_btn_press(k_clk.clone(), false, window, cx);
                    on_click(this, window, cx);
                });
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn make_icon_btn(
        &self,
        id: impl Into<SharedString>,
        size_px: f32,
        icon: &'static str,
        icon_sz: f32,
        color: u32,
        danger: bool,
        transparent_base: bool,
        disabled: bool,
        tooltip: Option<&'static str>,
        on_click: impl Fn(&mut PrismAppView, &mut Window, &mut Context<PrismAppView>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_s: SharedString = id.into();
        let key = id_s.to_string();
        let (h, p) = if disabled {
            (0.0, 0.0)
        } else {
            self.btn_anim(&key)
        };
        let base_bg = if transparent_base {
            ca(0x000000, 0.0)
        } else {
            c(theme::BG_ELEV)
        };
        let hover_bg = if danger {
            ca(theme::DANGER_BG, 0.42)
        } else {
            c(0x2C2C2C)
        };
        let press_bg = if danger {
            ca(theme::DANGER_BG, 0.72)
        } else {
            c(0x181818)
        };
        let rim_hover = if danger {
            ca(theme::DANGER_FG, 0.28)
        } else {
            ca(0xFFFFFF, 0.14)
        };

        let bg = lerp_rgba(lerp_rgba(base_bg, hover_bg, h), press_bg, p);
        let rim = lerp_rgba(
            ca(0x000000, 0.0),
            rim_hover,
            (h * (1.0 - p * 0.4)).clamp(0.0, 1.0),
        );
        let inset = p * 1.4;
        let radius = ((size_px * 0.28).clamp(7.0, 9.5) - p * 0.9).max(6.0);

        let k_hov = key.clone();
        let k_prs = key.clone();
        let k_clk = key;
        let v_hov = cx.entity().clone();
        let v_prs = cx.entity().clone();
        let v_clk = cx.entity().clone();

        div()
            .id(id_s)
            .size(px(size_px))
            .flex_shrink_0()
            .p(px(inset))
            .flex()
            .items_center()
            .justify_center()
            .when_some(tooltip, |d, tip| d.tooltip(yds_tooltip(tip)))
            .when(disabled, |d| d.opacity(0.4))
            .when(!disabled, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .on_hover(move |&hovered, window, cx| {
                        v_hov.update(cx, |this, cx| {
                            this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                        });
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        v_prs.update(cx, |this, cx| {
                            this.set_btn_press(k_prs.clone(), true, window, cx);
                        });
                    })
                    .on_click(move |_, window, cx| {
                        v_clk.update(cx, |this, cx| {
                            this.set_btn_press(k_clk.clone(), false, window, cx);
                            on_click(this, window, cx);
                        });
                    })
            })
            .child(
                div()
                    .size_full()
                    .rounded(px(radius))
                    .bg(bg)
                    .border_1()
                    .border_color(rim)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_svg(icon, icon_sz, color)),
            )
            .into_any_element()
    }

    fn make_info_tip(
        &self,
        id: impl Into<SharedString>,
        text: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_s: SharedString = id.into();
        let key = id_s.to_string();
        let (h, _) = self.btn_anim(&key);
        let k_hov = key;
        let v_hov = cx.entity().clone();
        yds_info_tip(id_s, text, h, move |hovered, window, cx| {
            v_hov.update(cx, |this, cx| {
                this.set_btn_hover(k_hov.clone(), hovered, window, cx);
            });
        })
    }

    fn make_switch(
        &self,
        id: impl Into<SharedString>,
        on: bool,
        tooltip: Option<&'static str>,
        on_toggle: impl Fn(&mut PrismAppView, &mut Window, &mut Context<PrismAppView>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_s: SharedString = id.into();
        let key = id_s.to_string();
        let anim_t = self.switch_t(&key, on);
        let (h, p) = self.btn_anim(&key);
        let k_hov = key.clone();
        let k_prs = key.clone();
        let k_clk = key;
        let v_hov = cx.entity().clone();
        let v_prs = cx.entity().clone();
        let v_clk = cx.entity().clone();

        yds_switch(
            id_s,
            anim_t,
            h,
            p,
            tooltip,
            move |hovered, window, cx| {
                v_hov.update(cx, |this, cx| {
                    this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                });
            },
            move |window, cx| {
                v_prs.update(cx, |this, cx| {
                    this.set_btn_press(k_prs.clone(), true, window, cx);
                });
            },
            move |window, cx| {
                v_clk.update(cx, |this, cx| {
                    this.set_btn_press(k_clk.clone(), false, window, cx);
                    on_toggle(this, window, cx);
                });
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn make_toggle_row(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<String>,
        on: bool,
        info_tip: Option<&'static str>,
        on_toggle: impl Fn(&mut PrismAppView, &mut Window, &mut Context<PrismAppView>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_s: SharedString = id.into();
        let key = id_s.to_string();
        let anim_t = self.switch_t(&key, on);
        let (h, p) = self.btn_anim(&key);
        let badge = info_tip.map(|tip| self.make_info_tip(format!("inf-{id_s}"), tip, cx));
        let k_hov = key.clone();
        let k_prs = key.clone();
        let k_clk = key;
        let v_hov = cx.entity().clone();
        let v_prs = cx.entity().clone();
        let v_clk = cx.entity().clone();

        yds_toggle_row(
            id_s,
            label,
            anim_t,
            h,
            p,
            badge,
            move |hovered, window, cx| {
                v_hov.update(cx, |this, cx| {
                    this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                });
            },
            move |window, cx| {
                v_prs.update(cx, |this, cx| {
                    this.set_btn_press(k_prs.clone(), true, window, cx);
                });
            },
            move |window, cx| {
                v_clk.update(cx, |this, cx| {
                    this.set_btn_press(k_clk.clone(), false, window, cx);
                    on_toggle(this, window, cx);
                });
            },
        )
    }

    fn make_inner_card(
        &self,
        id_slug: &'static str,
        title: &str,
        icon: &'static str,
        info_tip: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let badge = info_tip.map(|tip| self.make_info_tip(format!("inf-{id_slug}"), tip, cx));
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(10.0))
            .p(px(14.0))
            .rounded(px(16.0))
            .bg(c(theme::BG_PAGE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(icon_svg(icon, 17.0, theme::BRAND_BLUE_LIGHT))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(16.0))
                            .pb(px(3.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(theme::FG_PRIMARY))
                            .child(title.to_string()),
                    )
                    .when_some(badge, |d, b| d.child(b)),
            )
    }

    fn make_labeled_select(
        &self,
        label: &str,
        info_tip: Option<(&'static str, &'static str)>,
        select: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let badge = info_tip.map(|(id, tip)| self.make_info_tip(id, tip, cx));
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .h(px(32.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(16.0))
                            .pb(px(2.5))
                            .text_color(c(theme::FG_TERTIARY))
                            .child(label.to_string()),
                    )
                    .when_some(badge, |d, b| d.child(b)),
            )
            .child(div().w(px(188.0)).flex_shrink_0().child(select))
            .into_any_element()
    }

    fn handle_smooth_wheel(
        &mut self,
        id: ScrollId,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.scroll_handle_for(id).clone();
        let max_y = handle.max_offset().y.to_f64() as f32;
        if max_y <= 0.5 {
            return;
        }
        let delta_y = ev.delta.pixel_delta(px(30.0)).y.to_f64() as f32;
        if delta_y.abs() < 0.01 {
            return;
        }
        let cur_actual = handle.offset().y.to_f64() as f32;
        if ev.delta.precise() {
            self.smooth_scrolls.remove(&id);
            let next = (cur_actual + delta_y).clamp(-max_y, 0.0);
            handle.set_offset(point(px(0.0), px(next)));
            cx.notify();
            return;
        }
        let entry = self
            .smooth_scrolls
            .entry(id)
            .or_insert((cur_actual, cur_actual));
        if (entry.0 - cur_actual).abs() > 40.0 {
            entry.0 = cur_actual;
            entry.1 = cur_actual;
        }
        entry.1 = (entry.1 + delta_y).clamp(-max_y, 0.0);
        self.schedule_anim_frame(window, cx);
    }

    fn switch_t(&self, key: &str, on: bool) -> f32 {
        self.switch_anims
            .get(key)
            .map(|a| a.eval().0)
            .unwrap_or(if on { 1.0 } else { 0.0 })
    }

    fn trigger_switch_anim(
        &mut self,
        key: impl Into<String>,
        new_on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        let target = if new_on { 1.0 } else { 0.0 };
        let start = self
            .switch_anims
            .get(&key)
            .map(|a| a.eval().0)
            .unwrap_or(if new_on { 0.0 } else { 1.0 });
        self.switch_anims.insert(
            key,
            SwitchAnim {
                from: start,
                to: target,
                started: Instant::now(),
            },
        );
        self.schedule_anim_frame(window, cx);
    }

    fn open_rule_drawer(&mut self, rule_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.dismiss_popups();
        self.recording_hotkey = None;
        self.switch_anims.remove("dr-sw-en");
        self.switch_anims.remove("dr-sw-auto");
        self.smooth_scrolls.remove(&ScrollId::RuleDrawer);
        self.rule_drawer_scroll
            .set_offset(point(px(0.0), px(0.0)));
        if self.selected_rule_id.is_none() {
            self.drawer_anim = 0.0;
        }
        self.selected_rule_id = Some(rule_id);
        self.drawer_target = 1.0;
        self.schedule_anim_frame(window, cx);
        cx.notify();
    }

    fn close_rule_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.dismiss_popups();
        self.recording_hotkey = None;
        if self.selected_rule_id.is_some() {
            self.drawer_target = 0.0;
            self.schedule_anim_frame(window, cx);
        }
        cx.notify();
    }

    fn dismiss_popups(&mut self) {
        self.open_combo = None;
        self.context_menu = None;
    }

    fn update_slider_value(&mut self, id: SliderId, rel: f32, save: bool, cx: &mut Context<Self>) {
        let rel = rel.clamp(0.0, 1.0) as f64;
        match id {
            SliderId::Brightness => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.brightness = (rel * 100.0).round() / 100.0;
                }
            }
            SliderId::Contrast => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.contrast = (rel * 100.0).round() / 100.0;
                }
            }
            SliderId::Gamma => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    let val = 0.40 + rel * (2.80 - 0.40);
                    p.gamma = (val * 100.0).round() / 100.0;
                }
            }
            SliderId::Vibrance => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.vibrance = (rel * 100.0).round() as i32;
                }
            }
            SliderId::Temperature => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.temperature = (-100.0 + rel * 200.0).round() as i32;
                }
            }
            SliderId::RedGamma | SliderId::GreenGamma | SliderId::BlueGamma => {
                let idx = match id {
                    SliderId::RedGamma => 0,
                    SliderId::GreenGamma => 1,
                    _ => 2,
                };
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    let val = -0.50 + rel * 1.00;
                    p.rgb_gamma[idx] = (val * 100.0).round() / 100.0;
                }
            }
            SliderId::TransitionMs => {
                let ms = (40.0 + rel * 460.0).round() as u32;
                self.config.transition_ms = (ms / 10) * 10;
            }
            SliderId::OsdDurationMs => {
                let ms = (1000.0 + rel * 4000.0).round() as u32;
                self.config.osd_duration_ms = (ms / 100) * 100;
            }
            SliderId::OsdScalePercent => {
                let pct = (75.0 + rel * 175.0).round() as u32;
                self.config.osd_scale_percent = (pct / 5) * 5;
            }
        }
        if save
            || self.snapshot.live_preview_preset_id.is_some()
            || self.snapshot.manual_override_preset_id.as_deref()
                == Some(self.selected_preset_id.as_str())
        {
            self.engine.update_config(self.config.clone(), false);
        }
        cx.notify();
    }

    fn apply_manual_slider_text(&mut self, id: SliderId, raw: &str, cx: &mut Context<Self>) {
        let cleaned = raw
            .trim()
            .replace(',', ".")
            .trim_end_matches(|ch: char| ch == '%' || ch == 's' || ch == 'm' || ch == ' ')
            .to_string();
        let Ok(val) = cleaned.parse::<f64>() else {
            return;
        };
        if !val.is_finite() {
            return;
        }
        match id {
            SliderId::Brightness => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.brightness = (val.clamp(0.0, 1.0) * 100.0).round() / 100.0;
                }
            }
            SliderId::Contrast => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.contrast = (val.clamp(0.0, 1.0) * 100.0).round() / 100.0;
                }
            }
            SliderId::Gamma => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.gamma = (val.clamp(0.40, 2.80) * 100.0).round() / 100.0;
                }
            }
            SliderId::Vibrance => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.vibrance = val.round().clamp(0.0, 100.0) as i32;
                }
            }
            SliderId::Temperature => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.temperature = val.round().clamp(-100.0, 100.0) as i32;
                }
            }
            SliderId::RedGamma | SliderId::GreenGamma | SliderId::BlueGamma => {
                let idx = match id {
                    SliderId::RedGamma => 0,
                    SliderId::GreenGamma => 1,
                    _ => 2,
                };
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.rgb_gamma[idx] = (val.clamp(-0.50, 0.50) * 100.0).round() / 100.0;
                }
            }
            SliderId::TransitionMs => {
                self.config.transition_ms = val.round().clamp(30.0, 800.0) as u32;
            }
            SliderId::OsdDurationMs => {
                let ms = if val <= 10.0 { val * 1000.0 } else { val };
                self.config.osd_duration_ms = ms.round().clamp(800.0, 8000.0) as u32;
            }
            SliderId::OsdScalePercent => {
                self.config.osd_scale_percent = val.round().clamp(75.0, 250.0) as u32;
            }
        }
        self.save_config(false, cx);
    }

    fn slider_raw_edit_string(&self, id: SliderId) -> String {
        let p = self.selected_preset();
        match id {
            SliderId::Brightness => p.map(|x| format!("{:.2}", x.brightness)).unwrap_or_default(),
            SliderId::Contrast => p.map(|x| format!("{:.2}", x.contrast)).unwrap_or_default(),
            SliderId::Gamma => p.map(|x| format!("{:.2}", x.gamma)).unwrap_or_default(),
            SliderId::Vibrance => p.map(|x| format!("{}", x.vibrance)).unwrap_or_default(),
            SliderId::Temperature => p.map(|x| format!("{}", x.temperature)).unwrap_or_default(),
            SliderId::RedGamma => p.map(|x| format!("{:.2}", x.rgb_gamma[0])).unwrap_or_default(),
            SliderId::GreenGamma => p.map(|x| format!("{:.2}", x.rgb_gamma[1])).unwrap_or_default(),
            SliderId::BlueGamma => p.map(|x| format!("{:.2}", x.rgb_gamma[2])).unwrap_or_default(),
            SliderId::TransitionMs => format!("{}", self.config.transition_ms),
            SliderId::OsdDurationMs => format!("{:.1}", self.config.osd_duration_ms as f64 / 1000.0),
            SliderId::OsdScalePercent => format!("{}", self.config.osd_scale_percent),
        }
    }

    fn reset_slider_value(&mut self, id: SliderId, cx: &mut Context<Self>) {
        match id {
            SliderId::Brightness => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.brightness = 0.50;
                }
            }
            SliderId::Contrast => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.contrast = 0.50;
                }
            }
            SliderId::Gamma => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.gamma = 1.00;
                }
            }
            SliderId::Vibrance => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.vibrance = 50;
                }
            }
            SliderId::Temperature => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.temperature = 0;
                }
            }
            SliderId::RedGamma => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.rgb_gamma[0] = 0.0;
                }
            }
            SliderId::GreenGamma => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.rgb_gamma[1] = 0.0;
                }
            }
            SliderId::BlueGamma => {
                if let Some(p) = self.config.find_preset_mut(&self.selected_preset_id) {
                    p.rgb_gamma[2] = 0.0;
                }
            }
            SliderId::TransitionMs => self.config.transition_ms = 160,
            SliderId::OsdDurationMs => self.config.osd_duration_ms = 2200,
            SliderId::OsdScalePercent => self.config.osd_scale_percent = 100,
        }
        self.save_config(false, cx);
    }

    fn begin_edit(
        &mut self,
        field: EditField,
        initial: String,
        select_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_field.is_some() && self.editing_field.as_ref() != Some(&field) {
            self.commit_edit(cx);
        }
        self.recording_hotkey = None;
        self.dismiss_popups();
        self.selecting_text = false;
        *self.active_text_layout.borrow_mut() = None;
        self.editing_field = Some(field);
        self.edit_state = TextEditState::new(initial, select_all);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn focus_or_select_edit(
        &mut self,
        field: EditField,
        initial: String,
        select_all_on_enter: bool,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_field.as_ref() == Some(&field) {
            self.handle_active_text_mouse_down(ev, window, cx);
        } else {
            self.begin_edit(
                field,
                initial,
                select_all_on_enter || ev.click_count >= 2,
                window,
                cx,
            );
        }
    }

    fn handle_active_text_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        if ev.click_count >= 3 {
            self.edit_state.select_all();
            self.selecting_text = false;
            cx.notify();
            return;
        }
        let idx = self
            .active_text_layout
            .borrow()
            .as_ref()
            .map(|l| l.index_for_mouse_x(ev.position.x))
            .unwrap_or(self.edit_state.text.len());
        if ev.click_count == 2 {
            self.edit_state.select_word_at(idx);
            self.selecting_text = false;
        } else {
            self.edit_state.move_to(idx, ev.modifiers.shift);
            self.selecting_text = true;
        }
        cx.notify();
    }

    fn sync_live_search_filter(&mut self) {
        match self.editing_field {
            Some(EditField::PickerSearch) => {
                self.picker_filter = self.edit_state.text.clone();
            }
            Some(EditField::RulesSearch) => {
                self.rules_filter = self.edit_state.text.clone();
            }
            _ => {}
        }
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.editing_field.take() else {
            return;
        };
        self.selecting_text = false;
        *self.active_text_layout.borrow_mut() = None;
        let val = self.edit_state.text.trim().to_string();
        match field {
            EditField::PresetName(id) => {
                if !val.is_empty() {
                    if let Some(p) = self.config.find_preset_mut(&id) {
                        p.name = val;
                    }
                    self.save_config(false, cx);
                }
            }
            EditField::RuleProcess(rule_id) => {
                let norm = normalize_process_name(&val);
                if !norm.is_empty() {
                    if let Some(r) = self.config.rules.iter_mut().find(|r| r.id == rule_id) {
                        if !r.process_name.eq_ignore_ascii_case(&norm) {
                            r.exe_path = None;
                        }
                        r.process_name = norm;
                    }
                    self.save_config(false, cx);
                }
            }
            EditField::RulesSearch => {
                self.rules_filter = self.edit_state.text.clone();
            }
            EditField::SliderValue(slider_id) => {
                self.apply_manual_slider_text(slider_id, &val, cx);
            }
            EditField::PickerSearch => {
                self.picker_filter = self.edit_state.text.clone();
            }
        }
        cx.notify();
    }

    fn assign_hotkey(&mut self, slot: HotkeySlot, spec: Option<HotkeySpec>, cx: &mut Context<Self>) {
        match slot {
            HotkeySlot::ToggleMaster => self.config.hotkeys.toggle_master = spec,
            HotkeySlot::CyclePreset => self.config.hotkeys.cycle_preset = spec,
            HotkeySlot::RuleBinding {
                rule_id,
                binding_id,
            } => {
                if let Some(r) = self.config.rules.iter_mut().find(|r| r.id == rule_id) {
                    if let Some(b) = r.bindings.iter_mut().find(|b| b.id == binding_id) {
                        b.hotkey = spec;
                    }
                }
            }
            HotkeySlot::Preset(pid) => {
                if let Some(p) = self.config.find_preset_mut(&pid) {
                    p.hotkey = spec;
                }
            }
        }
        self.recording_hotkey = None;
        self.save_config(true, cx);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key_low = ev.keystroke.key.to_lowercase();
        let ctrl = ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt;
        let shift = ev.keystroke.modifiers.shift;

        if key_low == "escape" {
            if self.reorder_drag.take().is_some() {
                self.suppress_next_click = false;
                cx.notify();
                return;
            }
            if self.open_combo.is_some() || self.context_menu.is_some() {
                self.dismiss_popups();
                cx.notify();
                return;
            }
            if self.recording_hotkey.is_some() {
                self.recording_hotkey = None;
                cx.notify();
                return;
            }
            if self.editing_field.is_some() {
                let was_picker_search = self.editing_field == Some(EditField::PickerSearch);
                self.editing_field = None;
                self.selecting_text = false;
                *self.active_text_layout.borrow_mut() = None;
                if was_picker_search && self.picker_filter.is_empty() {
                    self.show_process_picker = false;
                }
                cx.notify();
                return;
            }
            if self.show_process_picker {
                self.show_process_picker = false;
                cx.notify();
                return;
            }
            if self.selected_rule_id.is_some() {
                self.close_rule_drawer(window, cx);
                return;
            }
            if self.confirm_reset_config {
                self.confirm_reset_config = false;
                cx.notify();
                return;
            }
        }

        if let Some(slot) = self.recording_hotkey.clone() {
            if key_low == "backspace" || key_low == "delete" {
                self.assign_hotkey(slot, None, cx);
                return;
            }
            if let Some(spec) = HotkeySpec::from_gpui_keystroke(&ev.keystroke) {
                self.assign_hotkey(slot, Some(spec), cx);
            }
            return;
        }

        if let Some(field) = self.editing_field.clone() {
            let is_numeric = matches!(field, EditField::SliderValue(_));

            if ctrl {
                match key_low.as_str() {
                    "a" | "ф" => {
                        self.edit_state.select_all();
                        cx.notify();
                        return;
                    }
                    "c" | "с" => {
                        let sel = self.edit_state.selected_text();
                        if !sel.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(sel.to_string()));
                        }
                        return;
                    }
                    "x" | "ч" => {
                        let sel = self.edit_state.selected_text().to_string();
                        if !sel.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(sel));
                            self.edit_state.delete_selection();
                            self.sync_live_search_filter();
                            cx.notify();
                        }
                        return;
                    }
                    "v" | "м" => {
                        if let Some(item) = cx.read_from_clipboard() {
                            if let Some(txt) = item.text() {
                                let clean: String = txt
                                    .chars()
                                    .filter(|ch| {
                                        !ch.is_control()
                                            && (!is_numeric
                                                || ch.is_ascii_digit()
                                                || matches!(ch, '.' | ',' | '-' | '+'))
                                    })
                                    .collect();
                                if !clean.is_empty() {
                                    self.edit_state.insert_str(&clean);
                                    self.sync_live_search_filter();
                                    cx.notify();
                                }
                            }
                        }
                        return;
                    }
                    _ => {}
                }
            }

            match key_low.as_str() {
                "enter" | "tab" => {
                    self.commit_edit(cx);
                }
                "left" => {
                    self.edit_state.move_left(shift, ctrl);
                    cx.notify();
                }
                "right" => {
                    self.edit_state.move_right(shift, ctrl);
                    cx.notify();
                }
                "home" => {
                    self.edit_state.move_home(shift);
                    cx.notify();
                }
                "end" => {
                    self.edit_state.move_end(shift);
                    cx.notify();
                }
                "backspace" => {
                    self.edit_state.backspace(ctrl);
                    self.sync_live_search_filter();
                    cx.notify();
                }
                "delete" => {
                    self.edit_state.delete_forward(ctrl);
                    self.sync_live_search_filter();
                    cx.notify();
                }
                _ => {
                    if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt {
                        if let Some(ref ch) = ev.keystroke.key_char {
                            if !ch.chars().any(|c| c.is_control()) {
                                if is_numeric
                                    && !ch.chars().all(|c| {
                                        c.is_ascii_digit()
                                            || c == '.'
                                            || c == ','
                                            || c == '-'
                                            || c == '+'
                                    })
                                {
                                    return;
                                }
                                self.edit_state.insert_str(ch);
                                self.sync_live_search_filter();
                                cx.notify();
                            }
                        } else if key_low == "space" && !is_numeric {
                            self.edit_state.insert_str(" ");
                            self.sync_live_search_filter();
                            cx.notify();
                        }
                    }
                }
            }
        }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.reorder_drag.is_some() {
            let mut just_activated = false;
            if let Some(ref mut drag) = self.reorder_drag {
                drag.current_pos = ev.position;
                if !drag.active
                    && (ev.position.y.to_f64() as f32 - drag.origin_y).abs() >= 5.0
                {
                    drag.active = true;
                    just_activated = true;
                }
            }
            if just_activated {
                self.suppress_next_click = true;
                self.commit_edit(cx);
                self.dismiss_popups();
                self.recording_hotkey = None;
                self.release_all_btn_presses(window, cx);
            }
            if self.reorder_drag.as_ref().is_some_and(|d| d.active) {
                self.update_reorder_target();
                if self.reorder_edge_scroll_vel().is_some() {
                    self.schedule_anim_frame(window, cx);
                }
                cx.notify();
                return;
            }
        }
        if self.selecting_text && self.editing_field.is_some() {
            let idx = self
                .active_text_layout
                .borrow()
                .as_ref()
                .map(|l| l.index_for_mouse_x(ev.position.x));
            if let Some(idx) = idx {
                if self.edit_state.cursor != idx {
                    self.edit_state.move_to(idx, true);
                    cx.notify();
                }
            }
            return;
        }
        if let Some(id) = self.active_drag {
            let bounds = self.slider_bounds.borrow().get(&id).copied();
            if let Some(b) = bounds {
                let w = b.size.width.to_f64() as f32;
                if w > 1.0 {
                    let rel = ((ev.position.x - b.origin.x).to_f64() as f32 / w).clamp(0.0, 1.0);
                    self.update_slider_value(id, rel, false, cx);
                }
            }
            return;
        }
        if let Some(sid) = self.active_scroll_drag {
            let bounds = self.scroll_bounds.borrow().get(&sid).copied();
            if let Some(b) = bounds {
                let h = b.size.height.to_f64() as f32;
                if h > 4.0 {
                    let ratio = ((ev.position.y - b.origin.y).to_f64() as f32 / h).clamp(0.0, 1.0);
                    self.set_scroll_ratio(sid, ratio, cx);
                }
            }
        }
    }

    fn on_mouse_up(&mut self, _ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.selecting_text = false;
        self.release_all_btn_presses(window, cx);
        if self.reorder_drag.is_some() {
            self.commit_reorder_drag(cx);
        }
        if self.active_drag.take().is_some() {
            self.save_config(false, cx);
        }
        self.active_scroll_drag = None;
    }

    fn open_process_picker(&mut self, mode: PickerMode, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.dismiss_popups();
        self.recording_hotkey = None;
        self.icon_cache.borrow_mut().refresh_running_paths();
        self.running_processes = list_running_processes();
        self.picker_filter.clear();
        self.picker_mode = mode;
        self.show_process_picker = true;
        self.picker_anim = 0.0;
        self.smooth_scrolls.remove(&ScrollId::Picker);
        self.picker_scroll.set_offset(point(px(0.0), px(0.0)));
        self.schedule_anim_frame(window, cx);
        self.begin_edit(EditField::PickerSearch, String::new(), false, window, cx);
    }

    fn add_rule_for_process(&mut self, exe: String, exe_path: Option<String>, cx: &mut Context<Self>) {
        let preset_id = self
            .selected_preset()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        self.config
            .rules
            .push(ProcessRule::new(exe, exe_path, preset_id, MonitorTarget::Auto));
        self.smooth_scrolls.remove(&ScrollId::Rules);
        self.rules_scroll.scroll_to_bottom();
        self.save_config(true, cx);
    }

    fn replace_rule_process(
        &mut self,
        rule_id: &str,
        exe: String,
        exe_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = self.config.rules.iter_mut().find(|r| r.id == rule_id) {
            r.process_name = normalize_process_name(&exe);
            r.exe_path = exe_path;
        }
        self.show_process_picker = false;
        self.editing_field = None;
        self.selecting_text = false;
        self.save_config(false, cx);
    }

    fn add_binding_to_rule(&mut self, rule_id: &str, cx: &mut Context<Self>) {
        if self.config.presets.is_empty() {
            return;
        }
        let next_preset_id = {
            let used: Vec<String> = self
                .config
                .rules
                .iter()
                .find(|r| r.id == rule_id)
                .map(|r| r.bindings.iter().map(|b| b.preset_id.clone()).collect())
                .unwrap_or_default();
            self.config
                .presets
                .iter()
                .find(|p| !used.contains(&p.id))
                .or_else(|| self.config.presets.first())
                .map(|p| p.id.clone())
                .unwrap_or_default()
        };
        if let Some(r) = self.config.rules.iter_mut().find(|r| r.id == rule_id) {
            r.bindings
                .push(ProcessPresetBinding::new(next_preset_id, None));
        }
        self.smooth_scrolls.remove(&ScrollId::RuleDrawer);
        self.rule_drawer_scroll.scroll_to_bottom();
        self.save_config(true, cx);
    }

    fn create_new_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let idx = self.config.presets.len() + 1;
        let name = if self.config.language == Language::Ru {
            format!("Пресет {idx}")
        } else {
            format!("Preset {idx}")
        };
        let p = ColorPreset::neutral(name.clone());
        let id = p.id.clone();
        self.config.presets.push(p);
        self.selected_preset_id = id.clone();
        self.config.ui_selected_preset_id = Some(id.clone());
        self.smooth_scrolls.remove(&ScrollId::PresetsList);
        self.presets_list_scroll.scroll_to_bottom();
        self.save_config(false, cx);
        self.begin_edit(EditField::PresetName(id), name, true, window, cx);
    }

    fn duplicate_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(orig) = self.config.find_preset(id).cloned() {
            let mut copy = orig;
            copy.id = Uuid::new_v4().to_string();
            copy.name = format!("{} (2)", copy.name);
            copy.hotkey = None;
            let new_id = copy.id.clone();
            self.config.presets.push(copy);
            self.selected_preset_id = new_id.clone();
            self.config.ui_selected_preset_id = Some(new_id);
            self.save_config(false, cx);
        }
    }

    fn delete_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        self.config.presets.retain(|p| p.id != id);
        let fallback = self.config.presets.first().map(|p| p.id.clone());
        for r in &mut self.config.rules {
            if let Some(ref fb) = fallback {
                for b in &mut r.bindings {
                    if b.preset_id == id {
                        b.preset_id = fb.clone();
                    }
                }
            } else {
                r.bindings.retain(|b| b.preset_id != id);
            }
        }
        if self.selected_preset_id == id {
            self.selected_preset_id = fallback.clone().unwrap_or_default();
            self.config.ui_selected_preset_id = fallback;
        }
        self.save_config(true, cx);
    }

    // ========================================================================
    // YeezyDS TitleBar (pure #000000, 32px, 44x32 frameless min/close buttons)
    // ========================================================================

    fn render_titlebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let close_tip = if self.config.minimize_to_tray_on_close {
            s.tip_close_tray
        } else {
            s.tip_close_exit
        };
        div()
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .bg(c(theme::BG_PAGE))
            .border_b_1()
            .border_color(ca(0xFFFFFF, 0.05))
            // Drag area + muted lowercase title
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .pl(px(14.0))
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(16.0))
                            .pb(px(2.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(theme::FG_TERTIARY))
                            .child("prismsettings"),
                    ),
            )
            // Frameless 44x32 YeezyDS window controls
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .child({
                        let (h, p) = self.btn_anim("tb-min");
                        let bg = lerp_rgba(
                            lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.11), h),
                            ca(0xFFFFFF, 0.18),
                            p,
                        );
                        div()
                            .id("tb-min")
                            .w(px(44.0))
                            .h(px(32.0))
                            .bg(bg)
                            .pt(px(p * 1.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .tooltip(yds_tooltip(s.tip_minimize))
                            .on_hover(cx.listener(|this, &hovered, window, cx| {
                                this.set_btn_hover("tb-min", hovered, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.set_btn_press("tb-min", true, window, cx);
                                }),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_btn_press("tb-min", false, window, cx);
                                window.minimize_window();
                            }))
                            .child(icon_svg("icons/minus.svg", 15.5, theme::FG_TERTIARY))
                    })
                    .child({
                        let (h, p) = self.btn_anim("tb-close");
                        let bg = lerp_rgba(
                            lerp_rgba(ca(0x000000, 0.0), c(theme::DANGER_BG), h),
                            c(0x6E0007),
                            p,
                        );
                        div()
                            .id("tb-close")
                            .w(px(44.0))
                            .h(px(32.0))
                            .bg(bg)
                            .pt(px(p * 1.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .tooltip(yds_tooltip(close_tip))
                            .on_hover(cx.listener(|this, &hovered, window, cx| {
                                this.set_btn_hover("tb-close", hovered, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.set_btn_press("tb-close", true, window, cx);
                                }),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_btn_press("tb-close", false, window, cx);
                                if this.snapshot.live_preview_preset_id.is_some() {
                                    this.engine.set_live_preview(None);
                                }
                                window.remove_window();
                            }))
                            .child(icon_svg("icons/x.svg", 15.5, theme::FG_TERTIARY))
                    }),
            )
            .into_any_element()
    }

    // ========================================================================
    // YeezyDS Sidebar (transparent on #000000, label left + icon right, #131313 pills)
    // ========================================================================

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let nav_items: [(NavTab, &'static str, &'static str); 4] = [
            (NavTab::Presets, "icons/sliders.svg", s.nav_presets),
            (NavTab::Rules, "icons/layers.svg", s.nav_rules),
            (NavTab::Hotkeys, "icons/keyboard.svg", s.nav_hotkeys),
            (NavTab::Settings, "icons/settings.svg", s.nav_settings),
        ];

        let enabled = self.config.enabled;
        let has_override = self.snapshot.manual_override_preset_id.is_some();
        let next_lang = if self.config.language == Language::Ru {
            Language::En
        } else {
            Language::Ru
        };
        let lang_code = if self.config.language == Language::Ru {
            "RU"
        } else {
            "EN"
        };

        div()
            .w(px(172.0))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0))
            // Top: Brand logo + Master Switch + YeezyDS Nav List
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    // Brand row + master switch
                    .child(
                        div()
                            .px(px(10.0))
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(brand_prism_icon(21.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .line_height(px(16.0))
                                            .pb(px(2.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c(theme::FG_PRIMARY))
                                            .child("prism"),
                                    ),
                            )
                            .child(self.make_switch(
                                "sb-master-sw",
                                enabled,
                                Some(s.tip_master_switch),
                                |this, window, cx| {
                                    this.engine.toggle_master_enabled(false);
                                    let new_en = this.engine.config().enabled;
                                    this.config.enabled = new_en;
                                    this.trigger_switch_anim("sb-master-sw", new_en, window, cx);
                                    cx.notify();
                                },
                                cx,
                            )),
                    )
                    // YeezyDS Nav Rows (label left, icon right, active #131313 pill)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children(nav_items.into_iter().map(|(tab, icon_path, label)| {
                                let active = self.active_tab == tab;
                                let key = format!("nav-{tab:?}");
                                let (h, p) = self.btn_anim(&key);
                                let k_hov = key.clone();
                                let k_prs = key.clone();
                                let k_clk = key.clone();
                                let base_bg = if active {
                                    c(theme::BG_SURFACE)
                                } else {
                                    ca(0x000000, 0.0)
                                };
                                let hover_bg = if active {
                                    c(0x1B1B1B)
                                } else {
                                    c(theme::BG_SURFACE)
                                };
                                let bg = lerp_rgba(lerp_rgba(base_bg, hover_bg, h), c(0x0D0D0D), p);
                                let rim = lerp_rgba(
                                    ca(0x000000, 0.0),
                                    ca(0xFFFFFF, 0.09),
                                    h * (1.0 - p * 0.4),
                                );
                                let fg_col = if active {
                                    c(theme::FG_PRIMARY)
                                } else {
                                    lerp_rgba(c(theme::FG_TERTIARY), c(theme::FG_PRIMARY), h)
                                };
                                let inset_v = p * 1.2;
                                let inset_h = p * 1.5;

                                div()
                                    .id(SharedString::from(key))
                                    .h(px(36.0))
                                    .py(px(inset_v))
                                    .px(px(inset_h))
                                    .cursor(CursorStyle::PointingHand)
                                    .on_hover(cx.listener(move |this, &hovered, window, cx| {
                                        this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.set_btn_press(k_prs.clone(), true, window, cx);
                                        }),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_btn_press(k_clk.clone(), false, window, cx);
                                        this.commit_edit(cx);
                                        this.dismiss_popups();
                                        this.recording_hotkey = None;
                                        this.selected_rule_id = None;
                                        this.drawer_anim = 0.0;
                                        this.drawer_target = 0.0;
                                        this.confirm_reset_config = false;
                                        if this.active_tab != tab {
                                            this.active_tab = tab;
                                            this.tab_anim = 0.0;
                                            this.schedule_anim_frame(window, cx);
                                        }
                                        if tab == NavTab::Rules {
                                            this.icon_cache.borrow_mut().refresh_running_paths();
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size_full()
                                            .px(px((14.0 - inset_h).max(11.0)))
                                            .rounded(px((16.0 - p * 1.5).max(13.0)))
                                            .bg(bg)
                                            .border_1()
                                            .border_color(rim)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(10.0))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .line_height(px(16.0))
                                                    .pb(px(3.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(fg_col)
                                                    .child(label),
                                            )
                                            .child(icon_svg_rgba(icon_path, 17.0, fg_col)),
                                    )
                            })),
                    ),
            )
            // Minimal YeezyDS Sidebar Footer (optional override reset + compact LangToggle pill)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .px(px(4.0))
                    .pb(px(2.0))
                    .when(has_override, |d| {
                        d.child(self.make_button(
                            "sb-reset-auto",
                            s.status_reset_override,
                            Some("icons/rotate-ccw.svg"),
                            BtnVariant::TonalSoft,
                            Some(s.tip_reset_override),
                            move |this, _, cx| {
                                this.engine.reset_to_auto(true);
                                cx.notify();
                            },
                            cx,
                        ))
                    })
                    .child({
                        let (h, p) = self.btn_anim("sb-lang-pill");
                        let bg = lerp_rgba(
                            lerp_rgba(c(theme::BG_SURFACE), c(0x272727), h),
                            c(0x161616),
                            p,
                        );
                        let rim = lerp_rgba(
                            ca(0x000000, 0.0),
                            ca(0xFFFFFF, 0.14),
                            h * (1.0 - p * 0.4),
                        );
                        let inset_v = p * 1.2;
                        let inset_h = p * 1.4;
                        div().flex().items_center().child(
                            div()
                                .id("sb-lang-pill")
                                .h(px(32.0))
                                .py(px(inset_v))
                                .px(px(inset_h))
                                .cursor(CursorStyle::PointingHand)
                                .tooltip(yds_tooltip(s.tip_lang_toggle))
                                .on_hover(cx.listener(|this, &hovered, window, cx| {
                                    this.set_btn_hover("sb-lang-pill", hovered, window, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.set_btn_press("sb-lang-pill", true, window, cx);
                                    }),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_btn_press("sb-lang-pill", false, window, cx);
                                    this.config.language = next_lang;
                                    this.save_config(false, cx);
                                }))
                                .child(
                                    div()
                                        .h_full()
                                        .px(px((12.0 - inset_h).max(9.0)))
                                        .rounded_full()
                                        .bg(bg)
                                        .border_1()
                                        .border_color(rim)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(icon_svg("icons/globe.svg", 16.5, theme::FG_MUTED))
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .line_height(px(15.0))
                                                .pb(px(2.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(c(theme::FG_SECONDARY))
                                                .child(lang_code),
                                        ),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    // ========================================================================
    // ContentPanel Header (Signature YeezyDS Ghost Title)
    // ========================================================================

    fn render_panel_header(&self) -> AnyElement {
        let s = self.s();
        let ghost = match self.active_tab {
            NavTab::Presets => s.nav_presets,
            NavTab::Rules => s.nav_rules,
            NavTab::Hotkeys => s.nav_hotkeys,
            NavTab::Settings => s.nav_settings,
        };

        div()
            .flex()
            .items_center()
            .pb(px(10.0))
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(c(theme::FG_GHOST))
                    .child(ghost),
            )
            .into_any_element()
    }

    // ========================================================================
    // TAB 1: Presets Studio
    // ========================================================================

    fn render_presets_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let Some(preset) = self.selected_preset().cloned() else {
            return div()
                .flex()
                .flex_1()
                .gap(px(12.0))
                .overflow_hidden()
                // Left empty presets list with '+' button
                .child(
                    div()
                        .w(px(168.0))
                        .flex_shrink_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .rounded(px(14.0))
                        .bg(c(theme::BG_PAGE))
                        .overflow_hidden()
                        .child(
                            div()
                                .h(px(32.0))
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_height(px(15.0))
                                        .pb(px(2.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(theme::FG_MUTED))
                                        .child(s.presets_list_header),
                                )
                                .child(self.make_icon_btn(
                                    "btn-add-preset",
                                    26.0,
                                    "icons/plus.svg",
                                    16.5,
                                    theme::FG_PRIMARY,
                                    false,
                                    false,
                                    false,
                                    Some(s.tip_new_preset),
                                    |this, window, cx| this.create_new_preset(window, cx),
                                    cx,
                                )),
                        ),
                )
                // Right empty state card with primary CTA
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .rounded(px(14.0))
                        .bg(c(theme::BG_PAGE))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.0))
                        .px(px(24.0))
                        .child(icon_svg("icons/sliders.svg", 28.0, theme::FG_MUTED))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(c(theme::FG_MUTED))
                                .child(s.presets_empty),
                        )
                        .child(self.make_button(
                            "btn-create-first-preset",
                            s.presets_create_first,
                            Some("icons/plus.svg"),
                            BtnVariant::Primary,
                            Some(s.tip_new_preset),
                            |this, window, cx| this.create_new_preset(window, cx),
                            cx,
                        )),
                )
                .into_any_element();
        };

        let is_live_preview =
            self.snapshot.live_preview_preset_id.as_deref() == Some(preset.id.as_str());
        let can_delete = true;
        let gpu_avail = self.snapshot.gpu_info.is_available();
        let is_editing_title =
            self.editing_field.as_ref() == Some(&EditField::PresetName(preset.id.clone()));

        let pid_lp = preset.id.clone();
        let pid_rename = preset.id.clone();
        let name_rename = preset.name.clone();
        let pid_dup = preset.id.clone();
        let pid_reset = preset.id.clone();
        let pid_del = preset.id.clone();
        let pid_hk = preset.id.clone();

        let view_rgb = cx.entity().clone();
        let view_lut = cx.entity().clone();

        div()
            .flex()
            .flex_1()
            .gap(px(12.0))
            .overflow_hidden()
            // Left: Inset OLED Black Presets List (RMB menu + double-click rename)
            .child(
                div()
                    .w(px(168.0))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .rounded(px(14.0))
                    .bg(c(theme::BG_PAGE))
                    .overflow_hidden()
                    .child(
                        div()
                            .h(px(32.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(15.0))
                                    .pb(px(2.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(theme::FG_MUTED))
                                    .child(s.presets_list_header),
                            )
                            .child(self.make_icon_btn(
                                "btn-add-preset",
                                26.0,
                                "icons/plus.svg",
                                16.5,
                                theme::FG_PRIMARY,
                                false,
                                false,
                                false,
                                Some(s.tip_new_preset),
                                |this, window, cx| this.create_new_preset(window, cx),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .overflow_hidden()
                            .child(
                                div()
                                    .id("scroll-presets-list")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.presets_list_scroll)
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .w_full()
                                            .min_h_full()
                                            .flex_shrink_0()
                                            .pt(px(2.0))
                                            .px(px(6.0))
                                            .pb(px(8.0))
                                            .pr(px(10.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.0))
                                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.handle_smooth_wheel(
                                                    ScrollId::PresetsList,
                                                    ev,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .children({
                                                let total_presets = self.config.presets.len();
                                                let active_drag = self
                                                    .reorder_drag
                                                    .as_ref()
                                                    .filter(|d| {
                                                        d.active && d.scope == ReorderScope::Presets
                                                    });
                                                self.config.presets.iter().enumerate().map(|(idx, p)| {
                                        let selected = p.id == preset.id;
                                        let is_active_now = match &self.snapshot.mode {
                                            ActiveMode::AutoRule { preset_id, .. }
                                            | ActiveMode::ManualOverride { preset_id, .. }
                                            | ActiveMode::LivePreview { preset_id, .. } => {
                                                preset_id == &p.id
                                            }
                                            _ => false,
                                        };
                                        let is_dragged = active_drag
                                            .is_some_and(|d| d.dragged_id == p.id);
                                        let is_noop_drop = active_drag.is_some_and(|d| {
                                            d.target_index == d.source_index
                                                || d.target_index == d.source_index + 1
                                        });
                                        let show_top_drop = !is_noop_drop
                                            && active_drag.is_some_and(|d| d.target_index == idx);
                                        let show_bot_drop = !is_noop_drop
                                            && idx + 1 == total_presets
                                            && active_drag
                                                .is_some_and(|d| d.target_index == total_presets);

                                        let pid_click = p.id.clone();
                                        let pid_rmb = p.id.clone();
                                        let name_for_dbl = p.name.clone();
                                        let name_for_drag = p.name.clone();
                                        let pid_dbl = p.id.clone();
                                        let pl_key = format!("pl-{}", p.id);
                                        let (h_pl, _) = self.btn_anim(&pl_key);
                                        let k_pl_hov = pl_key.clone();
                                        let bounds_map = Rc::clone(&self.reorder_bounds);
                                        let bounds_key = format!("preset:{}", p.id);
                                        let row_bg = if selected {
                                            lerp_rgba(c(theme::BG_ELEV), c(0x282828), h_pl)
                                        } else {
                                            lerp_rgba(ca(0x000000, 0.0), c(theme::BG_SURFACE), h_pl)
                                        };
                                        let row_fg = if selected {
                                            c(theme::FG_PRIMARY)
                                        } else {
                                            lerp_rgba(c(theme::FG_TERTIARY), c(theme::FG_PRIMARY), h_pl)
                                        };

                                        div()
                                            .id(SharedString::from(pl_key))
                                            .relative()
                                            .h(px(30.0))
                                            .px(px(9.0))
                                            .rounded(px(9.0))
                                            .border_1()
                                            .border_color(if is_dragged {
                                                ca(theme::BRAND_BLUE, 0.45)
                                            } else {
                                                ca(0x000000, 0.0)
                                            })
                                            .when(is_dragged, |d| d.opacity(0.32))
                                            .cursor(if active_drag.is_some() {
                                                CursorStyle::ClosedHand
                                            } else {
                                                CursorStyle::PointingHand
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(5.0))
                                            .bg(row_bg)
                                            .on_hover(cx.listener(
                                                move |this, &hovered, window, cx| {
                                                    this.set_btn_hover(
                                                        k_pl_hov.clone(),
                                                        hovered,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    this.dismiss_popups();
                                                    this.recording_hotkey = None;
                                                    if ev.click_count >= 2 {
                                                        this.reorder_drag = None;
                                                        this.selected_preset_id = pid_dbl.clone();
                                                        if this.config.ui_selected_preset_id.as_deref()
                                                            != Some(pid_dbl.as_str())
                                                        {
                                                            this.config.ui_selected_preset_id =
                                                                Some(pid_dbl.clone());
                                                            this.save_config(false, cx);
                                                        }
                                                        this.begin_edit(
                                                            EditField::PresetName(pid_dbl.clone()),
                                                            name_for_dbl.clone(),
                                                            true,
                                                            window,
                                                            cx,
                                                        );
                                                        return;
                                                    }
                                                    this.commit_edit(cx);
                                                    let was_lp =
                                                        this.snapshot.live_preview_preset_id.is_some();
                                                    let changed =
                                                        this.selected_preset_id != pid_click;
                                                    this.selected_preset_id = pid_click.clone();
                                                    if changed {
                                                        this.config.ui_selected_preset_id =
                                                            Some(pid_click.clone());
                                                        this.save_config(false, cx);
                                                    }
                                                    if was_lp {
                                                        this.engine.set_live_preview(Some(
                                                            pid_click.clone(),
                                                        ));
                                                    }
                                                    if total_presets > 1 {
                                                        this.start_reorder_drag(
                                                            ReorderScope::Presets,
                                                            pid_click.clone(),
                                                            name_for_drag.clone(),
                                                            None,
                                                            idx,
                                                            ev.position,
                                                        );
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .on_mouse_down(
                                                MouseButton::Right,
                                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    this.reorder_drag = None;
                                                    this.commit_edit(cx);
                                                    this.open_combo = None;
                                                    this.recording_hotkey = None;
                                                    this.selected_preset_id = pid_rmb.clone();
                                                    this.context_menu = Some(PresetContextMenu {
                                                        preset_id: pid_rmb.clone(),
                                                        position: ev.position,
                                                    });
                                                    this.popup_anim = 0.0;
                                                    this.schedule_anim_frame(window, cx);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                canvas(
                                                    move |bounds, _, _| {
                                                        bounds_map
                                                            .borrow_mut()
                                                            .insert(bounds_key.clone(), bounds);
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .inset_0(),
                                            )
                                            .when(show_top_drop, |d| {
                                                d.child(render_drop_line(
                                                    if idx == 0 { -1.5 } else { -3.0 },
                                                    true,
                                                ))
                                            })
                                            .when(show_bot_drop, |d| {
                                                d.child(render_drop_line(-3.0, false))
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .line_height(px(16.0))
                                                    .pb(px(2.0))
                                                    .font_weight(if selected {
                                                        FontWeight::MEDIUM
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(row_fg)
                                                    .truncate()
                                                    .child(p.name.clone()),
                                            )
                                            .when(is_active_now, |d| {
                                                d.child(
                                                    div()
                                                        .size(px(6.0))
                                                        .flex_shrink_0()
                                                        .rounded_full()
                                                        .bg(c(theme::SUCCESS_FG)),
                                                )
                                            })
                                            })
                                            .collect::<Vec<_>>()
                                            }),
                                    ),
                            )
                            .child(self.make_scrollbar(ScrollId::PresetsList, cx)),
                    ),
            )
            // Right: Editor Column
            .child(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("scroll-editor")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.editor_scroll)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .flex_shrink_0()
                                    .pr(px(12.0))
                                    .pb(px(4.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(7.0))
                                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.handle_smooth_wheel(ScrollId::Editor, ev, window, cx);
                                    }))
                                    // Header Row 1: Editable Preset Name (with pencil icon) + Duplicate / Reset / Delete icon buttons
                                    .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    // Clickable Preset Title + Pencil Icon (smooth hover highlight)
                                    .child({
                                        let (h_tit, _) = self.btn_anim("preset-title-edit");
                                        let bg_tit = if is_editing_title {
                                            c(theme::BG_ELEV_HOVER)
                                        } else {
                                            lerp_rgba(c(theme::BG_PAGE), c(theme::BG_ELEV), h_tit)
                                        };
                                        let rim_tit = if is_editing_title {
                                            c(theme::BRAND_BLUE)
                                        } else {
                                            lerp_rgba(
                                                ca(0x000000, 0.0),
                                                ca(0xFFFFFF, 0.14),
                                                h_tit,
                                            )
                                        };
                                        let pen_col = if is_editing_title {
                                            c(theme::BRAND_BLUE_LIGHT)
                                        } else {
                                            lerp_rgba(
                                                c(theme::FG_MUTED),
                                                c(theme::FG_SECONDARY),
                                                h_tit,
                                            )
                                        };
                                        div()
                                            .id("preset-title-edit")
                                            .flex_1()
                                            .h(px(32.0))
                                            .px(px(10.0))
                                            .rounded(px(10.0))
                                            .bg(bg_tit)
                                            .border_1()
                                            .border_color(rim_tit)
                                            .cursor(CursorStyle::IBeam)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .overflow_hidden()
                                            .tooltip(yds_tooltip(s.tip_rename_preset))
                                            .on_hover(cx.listener(|this, &hovered, window, cx| {
                                                this.set_btn_hover(
                                                    "preset-title-edit",
                                                    hovered,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this, ev: &MouseDownEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        this.focus_or_select_edit(
                                                            EditField::PresetName(
                                                                pid_rename.clone(),
                                                            ),
                                                            name_rename.clone(),
                                                            false,
                                                            ev,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            )
                                            .child(if is_editing_title {
                                                div()
                                                    .flex_1()
                                                    .h_full()
                                                    .overflow_hidden()
                                                    .child(render_active_text_canvas(
                                                        &self.edit_state,
                                                        TextInputStyle {
                                                            font_family: "Segoe UI",
                                                            font_size: 14.0,
                                                            weight: FontWeight::SEMIBOLD,
                                                            color: theme::FG_PRIMARY,
                                                            align_right: false,
                                                            optical_y_lift: 1.5,
                                                        },
                                                        Rc::clone(&self.active_text_layout),
                                                    ))
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .flex_1()
                                                    .text_sm()
                                                    .line_height(px(17.0))
                                                    .pb(px(2.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c(theme::FG_PRIMARY))
                                                    .truncate()
                                                    .child(preset.name.clone())
                                                    .into_any_element()
                                            })
                                            .child(icon_svg_rgba("icons/edit.svg", 16.5, pen_col))
                                    })
                                    // Icon action buttons (mirroring RMB context menu: Duplicate, Reset, Delete)
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .flex_shrink_0()
                                            .child(self.make_icon_btn(
                                                "btn-preset-dup",
                                                32.0,
                                                "icons/copy.svg",
                                                16.5,
                                                theme::FG_SECONDARY,
                                                false,
                                                false,
                                                false,
                                                Some(s.tip_duplicate_preset),
                                                move |this, _, cx| {
                                                    this.duplicate_preset(&pid_dup, cx);
                                                },
                                                cx,
                                            ))
                                            .child(self.make_icon_btn(
                                                "btn-preset-rst",
                                                32.0,
                                                "icons/rotate-ccw.svg",
                                                16.5,
                                                theme::FG_SECONDARY,
                                                false,
                                                false,
                                                false,
                                                Some(s.tip_reset_preset),
                                                move |this, _, cx| {
                                                    if let Some(p) =
                                                        this.config.find_preset_mut(&pid_reset)
                                                    {
                                                        p.reset_values();
                                                    }
                                                    this.save_config(false, cx);
                                                },
                                                cx,
                                            ))
                                            .child(self.make_icon_btn(
                                                "btn-preset-del",
                                                32.0,
                                                "icons/trash.svg",
                                                16.5,
                                                if can_delete {
                                                    theme::DANGER_FG
                                                } else {
                                                    theme::FG_FAINT
                                                },
                                                true,
                                                false,
                                                !can_delete,
                                                Some(s.tip_delete_preset),
                                                move |this, _, cx| {
                                                    if can_delete {
                                                        this.delete_preset(&pid_del, cx);
                                                    }
                                                },
                                                cx,
                                            )),
                                    ),
                            )
                            // Header Row 2: Real-Time Preview toggle + Global Preset Hotkey
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(self.make_button(
                                        "btn-live-preview",
                                        s.presets_preview,
                                        Some("icons/eye.svg"),
                                        if is_live_preview {
                                            BtnVariant::Tonal
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        Some(s.tip_preview),
                                        move |this, _, cx| {
                                            if is_live_preview {
                                                this.engine.set_live_preview(None);
                                            } else {
                                                this.engine
                                                    .set_live_preview(Some(pid_lp.clone()));
                                            }
                                            cx.notify();
                                        },
                                        cx,
                                    ))
                                    .when(self.config.global_preset_hotkeys_enabled, |d| {
                                        d.child(self.render_hotkey_recorder(
                                            HotkeySlot::Preset(pid_hk),
                                            preset.hotkey.as_ref(),
                                            102.0,
                                            Some(s.tip_preset_global_hotkey),
                                            cx,
                                        ))
                                    }),
                            )
                            // Divider
                            .child(div().h(px(1.0)).w_full().flex_shrink_0().bg(c(theme::BG_ELEV)))
                            // 5 Core Sliders
                            .child(self.make_slider(
                                SliderId::Brightness,
                                Some("icons/sun.svg"),
                                s.presets_brightness,
                                None,
                                format!("{:.2}", preset.brightness),
                                preset.brightness as f32,
                                0.50,
                                (preset.brightness - 0.50).abs() > 0.005,
                                None,
                                cx,
                            ))
                            .child(self.make_slider(
                                SliderId::Contrast,
                                Some("icons/contrast.svg"),
                                s.presets_contrast,
                                None,
                                format!("{:.2}", preset.contrast),
                                preset.contrast as f32,
                                0.50,
                                (preset.contrast - 0.50).abs() > 0.005,
                                None,
                                cx,
                            ))
                            .child(self.make_slider(
                                SliderId::Gamma,
                                Some("icons/activity.svg"),
                                s.presets_gamma,
                                None,
                                format!("{:.2}", preset.gamma),
                                ((preset.gamma - 0.40) / (2.80 - 0.40)) as f32,
                                ((1.00 - 0.40) / (2.80 - 0.40)) as f32,
                                (preset.gamma - 1.00).abs() > 0.005,
                                None,
                                cx,
                            ))
                            .child(self.make_slider(
                                SliderId::Vibrance,
                                Some("icons/droplet.svg"),
                                s.presets_vibrance,
                                Some(s.tip_vibrance_info),
                                format!("{}%", preset.vibrance),
                                preset.vibrance as f32 / 100.0,
                                0.50,
                                preset.vibrance != 50,
                                if gpu_avail {
                                    None
                                } else {
                                    Some(s.presets_vibrance_unavail)
                                },
                                cx,
                            ))
                            .child(self.make_slider(
                                SliderId::Temperature,
                                Some("icons/thermometer.svg"),
                                s.presets_temperature,
                                None,
                                if preset.temperature > 0 {
                                    format!("+{}", preset.temperature)
                                } else {
                                    format!("{}", preset.temperature)
                                },
                                (preset.temperature + 100) as f32 / 200.0,
                                0.50,
                                preset.temperature != 0,
                                None,
                                cx,
                            ))
                            // Collapsible RGB
                            // Collapsible RGB Channels (smooth animated expand/collapse + rotating chevron)
                            .child({
                                let (h_rgb, p_rgb) = self.btn_anim("hdr-rgb");
                                let v_rgb_h = cx.entity().clone();
                                let v_rgb_p = cx.entity().clone();
                                let t_rgb = self.rgb_anim.clamp(0.0, 1.0);
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .flex_shrink_0()
                                    .child(yds_collapsing_header(
                                        "hdr-rgb",
                                        s.presets_rgb_channels,
                                        t_rgb,
                                        h_rgb,
                                        p_rgb,
                                        Some(self.make_info_tip("inf-hdr-rgb", s.tip_rgb_info, cx)),
                                        move |hovered, window, cx| {
                                            v_rgb_h.update(cx, |this, cx| {
                                                this.set_btn_hover("hdr-rgb", hovered, window, cx);
                                            });
                                        },
                                        move |window, cx| {
                                            v_rgb_p.update(cx, |this, cx| {
                                                this.set_btn_press("hdr-rgb", true, window, cx);
                                            });
                                        },
                                        move |window, cx| {
                                            view_rgb.update(cx, |this, cx| {
                                                this.set_btn_press("hdr-rgb", false, window, cx);
                                                this.show_rgb_channels = !this.show_rgb_channels;
                                                this.config.ui_show_rgb_channels =
                                                    this.show_rgb_channels;
                                                this.schedule_anim_frame(window, cx);
                                                this.save_config(false, cx);
                                            });
                                        },
                                    ))
                                    .when(t_rgb > 0.003, |d| {
                                        d.child(
                                            div()
                                                .w_full()
                                                .flex_shrink_0()
                                                .overflow_hidden()
                                                .h(px(99.0 * t_rgb))
                                                .opacity(t_rgb.powf(0.8))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .flex_shrink_0()
                                                        .mt(px(-6.0 * (1.0 - t_rgb)))
                                                        .pt(px(7.0))
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(7.0))
                                                        .child(self.make_slider(
                                                            SliderId::RedGamma,
                                                            None,
                                                            s.presets_red_gamma,
                                                            None,
                                                            format!("{:+.2}", preset.rgb_gamma[0]),
                                                            (preset.rgb_gamma[0] + 0.50) as f32,
                                                            0.50,
                                                            preset.rgb_gamma[0].abs() > 0.005,
                                                            None,
                                                            cx,
                                                        ))
                                                        .child(self.make_slider(
                                                            SliderId::GreenGamma,
                                                            None,
                                                            s.presets_green_gamma,
                                                            None,
                                                            format!("{:+.2}", preset.rgb_gamma[1]),
                                                            (preset.rgb_gamma[1] + 0.50) as f32,
                                                            0.50,
                                                            preset.rgb_gamma[1].abs() > 0.005,
                                                            None,
                                                            cx,
                                                        ))
                                                        .child(self.make_slider(
                                                            SliderId::BlueGamma,
                                                            None,
                                                            s.presets_blue_gamma,
                                                            None,
                                                            format!("{:+.2}", preset.rgb_gamma[2]),
                                                            (preset.rgb_gamma[2] + 0.50) as f32,
                                                            0.50,
                                                            preset.rgb_gamma[2].abs() > 0.005,
                                                            None,
                                                            cx,
                                                        )),
                                                ),
                                        )
                                    })
                            })
                            // Collapsible Color Curve (LUT) with smooth expand/collapse + rotating chevron
                            .child({
                                let (h_lut, p_lut) = self.btn_anim("hdr-lut");
                                let v_lut_h = cx.entity().clone();
                                let v_lut_p = cx.entity().clone();
                                let t_lut = self.lut_anim.clamp(0.0, 1.0);
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .flex_shrink_0()
                                    .child(yds_collapsing_header(
                                        "hdr-lut",
                                        s.presets_lut_curve,
                                        t_lut,
                                        h_lut,
                                        p_lut,
                                        Some(self.make_info_tip("inf-hdr-lut", s.tip_lut_info, cx)),
                                        move |hovered, window, cx| {
                                            v_lut_h.update(cx, |this, cx| {
                                                this.set_btn_hover("hdr-lut", hovered, window, cx);
                                            });
                                        },
                                        move |window, cx| {
                                            v_lut_p.update(cx, |this, cx| {
                                                this.set_btn_press("hdr-lut", true, window, cx);
                                            });
                                        },
                                        move |window, cx| {
                                            view_lut.update(cx, |this, cx| {
                                                this.set_btn_press("hdr-lut", false, window, cx);
                                                this.show_lut_curve = !this.show_lut_curve;
                                                this.config.ui_show_lut_curve = this.show_lut_curve;
                                                this.schedule_anim_frame(window, cx);
                                                this.save_config(false, cx);
                                            });
                                        },
                                    ))
                                    .when(t_lut > 0.003, |d| {
                                        d.child(
                                            div()
                                                .w_full()
                                                .flex_shrink_0()
                                                .overflow_hidden()
                                                .h(px(111.0 * t_lut))
                                                .opacity(t_lut.powf(0.8))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .flex_shrink_0()
                                                        .mt(px(-6.0 * (1.0 - t_lut)))
                                                        .pt(px(7.0))
                                                        .child(yds_lut_plot(&preset)),
                                                ),
                                        )
                                    })
                            }),
                            ),
                    )
                    .child(self.make_scrollbar(ScrollId::Editor, cx)),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn make_slider(
        &self,
        id: SliderId,
        icon: Option<&'static str>,
        label: impl Into<String>,
        info_tip: Option<&'static str>,
        value_text: impl Into<String>,
        norm: f32,
        default_norm: f32,
        modified: bool,
        disabled_hint: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_edit = (self.editing_field == Some(EditField::SliderValue(id)))
            .then(|| (&self.edit_state, Rc::clone(&self.active_text_layout)));
        let info_badge = info_tip.map(|tip| self.make_info_tip(format!("inf-sl-{id:?}"), tip, cx));
        let val_key = format!("sl-val-{id:?}");
        let (val_h, _) = self.btn_anim(&val_key);
        let v_drag = cx.entity().clone();
        let v_rst = cx.entity().clone();
        let v_vhov = cx.entity().clone();
        let v_edit = cx.entity().clone();

        yds_slider_row(
            id,
            icon,
            label,
            info_badge,
            value_text,
            active_edit,
            val_h,
            norm,
            default_norm,
            modified,
            disabled_hint,
            Rc::clone(&self.slider_bounds),
            move |rel, _window, cx| {
                v_drag.update(cx, |this, cx| {
                    this.commit_edit(cx);
                    this.dismiss_popups();
                    this.recording_hotkey = None;
                    this.active_drag = Some(id);
                    this.update_slider_value(id, rel, false, cx);
                });
            },
            move |_window, cx| {
                v_rst.update(cx, |this, cx| {
                    this.commit_edit(cx);
                    this.reset_slider_value(id, cx);
                });
            },
            move |hovered, window, cx| {
                v_vhov.update(cx, |this, cx| {
                    this.set_btn_hover(val_key.clone(), hovered, window, cx);
                });
            },
            move |ev, window, cx| {
                v_edit.update(cx, |this, cx| {
                    let init = this.slider_raw_edit_string(id);
                    this.focus_or_select_edit(
                        EditField::SliderValue(id),
                        init,
                        true,
                        ev,
                        window,
                        cx,
                    );
                });
            },
        )
    }

    fn make_scrollbar(&self, id: ScrollId, cx: &mut Context<Self>) -> AnyElement {
        let handle = self.scroll_handle_for(id).clone();
        let view = cx.entity().clone();
        yds_scrollbar(id, handle, Rc::clone(&self.scroll_bounds), move |ratio, _, cx| {
            view.update(cx, |this, cx| {
                this.active_scroll_drag = Some(id);
                this.set_scroll_ratio(id, ratio, cx);
            });
        })
    }

    fn make_combo(
        &self,
        id: ComboId,
        label: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.open_combo.as_ref() == Some(&id);
        let key = format!("sel-{id:?}");
        let (h, p) = self.btn_anim(&key);
        let k_hov = key.clone();
        let k_prs = key.clone();
        let k_clk = key;
        let id_click = id.clone();
        let v_hov = cx.entity().clone();
        let v_prs = cx.entity().clone();
        let view = cx.entity().clone();
        yds_select(
            id,
            label,
            is_open,
            h,
            p,
            Rc::clone(&self.combo_bounds),
            move |hovered, window, cx| {
                v_hov.update(cx, |this, cx| {
                    this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                });
            },
            move |window, cx| {
                v_prs.update(cx, |this, cx| {
                    this.set_btn_press(k_prs.clone(), true, window, cx);
                });
            },
            move |window, cx| {
                view.update(cx, |this, cx| {
                    this.set_btn_press(k_clk.clone(), false, window, cx);
                    this.commit_edit(cx);
                    this.context_menu = None;
                    this.recording_hotkey = None;
                    if this.open_combo.as_ref() == Some(&id_click) {
                        this.open_combo = None;
                    } else {
                        this.open_combo = Some(id_click.clone());
                        this.popup_anim = 0.0;
                        this.schedule_anim_frame(window, cx);
                    }
                    cx.notify();
                });
            },
        )
    }

    // ========================================================================
    // TAB 2: Process Rules (Full-Width Process List + Per-Preset Mini-Rows + Slide-Over Drawer)
    // ========================================================================

    fn render_rules_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let active_rule_match: Option<(&str, &str)> = match &self.snapshot.mode {
            ActiveMode::AutoRule {
                rule_id, preset_id, ..
            } => Some((rule_id.as_str(), preset_id.as_str())),
            _ => None,
        };
        let is_searching = self.editing_field == Some(EditField::RulesSearch);
        let filter_low = self.rules_filter.trim().to_lowercase();

        let filtered_rules: Vec<&ProcessRule> = self
            .config
            .rules
            .iter()
            .filter(|rule| {
                if filter_low.is_empty() {
                    return true;
                }
                if rule.process_name.to_lowercase().contains(&filter_low) {
                    return true;
                }
                rule.bindings.iter().any(|b| {
                    self.config
                        .find_preset(&b.preset_id)
                        .map(|p| p.name.to_lowercase().contains(&filter_low))
                        .unwrap_or(false)
                })
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(10.0))
            .overflow_hidden()
            // Top Action + Search Row
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(self.make_button(
                                "btn-pick-proc",
                                s.rules_pick_running,
                                Some("icons/plus.svg"),
                                BtnVariant::Primary,
                                Some(s.tip_pick_running),
                                |this, window, cx| {
                                    this.open_process_picker(PickerMode::AddNew, window, cx);
                                },
                                cx,
                            ))
                            .child(self.make_button(
                                "btn-add-proc",
                                s.rules_add_manual,
                                Some("icons/edit.svg"),
                                BtnVariant::Secondary,
                                Some(s.tip_add_manual),
                                |this, window, cx| {
                                    let preset_id = this
                                        .selected_preset()
                                        .map(|p| p.id.clone())
                                        .unwrap_or_default();
                                    let rule = ProcessRule::new(
                                        "app.exe",
                                        None,
                                        preset_id,
                                        MonitorTarget::Auto,
                                    );
                                    let rid = rule.id.clone();
                                    this.rules_filter.clear();
                                    this.config.rules.push(rule);
                                    this.smooth_scrolls.remove(&ScrollId::Rules);
                                    this.rules_scroll.scroll_to_bottom();
                                    this.open_rule_drawer(rid.clone(), window, cx);
                                    this.save_config(true, cx);
                                    this.begin_edit(
                                        EditField::RuleProcess(rid),
                                        "app.exe".to_string(),
                                        true,
                                        window,
                                        cx,
                                    );
                                },
                                cx,
                            )),
                    )
                    // Inline Search Input (smooth hover highlight)
                    .child({
                        let (h_srch, _) = self.btn_anim("rules-search");
                        let bg_srch = if is_searching {
                            c(theme::BG_ELEV_HOVER)
                        } else {
                            lerp_rgba(c(theme::BG_PAGE), c(theme::BG_ELEV), h_srch)
                        };
                        let rim_srch = if is_searching {
                            c(theme::BRAND_BLUE)
                        } else {
                            lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.14), h_srch)
                        };
                        let ic_srch = if is_searching {
                            c(theme::BRAND_BLUE_LIGHT)
                        } else {
                            lerp_rgba(c(theme::FG_MUTED), c(theme::FG_SECONDARY), h_srch)
                        };
                        div()
                            .id("rules-search")
                            .flex_1()
                            .max_w(px(220.0))
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(10.0))
                            .bg(bg_srch)
                            .border_1()
                            .border_color(rim_srch)
                            .cursor(CursorStyle::IBeam)
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .overflow_hidden()
                            .on_hover(cx.listener(|this, &hovered, window, cx| {
                                this.set_btn_hover("rules-search", hovered, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let cur = this.rules_filter.clone();
                                    this.focus_or_select_edit(
                                        EditField::RulesSearch,
                                        cur,
                                        false,
                                        ev,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(icon_svg_rgba("icons/search.svg", 16.5, ic_srch))
                            .child(if is_searching {
                                div()
                                    .flex_1()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(render_active_text_canvas(
                                        &self.edit_state,
                                        TextInputStyle {
                                            font_family: "Segoe UI",
                                            font_size: 13.0,
                                            weight: FontWeight::NORMAL,
                                            color: theme::FG_PRIMARY,
                                            align_right: false,
                                            optical_y_lift: 1.5,
                                        },
                                        Rc::clone(&self.active_text_layout),
                                    ))
                                    .into_any_element()
                            } else {
                                div()
                                    .flex_1()
                                    .text_size(px(13.0))
                                    .line_height(px(16.0))
                                    .pb(px(3.0))
                                    .text_color(if self.rules_filter.is_empty() {
                                        c(theme::FG_MUTED)
                                    } else {
                                        c(theme::FG_PRIMARY)
                                    })
                                    .truncate()
                                    .child(if self.rules_filter.is_empty() {
                                        s.rules_search_placeholder.to_string()
                                    } else {
                                        self.rules_filter.clone()
                                    })
                                    .into_any_element()
                            })
                            .when(!self.rules_filter.is_empty(), |d| {
                                d.child(self.make_icon_btn(
                                    "rules-search-clr",
                                    22.0,
                                    "icons/x.svg",
                                    14.5,
                                    theme::FG_MUTED,
                                    false,
                                    true,
                                    false,
                                    None,
                                    |this, _, cx| {
                                        this.rules_filter.clear();
                                        if this.editing_field == Some(EditField::RulesSearch) {
                                            this.edit_state =
                                                TextEditState::new(String::new(), false);
                                        }
                                        cx.notify();
                                    },
                                    cx,
                                ))
                            })
                    }),
            )
            // Full-Width Scrollable Process List
            .child(
                div()
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("scroll-rules")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.rules_scroll)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .flex_shrink_0()
                                    .pt(px(2.0))
                                    .pr(px(12.0))
                                    .pb(px(8.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.handle_smooth_wheel(ScrollId::Rules, ev, window, cx);
                                    }))
                                    .when(self.config.rules.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .p(px(28.0))
                                                .rounded(px(14.0))
                                                .bg(c(theme::BG_PAGE))
                                                .flex()
                                                .justify_center()
                                                .text_xs()
                                                .text_color(c(theme::FG_MUTED))
                                                .child(s.rules_empty),
                                        )
                                    })
                                    .when(
                                        !self.config.rules.is_empty() && filtered_rules.is_empty(),
                                        |d| {
                                            d.child(
                                                div()
                                                    .p(px(24.0))
                                                    .rounded(px(14.0))
                                                    .bg(c(theme::BG_PAGE))
                                                    .flex()
                                                    .justify_center()
                                                    .text_xs()
                                                    .text_color(c(theme::FG_MUTED))
                                                    .child(s.rules_no_matches),
                                            )
                                        },
                                    )
                                    .children({
                                        let can_reorder_rules =
                                            filter_low.is_empty() && self.config.rules.len() > 1;
                                        let total_rules = filtered_rules.len();
                                        let active_drag = self
                                            .reorder_drag
                                            .as_ref()
                                            .filter(|d| d.active && d.scope == ReorderScope::Rules);
                                        filtered_rules.into_iter().enumerate().map(|(idx, rule)| {
                                        let is_matched = active_rule_match
                                            .map(|(rid, _)| rid == rule.id)
                                            .unwrap_or(false);
                                        let is_selected =
                                            self.selected_rule_id.as_deref() == Some(rule.id.as_str());
                                        let active_pid_for_rule = active_rule_match
                                            .and_then(|(rid, pid)| (rid == rule.id).then_some(pid));
                                        let mon_short = match &rule.monitor {
                                            MonitorTarget::Auto => s.status_auto_match.to_string(),
                                            MonitorTarget::Primary => s.monitor_primary.to_string(),
                                            MonitorTarget::All => s.monitor_all.to_string(),
                                            MonitorTarget::Device(dev) => {
                                                dev.trim_start_matches(r"\\.\").to_string()
                                            }
                                        };
                                        let proc_icon = self.icon_cache.borrow_mut().get_icon(
                                            &rule.process_name,
                                            rule.exe_path.as_deref(),
                                        );
                                        let is_dragged = active_drag
                                            .is_some_and(|d| d.dragged_id == rule.id);
                                        let is_noop_drop = active_drag.is_some_and(|d| {
                                            d.target_index == d.source_index
                                                || d.target_index == d.source_index + 1
                                        });
                                        let show_top_drop = !is_noop_drop
                                            && active_drag.is_some_and(|d| d.target_index == idx);
                                        let show_bot_drop = !is_noop_drop
                                            && idx + 1 == total_rules
                                            && active_drag
                                                .is_some_and(|d| d.target_index == total_rules);

                                        let rid_open = rule.id.clone();
                                        let rid_drag = rule.id.clone();
                                        let name_drag = rule.process_name.clone();
                                        let icon_drag = proc_icon.clone();
                                        let rid_tog = rule.id.clone();
                                        let rid_del = rule.id.clone();
                                        let card_key = format!("rcard-{}", rule.id);
                                        let (h_card, p_card) = self.btn_anim(&card_key);
                                        let k_card_hov = card_key.clone();
                                        let k_card_prs = card_key.clone();
                                        let k_card_clk = card_key.clone();
                                        let bounds_map = Rc::clone(&self.reorder_bounds);
                                        let bounds_key = format!("rule:{}", rule.id);
                                        let card_bg = lerp_rgba(
                                            lerp_rgba(c(theme::BG_PAGE), c(0x0E0E0E), h_card),
                                            c(0x070707),
                                            p_card,
                                        );
                                        let card_rim = if is_dragged {
                                            ca(theme::BRAND_BLUE, 0.55)
                                        } else if is_selected {
                                            c(theme::BRAND_BLUE)
                                        } else if is_matched {
                                            lerp_rgba(
                                                ca(theme::SUCCESS_FG, 0.45),
                                                ca(theme::SUCCESS_FG, 0.72),
                                                h_card,
                                            )
                                        } else {
                                            lerp_rgba(
                                                ca(0x000000, 0.0),
                                                ca(0xFFFFFF, 0.14),
                                                h_card * (1.0 - p_card * 0.4),
                                            )
                                        };
                                        let chev_col = lerp_rgba(
                                            c(theme::FG_MUTED),
                                            c(theme::FG_PRIMARY),
                                            h_card,
                                        );
                                        let grip_col = lerp_rgba(
                                            ca(theme::FG_FAINT, 0.65),
                                            c(theme::FG_TERTIARY),
                                            h_card,
                                        );

                                        div()
                                            .id(SharedString::from(card_key))
                                            .relative()
                                            .flex()
                                            .flex_col()
                                            .flex_shrink_0()
                                            .gap(px(7.0))
                                            .px(px(12.0))
                                            .py(px(10.0))
                                            .rounded(px(14.0))
                                            .bg(card_bg)
                                            .border_1()
                                            .border_color(card_rim)
                                            .when(is_dragged, |d| d.opacity(0.32))
                                            .cursor(if active_drag.is_some() {
                                                CursorStyle::ClosedHand
                                            } else {
                                                CursorStyle::PointingHand
                                            })
                                            .on_hover(cx.listener(
                                                move |this, &hovered, window, cx| {
                                                    this.set_btn_hover(
                                                        k_card_hov.clone(),
                                                        hovered,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    this.suppress_next_click = false;
                                                    this.set_btn_press(
                                                        k_card_prs.clone(),
                                                        true,
                                                        window,
                                                        cx,
                                                    );
                                                    if can_reorder_rules {
                                                        this.start_reorder_drag(
                                                            ReorderScope::Rules,
                                                            rid_drag.clone(),
                                                            name_drag.clone(),
                                                            icon_drag.clone(),
                                                            idx,
                                                            ev.position,
                                                        );
                                                    }
                                                }),
                                            )
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_btn_press(
                                                    k_card_clk.clone(),
                                                    false,
                                                    window,
                                                    cx,
                                                );
                                                if this.suppress_next_click {
                                                    this.suppress_next_click = false;
                                                    return;
                                                }
                                                this.open_rule_drawer(rid_open.clone(), window, cx);
                                            }))
                                            .child(
                                                canvas(
                                                    move |bounds, _, _| {
                                                        bounds_map
                                                            .borrow_mut()
                                                            .insert(bounds_key.clone(), bounds);
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .inset_0(),
                                            )
                                            .when(show_top_drop, |d| {
                                                d.child(render_drop_line(
                                                    if idx == 0 { -1.5 } else { -5.5 },
                                                    true,
                                                ))
                                            })
                                            .when(show_bot_drop, |d| {
                                                d.child(render_drop_line(-5.5, false))
                                            })
                                            // Main Row: Grip + Switch + Icon + Process Name + Monitor Tag + Delete + Open Chevron
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .flex_1()
                                                            .overflow_hidden()
                                                            .when(can_reorder_rules, |d| {
                                                                d.child(icon_svg_rgba(
                                                                    "icons/grip.svg",
                                                                    15.0,
                                                                    grip_col,
                                                                ))
                                                            })
                                                            .child({
                                                                let sw_key = format!("rsw-{}", rule.id);
                                                                let sw_key_cb = sw_key.clone();
                                                                self.make_switch(
                                                                    sw_key,
                                                                    rule.enabled,
                                                                    Some(s.tip_toggle_rule),
                                                                    move |this, window, cx| {
                                                                        let mut new_val = None;
                                                                        if let Some(r) = this
                                                                            .config
                                                                            .rules
                                                                            .iter_mut()
                                                                            .find(|r| r.id == rid_tog)
                                                                        {
                                                                            r.enabled = !r.enabled;
                                                                            new_val = Some(r.enabled);
                                                                        }
                                                                        if let Some(v) = new_val {
                                                                            this.trigger_switch_anim(
                                                                                sw_key_cb.clone(),
                                                                                v,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        }
                                                                        this.save_config(false, cx);
                                                                    },
                                                                    cx,
                                                                )
                                                            })
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(8.0))
                                                                    .flex_1()
                                                                    .overflow_hidden()
                                                                    .when(!rule.enabled, |d| {
                                                                        d.opacity(0.5)
                                                                    })
                                                                    .child(process_icon_view(
                                                                        proc_icon, 20.0,
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_sm()
                                                                            .line_height(px(17.0))
                                                                            .pb(px(2.0))
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(c(
                                                                                theme::FG_PRIMARY,
                                                                            ))
                                                                            .truncate()
                                                                            .child(
                                                                                rule.process_name
                                                                                    .clone(),
                                                                            ),
                                                                    )
                                                                    .when(is_matched, |d| {
                                                                        d.child(
                                                                            div()
                                                                                .size(px(6.0))
                                                                                .flex_shrink_0()
                                                                                .rounded_full()
                                                                                .bg(c(
                                                                                    theme::SUCCESS_FG,
                                                                                )),
                                                                        )
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .flex_shrink_0()
                                                            // Compact Monitor Pill
                                                            .child(
                                                                div()
                                                                    .h(px(27.0))
                                                                    .px(px(9.0))
                                                                    .rounded(px(8.0))
                                                                    .bg(c(theme::BG_SURFACE))
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(6.0))
                                                                    .when(!rule.enabled, |d| {
                                                                        d.opacity(0.5)
                                                                    })
                                                                    .child(icon_svg(
                                                                        "icons/monitor.svg",
                                                                        16.0,
                                                                        theme::FG_MUTED,
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(13.0))
                                                                            .line_height(px(16.0))
                                                                            .pb(px(3.0))
                                                                            .text_color(c(
                                                                                theme::FG_TERTIARY,
                                                                            ))
                                                                            .child(mon_short),
                                                                    ),
                                                            )
                                                            // Quick Delete Rule button
                                                            .child(self.make_icon_btn(
                                                                format!("rdel-{}", rule.id),
                                                                30.0,
                                                                "icons/trash.svg",
                                                                16.5,
                                                                theme::FG_MUTED,
                                                                true,
                                                                true,
                                                                false,
                                                                Some(s.tip_delete_rule),
                                                                move |this, _, cx| {
                                                                    this.dismiss_popups();
                                                                    if this
                                                                        .selected_rule_id
                                                                        .as_deref()
                                                                        == Some(rid_del.as_str())
                                                                    {
                                                                        this.selected_rule_id = None;
                                                                        this.drawer_anim = 0.0;
                                                                        this.drawer_target = 0.0;
                                                                    }
                                                                    this.config
                                                                        .rules
                                                                        .retain(|r| r.id != rid_del);
                                                                    this.save_config(true, cx);
                                                                },
                                                                cx,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .id(SharedString::from(format!(
                                                                        "ropen-{}",
                                                                        rule.id
                                                                    )))
                                                                    .size(px(26.0))
                                                                    .flex_shrink_0()
                                                                    .rounded(px(7.0))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .pl(px(h_card * 3.0))
                                                                    .tooltip(yds_tooltip(
                                                                        s.tip_open_rule_drawer,
                                                                    ))
                                                                    .child(icon_svg_rgba(
                                                                        "icons/chevron-right.svg",
                                                                        17.0,
                                                                        chev_col,
                                                                    )),
                                                            ),
                                                    ),
                                            )
                                            // Bound Presets Mini-Rows (each preset + its hotkey on its own line)
                                            .when(!rule.bindings.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .pl(px(if can_reorder_rules { 69.0 } else { 46.0 }))
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(4.0))
                                                        .when(!rule.enabled, |d| d.opacity(0.5))
                                                        .children(rule.bindings.iter().enumerate().map(
                                                        |(idx, binding)| {
                                                            let preset_name = self
                                                                .config
                                                                .find_preset(&binding.preset_id)
                                                                .map(|p| p.name.clone())
                                                                .unwrap_or_else(|| "—".to_string());
                                                            let binding_active = active_pid_for_rule
                                                                == Some(binding.preset_id.as_str());
                                                            let hk_text = binding
                                                                .hotkey
                                                                .as_ref()
                                                                .map(|h| h.display_string());

                                                            div()
                                                                .h(px(28.0))
                                                                .px(px(8.0))
                                                                .rounded(px(8.0))
                                                                .bg(c(theme::BG_SURFACE))
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .gap(px(8.0))
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(8.0))
                                                                        .flex_1()
                                                                        .overflow_hidden()
                                                                        .child(
                                                                            div()
                                                                                .size(px(20.0))
                                                                                .flex_shrink_0()
                                                                                .rounded_full()
                                                                                .bg(if binding_active {
                                                                                    ca(
                                                                                        theme::SUCCESS_FG,
                                                                                        0.20,
                                                                                    )
                                                                                } else {
                                                                                    c(theme::BG_ELEV)
                                                                                })
                                                                                .flex()
                                                                                .items_center()
                                                                                .justify_center()
                                                                                .child(
                                                                                    div()
                                                                                        .font_family("Consolas")
                                                                                        .text_size(px(11.5))
                                                                                        .line_height(px(12.0))
                                                                                        .font_weight(
                                                                                            FontWeight::SEMIBOLD,
                                                                                        )
                                                                                        .text_color(if binding_active {
                                                                                            c(theme::SUCCESS_FG)
                                                                                        } else {
                                                                                            c(theme::FG_MUTED)
                                                                                        })
                                                                                        .child(format!(
                                                                                            "{}",
                                                                                            idx + 1
                                                                                        )),
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_size(px(13.0))
                                                                                .line_height(px(16.0))
                                                                                .pb(px(2.0))
                                                                                .text_color(if binding_active {
                                                                                    c(theme::FG_PRIMARY)
                                                                                } else {
                                                                                    c(theme::FG_SECONDARY)
                                                                                })
                                                                                .truncate()
                                                                                .child(preset_name),
                                                                        ),
                                                                )
                                                                .child(match hk_text {
                                                                    Some(hk) => div()
                                                                        .px(px(7.0))
                                                                        .py(px(1.0))
                                                                        .rounded(px(6.0))
                                                                        .flex_shrink_0()
                                                                        .bg(c(theme::BG_ELEV))
                                                                        .font_family("Consolas")
                                                                        .text_xs()
                                                                        .text_color(c(
                                                                            theme::FG_PRIMARY,
                                                                        ))
                                                                        .child(hk)
                                                                        .into_any_element(),
                                                                    None => div()
                                                                        .px(px(4.0))
                                                                        .flex_shrink_0()
                                                                        .font_family("Consolas")
                                                                        .text_xs()
                                                                        .text_color(c(
                                                                            theme::FG_FAINT,
                                                                        ))
                                                                        .child("—")
                                                                        .into_any_element(),
                                                                })
                                                        },
                                                    )),
                                                )
                                            })
                                    })
                                    .collect::<Vec<_>>()
                                    }),
                            ),
                    )
                    .child(self.make_scrollbar(ScrollId::Rules, cx)),
            )
            .into_any_element()
    }

    /// Slide-over YeezyDS Process Detail Drawer (opens when clicking a process row; click outside dismisses).
    fn render_rule_drawer_overlay(&self, rule_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let Some(rule) = self.config.rules.iter().find(|r| r.id == rule_id).cloned() else {
            return div().into_any_element();
        };

        let active_pid_for_rule: Option<&str> = match &self.snapshot.mode {
            ActiveMode::AutoRule {
                rule_id: active_rid,
                preset_id,
                ..
            } if active_rid == &rule.id => Some(preset_id.as_str()),
            _ => None,
        };
        let is_editing =
            self.editing_field.as_ref() == Some(&EditField::RuleProcess(rule.id.clone()));
        let mon_label = s.monitor_target_label(&rule.monitor);
        let proc_icon = self
            .icon_cache
            .borrow_mut()
            .get_icon(&rule.process_name, rule.exe_path.as_deref());
        let can_remove_binding = rule.bindings.len() > 1;

        let rid_edit = rule.id.clone();
        let proc_init = rule.process_name.clone();
        let rid_replace = rule.id.clone();
        let rid_del = rule.id.clone();
        let rid_en = rule.id.clone();
        let rid_auto = rule.id.clone();
        let rid_add_bind = rule.id.clone();

        let t = self.drawer_anim.clamp(0.0, 1.0);
        let slide_mr = -420.0 * (1.0 - t);

        div()
            .id("rule-drawer-backdrop")
            .absolute()
            .top(px(32.0))
            .left_0()
            .right_0()
            .bottom_0()
            .overflow_hidden()
            .occlude()
            .bg(ca(0x000000, 0.52 * t))
            .flex()
            .justify_end()
            .p(px(12.0))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.close_rule_drawer(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.close_rule_drawer(window, cx);
                }),
            )
            .child(
                div()
                    .id("rule-drawer-panel")
                    .w(px(396.0))
                    .h_full()
                    .mr(px(slide_mr))
                    .opacity(0.35 + 0.65 * t)
                    .rounded(px(22.0))
                    .bg(c(theme::BG_SURFACE))
                    .border_1()
                    .border_color(ca(0xFFFFFF, 0.08))
                    .shadow_lg()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let mut dirty = false;
                            if this.editing_field.is_some() {
                                this.commit_edit(cx);
                                dirty = true;
                            }
                            if this.recording_hotkey.is_some() {
                                this.recording_hotkey = None;
                                dirty = true;
                            }
                            if this.open_combo.is_some() {
                                this.open_combo = None;
                                dirty = true;
                            }
                            if dirty {
                                cx.notify();
                            }
                        }),
                    )
                    // Drawer Header: Process Icon + Inline Editable Name + Replace / Delete / Close
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(process_icon_view(proc_icon, 26.0))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .overflow_hidden()
                                    .child({
                                        let (h_dp, _) = self.btn_anim("dr-proc-edit");
                                        let bg_dp = if is_editing {
                                            c(theme::BG_ELEV_HOVER)
                                        } else {
                                            lerp_rgba(c(theme::BG_PAGE), c(theme::BG_ELEV), h_dp)
                                        };
                                        let rim_dp = if is_editing {
                                            c(theme::BRAND_BLUE)
                                        } else {
                                            lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.14), h_dp)
                                        };
                                        let pen_dp = if is_editing {
                                            c(theme::BRAND_BLUE_LIGHT)
                                        } else {
                                            lerp_rgba(
                                                c(theme::FG_MUTED),
                                                c(theme::FG_SECONDARY),
                                                h_dp,
                                            )
                                        };
                                        div()
                                            .id("dr-proc-edit")
                                            .h(px(32.0))
                                            .px(px(9.0))
                                            .rounded(px(10.0))
                                            .bg(bg_dp)
                                            .border_1()
                                            .border_color(rim_dp)
                                            .cursor(CursorStyle::IBeam)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .overflow_hidden()
                                            .tooltip(yds_tooltip(s.tip_rename_process))
                                            .on_hover(cx.listener(|this, &hovered, window, cx| {
                                                this.set_btn_hover(
                                                    "dr-proc-edit",
                                                    hovered,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this, ev: &MouseDownEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        this.focus_or_select_edit(
                                                            EditField::RuleProcess(rid_edit.clone()),
                                                            proc_init.clone(),
                                                            false,
                                                            ev,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            )
                                            .child(if is_editing {
                                                div()
                                                    .flex_1()
                                                    .h_full()
                                                    .overflow_hidden()
                                                    .child(render_active_text_canvas(
                                                        &self.edit_state,
                                                        TextInputStyle {
                                                            font_family: "Segoe UI",
                                                            font_size: 14.0,
                                                            weight: FontWeight::SEMIBOLD,
                                                            color: theme::FG_PRIMARY,
                                                            align_right: false,
                                                            optical_y_lift: 1.5,
                                                        },
                                                        Rc::clone(&self.active_text_layout),
                                                    ))
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .flex_1()
                                                    .text_sm()
                                                    .line_height(px(17.0))
                                                    .pb(px(2.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c(theme::FG_PRIMARY))
                                                    .truncate()
                                                    .child(rule.process_name.clone())
                                                    .into_any_element()
                                            })
                                            .child(icon_svg_rgba("icons/edit.svg", 16.5, pen_dp))
                                    })
                                    .when_some(rule.exe_path.clone(), |d, path_str| {
                                        let tip_path = path_str.clone();
                                        d.child(
                                            div()
                                                .id("dr-exe-path")
                                                .px(px(3.0))
                                                .text_xs()
                                                .text_color(c(theme::FG_FAINT))
                                                .truncate()
                                                .tooltip(yds_tooltip(tip_path))
                                                .child(path_str),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .child(self.make_icon_btn(
                                        "dr-replace",
                                        32.0,
                                        "icons/search.svg",
                                        16.5,
                                        theme::FG_SECONDARY,
                                        false,
                                        false,
                                        false,
                                        Some(s.tip_replace_process),
                                        move |this, window, cx| {
                                            this.open_process_picker(
                                                PickerMode::ReplaceRule(rid_replace.clone()),
                                                window,
                                                cx,
                                            );
                                        },
                                        cx,
                                    ))
                                    .child(self.make_icon_btn(
                                        "dr-delete",
                                        32.0,
                                        "icons/trash.svg",
                                        16.5,
                                        theme::DANGER_FG,
                                        true,
                                        false,
                                        false,
                                        Some(s.tip_delete_rule),
                                        move |this, _, cx| {
                                            this.dismiss_popups();
                                            this.recording_hotkey = None;
                                            this.editing_field = None;
                                            this.selecting_text = false;
                                            this.selected_rule_id = None;
                                            this.drawer_anim = 0.0;
                                            this.drawer_target = 0.0;
                                            this.config.rules.retain(|r| r.id != rid_del);
                                            this.save_config(true, cx);
                                        },
                                        cx,
                                    ))
                                    .child(self.make_icon_btn(
                                        "dr-close",
                                        32.0,
                                        "icons/x.svg",
                                        16.5,
                                        theme::FG_MUTED,
                                        false,
                                        false,
                                        false,
                                        Some(s.tip_close_drawer),
                                        |this, window, cx| {
                                            this.close_rule_drawer(window, cx);
                                        },
                                        cx,
                                    )),
                            ),
                    )
                    // Divider
                    .child(div().h(px(1.0)).w_full().flex_shrink_0().bg(c(theme::BG_ELEV)))
                    // Scrollable Drawer Settings Body
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .overflow_hidden()
                            .child(
                                div()
                                    .id("scroll-rule-drawer")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.rule_drawer_scroll)
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .w_full()
                                            .min_h_full()
                                            .flex_shrink_0()
                                            .pr(px(10.0))
                                            .pb(px(4.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(10.0))
                                            .on_scroll(cx.listener(
                                                |this, ev: &ScrollEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    this.handle_smooth_wheel(
                                                        ScrollId::RuleDrawer,
                                                        ev,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            // Behavior Toggles Card
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_shrink_0()
                                                    .gap(px(10.0))
                                                    .p(px(12.0))
                                                    .rounded(px(14.0))
                                                    .bg(c(theme::BG_PAGE))
                                                    .child(self.make_toggle_row(
                                                        "dr-sw-en",
                                                        s.rules_rule_active,
                                                        rule.enabled,
                                                        None,
                                                        move |this, window, cx| {
                                                            let mut nv = None;
                                                            if let Some(r) = this
                                                                .config
                                                                .rules
                                                                .iter_mut()
                                                                .find(|r| r.id == rid_en)
                                                            {
                                                                r.enabled = !r.enabled;
                                                                nv = Some(r.enabled);
                                                            }
                                                            if let Some(v) = nv {
                                                                this.trigger_switch_anim(
                                                                    "dr-sw-en", v, window, cx,
                                                                );
                                                            }
                                                            this.save_config(false, cx);
                                                        },
                                                        cx,
                                                    ))
                                                    .child(self.make_toggle_row(
                                                        "dr-sw-auto",
                                                        s.rules_auto_apply,
                                                        rule.auto_apply,
                                                        Some(s.tip_rule_auto_apply),
                                                        move |this, window, cx| {
                                                            let mut nv = None;
                                                            if let Some(r) = this
                                                                .config
                                                                .rules
                                                                .iter_mut()
                                                                .find(|r| r.id == rid_auto)
                                                            {
                                                                r.auto_apply = !r.auto_apply;
                                                                nv = Some(r.auto_apply);
                                                            }
                                                            if let Some(v) = nv {
                                                                this.trigger_switch_anim(
                                                                    "dr-sw-auto", v, window, cx,
                                                                );
                                                            }
                                                            this.save_config(false, cx);
                                                        },
                                                        cx,
                                                    )),
                                            )
                                            // Monitor Card
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_shrink_0()
                                                    .p(px(12.0))
                                                    .rounded(px(14.0))
                                                    .bg(c(theme::BG_PAGE))
                                                    .child(self.make_labeled_select(
                                                        s.rules_monitor_label,
                                                        None,
                                                        self.make_combo(
                                                            ComboId::RuleMonitor(rule.id.clone()),
                                                            mon_label,
                                                            cx,
                                                        ),
                                                        cx,
                                                    )),
                                            )
                                            // Bound Presets & Per-Process Hotkeys Card
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_shrink_0()
                                                    .gap(px(8.0))
                                                    .p(px(12.0))
                                                    .rounded(px(14.0))
                                                    .bg(c(theme::BG_PAGE))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(8.0))
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(7.0))
                                                                    .child(icon_svg(
                                                                        "icons/sliders.svg",
                                                                        17.0,
                                                                        theme::BRAND_BLUE_LIGHT,
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(13.0))
                                                                            .line_height(px(16.0))
                                                                            .pb(px(3.5))
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(c(
                                                                                theme::FG_PRIMARY,
                                                                            ))
                                                                            .child(
                                                                                s.rules_presets_section,
                                                                            ),
                                                                    ),
                                                            )
                                                            .when(!self.config.presets.is_empty(), |d| {
                                                                d.child(self.make_button(
                                                                    "dr-add-bind",
                                                                    s.rules_add_preset,
                                                                    Some("icons/plus.svg"),
                                                                    BtnVariant::Secondary,
                                                                    Some(s.tip_add_binding),
                                                                    move |this, _, cx| {
                                                                        this.add_binding_to_rule(
                                                                            &rid_add_bind,
                                                                            cx,
                                                                        );
                                                                    },
                                                                    cx,
                                                                ))
                                                            }),
                                                    )
                                                    .when(
                                                        rule.bindings.is_empty()
                                                            && self.config.presets.is_empty(),
                                                        |d| {
                                                            d.child(
                                                                div()
                                                                    .py(px(6.0))
                                                                    .text_xs()
                                                                    .text_color(c(theme::FG_MUTED))
                                                                    .child(s.rules_no_presets_hint),
                                                            )
                                                        },
                                                    )
                                                    .children({
                                                        let total_bindings = rule.bindings.len();
                                                        let can_reorder_binds = total_bindings > 1;
                                                        let active_drag = self
                                                            .reorder_drag
                                                            .as_ref()
                                                            .filter(|d| {
                                                                d.active
                                                                    && matches!(
                                                                        &d.scope,
                                                                        ReorderScope::RuleBindings(r)
                                                                            if r == &rule.id
                                                                    )
                                                            });
                                                        rule.bindings.iter().enumerate().map(
                                                        |(idx, binding)| {
                                                            let preset_name = self
                                                                .config
                                                                .find_preset(&binding.preset_id)
                                                                .map(|p| p.name.clone())
                                                                .unwrap_or_else(|| "—".to_string());
                                                            let binding_active = active_pid_for_rule
                                                                == Some(binding.preset_id.as_str());
                                                            let is_dragged = active_drag
                                                                .is_some_and(|d| {
                                                                    d.dragged_id == binding.id
                                                                });
                                                            let is_noop_drop =
                                                                active_drag.is_some_and(|d| {
                                                                    d.target_index == d.source_index
                                                                        || d.target_index
                                                                            == d.source_index + 1
                                                                });
                                                            let show_top_drop = !is_noop_drop
                                                                && active_drag.is_some_and(|d| {
                                                                    d.target_index == idx
                                                                });
                                                            let show_bot_drop = !is_noop_drop
                                                                && idx + 1 == total_bindings
                                                                && active_drag.is_some_and(|d| {
                                                                    d.target_index == total_bindings
                                                                });
                                                            let rid_rem = rule.id.clone();
                                                            let bid_rem = binding.id.clone();
                                                            let rid_drag = rule.id.clone();
                                                            let bid_drag = binding.id.clone();
                                                            let lbl_drag = preset_name.clone();
                                                            let b_key = format!("rbind-{}", binding.id);
                                                            let (h_b, _) = self.btn_anim(&b_key);
                                                            let k_b_hov = b_key.clone();
                                                            let bounds_map =
                                                                Rc::clone(&self.reorder_bounds);
                                                            let bounds_key = format!(
                                                                "bind:{}:{}",
                                                                rule.id, binding.id
                                                            );
                                                            let bg_b = lerp_rgba(
                                                                c(theme::BG_SURFACE),
                                                                c(0x181818),
                                                                h_b,
                                                            );
                                                            let rim_b = if is_dragged {
                                                                ca(theme::BRAND_BLUE, 0.55)
                                                            } else {
                                                                lerp_rgba(
                                                                    ca(0x000000, 0.0),
                                                                    ca(0xFFFFFF, 0.10),
                                                                    h_b,
                                                                )
                                                            };
                                                            let grip_b = lerp_rgba(
                                                                ca(theme::FG_FAINT, 0.65),
                                                                c(theme::FG_TERTIARY),
                                                                h_b,
                                                            );

                                                            div()
                                                                .id(SharedString::from(b_key))
                                                                .relative()
                                                                .flex()
                                                                .flex_col()
                                                                .flex_shrink_0()
                                                                .gap(px(7.0))
                                                                .p(px(9.0))
                                                                .rounded(px(11.0))
                                                                .bg(bg_b)
                                                                .border_1()
                                                                .border_color(rim_b)
                                                                .when(is_dragged, |d| {
                                                                    d.opacity(0.32)
                                                                })
                                                                .when(can_reorder_binds, |d| {
                                                                    d.cursor(if active_drag.is_some() {
                                                                        CursorStyle::ClosedHand
                                                                    } else {
                                                                        CursorStyle::OpenHand
                                                                    })
                                                                })
                                                                .on_hover(cx.listener(
                                                                    move |this, &hovered, window, cx| {
                                                                        this.set_btn_hover(
                                                                            k_b_hov.clone(),
                                                                            hovered,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    cx.listener(
                                                                        move |this,
                                                                              ev: &MouseDownEvent,
                                                                              _,
                                                                              cx| {
                                                                            cx.stop_propagation();
                                                                            this.commit_edit(cx);
                                                                            this.dismiss_popups();
                                                                            this.recording_hotkey = None;
                                                                            if can_reorder_binds {
                                                                                this.start_reorder_drag(
                                                                                    ReorderScope::RuleBindings(
                                                                                        rid_drag.clone(),
                                                                                    ),
                                                                                    bid_drag.clone(),
                                                                                    lbl_drag.clone(),
                                                                                    None,
                                                                                    idx,
                                                                                    ev.position,
                                                                                );
                                                                            }
                                                                        },
                                                                    ),
                                                                )
                                                                .child(
                                                                    canvas(
                                                                        move |bounds, _, _| {
                                                                            bounds_map
                                                                                .borrow_mut()
                                                                                .insert(
                                                                                    bounds_key
                                                                                        .clone(),
                                                                                    bounds,
                                                                                );
                                                                        },
                                                                        |_, _, _, _| {},
                                                                    )
                                                                    .absolute()
                                                                    .inset_0(),
                                                                )
                                                                .when(show_top_drop, |d| {
                                                                    d.child(render_drop_line(
                                                                        if idx == 0 {
                                                                            -1.5
                                                                        } else {
                                                                            -5.5
                                                                        },
                                                                        true,
                                                                    ))
                                                                })
                                                                .when(show_bot_drop, |d| {
                                                                    d.child(render_drop_line(
                                                                        -5.5, false,
                                                                    ))
                                                                })
                                                                // Line 1: Grip + Index badge + Preset Selector + Remove button
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(6.0))
                                                                        .when(
                                                                            can_reorder_binds,
                                                                            |d| {
                                                                                d.child(
                                                                                    icon_svg_rgba(
                                                                                        "icons/grip.svg",
                                                                                        14.0,
                                                                                        grip_b,
                                                                                    ),
                                                                                )
                                                                            },
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .size(px(22.0))
                                                                                .flex_shrink_0()
                                                                                .rounded_full()
                                                                                .bg(if binding_active {
                                                                                    ca(
                                                                                        theme::SUCCESS_FG,
                                                                                        0.20,
                                                                                    )
                                                                                } else {
                                                                                    c(theme::BG_ELEV)
                                                                                })
                                                                                .flex()
                                                                                .items_center()
                                                                                .justify_center()
                                                                                .child(
                                                                                    div()
                                                                                        .font_family("Consolas")
                                                                                        .text_size(px(12.0))
                                                                                        .line_height(px(13.0))
                                                                                        .font_weight(
                                                                                            FontWeight::SEMIBOLD,
                                                                                        )
                                                                                        .text_color(if binding_active {
                                                                                            c(theme::SUCCESS_FG)
                                                                                        } else {
                                                                                            c(theme::FG_MUTED)
                                                                                        })
                                                                                        .child(format!(
                                                                                            "{}",
                                                                                            idx + 1
                                                                                        )),
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            div().flex_1().child(
                                                                                self.make_combo(
                                                                                    ComboId::RuleBindingPreset {
                                                                                        rule_id: rule
                                                                                            .id
                                                                                            .clone(),
                                                                                        binding_id: binding
                                                                                            .id
                                                                                            .clone(),
                                                                                    },
                                                                                    preset_name,
                                                                                    cx,
                                                                                ),
                                                                            ),
                                                                        )
                                                                        .when(
                                                                            can_remove_binding,
                                                                            |d| {
                                                                                d.child(self.make_icon_btn(
                                                                                    format!("bdel-{}", binding.id),
                                                                                    28.0,
                                                                                    "icons/x.svg",
                                                                                    16.0,
                                                                                    theme::FG_MUTED,
                                                                                    true,
                                                                                    true,
                                                                                    false,
                                                                                    Some(s.tip_remove_binding),
                                                                                    move |this, _, cx| {
                                                                                        this.dismiss_popups();
                                                                                        if let Some(r) = this
                                                                                            .config
                                                                                            .rules
                                                                                            .iter_mut()
                                                                                            .find(|r| r.id == rid_rem)
                                                                                        {
                                                                                            if r.bindings.len() > 1 {
                                                                                                r.bindings.retain(|b| {
                                                                                                    b.id != bid_rem
                                                                                                });
                                                                                            }
                                                                                        }
                                                                                        this.save_config(true, cx);
                                                                                    },
                                                                                    cx,
                                                                                ))
                                                                            },
                                                                        ),
                                                                )
                                                                // Line 2: Hotkey label + Per-(Process, Preset) Hotkey Recorder
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_between()
                                                                        .gap(px(8.0))
                                                                        .pl(px(29.0))
                                                                        .child(
                                                                            div()
                                                                                .flex()
                                                                                .items_center()
                                                                                .gap(px(6.0))
                                                                                .child(icon_svg(
                                                                                    "icons/keyboard.svg",
                                                                                    17.0,
                                                                                    theme::FG_MUTED,
                                                                                ))
                                                                                .child(
                                                                                    div()
                                                                                        .text_size(px(13.0))
                                                                                        .line_height(px(16.0))
                                                                                        .pb(px(3.0))
                                                                                        .text_color(
                                                                                            c(theme::FG_MUTED),
                                                                                        )
                                                                                        .child(
                                                                                            s.rules_hotkey_label,
                                                                                        ),
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            self.render_hotkey_recorder(
                                                                                HotkeySlot::RuleBinding {
                                                                                    rule_id: rule
                                                                                        .id
                                                                                        .clone(),
                                                                                    binding_id: binding
                                                                                        .id
                                                                                        .clone(),
                                                                                },
                                                                                binding
                                                                                    .hotkey
                                                                                    .as_ref(),
                                                                                122.0,
                                                                                Some(
                                                                                    s.tip_record_hotkey,
                                                                                ),
                                                                                cx,
                                                                            ),
                                                                        ),
                                                                )
                                                        },
                                                    )
                                                    .collect::<Vec<_>>()
                                                    }),
                                            ),
                                    ),
                            )
                            .child(self.make_scrollbar(ScrollId::RuleDrawer, cx)),
                    ),
            )
            .into_any_element()
    }

    // ========================================================================
    // TAB 3: Hotkeys (Global + Per-Process Preset Hotkeys + Global Preset Fallbacks)
    // ========================================================================

    fn render_hotkeys_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();

        let mut process_hotkey_rows: Vec<AnyElement> = Vec::new();
        for rule in &self.config.rules {
            let proc_icon = self
                .icon_cache
                .borrow_mut()
                .get_icon(&rule.process_name, rule.exe_path.as_deref());
            for b in &rule.bindings {
                let preset_name = self
                    .config
                    .find_preset(&b.preset_id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "—".to_string());
                let recorder = self.render_hotkey_recorder(
                    HotkeySlot::RuleBinding {
                        rule_id: rule.id.clone(),
                        binding_id: b.id.clone(),
                    },
                    b.hotkey.as_ref(),
                    124.0,
                    Some(s.tip_record_hotkey),
                    cx,
                );
                process_hotkey_rows.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .h(px(32.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .overflow_hidden()
                                .child(process_icon_view(proc_icon.clone(), 18.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .line_height(px(16.0))
                                        .pb(px(2.0))
                                        .text_color(c(theme::FG_SECONDARY))
                                        .truncate()
                                        .child(format!("{} → {preset_name}", rule.process_name)),
                                ),
                        )
                        .child(recorder)
                        .into_any_element(),
                );
            }
        }

        let mut preset_hotkey_rows: Vec<AnyElement> = Vec::new();
        for p in &self.config.presets {
            preset_hotkey_rows.push(self.hotkey_row(
                &p.name,
                HotkeySlot::Preset(p.id.clone()),
                p.hotkey.as_ref(),
                cx,
            ));
        }

        div()
            .relative()
            .flex_1()
            .overflow_hidden()
            .child(
                div()
                    .id("scroll-hotkeys")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.hotkeys_scroll)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .min_h_full()
                            .flex_shrink_0()
                            .pr(px(12.0))
                            .pb(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                cx.stop_propagation();
                                this.handle_smooth_wheel(ScrollId::Hotkeys, ev, window, cx);
                            }))
                            // Global commands
                            .child(
                        self.make_inner_card(
                            "hk-global",
                            s.hotkeys_global_section,
                            "icons/keyboard.svg",
                            None,
                            cx,
                        )
                            .child(self.hotkey_row(
                                s.hotkeys_toggle_master,
                                HotkeySlot::ToggleMaster,
                                self.config.hotkeys.toggle_master.as_ref(),
                                cx,
                            ))
                            .child(self.hotkey_row(
                                s.hotkeys_cycle_preset,
                                HotkeySlot::CyclePreset,
                                self.config.hotkeys.cycle_preset.as_ref(),
                                cx,
                            )),
                    )
                    // Per-process preset bindings hotkeys
                    .when(!process_hotkey_rows.is_empty(), |d| {
                        d.child(
                            self.make_inner_card(
                                "hk-proc",
                                s.hotkeys_process_section,
                                "icons/layers.svg",
                                None,
                                cx,
                            )
                                .children(process_hotkey_rows)
                                .child(
                                    div()
                                        .pt(px(2.0))
                                        .text_xs()
                                        .text_color(c(theme::FG_MUTED))
                                        .child(s.hotkeys_hint),
                                ),
                        )
                    })
                    // Optional global preset hotkeys (shown only when enabled in Settings and presets exist)
                    .when(
                        self.config.global_preset_hotkeys_enabled && !preset_hotkey_rows.is_empty(),
                        |d| {
                        d.child(
                            self.make_inner_card(
                                "hk-presets",
                                s.hotkeys_presets_section,
                                "icons/sliders.svg",
                                Some(s.tip_global_presets_hk_info),
                                cx,
                            )
                                .children(preset_hotkey_rows),
                        )
                    }),
                    ),
            )
            .child(self.make_scrollbar(ScrollId::Hotkeys, cx))
            .into_any_element()
    }

    fn hotkey_row(
        &self,
        label: &str,
        slot: HotkeySlot,
        spec: Option<&HotkeySpec>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.s();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .h(px(32.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(16.0))
                    .pb(px(2.0))
                    .text_color(c(theme::FG_SECONDARY))
                    .truncate()
                    .child(label.to_string()),
            )
            .child(self.render_hotkey_recorder(slot, spec, 130.0, Some(s.tip_record_hotkey), cx))
            .into_any_element()
    }

    fn render_hotkey_recorder(
        &self,
        slot: HotkeySlot,
        spec: Option<&HotkeySpec>,
        min_w: f32,
        tooltip: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.s();
        let recording = self.recording_hotkey.as_ref() == Some(&slot);
        let slot_click = slot.clone();
        let slot_clear = slot.clone();

        let text = if recording {
            s.hotkeys_press_keys.to_string()
        } else if let Some(hk) = spec {
            hk.display_string()
        } else {
            s.hotkeys_not_set.to_string()
        };

        let hk_key = format!("hk-{slot:?}");
        let (h, p) = self.btn_anim(&hk_key);
        let k_hov = hk_key.clone();
        let k_prs = hk_key.clone();
        let k_clk = hk_key.clone();
        let bg = if recording {
            lerp_rgba(c(theme::BG_ELEV_HOVER), c(0x1C1C1C), p)
        } else {
            lerp_rgba(lerp_rgba(c(theme::BG_ELEV), c(0x2C2C2C), h), c(0x181818), p)
        };
        let rim = if recording {
            c(theme::BRAND_BLUE)
        } else {
            lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.14), h * (1.0 - p * 0.4))
        };
        let inset_v = p * 1.2;
        let inset_h = p * 1.4;

        div()
            .flex()
            .items_center()
            .gap(px(5.0))
            .flex_shrink_0()
            .child(
                div()
                    .id(SharedString::from(hk_key))
                    .h(px(30.0))
                    .min_w(px(min_w))
                    .py(px(inset_v))
                    .px(px(inset_h))
                    .cursor(CursorStyle::PointingHand)
                    .when_some(tooltip, |d, tip| d.tooltip(yds_tooltip(tip)))
                    .on_hover(cx.listener(move |this, &hovered, window, cx| {
                        this.set_btn_hover(k_hov.clone(), hovered, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_btn_press(k_prs.clone(), true, window, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_btn_press(k_clk.clone(), false, window, cx);
                        this.commit_edit(cx);
                        this.dismiss_popups();
                        this.recording_hotkey = if recording {
                            None
                        } else {
                            Some(slot_click.clone())
                        };
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size_full()
                            .px(px((10.0 - inset_h).max(7.5)))
                            .rounded(px((9.0 - p * 0.8).max(7.5)))
                            .bg(bg)
                            .border_1()
                            .border_color(rim)
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family("Consolas")
                            .text_size(px(12.5))
                            .text_color(if recording {
                                c(theme::BRAND_BLUE_LIGHT)
                            } else if spec.is_some() {
                                c(theme::FG_PRIMARY)
                            } else {
                                c(theme::FG_MUTED)
                            })
                            .child(text),
                    ),
            )
            .when(spec.is_some() && !recording, |d| {
                d.child(self.make_icon_btn(
                    format!("hkx-{slot:?}"),
                    30.0,
                    "icons/x.svg",
                    16.0,
                    theme::FG_MUTED,
                    true,
                    false,
                    false,
                    Some(s.tip_clear_hotkey),
                    move |this, _, cx| {
                        this.assign_hotkey(slot_clear.clone(), None, cx);
                    },
                    cx,
                ))
            })
            .into_any_element()
    }

    // ========================================================================
    // TAB 4: Settings (YeezyDS Cards + ToggleRows + Selects + Sliders)
    // ========================================================================

    fn render_settings_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let lang = self.config.language;
        let lang_label = if lang == Language::Ru {
            "Русский"
        } else {
            "English"
        };

        let config_path_str = AppConfig::config_path().display().to_string();
        let config_path_tip = config_path_str.clone();
        let confirm_reset = self.confirm_reset_config;

        div()
            .relative()
            .flex_1()
            .overflow_hidden()
            .child(
                div()
                    .id("scroll-settings")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .min_h_full()
                            .flex_shrink_0()
                            .pr(px(12.0))
                            .pb(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                cx.stop_propagation();
                                this.handle_smooth_wheel(ScrollId::Settings, ev, window, cx);
                            }))
                            // Notifications Card
                            .child(
                        self.make_inner_card(
                            "set-osd",
                            s.settings_osd_section,
                            "icons/bell.svg",
                            Some(s.tip_osd_info),
                            cx,
                        )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(self.make_toggle_row(
                                        "sw-osd-en",
                                        s.settings_osd_enable,
                                        self.config.osd_enabled,
                                        None,
                                        |this, window, cx| {
                                            this.config.osd_enabled = !this.config.osd_enabled;
                                            let nv = this.config.osd_enabled;
                                            this.trigger_switch_anim("sw-osd-en", nv, window, cx);
                                            this.save_config(false, cx);
                                        },
                                        cx,
                                    ))
                                    .child(self.make_button(
                                        "btn-test-osd",
                                        s.settings_osd_test,
                                        Some("icons/bell.svg"),
                                        BtnVariant::TonalSoft,
                                        Some(s.tip_osd_test),
                                        |this, _, _| this.engine.test_osd(),
                                        cx,
                                    )),
                            )
                            .child(self.make_labeled_select(
                                s.settings_osd_position,
                                None,
                                self.make_combo(
                                    ComboId::OsdPosition,
                                    s.osd_position_label(self.config.osd_position, lang),
                                    cx,
                                ),
                                cx,
                            ))
                            .child(self.make_slider(
                                SliderId::OsdScalePercent,
                                None,
                                s.settings_osd_scale,
                                None,
                                format!("{}%", self.config.osd_scale_percent),
                                ((self.config.osd_scale_percent.saturating_sub(75)) as f32 / 175.0)
                                    .clamp(0.0, 1.0),
                                (25.0 / 175.0) as f32,
                                self.config.osd_scale_percent != 100,
                                None,
                                cx,
                            ))
                            .child(self.make_slider(
                                SliderId::OsdDurationMs,
                                None,
                                s.settings_osd_duration,
                                None,
                                format!("{:.1}s", self.config.osd_duration_ms as f32 / 1000.0),
                                (self.config.osd_duration_ms.saturating_sub(1000) as f32 / 4000.0)
                                    .clamp(0.0, 1.0),
                                (1200.0 / 4000.0) as f32,
                                self.config.osd_duration_ms != 2200,
                                None,
                                cx,
                            )),
                    )
                    // Engine Card
                    .child(
                        self.make_inner_card(
                            "set-eng",
                            s.settings_engine_section,
                            "icons/cpu.svg",
                            None,
                            cx,
                        )
                            .child({
                                let t_fade = self.fade_slider_anim.clamp(0.0, 1.0);
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .flex_shrink_0()
                                    .child(self.make_toggle_row(
                                        "sw-fade",
                                        s.settings_smooth_fade,
                                        self.config.smooth_transition,
                                        Some(s.tip_smooth_fade_info),
                                        |this, window, cx| {
                                            this.config.smooth_transition =
                                                !this.config.smooth_transition;
                                            let nv = this.config.smooth_transition;
                                            this.trigger_switch_anim("sw-fade", nv, window, cx);
                                            this.save_config(false, cx);
                                        },
                                        cx,
                                    ))
                                    .when(t_fade > 0.003, |d| {
                                        d.child(
                                            div()
                                                .w_full()
                                                .flex_shrink_0()
                                                .overflow_hidden()
                                                .h(px(36.0 * t_fade))
                                                .opacity(t_fade.powf(0.8))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .flex_shrink_0()
                                                        .mt(px(-6.0 * (1.0 - t_fade)))
                                                        .pt(px(10.0))
                                                        .child(self.make_slider(
                                                            SliderId::TransitionMs,
                                                            None,
                                                            s.settings_fade_duration,
                                                            None,
                                                            format!("{}ms", self.config.transition_ms),
                                                            (self
                                                                .config
                                                                .transition_ms
                                                                .saturating_sub(40)
                                                                as f32
                                                                / 460.0)
                                                                .clamp(0.0, 1.0),
                                                            (120.0 / 460.0) as f32,
                                                            self.config.transition_ms != 160,
                                                            None,
                                                            cx,
                                                        )),
                                                ),
                                        )
                                    })
                            })
                            .child(self.make_toggle_row(
                                "sw-guard",
                                s.settings_gamma_guard,
                                self.config.gamma_guard_enabled,
                                Some(s.tip_gamma_guard_info),
                                |this, window, cx| {
                                    this.config.gamma_guard_enabled =
                                        !this.config.gamma_guard_enabled;
                                    let nv = this.config.gamma_guard_enabled;
                                    this.trigger_switch_anim("sw-guard", nv, window, cx);
                                    this.save_config(false, cx);
                                },
                                cx,
                            ))
                            .child(self.make_labeled_select(
                                s.settings_default_monitor,
                                Some(("inf-def-mon", s.tip_default_monitor_info)),
                                self.make_combo(
                                    ComboId::DefaultMonitor,
                                    s.monitor_target_label(&self.config.default_monitor),
                                    cx,
                                ),
                                cx,
                            )),
                    )
                    // System Card
                    .child(
                        self.make_inner_card(
                            "set-sys",
                            s.settings_system_section,
                            "icons/settings.svg",
                            None,
                            cx,
                        )
                            .child(self.make_labeled_select(
                                s.settings_language,
                                None,
                                self.make_combo(ComboId::Language, lang_label, cx),
                                cx,
                            ))
                            .child(self.make_toggle_row(
                                "sw-close-tray",
                                s.settings_minimize_close,
                                self.config.minimize_to_tray_on_close,
                                None,
                                |this, window, cx| {
                                    this.config.minimize_to_tray_on_close =
                                        !this.config.minimize_to_tray_on_close;
                                    let nv = this.config.minimize_to_tray_on_close;
                                    this.trigger_switch_anim("sw-close-tray", nv, window, cx);
                                    this.save_config(false, cx);
                                },
                                cx,
                            ))
                            .child(self.make_toggle_row(
                                "sw-start-min",
                                s.settings_start_minimized,
                                self.config.start_minimized,
                                None,
                                |this, window, cx| {
                                    this.config.start_minimized = !this.config.start_minimized;
                                    let nv = this.config.start_minimized;
                                    this.trigger_switch_anim("sw-start-min", nv, window, cx);
                                    this.save_config(false, cx);
                                },
                                cx,
                            ))
                            .child(self.make_toggle_row(
                                "sw-startup",
                                s.settings_launch_startup,
                                self.config.launch_on_startup,
                                None,
                                |this, window, cx| {
                                    this.config.launch_on_startup =
                                        !this.config.launch_on_startup;
                                    let nv = this.config.launch_on_startup;
                                    this.trigger_switch_anim("sw-startup", nv, window, cx);
                                    std::thread::spawn(move || set_launch_on_startup(nv));
                                    this.save_config(false, cx);
                                },
                                cx,
                            ))
                            .child(self.make_toggle_row(
                                "sw-global-preset-hk",
                                s.settings_global_preset_hotkeys,
                                self.config.global_preset_hotkeys_enabled,
                                Some(s.tip_global_presets_hk_info),
                                |this, window, cx| {
                                    this.config.global_preset_hotkeys_enabled =
                                        !this.config.global_preset_hotkeys_enabled;
                                    let nv = this.config.global_preset_hotkeys_enabled;
                                    this.trigger_switch_anim(
                                        "sw-global-preset-hk",
                                        nv,
                                        window,
                                        cx,
                                    );
                                    if !nv
                                        && matches!(
                                            this.recording_hotkey,
                                            Some(HotkeySlot::Preset(_))
                                        )
                                    {
                                        this.recording_hotkey = None;
                                    }
                                    this.save_config(true, cx);
                                },
                                cx,
                            )),
                    )
                    // Configuration Card (Path + Open Folder + Move + Reset)
                    .child(
                        self.make_inner_card(
                            "set-cfg",
                            s.settings_config_section,
                            "icons/folder.svg",
                            Some(s.tip_config_info),
                            cx,
                        )
                            .child(
                                div()
                                    .id("cfg-path-box")
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(9.0))
                                    .bg(c(theme::BG_SURFACE))
                                    .font_family("Consolas")
                                    .text_xs()
                                    .text_color(c(theme::FG_TERTIARY))
                                    .truncate()
                                    .tooltip(yds_tooltip(config_path_tip))
                                    .child(config_path_str),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(self.make_button(
                                                "btn-cfg-open",
                                                s.settings_config_open,
                                                Some("icons/folder.svg"),
                                                BtnVariant::Secondary,
                                                Some(s.tip_open_config),
                                                |_, _, _| open_config_folder(),
                                                cx,
                                            ))
                                            .child(self.make_button(
                                                "btn-cfg-move",
                                                s.settings_config_move,
                                                Some("icons/folder-move.svg"),
                                                BtnVariant::Secondary,
                                                Some(s.tip_move_config),
                                                |this, _, cx| {
                                                    this.confirm_reset_config = false;
                                                    let prompt_label =
                                                        this.s().settings_config_move_prompt;
                                                    let rx = cx.prompt_for_paths(
                                                        PathPromptOptions {
                                                            files: false,
                                                            directories: true,
                                                            multiple: false,
                                                            prompt: Some(prompt_label.into()),
                                                        },
                                                    );
                                                    cx.spawn(async move |this, cx| {
                                                        if let Ok(Ok(Some(paths))) = rx.await {
                                                            if let Some(dir) =
                                                                paths.into_iter().next()
                                                            {
                                                                let _ = this.update(
                                                                    cx,
                                                                    |view, cx| {
                                                                        if let Err(err) = view
                                                                            .config
                                                                            .move_config_to_dir(
                                                                                &dir,
                                                                            )
                                                                        {
                                                                            log::error!(
                                                                                "Failed to move config: {err}"
                                                                            );
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                );
                                                            }
                                                        }
                                                    })
                                                    .detach();
                                                },
                                                cx,
                                            )),
                                    )
                                    .child(self.make_button(
                                        "btn-cfg-reset",
                                        if confirm_reset {
                                            s.settings_config_reset_confirm
                                        } else {
                                            s.settings_config_reset
                                        },
                                        Some("icons/rotate-ccw.svg"),
                                        if confirm_reset {
                                            BtnVariant::Danger
                                        } else {
                                            BtnVariant::DangerSoft
                                        },
                                        Some(if confirm_reset {
                                            s.tip_reset_config_confirm
                                        } else {
                                            s.tip_reset_config
                                        }),
                                        |this, _, cx| {
                                            if !this.confirm_reset_config {
                                                this.confirm_reset_config = true;
                                                cx.notify();
                                                return;
                                            }
                                            this.confirm_reset_config = false;
                                            this.editing_field = None;
                                            this.selecting_text = false;
                                            this.recording_hotkey = None;
                                            this.selected_rule_id = None;
                                            this.drawer_anim = 0.0;
                                            this.drawer_target = 0.0;
                                            this.dismiss_popups();
                                            set_launch_on_startup(false);
                                            let fresh = this.engine.reset_config_to_defaults();
                                            this.selected_preset_id = fresh
                                                .presets
                                                .first()
                                                .map(|p| p.id.clone())
                                                .unwrap_or_default();
                                            this.show_rgb_channels = fresh.ui_show_rgb_channels;
                                            this.show_lut_curve = fresh.ui_show_lut_curve;
                                            this.rgb_anim =
                                                if fresh.ui_show_rgb_channels { 1.0 } else { 0.0 };
                                            this.lut_anim =
                                                if fresh.ui_show_lut_curve { 1.0 } else { 0.0 };
                                            this.fade_slider_anim =
                                                if fresh.smooth_transition { 1.0 } else { 0.0 };
                                            this.config = fresh;
                                            this.snapshot = this.engine.snapshot();
                                            cx.notify();
                                        },
                                        cx,
                                    )),
                            ),
                    )
                    // Hardware Card
                    .child(
                        self.make_inner_card(
                            "set-hw",
                            s.settings_hardware_section,
                            "icons/monitor.svg",
                            None,
                            cx,
                        )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::FG_TERTIARY))
                                            .child(format!(
                                                "{}: {}",
                                                s.status_gpu_backend,
                                                self.snapshot.gpu_info.label()
                                            )),
                                    )
                                    .child(self.make_button(
                                        "btn-ref-mon",
                                        s.settings_refresh_monitors,
                                        Some("icons/refresh.svg"),
                                        BtnVariant::Secondary,
                                        Some(s.tip_refresh_monitors),
                                        |this, _, cx| {
                                            this.engine.refresh_monitors();
                                            this.snapshot = this.engine.snapshot();
                                            cx.notify();
                                        },
                                        cx,
                                    )),
                            )
                            .children(self.snapshot.monitors.iter().map(|m| {
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(9.0))
                                    .bg(c(theme::BG_SURFACE))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::FG_SECONDARY))
                                            .child(m.display_label()),
                                    )
                                    .when(m.is_primary, |d| {
                                        d.child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(c(theme::BRAND_BLUE_DEEP))
                                                .text_xs()
                                                .text_color(c(theme::BRAND_BLUE_SOFT))
                                                .child(s.settings_primary_tag),
                                        )
                                    })
                            })),
                    ),
                    ),
            )
            .child(self.make_scrollbar(ScrollId::Settings, cx))
            .into_any_element()
    }

    // ========================================================================
    // Floating Overlays (YeezyDS Select Menu, RMB Context Menu, Modal)
    // ========================================================================

    fn build_combo_options(&self, combo_id: &ComboId) -> Vec<ComboOption> {
        let s = self.s();
        let lang = self.config.language;

        match combo_id {
            ComboId::RuleBindingPreset {
                rule_id,
                binding_id,
            } => {
                let current_pid = self
                    .config
                    .rules
                    .iter()
                    .find(|r| &r.id == rule_id)
                    .and_then(|r| r.bindings.iter().find(|b| &b.id == binding_id))
                    .map(|b| b.preset_id.clone())
                    .unwrap_or_default();
                self.config
                    .presets
                    .iter()
                    .map(|p| {
                        let rid = rule_id.clone();
                        let bid = binding_id.clone();
                        let pid = p.id.clone();
                        ComboOption {
                            label: p.name.clone(),
                            selected: p.id == current_pid,
                            on_select: Box::new(move |this, cx| {
                                if let Some(r) = this.config.rules.iter_mut().find(|r| r.id == rid)
                                {
                                    if let Some(b) = r.bindings.iter_mut().find(|b| b.id == bid) {
                                        b.preset_id = pid.clone();
                                    }
                                }
                                this.save_config(false, cx);
                            }),
                        }
                    })
                    .collect()
            }
            ComboId::RuleMonitor(rule_id) => {
                let current = self
                    .config
                    .rules
                    .iter()
                    .find(|r| &r.id == rule_id)
                    .map(|r| r.monitor.clone())
                    .unwrap_or_default();
                let mut targets = vec![MonitorTarget::Auto, MonitorTarget::Primary, MonitorTarget::All];
                for m in &self.snapshot.monitors {
                    targets.push(MonitorTarget::Device(m.device_name.clone()));
                }
                targets
                    .into_iter()
                    .map(|t| {
                        let rid = rule_id.clone();
                        let t_clone = t.clone();
                        ComboOption {
                            label: s.monitor_target_label(&t),
                            selected: t == current,
                            on_select: Box::new(move |this, cx| {
                                if let Some(r) = this.config.rules.iter_mut().find(|r| r.id == rid)
                                {
                                    r.monitor = t_clone.clone();
                                }
                                this.save_config(false, cx);
                            }),
                        }
                    })
                    .collect()
            }
            ComboId::DefaultMonitor => {
                let current = self.config.default_monitor.clone();
                let mut targets = vec![MonitorTarget::Primary, MonitorTarget::All];
                for m in &self.snapshot.monitors {
                    targets.push(MonitorTarget::Device(m.device_name.clone()));
                }
                targets
                    .into_iter()
                    .map(|t| {
                        let t_clone = t.clone();
                        ComboOption {
                            label: s.monitor_target_label(&t),
                            selected: t == current,
                            on_select: Box::new(move |this, cx| {
                                this.config.default_monitor = t_clone.clone();
                                this.save_config(false, cx);
                            }),
                        }
                    })
                    .collect()
            }
            ComboId::OsdPosition => [
                OsdPosition::TopRight,
                OsdPosition::TopLeft,
                OsdPosition::BottomRight,
                OsdPosition::BottomLeft,
            ]
            .into_iter()
            .map(|pos| ComboOption {
                label: s.osd_position_label(pos, lang).to_string(),
                selected: self.config.osd_position == pos,
                on_select: Box::new(move |this, cx| {
                    this.config.osd_position = pos;
                    this.save_config(false, cx);
                }),
            })
            .collect(),
            ComboId::Language => [(Language::Ru, "Русский"), (Language::En, "English")]
                .into_iter()
                .map(|(l, lbl)| ComboOption {
                    label: lbl.to_string(),
                    selected: self.config.language == l,
                    on_select: Box::new(move |this, cx| {
                        this.config.language = l;
                        this.save_config(false, cx);
                    }),
                })
                .collect(),
        }
    }

    fn render_combo_popup(
        &self,
        combo_id: &ComboId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(anchor) = self.combo_bounds.borrow().get(combo_id).copied() else {
            return div().into_any_element();
        };
        let options = self.build_combo_options(combo_id);
        let item_h = 30.0_f32;
        let menu_h = (options.len() as f32 * item_h + 12.0).min(220.0);
        let menu_w = (anchor.size.width.to_f64() as f32).max(156.0);

        let win_sz = window.viewport_size();
        let win_w = win_sz.width.to_f64() as f32;
        let win_h = win_sz.height.to_f64() as f32;

        let mut x = anchor.origin.x.to_f64() as f32;
        if x + menu_w > win_w - 8.0 {
            x = (win_w - menu_w - 8.0).max(6.0);
        }
        let below_y = (anchor.origin.y + anchor.size.height).to_f64() as f32 + 5.0;
        let y = if below_y + menu_h > win_h - 8.0 {
            ((anchor.origin.y.to_f64() as f32) - menu_h - 5.0).max(6.0)
        } else {
            below_y
        };

        let t = self.popup_anim.clamp(0.0, 1.0);
        let anim_y = y - 6.0 * (1.0 - t);

        div()
            .id("combo-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_combo = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_combo = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("combo-popup-box")
                    .absolute()
                    .left(px(x))
                    .top(px(anim_y))
                    .opacity(t)
                    .w(px(menu_w))
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .occlude()
                    .p(px(5.0))
                    .rounded(px(12.0))
                    .bg(c(theme::BG_ELEV))
                    .border_1()
                    .border_color(ca(0xFFFFFF, 0.08))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(options.into_iter().enumerate().map(|(idx, opt)| {
                                let cb = opt.on_select;
                                let opt_key = format!("copt-{idx}");
                                let (h_opt, _) = self.btn_anim(&opt_key);
                                let k_opt = opt_key.clone();
                                let bg_opt = if opt.selected {
                                    lerp_rgba(ca(0xFFFFFF, 0.08), ca(0xFFFFFF, 0.13), h_opt)
                                } else {
                                    lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.09), h_opt)
                                };
                                let fg_opt = if opt.selected {
                                    c(theme::FG_PRIMARY)
                                } else {
                                    lerp_rgba(c(theme::FG_SECONDARY), c(theme::FG_PRIMARY), h_opt)
                                };
                                div()
                                    .id(SharedString::from(opt_key))
                                    .h(px(item_h))
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .bg(bg_opt)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .text_xs()
                                    .text_color(fg_opt)
                                    .on_hover(cx.listener(move |this, &hovered, window, cx| {
                                        this.set_btn_hover(k_opt.clone(), hovered, window, cx);
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_combo = None;
                                        (cb)(this, cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .line_height(px(16.0))
                                            .pb(px(2.0))
                                            .truncate()
                                            .child(opt.label),
                                    )
                                    .when(opt.selected, |d| {
                                        d.child(icon_svg("icons/check.svg", 16.0, theme::BRAND_BLUE_LIGHT))
                                    })
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_preset_context_menu(
        &self,
        menu: &PresetContextMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.s();
        let Some(preset) = self.config.find_preset(&menu.preset_id).cloned() else {
            return div().into_any_element();
        };

        let can_delete = true;

        let menu_w = 176.0_f32;
        let menu_h = 136.0_f32;
        let win_sz = window.viewport_size();
        let x = (menu.position.x.to_f64() as f32)
            .min((win_sz.width.to_f64() as f32 - menu_w - 8.0).max(6.0));
        let y = (menu.position.y.to_f64() as f32)
            .min((win_sz.height.to_f64() as f32 - menu_h - 8.0).max(6.0));

        let id_rename = preset.id.clone();
        let name_rename = preset.name.clone();
        let id_dup = preset.id.clone();
        let id_reset = preset.id.clone();
        let id_del = preset.id.clone();

        let t = self.popup_anim.clamp(0.0, 1.0);
        let anim_y = y - 6.0 * (1.0 - t);

        div()
            .id("rmb-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("rmb-popup")
                    .absolute()
                    .left(px(x))
                    .top(px(anim_y))
                    .opacity(t)
                    .w(px(menu_w))
                    .occlude()
                    .p(px(5.0))
                    .rounded(px(12.0))
                    .bg(c(theme::BG_ELEV))
                    .border_1()
                    .border_color(ca(0xFFFFFF, 0.08))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.make_context_menu_item(
                        "rmb-rename",
                        "icons/edit.svg",
                        s.presets_rename,
                        theme::FG_PRIMARY,
                        false,
                        move |this, window, cx| {
                            this.context_menu = None;
                            this.begin_edit(
                                EditField::PresetName(id_rename.clone()),
                                name_rename.clone(),
                                true,
                                window,
                                cx,
                            );
                        },
                        cx,
                    ))
                    .child(self.make_context_menu_item(
                        "rmb-dup",
                        "icons/copy.svg",
                        s.presets_duplicate,
                        theme::FG_PRIMARY,
                        false,
                        move |this, _, cx| {
                            this.context_menu = None;
                            this.duplicate_preset(&id_dup, cx);
                        },
                        cx,
                    ))
                    .child(self.make_context_menu_item(
                        "rmb-reset",
                        "icons/rotate-ccw.svg",
                        s.presets_reset,
                        theme::FG_PRIMARY,
                        false,
                        move |this, _, cx| {
                            this.context_menu = None;
                            if let Some(p) = this.config.find_preset_mut(&id_reset) {
                                p.reset_values();
                            }
                            this.save_config(false, cx);
                        },
                        cx,
                    ))
                    .child(div().my(px(2.0)).h(px(1.0)).w_full().bg(c(theme::BG_DIVIDER)))
                    .child(self.make_context_menu_item(
                        "rmb-del",
                        "icons/trash.svg",
                        s.presets_delete,
                        if can_delete {
                            theme::DANGER_FG
                        } else {
                            theme::FG_FAINT
                        },
                        !can_delete,
                        move |this, _, cx| {
                            if can_delete {
                                this.context_menu = None;
                                this.delete_preset(&id_del, cx);
                            }
                        },
                        cx,
                    )),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn make_context_menu_item(
        &self,
        id: &'static str,
        icon: &'static str,
        label: &str,
        color: u32,
        disabled: bool,
        on_click: impl Fn(&mut PrismAppView, &mut Window, &mut Context<PrismAppView>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (h, p) = if disabled {
            (0.0, 0.0)
        } else {
            self.btn_anim(id)
        };
        let bg = lerp_rgba(
            lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.09), h),
            ca(0xFFFFFF, 0.14),
            p,
        );
        div()
            .id(id)
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(bg)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .when(!disabled, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .on_hover(cx.listener(move |this, &hovered, window, cx| {
                        this.set_btn_hover(id, hovered, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_btn_press(id, true, window, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_btn_press(id, false, window, cx);
                        on_click(this, window, cx);
                    }))
            })
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(16.0))
                    .pb(px(3.5))
                    .text_color(c(color))
                    .child(label.to_string()),
            )
            .child(icon_svg(icon, 16.5, color))
            .into_any_element()
    }

    fn render_process_picker_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let filter_low = self.picker_filter.to_lowercase();
        let is_searching = self.editing_field == Some(EditField::PickerSearch);

        let replace_target_rule: Option<String> = match &self.picker_mode {
            PickerMode::AddNew => None,
            PickerMode::ReplaceRule(rid) => Some(rid.clone()),
        };
        let modal_title = if replace_target_rule.is_some() {
            s.rules_picker_replace_title
        } else {
            s.rules_picker_title
        };

        let filtered: Vec<RunningProcess> = self
            .running_processes
            .iter()
            .filter(|p| {
                if filter_low.is_empty() {
                    return true;
                }
                p.exe_name.to_lowercase().contains(&filter_low)
                    || p.window_title
                        .as_deref()
                        .map(|t| t.to_lowercase().contains(&filter_low))
                        .unwrap_or(false)
            })
            .cloned()
            .collect();

        let t = self.picker_anim.clamp(0.0, 1.0);

        div()
            .id("picker-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(ca(0x000000, 0.72 * t))
            .flex()
            .items_center()
            .justify_center()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.show_process_picker = false;
                    this.editing_field = None;
                    this.selecting_text = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("picker-dialog")
                    .w(px(540.0))
                    .h(px(420.0))
                    .mt(px(14.0 * (1.0 - t)))
                    .opacity(t)
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .rounded(px(20.0))
                    .bg(c(theme::BG_SURFACE))
                    .border_1()
                    .border_color(c(theme::BORDER_SUBTLE))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .p(px(18.0))
                    .gap(px(10.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if this.editing_field == Some(EditField::PickerSearch) {
                                this.commit_edit(cx);
                            }
                        }),
                    )
                    // Header
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(theme::FG_PRIMARY))
                                    .child(modal_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.0))
                                    .child(self.make_button(
                                        "pk-ref",
                                        s.rules_picker_refresh,
                                        Some("icons/refresh.svg"),
                                        BtnVariant::Secondary,
                                        Some(s.tip_picker_refresh),
                                        |this, _, cx| {
                                            this.icon_cache.borrow_mut().refresh_running_paths();
                                            this.running_processes = list_running_processes();
                                            cx.notify();
                                        },
                                        cx,
                                    ))
                                    .child(self.make_button(
                                        "pk-cls",
                                        s.rules_picker_close,
                                        Some("icons/x.svg"),
                                        BtnVariant::Secondary,
                                        None,
                                        |this, _, cx| {
                                            this.show_process_picker = false;
                                            this.editing_field = None;
                                            this.selecting_text = false;
                                            cx.notify();
                                        },
                                        cx,
                                    )),
                            ),
                    )
                    // YeezyDS pill-input Search Field (smooth hover highlight)
                    .child({
                        let (h_pk, _) = self.btn_anim("pk-search");
                        let bg_pk = if is_searching {
                            c(theme::BG_ELEV_HOVER)
                        } else {
                            lerp_rgba(c(theme::BG_ELEV), c(0x2B2B2B), h_pk)
                        };
                        let rim_pk = if is_searching {
                            c(theme::BRAND_BLUE)
                        } else {
                            lerp_rgba(ca(0x000000, 0.0), ca(0xFFFFFF, 0.14), h_pk)
                        };
                        let ic_pk = if is_searching {
                            c(theme::BRAND_BLUE_LIGHT)
                        } else {
                            lerp_rgba(c(theme::FG_MUTED), c(theme::FG_SECONDARY), h_pk)
                        };
                        div()
                            .id("pk-search")
                            .h(px(34.0))
                            .px(px(12.0))
                            .rounded(px(10.0))
                            .bg(bg_pk)
                            .border_1()
                            .border_color(rim_pk)
                            .cursor(CursorStyle::IBeam)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .on_hover(cx.listener(|this, &hovered, window, cx| {
                                this.set_btn_hover("pk-search", hovered, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let cur = this.picker_filter.clone();
                                    this.focus_or_select_edit(
                                        EditField::PickerSearch,
                                        cur,
                                        false,
                                        ev,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(icon_svg_rgba("icons/search.svg", 16.5, ic_pk))
                            .child(if is_searching {
                                div()
                                    .flex_1()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(render_active_text_canvas(
                                        &self.edit_state,
                                        TextInputStyle {
                                            font_family: "Segoe UI",
                                            font_size: 13.0,
                                            weight: FontWeight::NORMAL,
                                            color: theme::FG_PRIMARY,
                                            align_right: false,
                                            optical_y_lift: 1.5,
                                        },
                                        Rc::clone(&self.active_text_layout),
                                    ))
                                    .into_any_element()
                            } else {
                                div()
                                    .flex_1()
                                    .text_size(px(13.0))
                                    .line_height(px(16.0))
                                    .pb(px(3.0))
                                    .text_color(if self.picker_filter.is_empty() {
                                        c(theme::FG_MUTED)
                                    } else {
                                        c(theme::FG_PRIMARY)
                                    })
                                    .truncate()
                                    .child(if self.picker_filter.is_empty() {
                                        s.rules_picker_search.to_string()
                                    } else {
                                        self.picker_filter.clone()
                                    })
                                    .into_any_element()
                            })
                    })
                    // Running Processes List with Native Windows Icons + Scrollbar
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .rounded(px(14.0))
                            .bg(c(theme::BG_PAGE))
                            .overflow_hidden()
                            .child(
                                div()
                                    .id("scroll-picker")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.picker_scroll)
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .w_full()
                                            .min_h_full()
                                            .flex_shrink_0()
                                            .p(px(6.0))
                                            .pr(px(12.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .on_scroll(cx.listener(
                                                |this, ev: &ScrollEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    this.handle_smooth_wheel(
                                                        ScrollId::Picker,
                                                        ev,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .children(filtered.into_iter().map(|proc| {
                                        let is_replace = replace_target_rule.is_some();
                                        let already = !is_replace
                                            && self
                                                .config
                                                .rules
                                                .iter()
                                                .any(|r| r.matches_process(&proc.exe_name));
                                        let proc_icon = self.icon_cache.borrow_mut().get_icon(
                                            &proc.exe_name,
                                            proc.exe_path.as_deref(),
                                        );
                                        let exe = proc.exe_name.clone();
                                        let exe_add = exe.clone();
                                        let exe_path = proc.exe_path.clone();
                                        let rep_rid = replace_target_rule.clone();
                                        let btn_label = if is_replace {
                                            s.rules_picker_select
                                        } else if already {
                                            s.rules_picker_added
                                        } else {
                                            s.rules_picker_add
                                        };
                                        let btn_icon = if already || is_replace {
                                            "icons/check.svg"
                                        } else {
                                            "icons/plus.svg"
                                        };

                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .px(px(9.0))
                                            .py(px(6.0))
                                            .rounded(px(10.0))
                                            .bg(c(theme::BG_SURFACE))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(9.0))
                                                    .overflow_hidden()
                                                    .child(process_icon_view(proc_icon, 20.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(c(theme::FG_PRIMARY))
                                                                    .truncate()
                                                                    .child(exe),
                                                            )
                                                            .when_some(
                                                                proc.window_title,
                                                                |d, title| {
                                                                    d.child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(c(
                                                                                theme::FG_MUTED,
                                                                            ))
                                                                            .truncate()
                                                                            .child(title),
                                                                    )
                                                                },
                                                            ),
                                                    ),
                                            )
                                            .child({
                                                let pka_key = format!("pka-{exe_add}");
                                                let (h, p) = if already {
                                                    (0.0, 0.0)
                                                } else {
                                                    self.btn_anim(&pka_key)
                                                };
                                                let k_hov = pka_key.clone();
                                                let k_prs = pka_key.clone();
                                                let k_clk = pka_key.clone();
                                                let bg = if already {
                                                    ca(theme::SUCCESS_FG, 0.14)
                                                } else {
                                                    lerp_rgba(
                                                        lerp_rgba(c(theme::ACTION_BG), c(0xEAEAEA), h),
                                                        c(0xCFCFCF),
                                                        p,
                                                    )
                                                };
                                                let inset_v = p * 1.2;
                                                let inset_h = p * 1.4;
                                                div()
                                                    .id(SharedString::from(pka_key))
                                                    .h(px(30.0))
                                                    .flex_shrink_0()
                                                    .py(px(inset_v))
                                                    .px(px(inset_h))
                                                    .cursor(if already {
                                                        CursorStyle::Arrow
                                                    } else {
                                                        CursorStyle::PointingHand
                                                    })
                                                    .when(!already, |d| {
                                                        d.on_hover(cx.listener(
                                                            move |this, &hovered, window, cx| {
                                                                this.set_btn_hover(
                                                                    k_hov.clone(),
                                                                    hovered,
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, window, cx| {
                                                                cx.stop_propagation();
                                                                this.set_btn_press(
                                                                    k_prs.clone(),
                                                                    true,
                                                                    window,
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.set_btn_press(
                                                                    k_clk.clone(),
                                                                    false,
                                                                    window,
                                                                    cx,
                                                                );
                                                                if let Some(ref rid) = rep_rid {
                                                                    this.replace_rule_process(
                                                                        rid,
                                                                        exe_add.clone(),
                                                                        exe_path.clone(),
                                                                        cx,
                                                                    );
                                                                } else {
                                                                    this.add_rule_for_process(
                                                                        exe_add.clone(),
                                                                        exe_path.clone(),
                                                                        cx,
                                                                    );
                                                                }
                                                            },
                                                        ))
                                                    })
                                                    .child(
                                                        div()
                                                            .h_full()
                                                            .px(px((11.0 - inset_h).max(8.5)))
                                                            .rounded(px((9.0 - p * 0.8).max(7.5)))
                                                            .bg(bg)
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.0))
                                                                    .line_height(px(16.0))
                                                                    .pb(px(3.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(if already {
                                                                        c(theme::SUCCESS_FG)
                                                                    } else {
                                                                        c(theme::ACTION_FG)
                                                                    })
                                                                    .child(btn_label),
                                                            )
                                                            .child(icon_svg(
                                                                btn_icon,
                                                                16.0,
                                                                if already {
                                                                    theme::SUCCESS_FG
                                                                } else {
                                                                    theme::ACTION_FG
                                                                },
                                                            )),
                                                    )
                                            })
                                            })),
                                    ),
                            )
                            .child(self.make_scrollbar(ScrollId::Picker, cx)),
                    ),
            )
            .into_any_element()
    }
}

impl Render for PrismAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_tab {
            NavTab::Presets => self.render_presets_tab(cx),
            NavTab::Rules => self.render_rules_tab(cx),
            NavTab::Hotkeys => self.render_hotkeys_tab(cx),
            NavTab::Settings => self.render_settings_tab(cx),
        };

        let rule_drawer_overlay = if self.active_tab == NavTab::Rules {
            self.selected_rule_id
                .as_deref()
                .filter(|rid| self.config.rules.iter().any(|r| r.id == *rid))
                .map(|rid| self.render_rule_drawer_overlay(rid, cx))
        } else {
            None
        };
        let combo_overlay = self
            .open_combo
            .as_ref()
            .map(|cid| self.render_combo_popup(cid, window, cx));
        let rmb_overlay = self
            .context_menu
            .as_ref()
            .map(|menu| self.render_preset_context_menu(menu, window, cx));
        let is_reordering = self.reorder_drag.as_ref().is_some_and(|d| d.active);
        let reorder_ghost = self
            .reorder_drag
            .as_ref()
            .filter(|d| d.active)
            .map(|d| self.render_reorder_ghost(d, window));

        div()
            .id("prism-yds-root")
            .when(is_reordering, |d| d.cursor(CursorStyle::ClosedHand))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.suppress_next_click = false;
                    let mut dirty = false;
                    if this.editing_field.is_some() {
                        this.commit_edit(cx);
                        dirty = true;
                    }
                    if this.recording_hotkey.is_some() {
                        this.recording_hotkey = None;
                        dirty = true;
                    }
                    if this.open_combo.is_some() || this.context_menu.is_some() {
                        this.dismiss_popups();
                        dirty = true;
                    }
                    if this.confirm_reset_config {
                        this.confirm_reset_config = false;
                        dirty = true;
                    }
                    if dirty {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    if this.open_combo.is_some() || this.context_menu.is_some() {
                        this.dismiss_popups();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG_PAGE))
            .text_color(c(theme::FG_PRIMARY))
            .font_family("Segoe UI")
            .child(self.render_titlebar(cx))
            // YeezyDS Stage: Pure OLED Black canvas -> Sidebar + rounded ContentPanel (#131313)
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .p(px(12.0))
                    .flex()
                    .gap(px(14.0))
                    .overflow_hidden()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .rounded(px(22.0))
                            .bg(c(theme::BG_SURFACE))
                            .px(px(18.0))
                            .py(px(16.0))
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(self.render_panel_header())
                            .child(
                                div()
                                    .flex_1()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .when(self.tab_anim < 0.996, |d| {
                                        d.opacity(0.25 + 0.75 * self.tab_anim)
                                            .pt(px(6.0 * (1.0 - self.tab_anim)))
                                    })
                                    .child(body),
                            ),
                    ),
            )
            .when_some(rule_drawer_overlay, |d, el| d.child(el))
            .when(self.show_process_picker, |d| {
                d.child(self.render_process_picker_modal(cx))
            })
            .when_some(combo_overlay, |d, el| d.child(el))
            .when_some(rmb_overlay, |d, el| d.child(el))
            .when_some(reorder_ghost, |d, el| d.child(el))
    }
}

/// Glowing brand-blue insertion line rendered inside the gap between reorderable items.
fn render_drop_line(edge_offset: f32, at_top: bool) -> AnyElement {
    let line = div()
        .absolute()
        .left(px(4.0))
        .right(px(4.0))
        .h(px(6.0))
        .flex()
        .items_center()
        .child(
            div()
                .size(px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(c(theme::BRAND_BLUE_LIGHT)),
        )
        .child(
            div()
                .flex_1()
                .h(px(2.0))
                .rounded_full()
                .bg(c(theme::BRAND_BLUE)),
        )
        .child(
            div()
                .size(px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(c(theme::BRAND_BLUE_LIGHT)),
        );
    if at_top {
        line.top(px(edge_offset)).into_any_element()
    } else {
        line.bottom(px(edge_offset)).into_any_element()
    }
}

/// Move element at `from` into `insert_slot` (`0..=items.len()`) before removal.
fn move_vec_item<T>(items: &mut Vec<T>, from: usize, insert_slot: usize) -> bool {
    let len = items.len();
    if from >= len || insert_slot > len {
        return false;
    }
    let dst = if insert_slot > from {
        insert_slot - 1
    } else {
        insert_slot
    };
    if dst == from || dst >= len {
        return false;
    }
    let item = items.remove(from);
    items.insert(dst, item);
    true
}

#[cfg(test)]
mod tests {
    use super::move_vec_item;

    #[test]
    fn test_move_vec_item_reorder_all_positions() {
        // Move last item to front
        let mut v = vec!["A", "B", "C", "D"];
        assert!(move_vec_item(&mut v, 3, 0));
        assert_eq!(v, vec!["D", "A", "B", "C"]);

        // Move first item to end (insert_slot == len)
        let mut v = vec!["A", "B", "C", "D"];
        assert!(move_vec_item(&mut v, 0, 4));
        assert_eq!(v, vec!["B", "C", "D", "A"]);

        // Move first item right after second (insert_slot == 2 -> dst == 1)
        let mut v = vec!["A", "B", "C", "D"];
        assert!(move_vec_item(&mut v, 0, 2));
        assert_eq!(v, vec!["B", "A", "C", "D"]);

        // No-op slots (same position before/after self)
        let mut v = vec!["A", "B", "C"];
        assert!(!move_vec_item(&mut v, 1, 1));
        assert!(!move_vec_item(&mut v, 1, 2));
        assert_eq!(v, vec!["A", "B", "C"]);
    }
}
