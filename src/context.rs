use crate::cleanup::CleanupOptions;
use crate::insert::get_clipboard_text;
use crate::settings::{AppSettings, CleanupContext, CleanupStyling};
use crate::target::ActiveTarget;
use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    UIA_ButtonControlTypeId, UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_ImageControlTypeId, UIA_ListItemControlTypeId,
    UIA_PaneControlTypeId, UIA_TextPatternId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppCategory {
    General,
    Chat,
    Email,
    Code,
    BrowserSearch,
    DesktopShell,
}

#[derive(Clone, Debug)]
pub struct ContextSnapshot {
    pub process_name: String,
    pub is_incognito: bool,
    pub has_editable_focus: bool,
    pub is_address_or_search: bool,
    pub can_spoken_submit: bool,
    pub effective_cleanup: CleanupOptions,
    pub dynamic_hotwords: Vec<String>,
    pub workspace_dir: Option<PathBuf>,
}

impl ContextSnapshot {
    pub fn capture(target: Option<&ActiveTarget>, settings: &AppSettings) -> Self {
        let process_name = target
            .map(|t| t.process_name.clone())
            .unwrap_or_else(|| "Desktop".into());
        let (window_title, class_name) = target
            .map(|t| query_window_title_and_class(HWND(t.hwnd as *mut _)))
            .unwrap_or_default();

        let proc_low = process_name.to_ascii_lowercase();
        let title_low = window_title.to_ascii_lowercase();

        let is_incognito =
            settings.auto_incognito_enabled && detect_incognito(&proc_low, &title_low);
        let uia = query_uia_focus_info(&proc_low, &class_name, target.is_some());

        let category = classify_app(&proc_low, &title_low, &class_name, &uia.focused_name);
        let is_address_or_search =
            category == AppCategory::BrowserSearch || uia.is_search_or_address;

        let has_editable_focus = if target.is_none() || category == AppCategory::DesktopShell {
            false
        } else {
            uia.is_editable
        };

        let effective_cleanup = if settings.auto_context_enabled {
            route_cleanup_options(category, settings)
        } else {
            CleanupOptions {
                styling: settings.cleanup_styling,
                structure: settings.cleanup_structure,
                context: settings.cleanup_context,
            }
        };

        let can_spoken_submit = matches!(category, AppCategory::Chat | AppCategory::Code)
            || is_ai_chat_tab(&title_low)
            || target.is_some_and(|t| t.is_terminal);

        let mut workspace_dir = None;
        let mut dynamic_hotwords = Vec::new();
        if !is_incognito {
            if settings.workspace_hotwords_enabled {
                workspace_dir = detect_workspace_dir(&window_title, category);
                collect_title_hotwords(&window_title, &uia.focused_name, &mut dynamic_hotwords);
                if let Some(dir) = workspace_dir.as_deref() {
                    collect_workspace_hotwords(dir, &mut dynamic_hotwords);
                }
            }
            if settings.clipboard_context_enabled
                && let Some(clip) = get_clipboard_text()
                && clip.len() <= 2400
            {
                collect_text_hotwords(&clip, &mut dynamic_hotwords, 18);
            }
            dedup_cap_hotwords(&mut dynamic_hotwords, 42);
        }

        Self {
            process_name,
            is_incognito,
            has_editable_focus,
            is_address_or_search,
            can_spoken_submit,
            effective_cleanup,
            dynamic_hotwords,
            workspace_dir,
        }
    }
}

#[derive(Default)]
struct UiaFocusInfo {
    is_editable: bool,
    is_search_or_address: bool,
    focused_name: String,
}

