use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::hotkey::HotkeySpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Ru,
    En,
}

impl Default for Language {
    fn default() -> Self {
        Self::Ru
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdPosition {
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl Default for OsdPosition {
    fn default() -> Self {
        Self::TopRight
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "device", rename_all = "snake_case")]
pub enum MonitorTarget {
    /// Automatically apply to the monitor containing the focused process window.
    Auto,
    /// Apply to the Windows primary display.
    Primary,
    /// Apply to all connected displays.
    All,
    /// Apply to a specific Windows GDI display device (e.g. `\\.\DISPLAY1`).
    Device(String),
}

impl Default for MonitorTarget {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorPreset {
    pub id: String,
    pub name: String,
    /// 0.00..=1.00 (neutral 0.50)
    #[serde(default = "default_brightness")]
    pub brightness: f64,
    /// 0.00..=1.00 (neutral 0.50)
    #[serde(default = "default_contrast")]
    pub contrast: f64,
    /// 0.40..=2.80 (neutral 1.00)
    #[serde(default = "default_gamma")]
    pub gamma: f64,
    /// 0..=100% (neutral 50%, matching NVIDIA Control Panel Digital Vibrance)
    #[serde(default = "default_vibrance")]
    pub vibrance: i32,
    /// -100..=100 (negative = cooler/bluer, positive = warmer/amber, neutral 0)
    #[serde(default)]
    pub temperature: i32,
    /// Fine per-channel gamma offsets [R, G, B], each in -0.50..=0.50 (neutral 0.0)
    #[serde(default)]
    pub rgb_gamma: [f64; 3],
    /// Optional global hotkey to toggle this preset as a manual override
    #[serde(default)]
    pub hotkey: Option<HotkeySpec>,
}

fn default_brightness() -> f64 {
    0.50
}
fn default_contrast() -> f64 {
    0.50
}
fn default_gamma() -> f64 {
    1.00
}
fn default_vibrance() -> i32 {
    50
}

impl ColorPreset {
    pub fn neutral(name: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            brightness: 0.50,
            contrast: 0.50,
            gamma: 1.00,
            vibrance: 50,
            temperature: 0,
            rgb_gamma: [0.0, 0.0, 0.0],
            hotkey: None,
        }
    }

    pub fn reset_values(&mut self) {
        self.brightness = 0.50;
        self.contrast = 0.50;
        self.gamma = 1.00;
        self.vibrance = 50;
        self.temperature = 0;
        self.rgb_gamma = [0.0, 0.0, 0.0];
    }

    pub fn clamped(&self) -> Self {
        let mut c = self.clone();
        c.brightness = c.brightness.clamp(0.0, 1.0);
        c.contrast = c.contrast.clamp(0.0, 1.0);
        c.gamma = c.gamma.clamp(0.4, 2.8);
        c.vibrance = c.vibrance.clamp(0, 100);
        c.temperature = c.temperature.clamp(-100, 100);
        for g in &mut c.rgb_gamma {
            *g = g.clamp(-0.5, 0.5);
        }
        c
    }

    pub fn summary_line_for_lang(&self, lang: Language) -> String {
        match lang {
            Language::Ru => format!(
                "Ярк {:.2}  ·  Кон {:.2}  ·  Гам {:.2}  ·  Нас {}%",
                self.brightness, self.contrast, self.gamma, self.vibrance
            ),
            Language::En => format!(
                "Bri {:.2}  ·  Con {:.2}  ·  Gam {:.2}  ·  Vib {}%",
                self.brightness, self.contrast, self.gamma, self.vibrance
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessPresetBinding {
    pub id: String,
    /// Foreign key to `ColorPreset::id`
    pub preset_id: String,
    /// Optional hotkey to directly activate/toggle this preset when the parent process is focused
    #[serde(default)]
    pub hotkey: Option<HotkeySpec>,
}

impl ProcessPresetBinding {
    pub fn new(preset_id: impl Into<String>, hotkey: Option<HotkeySpec>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            preset_id: preset_id.into(),
            hotkey,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRule {
    pub id: String,
    /// Process executable name (e.g., "GameApp.exe" or "cs2.exe")
    pub process_name: String,
    /// Optional cached full path to the executable for displaying its native Windows icon
    #[serde(default)]
    pub exe_path: Option<String>,
    /// Legacy single-preset field for automatic migration from older config.json files
    #[serde(default, skip_serializing)]
    pub preset_id: String,
    /// Ordered list of presets bound to this process, each with its own optional hotkey
    #[serde(default)]
    pub bindings: Vec<ProcessPresetBinding>,
    /// If true, automatically applies the first/remembered bound preset when this process gains focus.
    /// If false, stays on desktop colors until activated by a binding hotkey or cycle hotkey.
    #[serde(default = "default_true")]
    pub auto_apply: bool,
    #[serde(default)]
    pub monitor: MonitorTarget,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl ProcessRule {
    pub fn new(
        process_name: impl Into<String>,
        exe_path: Option<String>,
        preset_id: impl Into<String>,
        monitor: MonitorTarget,
    ) -> Self {
        let pid = preset_id.into();
        let bindings = if pid.is_empty() {
            Vec::new()
        } else {
            vec![ProcessPresetBinding::new(pid, None)]
        };
        Self {
            id: Uuid::new_v4().to_string(),
            process_name: normalize_process_name(&process_name.into()),
            exe_path,
            preset_id: String::new(),
            bindings,
            auto_apply: true,
            monitor,
            enabled: true,
        }
    }

    pub fn matches_process(&self, active_exe: &str) -> bool {
        if !self.enabled || self.process_name.trim().is_empty() {
            return false;
        }
        let target = normalize_process_key(&self.process_name);
        let active = normalize_process_key(active_exe);
        !target.is_empty() && target == active
    }

    pub fn find_binding_by_hotkey(&self, spec: &HotkeySpec) -> Option<&ProcessPresetBinding> {
        self.bindings
            .iter()
            .find(|b| b.hotkey.as_ref() == Some(spec))
    }
}

/// Normalize display name: trim spaces and keep clean exe name.
pub fn normalize_process_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Strip path if user pasted a full path
    let file = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed);
    file.to_string()
}

/// Case-insensitive stem comparison (so "GameApp" and "GameApp.exe" both match).
pub fn normalize_process_key(raw: &str) -> String {
    let name = normalize_process_name(raw).to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalHotkeys {
    pub toggle_master: Option<HotkeySpec>,
    pub cycle_preset: Option<HotkeySpec>,
}

impl Default for GlobalHotkeys {
    fn default() -> Self {
        Self {
            toggle_master: Some(HotkeySpec::new(true, true, false, false, 0x50, "P")), // Ctrl+Alt+P
            cycle_preset: Some(HotkeySpec::new(true, true, false, false, 0x27, "Right")), // Ctrl+Alt+Right
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default = "default_true")]
    pub minimize_to_tray_on_close: bool,
    #[serde(default)]
    pub launch_on_startup: bool,
    #[serde(default = "default_true")]
    pub smooth_transition: bool,
    #[serde(default = "default_transition_ms")]
    pub transition_ms: u32,
    #[serde(default = "default_true")]
    pub gamma_guard_enabled: bool,
    #[serde(default = "default_guard_ms")]
    pub gamma_guard_interval_ms: u32,
    #[serde(default = "default_true")]
    pub osd_enabled: bool,
    #[serde(default)]
    pub osd_position: OsdPosition,
    #[serde(default = "default_osd_duration")]
    pub osd_duration_ms: u32,
    /// Additional user OSD scale multiplier in percent (75..=200, default 100), applied on top of monitor DPI
    #[serde(default = "default_osd_scale")]
    pub osd_scale_percent: u32,
    #[serde(default = "default_monitor_for_manual")]
    pub default_monitor: MonitorTarget,
    /// Optional global hotkeys assigned directly to presets (disabled by default)
    #[serde(default)]
    pub global_preset_hotkeys_enabled: bool,
    /// Persisted UI collapsible panel state: RGB channels section in Presets editor
    #[serde(default)]
    pub ui_show_rgb_channels: bool,
    /// Persisted UI collapsible panel state: Color curve (LUT) section in Presets editor
    #[serde(default = "default_true")]
    pub ui_show_lut_curve: bool,
    /// Persisted last selected preset ID across hide-to-tray & restarts
    #[serde(default)]
    pub ui_selected_preset_id: Option<String>,
    #[serde(default)]
    pub hotkeys: GlobalHotkeys,
    #[serde(default)]
    pub presets: Vec<ColorPreset>,
    #[serde(default)]
    pub rules: Vec<ProcessRule>,
}

fn default_transition_ms() -> u32 {
    160
}
fn default_guard_ms() -> u32 {
    500
}
fn default_osd_duration() -> u32 {
    2200
}
fn default_osd_scale() -> u32 {
    100
}
fn default_monitor_for_manual() -> MonitorTarget {
    MonitorTarget::Primary
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            language: Language::Ru,
            start_minimized: false,
            minimize_to_tray_on_close: true,
            launch_on_startup: false,
            smooth_transition: true,
            transition_ms: default_transition_ms(),
            gamma_guard_enabled: true,
            gamma_guard_interval_ms: default_guard_ms(),
            osd_enabled: true,
            osd_position: OsdPosition::TopRight,
            osd_duration_ms: default_osd_duration(),
            osd_scale_percent: default_osd_scale(),
            default_monitor: MonitorTarget::Primary,
            global_preset_hotkeys_enabled: false,
            ui_show_rgb_channels: false,
            ui_show_lut_curve: true,
            ui_selected_preset_id: None,
            hotkeys: GlobalHotkeys::default(),
            presets: Vec::new(),
            rules: Vec::new(),
        }
    }
}

impl AppConfig {
    /// Default PrismSettings configuration directory (`%APPDATA%\PrismSettings`).
    pub fn default_config_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("PrismSettings")
    }

    fn location_marker_path() -> PathBuf {
        Self::default_config_dir().join("config_location.txt")
    }

    /// Active configuration directory (either default or user-relocated via `config_location.txt`).
    pub fn config_dir() -> PathBuf {
        let marker = Self::location_marker_path();
        if let Ok(raw) = fs::read_to_string(&marker) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_absolute() {
                    return p;
                }
            }
        }
        Self::default_config_dir()
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    /// Move `config.json` to `new_dir`, persist the new location pointer, and remove the old file.
    pub fn move_config_to_dir(&self, new_dir: &Path) -> Result<PathBuf> {
        let old_path = Self::config_path();
        fs::create_dir_all(new_dir)
            .with_context(|| format!("create target config dir {}", new_dir.display()))?;
        let new_path = new_dir.join("config.json");

        let same_target = old_path
            .to_string_lossy()
            .eq_ignore_ascii_case(&new_path.to_string_lossy());
        if same_target {
            self.save()?;
            return Ok(new_path);
        }

        // Write config atomically to the new destination first
        let tmp = new_dir.join("config.json.tmp");
        let payload = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, payload)?;
        if new_path.exists() {
            let _ = fs::remove_file(&new_path);
        }
        fs::rename(&tmp, &new_path)?;

        // Update pointer file in default config dir
        let default_dir = Self::default_config_dir();
        fs::create_dir_all(&default_dir)?;
        let marker = Self::location_marker_path();
        let is_back_to_default = new_dir
            .to_string_lossy()
            .eq_ignore_ascii_case(&default_dir.to_string_lossy());
        if is_back_to_default {
            if marker.exists() {
                let _ = fs::remove_file(&marker);
            }
        } else {
            fs::write(&marker, new_dir.to_string_lossy().as_bytes())?;
        }

        // Remove old config file after new location is safely written and recorded
        if old_path.exists() {
            let _ = fs::remove_file(&old_path);
        }

        Ok(new_path)
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = fs::read_to_string(&path) {
            match serde_json::from_str::<AppConfig>(&text) {
                Ok(mut cfg) => {
                    let fallback_id = cfg.presets.first().map(|p| p.id.clone());
                    // Migrate legacy single `preset_id` rules into `bindings`
                    for rule in &mut cfg.rules {
                        if rule.bindings.is_empty() && !rule.preset_id.is_empty() {
                            let pid = if cfg.presets.iter().any(|p| p.id == rule.preset_id) {
                                Some(rule.preset_id.clone())
                            } else {
                                fallback_id.clone()
                            };
                            if let Some(pid) = pid {
                                rule.bindings.push(ProcessPresetBinding::new(pid, None));
                            }
                        }
                        rule.preset_id.clear();
                    }
                    return cfg;
                }
                Err(err) => {
                    log::warn!("Failed to parse config at {}: {err}", path.display());
                }
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<()> {
        let dir = Self::config_dir();
        fs::create_dir_all(&dir).with_context(|| format!("create dir {}", dir.display()))?;
        let path = Self::config_path();
        let tmp = dir.join("config.json.tmp");
        let payload = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, payload)?;
        // Atomic-ish replace on Windows
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn find_preset(&self, id: &str) -> Option<&ColorPreset> {
        self.presets.iter().find(|p| p.id == id)
    }

    pub fn find_preset_mut(&mut self, id: &str) -> Option<&mut ColorPreset> {
        self.presets.iter_mut().find(|p| p.id == id)
    }

    pub fn find_matching_rule(&self, exe_name: &str) -> Option<&ProcessRule> {
        self.rules.iter().find(|r| r.matches_process(exe_name))
    }

    /// Collect all unique HotkeySpecs configured across global actions, process-preset bindings, and global preset hotkeys.
    pub fn all_unique_hotkeys(&self) -> Vec<HotkeySpec> {
        let mut out: Vec<HotkeySpec> = Vec::new();
        let mut push_unique = |opt: Option<&HotkeySpec>| {
            if let Some(hk) = opt {
                if !out.contains(hk) {
                    out.push(hk.clone());
                }
            }
        };
        push_unique(self.hotkeys.toggle_master.as_ref());
        push_unique(self.hotkeys.cycle_preset.as_ref());
        for rule in &self.rules {
            for b in &rule.bindings {
                push_unique(b.hotkey.as_ref());
            }
        }
        if self.global_preset_hotkeys_enabled {
            for preset in &self.presets {
                push_unique(preset.hotkey.as_ref());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_process_matching() {
        let rule = ProcessRule::new("GameApp.exe", None, "p1", MonitorTarget::Auto);
        assert!(rule.matches_process("GameApp.exe"));
        assert!(rule.matches_process("gameapp"));
        assert!(rule.matches_process(r"C:\Program Files\Studio\GameApp.exe"));
        assert!(!rule.matches_process("notepad.exe"));
    }

    #[test]
    fn test_config_roundtrip() {
        let cfg = AppConfig::default();
        assert!(cfg.presets.is_empty(), "No built-in presets by default");
        assert!(cfg.rules.is_empty(), "No built-in processes by default");
        let json = serde_json::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn test_unique_hotkeys_deduplicates_across_processes() {
        let mut cfg = AppConfig::default();
        let p = ColorPreset::neutral("Test");
        let ctrl_alt_1 = HotkeySpec::new(true, true, false, false, 0x31, "1");
        let mut r1 = ProcessRule::new("app1.exe", None, p.id.clone(), MonitorTarget::Auto);
        r1.bindings[0].hotkey = Some(ctrl_alt_1.clone());
        let mut r2 = ProcessRule::new("app2.exe", None, p.id.clone(), MonitorTarget::Auto);
        r2.bindings[0].hotkey = Some(ctrl_alt_1.clone());
        cfg.presets.push(p);
        cfg.rules.push(r1);
        cfg.rules.push(r2);

        let all = cfg.all_unique_hotkeys();
        let count = all.iter().filter(|h| *h == &ctrl_alt_1).count();
        assert_eq!(count, 1, "Shared per-process hotkey should register once");
    }

    #[test]
    fn test_global_preset_hotkeys_optional_and_off_by_default() {
        let mut cfg = AppConfig::default();
        assert!(!cfg.global_preset_hotkeys_enabled);
        let extra = HotkeySpec::new(true, true, false, false, 0x39, "9");
        let mut p = ColorPreset::neutral("Test");
        p.hotkey = Some(extra.clone());
        cfg.presets.push(p);

        assert!(
            !cfg.all_unique_hotkeys().contains(&extra),
            "Global preset hotkey must not register while disabled"
        );

        cfg.global_preset_hotkeys_enabled = true;
        assert!(
            cfg.all_unique_hotkeys().contains(&extra),
            "Global preset hotkey must register once enabled"
        );
    }
}
