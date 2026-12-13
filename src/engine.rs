use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use parking_lot::Mutex;

use crate::config::{AppConfig, ColorPreset, MonitorTarget, ProcessRule};
use crate::display::{GammaRamp, MonitorInfo, enumerate_monitors, get_gamma_ramp, set_gamma_ramp};
use crate::gpu::{GpuBackendInfo, GpuController};
use crate::hotkey::HotkeySpec;
use crate::i18n::Strings;
use crate::osd::{OsdPayload, OsdService};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveMode {
    Disabled,
    Desktop,
    LivePreview {
        preset_id: String,
        preset_name: String,
    },
    ManualOverride {
        preset_id: String,
        preset_name: String,
    },
    AutoRule {
        rule_id: String,
        preset_id: String,
        preset_name: String,
        process_name: String,
    },
}

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub mode: ActiveMode,
    pub live_preview_preset_id: Option<String>,
    pub manual_override_preset_id: Option<String>,
    pub monitors: Vec<MonitorInfo>,
    pub gpu_info: GpuBackendInfo,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    StateChanged(EngineSnapshot),
    ConfigChanged(AppConfig),
}

#[derive(Debug, Clone)]
pub enum AppCommand {
    ShowWindow,
    ExitRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OsdReason {
    Silent,
    Focus,
    Hotkey,
    Manual,
    Reset,
    MasterToggle,
}

struct AppliedDisplayTarget {
    ramp: GammaRamp,
    vibrance: i32,
}

struct EngineInner {
    config: AppConfig,
    monitors: Vec<MonitorInfo>,
    original_ramps: HashMap<String, GammaRamp>,
    current_ramps: HashMap<String, GammaRamp>,
    active_targets: HashMap<String, AppliedDisplayTarget>,
    gpu: GpuController,

    focused_process: Option<String>,
    focused_monitor: Option<String>,
    self_pid: u32,
    is_self_focused: bool,