fn query_uia_focus_info(proc_low: &str, class_name: &str, has_target: bool) -> UiaFocusInfo {
    if !has_target {
        return UiaFocusInfo {
            is_editable: false,
            is_search_or_address: false,
            focused_name: String::new(),
        };
    }

    // Desktop shell windows have no editable input
    if matches!(class_name, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        return UiaFocusInfo {
            is_editable: false,
            is_search_or_address: false,
            focused_name: String::new(),
        };
    }

    // Terminals and modern Electron/Chromium apps often report custom/pane UIA controls
    // even when actively focused in a text area — default to editable unless clearly non-editable.
    let is_web_or_terminal = is_browser_or_electron_or_terminal(proc_low);

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let did_init = hr.is_ok();
        let res = (|| -> Option<UiaFocusInfo> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let elem = uia.GetFocusedElement().ok()?;
            let ctrl_type = elem.CurrentControlType().ok()?;
            let focused_name = elem
                .CurrentName()
                .ok()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let name_low = focused_name.to_ascii_lowercase();
            let is_search_or_address = name_low.contains("address and search")
                || name_low.contains("search or enter")
                || name_low == "search"
                || name_low.contains("search box")
                || name_low.contains("search bar");

            let has_writable_value = elem
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
                .map(|v| !v.CurrentIsReadOnly().unwrap_or_default().as_bool())
                .unwrap_or(false);
            let has_text_pattern = elem
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .is_ok();

            let is_editable = if ctrl_type == UIA_EditControlTypeId
                || ctrl_type == UIA_ComboBoxControlTypeId
                || has_writable_value
            {
                true
            } else if ctrl_type == UIA_DocumentControlTypeId || has_text_pattern {
                // Document controls in editors/browsers/Word/Notepad are editable unless PDF viewer
                !proc_low.contains("acrobat")
                    && !proc_low.contains("sumatrapdf")
                    && !proc_low.contains("foxit")
            } else if ctrl_type == UIA_ButtonControlTypeId
                || ctrl_type == UIA_ListItemControlTypeId
                || ctrl_type == UIA_ImageControlTypeId
            {
                false
            } else if ctrl_type == UIA_PaneControlTypeId || ctrl_type == UIA_WindowControlTypeId {
                is_web_or_terminal
            } else {
                is_web_or_terminal
            };

            Some(UiaFocusInfo {
                is_editable,
                is_search_or_address,
                focused_name,
            })
        })();
        if did_init {
            CoUninitialize();
        }
        res.unwrap_or(UiaFocusInfo {
            is_editable: true,
            is_search_or_address: false,
            focused_name: String::new(),
        })
    }
}

fn query_window_title_and_class(hwnd: HWND) -> (String, String) {
    unsafe {
        let mut title_buf = vec![0u16; 512];
        let tlen = GetWindowTextW(hwnd, &mut title_buf);
        let title = if tlen > 0 {
            String::from_utf16_lossy(&title_buf[..tlen as usize])
        } else {
            String::new()
        };

        let mut cls_buf = vec![0u16; 256];
        let clen = GetClassNameW(hwnd, &mut cls_buf);
        let cls = if clen > 0 {
            String::from_utf16_lossy(&cls_buf[..clen as usize])
        } else {
            String::new()
        };
        (title, cls)
    }
}

pub fn detect_incognito(proc_name: &str, window_title: &str) -> bool {
    let proc_low = proc_name.to_ascii_lowercase();
    let title_low = window_title.to_ascii_lowercase();
    let sensitive_proc = matches!(
        proc_low.as_str(),
        "1password.exe"
            | "bitwarden.exe"
            | "keepass.exe"
            | "keepassxc.exe"
            | "dashlane.exe"
            | "enpass.exe"
            | "credentialuibroker.exe"
            | "consent.exe"
    );
    if sensitive_proc {
        return true;
    }
    title_low.contains("inprivate")
        || title_low.contains("incognito")
        || title_low.contains("private browsing")
        || title_low.contains("tor browser")
        || title_low.contains("1password")
        || title_low.contains("bitwarden")
        || title_low.contains("keepass")
}

