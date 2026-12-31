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
    #[serde(rename = "parakeet-tdt-v3")]
    ParakeetTdtV3,
    #[serde(rename = "whisper-base-multi")]
    WhisperBaseMulti,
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
            Self::ParakeetTdtV3 => "parakeet-tdt-v3",
            Self::WhisperBaseMulti => "whisper-base-multi",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Int8_71Mb => "Peel 71 MB (EN)",
            Self::Int4_46Mb => "Peel 46 MB (EN)",
            Self::ParakeetTdtV3 => "Parakeet TDT v3 (640 MB)",
            Self::WhisperBaseMulti => "Whisper Base (99 langs)",
        }
    }

    pub fn is_peel(self) -> bool {
        matches!(self, Self::Int8_71Mb | Self::Int4_46Mb)
    }

    pub fn supports_live_captions(self) -> bool {
        self.is_peel()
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
            Self::Off => "Off (Raw ASR)",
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VoiceIsolationMode {
    #[default]
    DpdfNet2,
    VoxLock,
    PrivateWhisper,
    Off,
}

impl VoiceIsolationMode {
    pub fn personalized(self) -> bool {
        matches!(self, Self::VoxLock | Self::PrivateWhisper)
    }

    pub fn profile_path(self) -> PathBuf {
        if self == Self::PrivateWhisper {
            app_data_dir().join("whisper_profile.wav")
        } else {
            voice_profile_path()
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DpdfNet2 => "DPDFNet-2 (Noise Cancel · 10 MB)",
            Self::PrivateWhisper => "Private Whisper",
            Self::VoxLock => "Office (VoxLock + WeSpeaker)",
            Self::Off => "Off (Raw mic)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::DpdfNet2 => "DPDFNet-2",
            Self::PrivateWhisper => "Private Whisper",
            Self::VoxLock => "Office",
            Self::Off => "Off",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WhisperMode {
    #[default]
    Auto,
    On,
    Off,
}

impl WhisperMode {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::On => "Always On",
            Self::Off => "Off",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VoiceMacro {
    pub trigger: String,
    pub expansion: String,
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
    pub cleanup_idle_unload_secs: u64,
    pub retention_days: u32,
    pub threads: i32,
    pub hotwords: Vec<String>,
    pub microphone: Option<String>,
    pub overlay_left: Option<i32>,
    pub overlay_top: Option<i32>,

    // Context and audio options
    pub voice_isolation: VoiceIsolationMode,
    pub soft_voice_boost: bool,
    pub whisper_mode: WhisperMode,
    pub whisper_raw_mic: bool,
    pub auto_context_enabled: bool,
    pub workspace_hotwords_enabled: bool,
    pub clipboard_context_enabled: bool,
    pub audio_ducking_enabled: bool,
    pub audio_duck_percent: u8,
    pub live_captions_enabled: bool,
    pub scratchpad_catch_enabled: bool,
    pub scratchpad_markdown_path: Option<String>,
    pub self_learning_enabled: bool,
    pub auto_incognito_enabled: bool,
    pub spoken_scratch_that_enabled: bool,
    pub spoken_send_it_enabled: bool,
    pub macros_enabled: bool,
    pub voice_macros: Vec<VoiceMacro>,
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
            cleanup_idle_unload_secs: 300,
            retention_days: 30,
            threads: default_threads(),
            hotwords: Vec::new(),
            microphone: None,
            overlay_left: None,
            overlay_top: None,

            voice_isolation: VoiceIsolationMode::DpdfNet2,
            soft_voice_boost: true,
            whisper_mode: WhisperMode::Auto,
            whisper_raw_mic: false,
            auto_context_enabled: true,
            workspace_hotwords_enabled: true,
            clipboard_context_enabled: true,
            audio_ducking_enabled: true,
            audio_duck_percent: 15,
            live_captions_enabled: true,
            scratchpad_catch_enabled: true,
            scratchpad_markdown_path: None,
            self_learning_enabled: true,
            auto_incognito_enabled: true,
            spoken_scratch_that_enabled: false,
            spoken_send_it_enabled: false,
            macros_enabled: true,
            voice_macros: default_voice_macros(),
        }
    }
}

pub fn default_voice_macros() -> Vec<VoiceMacro> {
    vec![
        VoiceMacro {
            trigger: "insert today's date".into(),
            expansion: "{{date}}".into(),
        },
        VoiceMacro {
            trigger: "insert current time".into(),
            expansion: "{{time}}".into(),
        },
        VoiceMacro {
            trigger: "insert git branch".into(),
            expansion: "{{git_branch}}".into(),
        },
        VoiceMacro {
            trigger: "insert last commit".into(),
            expansion: "{{git_commit}}".into(),
        },
        VoiceMacro {
            trigger: "paste clipboard as list".into(),
            expansion: "{{clipboard_list}}".into(),
        },
    ]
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
        if !matches!(self.cleanup_idle_unload_secs, 0 | 120 | 300 | 900) {
            self.cleanup_idle_unload_secs = 300;
        }
        if !matches!(self.retention_days, 0 | 7 | 30 | 90) {
            self.retention_days = 30;
        }
        self.threads = self.threads.clamp(1, 16);
        self.audio_duck_percent = self.audio_duck_percent.clamp(0, 80);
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
        self.scratchpad_markdown_path = self
            .scratchpad_markdown_path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        self.voice_macros = self
            .voice_macros
            .into_iter()
            .filter_map(|m| {
                let trigger = m.trigger.trim().to_string();
                let expansion = m.expansion.trim().to_string();
                if trigger.is_empty() || expansion.is_empty() {
                    None
                } else {
                    Some(VoiceMacro { trigger, expansion })
                }
            })
            .collect();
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

pub fn denoiser_models_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("FLOWLOCAL_DENOISER_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    app_data_dir().join("Models").join("denoiser")
}

pub fn voice_profile_path() -> PathBuf {
    app_data_dir().join("voice_profile.wav")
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
            audio_duck_percent: 200,
            hotwords: vec!["  Kubernetes ".into(), "".into()],
            microphone: Some("  ".into()),
            ..Default::default()
        }
        .normalized();
        assert_eq!(s.shortcut_modifiers, vec!["Ctrl", "Win"]);
        assert_eq!(s.double_tap_interval_ms, 150);
        assert_eq!(s.threads, 16);
        assert_eq!(s.audio_duck_percent, 80);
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