    live_preview_preset_id: Option<String>,
    manual_override_preset_id: Option<String>,
    /// Per-rule runtime preset choice:
    /// - absent => follow `rule.auto_apply` (first binding if true, Desktop if false)
    /// - Some(Some(preset_id)) => user explicitly selected this bound preset via hotkey
    /// - Some(None) => user explicitly toggled off / reset to Desktop for this rule
    rule_selected_preset: HashMap<String, Option<String>>,
    mode: ActiveMode,
}

pub struct PrismEngine {
    inner: Mutex<EngineInner>,
    osd: Arc<OsdService>,
    app_cmd_tx: Sender<AppCommand>,
    app_cmd_rx: Receiver<AppCommand>,
    ui_event_tx: Mutex<Option<Sender<UiEvent>>>,
    save_tx: std::sync::mpsc::Sender<AppConfig>,
    transition_gen: AtomicU64,
    shutdown: AtomicBool,
    hotkey_reload_cb: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl PrismEngine {
    pub fn new(config: AppConfig, osd: Arc<OsdService>) -> Arc<Self> {
        let monitors = enumerate_monitors();
        let dev_names: Vec<String> = monitors.iter().map(|m| m.device_name.clone()).collect();

        let mut original_ramps = HashMap::new();
        let mut current_ramps = HashMap::new();
        for dev in &dev_names {
            let ramp = get_gamma_ramp(dev).unwrap_or_else(|_| GammaRamp::identity());
            original_ramps.insert(dev.clone(), ramp);
            current_ramps.insert(dev.clone(), ramp);
        }

        let gpu = GpuController::initialize(&dev_names);
        let (app_cmd_tx, app_cmd_rx) = async_channel::unbounded();
        let (save_tx, save_rx) = std::sync::mpsc::channel::<AppConfig>();
        thread::Builder::new()
            .name("prism-config-save".into())
            .spawn(move || {
                while let Ok(mut latest) = save_rx.recv() {
                    while let Ok(newer) = save_rx.try_recv() {
                        latest = newer;
                    }
                    if let Err(err) = latest.save() {
                        log::error!("Failed to save config: {err}");
                    }
                }
            })
            .ok();

        let initial_mode = if config.enabled {
            ActiveMode::Desktop
        } else {
            ActiveMode::Disabled
        };

        let engine = Arc::new(Self {
            inner: Mutex::new(EngineInner {
                config,
                monitors,
                original_ramps,
                current_ramps,
                active_targets: HashMap::new(),
                gpu,
                focused_process: None,
                focused_monitor: None,
                self_pid: std::process::id(),
                is_self_focused: false,
                live_preview_preset_id: None,
                manual_override_preset_id: None,
                rule_selected_preset: HashMap::new(),
                mode: initial_mode,
            }),
            osd,
            app_cmd_tx,
            app_cmd_rx,
            ui_event_tx: Mutex::new(None),
            save_tx,
            transition_gen: AtomicU64::new(1),
            shutdown: AtomicBool::new(false),
            hotkey_reload_cb: Mutex::new(None),
        });

        // Start Gamma Guard keep-alive thread (prevents apps / Windows DWM from reverting LUT)
        let guard_ref = Arc::clone(&engine);
        thread::Builder::new()
            .name("prism-gamma-guard".into())
            .spawn(move || guard_ref.gamma_guard_loop())
            .ok();

        engine
    }

    pub fn app_command_receiver(&self) -> Receiver<AppCommand> {
        self.app_cmd_rx.clone()
    }

    pub fn subscribe_ui(&self) -> Receiver<UiEvent> {
        let (tx, rx) = async_channel::unbounded();
        *self.ui_event_tx.lock() = Some(tx);
        rx
    }

    fn send_ui_event(&self, event: UiEvent) {
        if let Some(tx) = self.ui_event_tx.lock().as_ref() {
            let _ = tx.try_send(event);
        }
    }

    pub fn set_hotkey_reload_callback(&self, cb: impl Fn() + Send + Sync + 'static) {
        *self.hotkey_reload_cb.lock() = Some(Box::new(cb));
    }

    pub fn notify_show_window(&self) {
        let _ = self.app_cmd_tx.try_send(AppCommand::ShowWindow);
    }

    pub fn notify_exit_requested(&self) {
        let _ = self.app_cmd_tx.try_send(AppCommand::ExitRequested);
    }

    pub fn config(&self) -> AppConfig {
        self.inner.lock().config.clone()
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let guard = self.inner.lock();
        EngineSnapshot {
            mode: guard.mode.clone(),
            live_preview_preset_id: guard.live_preview_preset_id.clone(),
            manual_override_preset_id: guard.manual_override_preset_id.clone(),
            monitors: guard.monitors.clone(),
            gpu_info: guard.gpu.info(),
        }
    }

    fn save_config_async(&self, cfg: AppConfig) {
        let _ = self.save_tx.send(cfg);
    }

    /// Update full configuration from UI, save to disk asynchronously, refresh hotkeys and re-evaluate active colors.
    pub fn update_config(self: &Arc<Self>, new_cfg: AppConfig, reload_hotkeys: bool) {
        self.save_config_async(new_cfg.clone());
        {
            let mut guard = self.inner.lock();
            // Clear stale override/preview if preset was deleted
            if let Some(id) = &guard.manual_override_preset_id {
                if new_cfg.find_preset(id).is_none() {
                    guard.manual_override_preset_id = None;
                }
            }
            if let Some(id) = &guard.live_preview_preset_id {
                if new_cfg.find_preset(id).is_none() {
                    guard.live_preview_preset_id = None;
                }
            }
            // If auto_apply changed for a rule, clear cached manual toggle so UI switch reacts immediately
            for new_rule in &new_cfg.rules {
                if let Some(old_rule) = guard.config.rules.iter().find(|r| r.id == new_rule.id) {
                    if old_rule.auto_apply != new_rule.auto_apply {
                        guard.rule_selected_preset.remove(&new_rule.id);
                    }
                }
            }
            // Drop stale per-rule runtime choices if the rule or bound preset was removed
            guard.rule_selected_preset.retain(|rule_id, chosen| {
                let Some(rule) = new_cfg.rules.iter().find(|r| &r.id == rule_id) else {
                    return false;
                };
                match chosen {
                    Some(pid) => {
                        rule.bindings.iter().any(|b| &b.preset_id == pid)
                            && new_cfg.find_preset(pid).is_some()
                    }
                    None => true,
                }
            });
            guard.config = new_cfg.clone();
        }
        if reload_hotkeys {
            if let Some(cb) = self.hotkey_reload_cb.lock().as_ref() {
                cb();
            }
        }
        // While sliding values in Live Preview, skip fade so sliders feel instantaneous
        self.recompute_and_apply(OsdReason::Silent, false);
        self.send_ui_event(UiEvent::ConfigChanged(new_cfg));
    }

    /// Enable or disable Live Preview for a given preset while editing in the UI.
    pub fn set_live_preview(self: &Arc<Self>, preset_id: Option<String>) {
        {
            let mut guard = self.inner.lock();
            guard.live_preview_preset_id = preset_id;
        }
        self.recompute_and_apply(OsdReason::Silent, true);
    }

    /// Toggle or set manual override for a preset (from UI button, Tray, or Preset Hotkey).
    pub fn toggle_manual_override(self: &Arc<Self>, preset_id: &str, from_hotkey: bool) {
        let toggled_off = {
            let mut guard = self.inner.lock();
            if guard.config.find_preset(preset_id).is_none() {
                return;
            }
            // Auto-enable master switch if user explicitly triggers a preset via hotkey/manual
            if !guard.config.enabled {
                guard.config.enabled = true;
                let _ = guard.config.save();
            }
            if guard.manual_override_preset_id.as_deref() == Some(preset_id) {
                guard.manual_override_preset_id = None;
                true
            } else {
                guard.manual_override_preset_id = Some(preset_id.to_string());
                false
            }
        };

        let reason = if toggled_off {
            OsdReason::Reset
        } else if from_hotkey {
            OsdReason::Hotkey
        } else {
            OsdReason::Manual
        };

        self.recompute_and_apply(reason, true);
        let cfg = self.config();
        self.send_ui_event(UiEvent::ConfigChanged(cfg));
    }

    /// Unified hotkey router:
    /// 1. Global control hotkeys (master toggle, cycle preset)
    /// 2. Focused-process bound preset hotkeys (multiple processes can reuse the same keys!)
    /// 3. Optional global fallback preset hotkeys (when enabled in Settings)
    pub fn on_hotkey_pressed(self: &Arc<Self>, spec: &HotkeySpec) {
        let cfg = self.config();
        if cfg.hotkeys.toggle_master.as_ref() == Some(spec) {
            self.toggle_master_enabled(true);
            return;
        }
        if cfg.hotkeys.cycle_preset.as_ref() == Some(spec) {
            self.cycle_next_preset();
            return;
        }

        // Priority 2: Check if currently focused process has a binding for this hotkey
        let focused_binding: Option<(String, String)> = {
            let guard = self.inner.lock();
            guard.focused_process.as_deref().and_then(|exe| {
                let rule = guard.config.find_matching_rule(exe)?;
                let binding = rule.find_binding_by_hotkey(spec)?;
                if guard.config.find_preset(&binding.preset_id).is_some() {
                    Some((rule.id.clone(), binding.preset_id.clone()))
                } else {
                    None
                }
            })
        };

        if let Some((rule_id, preset_id)) = focused_binding {
            self.toggle_process_binding_preset(&rule_id, &preset_id);
            return;
        }

        // Priority 3: Global fallback preset hotkey (optional, disabled by default)
        if cfg.global_preset_hotkeys_enabled {
            if let Some(preset) = cfg.presets.iter().find(|p| p.hotkey.as_ref() == Some(spec)) {
                self.toggle_manual_override(&preset.id, true);
            }
        }
    }

    /// Reset configuration to factory defaults (keeping current UI language), save to disk,
    /// reload hotkeys, and restore display colors cleanly.
    pub fn reset_config_to_defaults(self: &Arc<Self>) -> AppConfig {
        let new_cfg = {
            let mut guard = self.inner.lock();
            let lang = guard.config.language;
            let mut fresh = AppConfig::default();
            fresh.language = lang;
            guard.live_preview_preset_id = None;
            guard.manual_override_preset_id = None;
            guard.rule_selected_preset.clear();
            guard.config = fresh.clone();
            if let Err(err) = fresh.save() {
                log::error!("Failed to save reset config: {err}");
            }
            fresh
        };
        if let Some(cb) = self.hotkey_reload_cb.lock().as_ref() {
            cb();
        }
        self.recompute_and_apply(OsdReason::Silent, true);
        self.send_ui_event(UiEvent::ConfigChanged(new_cfg.clone()));
        new_cfg
    }

    /// Activate or toggle off a specific preset bound to the currently focused process rule.
    fn toggle_process_binding_preset(self: &Arc<Self>, rule_id: &str, preset_id: &str) {
        let toggled_off = {
            let mut guard = self.inner.lock();
            let Some(rule) = guard.config.rules.iter().find(|r| r.id == rule_id).cloned() else {
                return;
            };
            if !guard.config.enabled {
                guard.config.enabled = true;
                let _ = guard.config.save();
            }
            guard.manual_override_preset_id = None;

            let currently_active = effective_preset_for_rule(&rule, &guard.rule_selected_preset);
            if currently_active.as_deref() == Some(preset_id) {
                guard
                    .rule_selected_preset
                    .insert(rule_id.to_string(), None);
                true
            } else {
                guard
                    .rule_selected_preset
                    .insert(rule_id.to_string(), Some(preset_id.to_string()));
                false
            }
        };

        let reason = if toggled_off {
            OsdReason::Reset
        } else {
            OsdReason::Hotkey
        };
        self.recompute_and_apply(reason, true);
        let cfg = self.config();
        self.send_ui_event(UiEvent::ConfigChanged(cfg));
    }

    /// Clear manual override & Live Preview (or turn off active preset for focused process) and restore Desktop/Auto.
    pub fn reset_to_auto(self: &Arc<Self>, show_osd: bool) {
        {
            let mut guard = self.inner.lock();
            let had_manual = guard.manual_override_preset_id.take().is_some();
            guard.live_preview_preset_id = None;
            // If no manual override was active, reset the focused process to Desktop colors too
            if !had_manual {
                if let Some(exe) = guard.focused_process.clone() {
                    if let Some(rule_id) = guard
                        .config
                        .find_matching_rule(&exe)
                        .map(|r| r.id.clone())
                    {
                        guard.rule_selected_preset.insert(rule_id, None);
                    }
                }
            }
        }
        self.recompute_and_apply(
            if show_osd {
                OsdReason::Reset
            } else {
                OsdReason::Silent
            },
            true,
        );
    }

    /// Cycle through presets via global hotkey:
    /// - If a configured process is focused, cycles ONLY through presets bound to that process!
    /// - Otherwise cycles global presets as manual override.
    pub fn cycle_next_preset(self: &Arc<Self>) {
        let handled_for_process = {
            let mut guard = self.inner.lock();
            if let Some(exe) = guard.focused_process.clone() {
                if let Some(rule) = guard.config.find_matching_rule(&exe).cloned() {
                    let valid_pids: Vec<String> = rule
                        .bindings
                        .iter()
                        .filter(|b| guard.config.find_preset(&b.preset_id).is_some())
                        .map(|b| b.preset_id.clone())
                        .collect();
                    if !valid_pids.is_empty() {
                        if !guard.config.enabled {
                            guard.config.enabled = true;
                            let _ = guard.config.save();
                        }
                        guard.manual_override_preset_id = None;
                        let current =
                            effective_preset_for_rule(&rule, &guard.rule_selected_preset);
                        let next_pid = match current {
                            Some(cur_id) => {
                                let idx = valid_pids
                                    .iter()
                                    .position(|p| p == &cur_id)
                                    .map(|i| (i + 1) % valid_pids.len())
                                    .unwrap_or(0);
                                valid_pids[idx].clone()
                            }
                            None => valid_pids[0].clone(),
                        };
                        guard
                            .rule_selected_preset
                            .insert(rule.id.clone(), Some(next_pid));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        };

        if handled_for_process {
            self.recompute_and_apply(OsdReason::Hotkey, true);
            let cfg = self.config();
            self.send_ui_event(UiEvent::ConfigChanged(cfg));
            return;
        }

        // Fallback when on Desktop / unconfigured app: cycle all presets as manual override
        {
            let mut guard = self.inner.lock();
            if guard.config.presets.is_empty() {
                return;
            }
            if !guard.config.enabled {
                guard.config.enabled = true;
                let _ = guard.config.save();
            }
            let current = guard.manual_override_preset_id.as_deref();
            let idx = current
                .and_then(|cid| guard.config.presets.iter().position(|p| p.id == cid))
                .map(|i| (i + 1) % guard.config.presets.len())
                .unwrap_or(0);
            let id = guard.config.presets[idx].id.clone();
            guard.manual_override_preset_id = Some(id);
        }
        self.recompute_and_apply(OsdReason::Hotkey, true);
    }

    /// Toggle master enabled switch (from UI, Tray, or Global Hotkey).
    pub fn toggle_master_enabled(self: &Arc<Self>, show_osd: bool) {
        let new_cfg = {
            let mut guard = self.inner.lock();
            guard.config.enabled = !guard.config.enabled;
            if !guard.config.enabled {
                guard.live_preview_preset_id = None;
            }
            guard.config.clone()
        };
        self.save_config_async(new_cfg.clone());
        self.recompute_and_apply(
            if show_osd {
                OsdReason::MasterToggle
            } else {
                OsdReason::Silent
            },
            true,
        );
        self.send_ui_event(UiEvent::ConfigChanged(new_cfg));
    }

    /// Called by ProcessMonitor whenever Windows foreground window changes.
    pub fn on_foreground_changed(
        self: &Arc<Self>,
        pid: u32,
        exe_name: Option<String>,
        exe_path: Option<String>,
        monitor_device: Option<String>,
    ) {
        let (changed, saved_cfg) = {
            let mut guard = self.inner.lock();
            let is_self = pid == guard.self_pid;
            let same = guard.focused_process == exe_name
                && guard.focused_monitor == monitor_device
                && guard.is_self_focused == is_self;
            guard.focused_process = exe_name.clone();
            guard.focused_monitor = monitor_device;
            guard.is_self_focused = is_self;

            // Opportunistically cache exe_path on matching rules so native icons persist even after app exits
            let mut cfg_updated = None;
            if let (Some(exe), Some(path)) = (&exe_name, &exe_path) {
                let mut touched = false;
                for rule in &mut guard.config.rules {
                    if rule.matches_process(exe) && rule.exe_path.as_deref() != Some(path.as_str()) {
                        rule.exe_path = Some(path.clone());
                        touched = true;
                    }
                }
                if touched {
                    let _ = guard.config.save();
                    cfg_updated = Some(guard.config.clone());
                }
            }
            (!same, cfg_updated)
        };
        if let Some(cfg) = saved_cfg {
            self.send_ui_event(UiEvent::ConfigChanged(cfg));
        }
        if changed {
            self.recompute_and_apply(OsdReason::Focus, true);
        }
    }

    /// Show a preview OSD popup (triggered from Settings -> "Test OSD").
    pub fn test_osd(&self) {
        let cfg = self.config();
        let s = Strings::for_lang(cfg.language);
        let preset = cfg
            .presets
            .first()
            .cloned()
            .unwrap_or_else(|| ColorPreset::neutral("Prism"));
        self.osd.show(OsdPayload {
            title: preset.name.clone(),
            subtitle: preset.summary_line_for_lang(cfg.language),
            badge: s.osd_test_title.to_string(),
            accent_rgb: 0x8BCEFF,
            position: cfg.osd_position,
            duration_ms: cfg.osd_duration_ms,
            scale_percent: cfg.osd_scale_percent,
            target_monitor: self.resolve_osd_monitor(&cfg),
        });
    }

    pub fn refresh_monitors(self: &Arc<Self>) {
        let monitors = enumerate_monitors();
        let dev_names: Vec<String> = monitors.iter().map(|m| m.device_name.clone()).collect();
        {
            let mut guard = self.inner.lock();
            for dev in &dev_names {
                guard.original_ramps.entry(dev.clone()).or_insert_with(|| {
                    get_gamma_ramp(dev).unwrap_or_else(|_| GammaRamp::identity())
                });
                guard.current_ramps.entry(dev.clone()).or_insert_with(|| {
                    get_gamma_ramp(dev).unwrap_or_else(|_| GammaRamp::identity())
                });
            }
            guard.monitors = monitors;
        }
        self.emit_snapshot();
    }

    /// Cleanly restore all monitor gamma ramps and GPU Digital Vibrance levels before exiting.
    pub fn shutdown_and_restore(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.transition_gen.fetch_add(1, Ordering::SeqCst);

        let mut guard = self.inner.lock();
        let _ = guard.config.save();
        guard.active_targets.clear();
        let originals: Vec<(String, GammaRamp)> = guard
            .original_ramps
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for (dev, ramp) in originals {
            let _ = set_gamma_ramp(&dev, &ramp);
            guard.current_ramps.insert(dev, ramp);
        }
        guard.gpu.reset_all();
    }

    fn resolve_osd_monitor(&self, cfg: &AppConfig) -> Option<MonitorInfo> {
        let guard = self.inner.lock();
        if let Some(dev) = &guard.focused_monitor {
            if let Some(m) = guard.monitors.iter().find(|m| &m.device_name == dev) {
                return Some(m.clone());
            }
        }
        if let MonitorTarget::Device(dev) = &cfg.default_monitor {
            if let Some(m) = guard.monitors.iter().find(|m| &m.device_name == dev) {
                return Some(m.clone());
            }
        }
        guard
            .monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| guard.monitors.first())
            .cloned()
    }

    fn recompute_and_apply(self: &Arc<Self>, reason: OsdReason, allow_fade: bool) {
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }

        let (prev_mode, next_mode, desired_by_dev, cfg, osd_monitor) = {
            let mut guard = self.inner.lock();
            let prev_mode = guard.mode.clone();

            // Determine winning mode by priority:
            // 1. Live Preview (only while PrismSettings itself is focused or user explicitly left preview on)
            // 2. Disabled
            // 3. Manual Override
            // 4. Auto Process Rule match
            // 5. Desktop (restore)
            let (next_mode, active_preset_and_target): (ActiveMode, Option<(ColorPreset, MonitorTarget)>) =
                if let Some(lp_id) = guard.live_preview_preset_id.clone() {
                    if let Some(preset) = guard.config.find_preset(&lp_id).cloned() {
                        // If user alt-tabs away from PrismSettings into another app, turn off Live Preview automatically
                        // unless it's still PrismSettings (or no focus event yet)
                        if guard.focused_process.is_some() && !guard.is_self_focused {
                            guard.live_preview_preset_id = None;
                            // Re-evaluate without live preview below
                            compute_standard_mode(&guard)
                        } else {
                            let target = guard.config.default_monitor.clone();
                            (
                                ActiveMode::LivePreview {
                                    preset_id: preset.id.clone(),
                                    preset_name: preset.name.clone(),
                                },
                                Some((preset, target)),
                            )
                        }
                    } else {
                        guard.live_preview_preset_id = None;
                        compute_standard_mode(&guard)
                    }
                } else {
                    compute_standard_mode(&guard)
                };

            let target_devices = if let Some((_, ref mon_target)) = active_preset_and_target {
                resolve_target_devices(mon_target, &guard.monitors, guard.focused_monitor.as_deref())
            } else {
                Vec::new()
            };

            let mut desired_by_dev: HashMap<String, AppliedDisplayTarget> = HashMap::new();
            if let Some((ref preset, _)) = active_preset_and_target {
                let ramp = GammaRamp::from_preset(preset);
                for dev in target_devices {
                    desired_by_dev.insert(
                        dev,
                        AppliedDisplayTarget {
                            ramp,
                            vibrance: preset.vibrance,
                        },
                    );
                }
            }

            guard.mode = next_mode.clone();
            guard.active_targets.clear();
            for (dev, tgt) in &desired_by_dev {
                guard.active_targets.insert(
                    dev.clone(),
                    AppliedDisplayTarget {
                        ramp: tgt.ramp,
                        vibrance: tgt.vibrance,
                    },
                );
            }

            let osd_mon = guard
                .focused_monitor
                .as_ref()
                .and_then(|d| guard.monitors.iter().find(|m| &m.device_name == d))
                .or_else(|| guard.monitors.iter().find(|m| m.is_primary))
                .or_else(|| guard.monitors.first())
                .cloned();

            (prev_mode, next_mode, desired_by_dev, guard.config.clone(), osd_mon)
        };

        // Apply GPU Vibrance immediately & Gamma ramps (with optional smooth fade)
        self.apply_targets(desired_by_dev, &cfg, allow_fade);

        // Fire OSD if appropriate
        if cfg.osd_enabled {
            self.maybe_show_osd(&prev_mode, &next_mode, reason, &cfg, osd_monitor);
        }

        self.emit_snapshot();
    }

    fn apply_targets(
        self: &Arc<Self>,
        desired: HashMap<String, AppliedDisplayTarget>,
        cfg: &AppConfig,
        allow_fade: bool,
    ) {
        let generation = self.transition_gen.fetch_add(1, Ordering::SeqCst) + 1;

        let transition_plan: Vec<(String, GammaRamp, GammaRamp, Option<i32>)> = {
            let mut guard = self.inner.lock();
            let all_devs: HashSet<String> = guard
                .monitors
                .iter()
                .map(|m| m.device_name.clone())
                .chain(guard.original_ramps.keys().cloned())
                .collect();

            let mut plan = Vec::new();
            for dev in all_devs {
                let from_ramp = guard
                    .current_ramps
                    .get(&dev)
                    .copied()
                    .or_else(|| guard.original_ramps.get(&dev).copied())
                    .unwrap_or_else(GammaRamp::identity);

                if let Some(tgt) = desired.get(&dev) {
                    // Apply vibrance on GPU
                    guard.gpu.set_vibrance_percent(&dev, tgt.vibrance);
                    plan.push((dev, from_ramp, tgt.ramp, Some(tgt.vibrance)));
                } else {
                    // Restore original desktop ramp and GPU vibrance
                    guard.gpu.reset_display(&dev);
                    let orig = guard
                        .original_ramps
                        .get(&dev)
                        .copied()
                        .unwrap_or_else(GammaRamp::identity);
                    plan.push((dev, from_ramp, orig, None));
                }
            }
            plan
        };

        let needs_ramp_change = transition_plan.iter().any(|(_, from, to, _)| from != to);
        if !needs_ramp_change {
            return;
        }

        let fade_ms = if allow_fade && cfg.smooth_transition && cfg.transition_ms >= 30 {
            cfg.transition_ms.min(800)
        } else {
            0
        };

        if fade_ms == 0 {
            let mut guard = self.inner.lock();
            for (dev, _, to_ramp, _) in transition_plan {
                let _ = set_gamma_ramp(&dev, &to_ramp);
                guard.current_ramps.insert(dev, to_ramp);
            }
            return;
        }

        // Smoothly interpolate gamma ramps on a short-lived background thread (cancellable via `transition_gen`)
        let engine = Arc::clone(self);
        thread::spawn(move || {
            let steps = (fade_ms / 16).clamp(4, 30);
            let step_dur = Duration::from_millis((fade_ms / steps).max(8) as u64);
            let start = Instant::now();
            let total = Duration::from_millis(fade_ms as u64);

            for step in 1..=steps {
                if engine.shutdown.load(Ordering::SeqCst)
                    || engine.transition_gen.load(Ordering::SeqCst) != generation
                {
                    return;
                }
                let elapsed_t = (start.elapsed().as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0);
                let linear_t = (step as f64 / steps as f64).max(elapsed_t);
                // Ease-out cubic for silky visual transition
                let eased = 1.0 - (1.0 - linear_t).powi(3);

                {
                    let mut guard = engine.inner.lock();
                    for (dev, from_ramp, to_ramp, _) in &transition_plan {
                        let interp = if step == steps {
                            *to_ramp
                        } else {
                            from_ramp.lerp(to_ramp, eased)
                        };
                        let _ = set_gamma_ramp(dev, &interp);
                        guard.current_ramps.insert(dev.clone(), interp);
                    }
                }

                if step < steps {
                    thread::sleep(step_dur);
                }
            }
        });
    }

    fn gamma_guard_loop(&self) {
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            let interval_ms = {
                let guard = self.inner.lock();
                guard.config.gamma_guard_interval_ms.clamp(200, 3000)
            };
            thread::sleep(Duration::from_millis(interval_ms as u64));

            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }

            let guard = self.inner.lock();
            if !guard.config.gamma_guard_enabled || guard.active_targets.is_empty() {
                continue;
            }
            for (dev, target) in &guard.active_targets {
                let _ = set_gamma_ramp(dev, &target.ramp);
            }
        }
    }

