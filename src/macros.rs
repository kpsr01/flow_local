use crate::insert::get_clipboard_text;
use crate::settings::VoiceMacro;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroMatch {
    None,
    StaticExpanded(String),
    ClipboardAsList(String),
}

/// Match an utterance against configured Voice Macros (exact phrase match ignoring case & punctuation).
pub fn try_expand_macro(
    text: &str,
    macros: &[VoiceMacro],
    active_app: &str,
    workspace_dir: Option<&Path>,
) -> MacroMatch {
    let norm_in = normalize_trigger(text);
    if norm_in.is_empty() {
        return MacroMatch::None;
    }

    for m in macros {
        if normalize_trigger(&m.trigger) == norm_in {
            if m.expansion.trim().eq_ignore_ascii_case("{{clipboard_list}}") {
                let clip = get_clipboard_text().unwrap_or_default();
                if !clip.trim().is_empty() {
                    return MacroMatch::ClipboardAsList(clip);
                }
                return MacroMatch::StaticExpanded(String::new());
            }
            let expanded = expand_variables(&m.expansion, active_app, workspace_dir);
            return MacroMatch::StaticExpanded(expanded);
        }
    }
    MacroMatch::None
}

pub fn expand_variables(template: &str, active_app: &str, workspace_dir: Option<&Path>) -> String {
    let mut out = template.to_string();
    if out.contains("{{date}}") || out.contains("{{time}}") || out.contains("{{datetime}}") {
        let st = local_system_time();
        let date = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
        let time = format!("{:02}:{:02}", st.wHour, st.wMinute);
        let datetime = format!("{date} {time}");
        out = out
            .replace("{{date}}", &date)
            .replace("{{time}}", &time)
            .replace("{{datetime}}", &datetime);
    }
    if out.contains("{{app}}") {
        out = out.replace("{{app}}", active_app);
    }
    if out.contains("{{clipboard}}") {
        let clip = get_clipboard_text().unwrap_or_default();
        out = out.replace("{{clipboard}}", clip.trim());
    }
    if out.contains("{{git_branch}}") {
        let branch = run_git_query(workspace_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_else(|| "unknown-branch".into());
        out = out.replace("{{git_branch}}", &branch);
    }
    if out.contains("{{git_commit}}") {
        let commit = run_git_query(workspace_dir, &["log", "-1", "--oneline"])
            .unwrap_or_else(|| "no-commit".into());
        out = out.replace("{{git_commit}}", &commit);
    }
    out
}

/// Opt-in mid-speech "scratch that" handler: drops the clause immediately preceding "scratch that".
pub fn apply_scratch_that(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("scratch that") {
        return text.to_string();
    }
    // Split on "scratch that" (case-insensitive)
    let mut segments: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let needle = "scratch that";
    while let Some(rel) = lower[start..].find(needle) {
        let pos = start + rel;
        let before = text[start..pos].trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, ',' | '.' | ';' | '-' | '!' | '?')
        });
        // Keep everything before the last sentence/clause boundary inside `before`
        if let Some(boundary) = before.rfind(['.', '!', '?', '\n']) {
            let kept = before[..=boundary].trim();
            if !kept.is_empty() {
                segments.push(kept);
            }
        }
        start = pos + needle.len();
        while start < text.len()
            && text[start..].starts_with(|c: char| {
                c.is_whitespace() || matches!(c, ',' | '.' | ';' | '-' | '!' | '?')
            })
        {
            start += text[start..].chars().next().map_or(1, char::len_utf8);
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    segments.join(" ").trim().to_string()
}

/// Opt-in spoken submit ("send it"): strips trailing "send it" and returns `(cleaned_text, should_press_enter)`.
pub fn detect_spoken_send_it(text: &str, allowed_in_app: bool) -> (String, bool) {
    if !allowed_in_app {
        return (text.to_string(), false);
    }
    let trimmed = text.trim();
    let stripped_end = trimmed.trim_end_matches(|c: char| matches!(c, '.' | '!' | '?' | ' '));
    let low = stripped_end.to_ascii_lowercase();
    if let Some(prefix_len) = low.strip_suffix("send it").map(str::len) {
        // Ensure word boundary before "send it"
        if prefix_len == 0
            || stripped_end[..prefix_len]
                .chars()
                .last()
                .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | '.' | '!' | '?' | ';'))
        {
            let body = stripped_end[..prefix_len]
                .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
                .trim()
                .to_string();
            return (body, true);
        }
    }
    (text.to_string(), false)
}

fn normalize_trigger(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '\'' || c.is_whitespace() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn local_system_time() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

fn run_git_query(dir: Option<&Path>, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(args).creation_flags(CREATE_NO_WINDOW);
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_date_and_app_macros() {
        let macros = vec![VoiceMacro {
            trigger: "insert today's date".into(),
            expansion: "Date: {{date}} in {{app}}".into(),
        }];
        let res = try_expand_macro("Insert today's date.", &macros, "Code.exe", None);
        match res {
            MacroMatch::StaticExpanded(s) => {
                assert!(s.starts_with("Date: 20"));
                assert!(s.ends_with("in Code.exe"));
            }
            other => panic!("unexpected match: {other:?}"),
        }
    }

    #[test]
    fn scratch_that_drops_preceding_clause() {
        assert_eq!(
            apply_scratch_that("Meet at three. Wait no, scratch that, meet at four."),
            "Meet at three. meet at four."
        );
        assert_eq!(apply_scratch_that("Never mind scratch that."), "");
    }

    #[test]
    fn spoken_send_it_strips_suffix_only_when_allowed() {
        assert_eq!(
            detect_spoken_send_it("I'll push the fix tonight, send it.", true),
            ("I'll push the fix tonight".into(), true)
        );
        assert_eq!(
            detect_spoken_send_it("I'll push the fix tonight, send it.", false),
            ("I'll push the fix tonight, send it.".into(), false)
        );
        assert_eq!(
            detect_spoken_send_it("I will resend it later.", true),
            ("I will resend it later.".into(), false)
        );
    }
}