pub fn classify_app(
    proc_name: &str,
    window_title: &str,
    class_name: &str,
    focused_name: &str,
) -> AppCategory {
    let proc_low = proc_name.to_ascii_lowercase();
    let title_low = window_title.to_ascii_lowercase();
    if matches!(class_name, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        return AppCategory::DesktopShell;
    }
    let fn_low = focused_name.to_ascii_lowercase();
    if fn_low.contains("address and search") || fn_low.contains("search or enter") {
        return AppCategory::BrowserSearch;
    }

    if matches!(
        proc_low.as_str(),
        "slack.exe"
            | "discord.exe"
            | "ms-teams.exe"
            | "teams.exe"
            | "whatsapp.exe"
            | "telegram.exe"
            | "signal.exe"
            | "messenger.exe"
            | "element.exe"
    ) {
        return AppCategory::Chat;
    }

    if matches!(
        proc_low.as_str(),
        "outlook.exe" | "olk.exe" | "thunderbird.exe" | "hxmail.exe" | "mailspring.exe"
    ) {
        return AppCategory::Email;
    }

    if matches!(
        proc_low.as_str(),
        "code.exe"
            | "code - insiders.exe"
            | "cursor.exe"
            | "windsurf.exe"
            | "devenv.exe"
            | "idea64.exe"
            | "clion64.exe"
            | "pycharm64.exe"
            | "rustrover64.exe"
            | "webstorm64.exe"
            | "goland64.exe"
            | "windowsterminal.exe"
            | "wt.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "cmd.exe"
            | "wezterm-gui.exe"
            | "alacritty.exe"
            | "zed.exe"
            | "t3-code.exe"
            | "t3code.exe"
    ) {
        return AppCategory::Code;
    }

    // Browser tab heuristics by title
    if is_browser_process(&proc_low) {
        if title_low.contains("gmail")
            || title_low.contains("outlook")
            || title_low.contains("proton mail")
            || title_low.contains("fastmail")
            || title_low.contains("yahoo mail")
        {
            return AppCategory::Email;
        }
        if title_low.contains("slack")
            || title_low.contains("discord")
            || title_low.contains("whatsapp")
            || title_low.contains("telegram")
            || title_low.contains("microsoft teams")
            || title_low.contains("x.com")
            || title_low.contains("messages")
        {
            return AppCategory::Chat;
        }
        if title_low.contains("github")
            || title_low.contains("gitlab")
            || title_low.contains("stack overflow")
            || title_low.contains("pull request")
        {
            return AppCategory::Code;
        }
    }

    AppCategory::General
}

fn is_browser_process(proc_low: &str) -> bool {
    matches!(
        proc_low,
        "chrome.exe"
            | "msedge.exe"
            | "firefox.exe"
            | "brave.exe"
            | "arc.exe"
            | "opera.exe"
            | "vivaldi.exe"
            | "zen.exe"
    )
}

fn is_browser_or_electron_or_terminal(proc_low: &str) -> bool {
    is_browser_process(proc_low)
        || matches!(
            proc_low,
            "code.exe"
                | "cursor.exe"
                | "windsurf.exe"
                | "slack.exe"
                | "discord.exe"
                | "ms-teams.exe"
                | "teams.exe"
                | "notion.exe"
                | "obsidian.exe"
                | "windowsterminal.exe"
                | "wt.exe"
                | "powershell.exe"
                | "pwsh.exe"
                | "cmd.exe"
                | "wezterm-gui.exe"
                | "alacritty.exe"
                | "t3-code.exe"
                | "t3code.exe"
                | "electron.exe"
                | "whatsapp.exe"
                | "telegram.exe"
        )
}

fn is_ai_chat_tab(title_low: &str) -> bool {
    title_low.contains("chatgpt")
        || title_low.contains("claude")
        || title_low.contains("gemini")
        || title_low.contains("perplexity")
        || title_low.contains("t3 code")
        || title_low.contains("t3 chat")
}

pub fn route_cleanup_options(category: AppCategory, settings: &AppSettings) -> CleanupOptions {
    match category {
        AppCategory::Chat => CleanupOptions {
            styling: CleanupStyling::Casual,
            structure: settings.cleanup_structure,
            context: CleanupContext::General,
        },
        AppCategory::Email => CleanupOptions {
            styling: CleanupStyling::SemiFormal,
            structure: settings.cleanup_structure,
            context: CleanupContext::Email,
        },
        AppCategory::Code => CleanupOptions {
            styling: CleanupStyling::SemiCasual,
            structure: settings.cleanup_structure,
            context: CleanupContext::General,
        },
        AppCategory::BrowserSearch | AppCategory::DesktopShell | AppCategory::General => {
            CleanupOptions {
                styling: settings.cleanup_styling,
                structure: settings.cleanup_structure,
                context: settings.cleanup_context,
            }
        }
    }
}