    fn maybe_show_osd(
        &self,
        prev: &ActiveMode,
        next: &ActiveMode,
        reason: OsdReason,
        cfg: &AppConfig,
        target_monitor: Option<MonitorInfo>,
    ) {
        if reason == OsdReason::Silent {
            return;
        }
        let s = Strings::for_lang(cfg.language);

        match reason {
            OsdReason::MasterToggle => {
                let (title, accent) = if cfg.enabled {
                    (s.osd_master_enabled.to_string(), 0x7BDEA6)
                } else {
                    (s.osd_master_disabled.to_string(), 0x808080)
                };
                self.osd.show(OsdPayload {
                    title,
                    subtitle: match next {
                        ActiveMode::AutoRule { preset_name, process_name, .. } => {
                            format!("{preset_name} · {process_name}")
                        }
                        ActiveMode::ManualOverride { preset_name, .. } => preset_name.clone(),
                        _ => s.status_desktop.to_string(),
                    },
                    badge: s.osd_trigger_hotkey.to_string(),
                    accent_rgb: accent,
                    position: cfg.osd_position,
                    duration_ms: cfg.osd_duration_ms,
                    scale_percent: cfg.osd_scale_percent,
                    target_monitor,
                });
                return;
            }
            OsdReason::Reset => {
                let (title, subtitle, accent) = match next {
                    ActiveMode::AutoRule {
                        preset_id,
                        preset_name,
                        process_name,
                        ..
                    } => {
                        let p = cfg.find_preset(preset_id);
                        (
                            preset_name.clone(),
                            format!(
                                "{process_name}  ·  {}",
                                p.map(|x| x.summary_line_for_lang(cfg.language))
                                    .unwrap_or_default()
                            ),
                            0x7BDEA6,
                        )
                    }
                    _ => (
                        s.osd_desktop_restored.to_string(),
                        s.status_auto_match.to_string(),
                        0x808080,
                    ),
                };
                self.osd.show(OsdPayload {
                    title,
                    subtitle,
                    badge: s.osd_trigger_reset.to_string(),
                    accent_rgb: accent,
                    position: cfg.osd_position,
                    duration_ms: cfg.osd_duration_ms,
                    scale_percent: cfg.osd_scale_percent,
                    target_monitor,
                });
                return;
            }
            _ => {}
        }

        // Only notify on actual mode change for focus/hotkey/manual
        if prev == next {
            return;
        }

        match next {
            ActiveMode::AutoRule {
                preset_id,
                preset_name,
                process_name,
                ..
            } => {
                let p = cfg.find_preset(preset_id);
                let (badge, accent) = if reason == OsdReason::Hotkey {
                    (s.osd_trigger_hotkey, 0x8BCEFF)
                } else {
                    (s.osd_trigger_focus, 0x7BDEA6)
                };
                self.osd.show(OsdPayload {
                    title: preset_name.clone(),
                    subtitle: format!(
                        "{process_name}  ·  {}",
                        p.map(|x| x.summary_line_for_lang(cfg.language))
                            .unwrap_or_default()
                    ),
                    badge: badge.to_string(),
                    accent_rgb: accent,
                    position: cfg.osd_position,
                    duration_ms: cfg.osd_duration_ms,
                    scale_percent: cfg.osd_scale_percent,
                    target_monitor,
                });
            }
            ActiveMode::ManualOverride {
                preset_id,
                preset_name,
            } => {
                let p = cfg.find_preset(preset_id);
                let badge = if reason == OsdReason::Hotkey {
                    s.osd_trigger_hotkey
                } else {
                    s.osd_trigger_manual
                };
                self.osd.show(OsdPayload {
                    title: preset_name.clone(),
                    subtitle: p
                        .map(|x| x.summary_line_for_lang(cfg.language))
                        .unwrap_or_default(),
                    badge: badge.to_string(),
                    accent_rgb: 0x8BCEFF,
                    position: cfg.osd_position,
                    duration_ms: cfg.osd_duration_ms,
                    scale_percent: cfg.osd_scale_percent,
                    target_monitor,
                });
            }
            ActiveMode::Desktop => {
                // Only show desktop restore toast when leaving an active preset
                if matches!(
                    prev,
                    ActiveMode::AutoRule { .. } | ActiveMode::ManualOverride { .. }
                ) {
                    self.osd.show(OsdPayload {
                        title: s.osd_desktop_restored.to_string(),
                        subtitle: s.status_desktop.to_string(),
                        badge: s.osd_trigger_reset.to_string(),
                        accent_rgb: 0x808080,
                        position: cfg.osd_position,
                        duration_ms: cfg.osd_duration_ms.min(1600),
                        scale_percent: cfg.osd_scale_percent,
                        target_monitor,
                    });
                }
            }
            _ => {}
        }
    }

