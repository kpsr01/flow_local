use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const KNOWN_MODIFIERS: [&str; 4] = ["Ctrl", "Alt", "Shift", "Win"];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelVariant {
    #[serde(rename = "71mb")]
    Int8_71Mb,
    #[serde(rename = "46mb")]
    Int4_46Mb,
}

impl Default for ModelVariant {
    fn default() -> Self {
        Self::Int8_71Mb
    }
}

impl ModelVariant {
    pub fn folder_name(self) -> &'static str {
        match self {
            Self::Int8_71Mb => "71mb",
            Self::Int4_46Mb => "46mb",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Int8_71Mb => "71 MB (INT8)",
            Self::Int4_46Mb => "46 MB (INT4)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CleanupModel {
    #[default]
    #[serde(rename = "s1-mini")]
    S1Mini,
    #[serde(rename = "sotto-350m")]
    Sotto350m,
    #[serde(rename = "off")]
    Off,
}

impl CleanupModel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sotto350m => "Sotto LFM2.5-350M",
            Self::S1Mini => "S1-mini by Superwhisper",
            Self::Off => "Off (Raw Peel)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Sotto350m => "Sotto 350M",
            Self::S1Mini => "S1-mini",
            Self::Off => "Raw",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CleanupStyling {
    Casual,
    SemiCasual,
    #[default]
    SemiFormal,
    Formal,
}

impl CleanupStyling {
    pub fn as_control_value(self) -> &'static str {
        match self {
            Self::Casual => "casual",
            Self::SemiCasual => "semi-casual",
            Self::SemiFormal => "semi-formal",
            Self::Formal => "formal",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Casual => "Casual",
            Self::SemiCasual => "Semi-casual",
            Self::SemiFormal => "Semi-formal",
            Self::Formal => "Formal",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CleanupStructure {
    #[default]
    Prose,
    Lists,
}

impl CleanupStructure {
    pub fn as_control_value(self) -> &'static str {
        match self {
            Self::Prose => "prose",
            Self::Lists => "lists",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Prose => "Prose",
            Self::Lists => "Lists",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CleanupContext {
    #[default]
    General,
    Email,
}

impl CleanupContext {
    pub fn as_control_value(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Email => "email",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Email => "Email",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub shortcut_modifiers: Vec<String>,
    pub hands_free_enabled: bool,
    pub double_tap_interval_ms: u64,
    pub model_variant: ModelVariant,
    pub cleanup_model: CleanupModel,
    pub cleanup_styling: CleanupStyling,
    pub cleanup_structure: CleanupStructure,
    pub cleanup_context: CleanupContext,
    pub retention_days: u32,
    pub threads: i32,
    pub hotwords: Vec<String>,
    pub microphone: Option<String>,
    pub overlay_left: Option<i32>,
    pub overlay_top: Option<i32>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            shortcut_modifiers: vec!["Ctrl".to_string(), "Win".to_string()],
            hands_free_enabled: true,
            double_tap_interval_ms: 400,
            model_variant: ModelVariant::Int8_71Mb,
            cleanup_model: CleanupModel::S1Mini,
            cleanup_styling: CleanupStyling::SemiFormal,
            cleanup_structure: CleanupStructure::Prose,
            cleanup_context: CleanupContext::General,
            retention_days: 30,
            threads: default_threads(),
            hotwords: Vec::new(),
            microphone: None,
            overlay_left: None,
            overlay_top: None,
        }
    }
}

fn default_threads() -> i32 {
    std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4) as i32)
        .unwrap_or(3)
}

impl AppSettings {
    pub fn normalized(mut self) -> Self {
        let mut mods = Vec::new();
        for known in KNOWN_MODIFIERS {
            if self
                .shortcut_modifiers
                .iter()
                .any(|m| m.trim().eq_ignore_ascii_case(known))
            {
                mods.push(known.to_string());
            }
        }
        if mods.is_empty() {
            mods = vec!["Ctrl".to_string(), "Win".to_string()];
        }
        self.shortcut_modifiers = mods;
        self.double_tap_interval_ms = self.double_tap_interval_ms.clamp(150, 2000);
        if !matches!(self.retention_days, 0 | 7 | 30 | 90) {
            self.retention_days = 30;
        }
        self.threads = self.threads.clamp(1, 16);
        self.hotwords = self
            .hotwords
            .into_iter()
            .map(|w| w.trim().to_string())
            .filter(|w| !w.is_empty())
            .collect();
        self.microphone = self
            .microphone
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());
        self
    }

    pub fn shortcut_label(&self) -> String {
        self.shortcut_modifiers.join("+")
    }
}

pub fn app_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("FlowLocal");
        }
    }
    std::env::temp_dir().join("FlowLocal")
}

pub fn models_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("FLOWLOCAL_MODELS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    app_data_dir().join("Models").join("peel-listen-1")
}

pub fn cleanup_models_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("FLOWLOCAL_CLEANUP_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    app_data_dir().join("Models").join("cleanup")
}

pub fn llama_runtime_dir() -> PathBuf {
    app_data_dir().join("Runtime").join("llama-cpp")
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

pub fn load_settings(path: &Path) -> AppSettings {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<AppSettings>(&text)
            .map(AppSettings::normalized)
            .unwrap_or_default(),
        Err(_) => AppSettings::default(),
    }
}

pub fn save_settings(path: &Path, settings: &AppSettings) -> std::io::Result<()> {
    let normalized = settings.clone().normalized();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, json)?;
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_modifiers_and_bounds() {
        let s = AppSettings {
            shortcut_modifiers: vec!["win".into(), "CTRL".into(), "bad".into()],
            double_tap_interval_ms: 50,
            threads: 99,
            hotwords: vec!["  Kubernetes ".into(), "".into()],
            microphone: Some("  ".into()),
            ..Default::default()
        }
        .normalized();
        assert_eq!(s.shortcut_modifiers, vec!["Ctrl", "Win"]);
        assert_eq!(s.double_tap_interval_ms, 150);
        assert_eq!(s.threads, 16);
        assert_eq!(s.hotwords, vec!["Kubernetes"]);
        assert_eq!(s.microphone, None);
    }

    #[test]
    fn falls_back_to_default_modifiers_when_empty() {
        let s = AppSettings {
            shortcut_modifiers: vec![],
            ..Default::default()
        }
        .normalized();
        assert_eq!(s.shortcut_modifiers, vec!["Ctrl", "Win"]);
    }
}