/// Remove trailing sentence period when pasting into browser URL/search inputs.
pub fn format_for_target_field(text: &str, ctx: &ContextSnapshot) -> String {
    if ctx.is_address_or_search {
        text.trim_end_matches('.').trim().to_string()
    } else {
        text.to_string()
    }
}

fn collect_title_hotwords(title: &str, focused_name: &str, out: &mut Vec<String>) {
    collect_text_hotwords(title, out, 16);
    collect_text_hotwords(focused_name, out, 8);
}

/// Extract proper nouns, filenames, CamelCase, snake_case, and technical identifiers.
pub fn collect_text_hotwords(text: &str, out: &mut Vec<String>, max_items: usize) {
    let mut added = 0usize;
    for raw in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '|' | '—' | '–' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '\''
                    | ',' | ';' | ':' | '!' | '?' | '\\' | '/'
            )
    }) {
        if added >= max_items {
            break;
        }
        let tok = raw.trim_matches(|c: char| c == '.' || c == '-' || c == '_');
        if tok.len() < 3 || tok.len() > 36 {
            continue;
        }
        if !tok.chars().any(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if is_noise_token(&lower) {
            continue;
        }
        let is_interesting = tok.contains('_')
            || tok.contains('-')
            || tok.contains('.')
            || has_internal_uppercase(tok)
            || (tok.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && tok.len() >= 4);
        if !is_interesting {
            continue;
        }
        // Split identifiers like settings_window.rs or AppController into peel-friendly words
        for part in split_identifier_for_peel(tok) {
            if part.len() >= 3 && !is_noise_token(&part.to_ascii_lowercase()) {
                out.push(part);
                added += 1;
                if added >= max_items {
                    break;
                }
            }
        }
    }
}