    fn emit_snapshot(&self) {
        let snap = self.snapshot();
        self.send_ui_event(UiEvent::StateChanged(snap));
    }
}

fn compute_standard_mode(guard: &EngineInner) -> (ActiveMode, Option<(ColorPreset, MonitorTarget)>) {
    if !guard.config.enabled {
        return (ActiveMode::Disabled, None);
    }

    if let Some(ref manual_id) = guard.manual_override_preset_id {
        if let Some(preset) = guard.config.find_preset(manual_id).cloned() {
            return (
                ActiveMode::ManualOverride {
                    preset_id: preset.id.clone(),
                    preset_name: preset.name.clone(),
                },
                Some((preset, guard.config.default_monitor.clone())),
            );
        }
    }

    if let Some(ref exe) = guard.focused_process {
        if let Some(rule) = guard.config.find_matching_rule(exe) {
            if let Some(pid) = effective_preset_for_rule(rule, &guard.rule_selected_preset) {
                if let Some(preset) = guard.config.find_preset(&pid) {
                    return (
                        ActiveMode::AutoRule {
                            rule_id: rule.id.clone(),
                            preset_id: preset.id.clone(),
                            preset_name: preset.name.clone(),
                            process_name: rule.process_name.clone(),
                        },
                        Some((preset.clone(), rule.monitor.clone())),
                    );
                }
            }
        }
    }

    (ActiveMode::Desktop, None)
}

/// Resolve which preset (if any) should be active for a matched `ProcessRule`:
/// - If user has explicitly picked/toggled a preset via hotkey for this rule, honor that choice.
/// - Otherwise, if `rule.auto_apply` is true, use the first bound preset; if false, stay on Desktop (`None`).
fn effective_preset_for_rule(
    rule: &ProcessRule,
    selected: &HashMap<String, Option<String>>,
) -> Option<String> {
    if let Some(override_choice) = selected.get(&rule.id) {
        return override_choice.clone();
    }
    if rule.auto_apply {
        rule.bindings.first().map(|b| b.preset_id.clone())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProcessPresetBinding;

    #[test]
    fn test_effective_preset_for_rule_auto_apply_and_overrides() {
        let mut rule = ProcessRule::new("GameApp.exe", None, "day", MonitorTarget::Auto);
        rule.bindings.push(ProcessPresetBinding::new("night", None));

        let mut sel: HashMap<String, Option<String>> = HashMap::new();
        // auto_apply = true -> defaults to first binding
        assert_eq!(effective_preset_for_rule(&rule, &sel).as_deref(), Some("day"));

        // Explicit hotkey selection to 2nd binding
        sel.insert(rule.id.clone(), Some("night".to_string()));
        assert_eq!(effective_preset_for_rule(&rule, &sel).as_deref(), Some("night"));

        // Explicit toggle off via hotkey
        sel.insert(rule.id.clone(), None);
        assert_eq!(effective_preset_for_rule(&rule, &sel), None);

        // auto_apply = false with no manual selection -> stays on Desktop
        sel.clear();
        rule.auto_apply = false;
        assert_eq!(effective_preset_for_rule(&rule, &sel), None);

        // Even with auto_apply = false, hotkey selection activates preset
        sel.insert(rule.id.clone(), Some("night".to_string()));
        assert_eq!(effective_preset_for_rule(&rule, &sel).as_deref(), Some("night"));
    }
}

fn resolve_target_devices(
    target: &MonitorTarget,
    monitors: &[MonitorInfo],
    focused_monitor: Option<&str>,
) -> Vec<String> {
    match target {
        MonitorTarget::All => monitors.iter().map(|m| m.device_name.clone()).collect(),
        MonitorTarget::Primary => monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first())
            .map(|m| vec![m.device_name.clone()])
            .unwrap_or_default(),
        MonitorTarget::Auto => {
            if let Some(fm) = focused_monitor {
                if monitors.iter().any(|m| m.device_name == fm) {
                    return vec![fm.to_string()];
                }
            }
            monitors
                .iter()
                .find(|m| m.is_primary)
                .or_else(|| monitors.first())
                .map(|m| vec![m.device_name.clone()])
                .unwrap_or_default()
        }
        MonitorTarget::Device(dev) => {
            if monitors.iter().any(|m| m.device_name == *dev) {
                vec![dev.clone()]
            } else {
                monitors
                    .iter()
                    .find(|m| m.is_primary)
                    .or_else(|| monitors.first())
                    .map(|m| vec![m.device_name.clone()])
                    .unwrap_or_default()
            }
        }
    }
}