fn split_identifier_for_peel(tok: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let base = tok.split('.').next().unwrap_or(tok);
    for seg in base.split(['_', '-']) {
        if seg.is_empty() {
            continue;
        }
        // Also split CamelCase into readable words while keeping the combined token
        let mut cur = String::new();
        for ch in seg.chars() {
            if ch.is_ascii_uppercase() && !cur.is_empty() && cur.chars().last().is_some_and(|p| p.is_ascii_lowercase()) {
                parts.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
        }
        if !cur.is_empty() {
            parts.push(cur);
        }
    }
    if parts.len() > 1 {
        let joined = parts.join(" ");
        parts.insert(0, joined);
    }
    parts
}

fn has_internal_uppercase(s: &str) -> bool {
    let mut chars = s.chars();
    let _ = chars.next();
    chars.any(|c| c.is_ascii_uppercase()) && s.chars().any(|c| c.is_ascii_lowercase())
}

fn is_noise_token(lower: &str) -> bool {
    matches!(
        lower,
        "the" | "and" | "for" | "with" | "from" | "this" | "that" | "visual" | "studio" | "code"
            | "google" | "chrome" | "microsoft" | "edge" | "windows" | "terminal" | "powershell"
            | "untitled" | "document" | "search" | "inbox" | "slack" | "discord" | "firefox"
            | "brave" | "file" | "edit" | "view" | "window" | "help" | "new" | "tab" | "page"
            | "http" | "https" | "www" | "com" | "org" | "net" | "exe" | "main" | "index"
    )
}

fn detect_workspace_dir(window_title: &str, category: AppCategory) -> Option<PathBuf> {
    if category != AppCategory::Code {
        return None;
    }
    // 1. Check if the window title itself contains a Windows path (e.g. Terminal / PowerShell)
    for segment in window_title.split(['|', '—', '–', ' ']) {
        let trimmed = segment.trim().trim_matches('"');
        if trimmed.len() >= 4 && trimmed.as_bytes().get(1) == Some(&b':') {
            let p = PathBuf::from(trimmed);
            if p.is_dir() {
                return Some(p);
            }
            if let Some(parent) = p.parent()
                && parent.is_dir()
            {
                return Some(parent.to_path_buf());
            }
        }
    }

    // 2. Look for folder name from VS Code / Cursor title ("file.rs - repo_name - Visual Studio Code")
    let title_parts: Vec<&str> = window_title
        .split(['—', '–'])
        .flat_map(|s| s.split(" - "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    if let Ok(home) = std::env::var("USERPROFILE") {
        let home_p = PathBuf::from(home);
        let search_roots = [
            home_p.join(".t3").join("projects"),
            home_p.join("Projects"),
            home_p.join("projects"),
            home_p.join("Desktop"),
            home_p.join("Documents"),
            home_p.join("source").join("repos"),
            home_p.join("dev"),
        ];
        for part in &title_parts {
            if part.len() < 2 || part.contains('.') || is_noise_token(&part.to_ascii_lowercase()) {
                continue;
            }
            for root in &search_roots {
                let candidate = root.join(part);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn collect_workspace_hotwords(dir: &Path, out: &mut Vec<String>) {
    // Fast git status / recent changed filenames (< 25 ms, hidden window)
    if let Ok(output) = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines().take(20) {
            let file_part = line.get(3..).unwrap_or(line).trim();
            if let Some(stem) = Path::new(file_part).file_stem().and_then(|s| s.to_str()) {
                for p in split_identifier_for_peel(stem) {
                    if p.len() >= 3 {
                        out.push(p);
                    }
                }
            }
        }
    }
    // Also grab top-level src filenames quickly
    let src_dir = if dir.join("src").is_dir() {
        dir.join("src")
    } else {
        dir.to_path_buf()
    };
    if let Ok(entries) = std::fs::read_dir(&src_dir) {
        for entry in entries.flatten().take(24) {
            if let Some(stem) = entry.path().file_stem().and_then(|s| s.to_str()) {
                for p in split_identifier_for_peel(stem) {
                    if p.len() >= 3 && !is_noise_token(&p.to_ascii_lowercase()) {
                        out.push(p);
                    }
                }
            }
        }
    }
}

fn dedup_cap_hotwords(words: &mut Vec<String>, cap: usize) {
    let mut seen = HashSet::new();
    words.retain(|w| {
        let key = w.trim().to_ascii_lowercase();
        !key.is_empty() && seen.insert(key)
    });
    if words.len() > cap {
        words.truncate(cap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_windows_apps_and_tabs() {
        assert_eq!(classify_app("slack.exe", "DM - Pranav", "", ""), AppCategory::Chat);
        assert_eq!(classify_app("outlook.exe", "Inbox - Mail", "", ""), AppCategory::Email);
        assert_eq!(
            classify_app("chrome.exe", "Inbox - Gmail - Google Chrome", "", ""),
            AppCategory::Email
        );
        assert_eq!(
            classify_app("code.exe", "settings_window.rs - flowlocal - Visual Studio Code", "", ""),
            AppCategory::Code
        );
        assert_eq!(
            classify_app("explorer.exe", "Program Manager", "Progman", ""),
            AppCategory::DesktopShell
        );
        assert_eq!(
            classify_app("chrome.exe", "New Tab", "", "Address and search bar"),
            AppCategory::BrowserSearch
        );
    }

    #[test]
    fn detects_incognito_and_password_managers() {
        assert!(detect_incognito("bitwarden.exe", "Bitwarden"));
        assert!(detect_incognito("chrome.exe", "New Incognito Tab - Google Chrome"));
        assert!(detect_incognito("msedge.exe", "InPrivate - Microsoft Edge"));
        assert!(!detect_incognito("notepad.exe", "notes.txt - Notepad"));
    }

    #[test]
    fn extracts_code_and_proper_noun_hotwords() {
        let mut words = Vec::new();
        collect_text_hotwords(
            "Fixing AppController overflow in settings_window.rs with Pranav",
            &mut words,
            20,
        );
        let lower: Vec<String> = words.iter().map(|w| w.to_ascii_lowercase()).collect();
        assert!(lower.iter().any(|w| w.contains("app controller") || w == "controller"));
        assert!(lower.iter().any(|w| w.contains("settings window") || w == "settings"));
        assert!(lower.iter().any(|w| w == "pranav"));
    }
}
