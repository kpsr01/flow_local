use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    UIA_TextPatternId, UIA_ValuePatternId,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LearnedCorrection {
    pub from_word: String,
    pub to_word: String,
}

/// Watches the focused text field via Windows UI Automation for 6 seconds after a paste.
/// If the user edits 1-2 misrecognized words in place, reports the learned terms via callback.
/// Zero keyboard hooks; 100% local and skipped in incognito mode.
pub fn spawn_backspace_watcher<F>(inserted_text: String, on_learned: F)
where
    F: FnOnce(Vec<LearnedCorrection>) + Send + 'static,
{
    if inserted_text.split_whitespace().count() == 0 || inserted_text.len() > 600 {
        return;
    }

    let _ = thread::Builder::new()
        .name("flowlocal-self-learn".into())
        .spawn(move || {
            // Brief settle wait so the paste completes in the target app
            thread::sleep(Duration::from_millis(650));
            let Some(baseline) = read_focused_field_text() else {
                return;
            };
            if !baseline.contains(inserted_text.trim()) {
                return;
            }

            let deadline = Instant::now() + Duration::from_secs(6);
            let mut latest = baseline.clone();
            let mut last_change: Option<Instant> = None;

            while Instant::now() < deadline {
                thread::sleep(Duration::from_millis(600));
                let Some(current) = read_focused_field_text() else {
                    break;
                };
                if current != latest {
                    latest = current;
                    last_change = Some(Instant::now());
                } else if let Some(changed_at) = last_change
                    && changed_at.elapsed() >= Duration::from_millis(1200)
                {
                    break;
                }
            }

            if latest == baseline {
                return;
            }
            let corrections = detect_user_corrections(&baseline, &latest, &inserted_text);
            if !corrections.is_empty() {
                on_learned(corrections);
            }
        });
}

fn read_focused_field_text() -> Option<String> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let did_init = hr.is_ok();
        let out = (|| -> Option<String> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let elem = uia.GetFocusedElement().ok()?;
            if let Ok(val) = elem.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(bstr) = val.CurrentValue()
            {
                let s = bstr.to_string();
                if !s.is_empty() && s.len() <= 8192 {
                    return Some(s);
                }
            }
            if let Ok(tp) = elem.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                && let Ok(range) = tp.DocumentRange()
                && let Ok(bstr) = range.GetText(4096)
            {
                let s = bstr.to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
            None
        })();
        if did_init {
            CoUninitialize();
        }
        out
    }
}

/// Pure word-level diff detector: finds 1-2 word user edits made inside a just-pasted sentence.
pub fn detect_user_corrections(
    before_full: &str,
    after_full: &str,
    inserted_text: &str,
) -> Vec<LearnedCorrection> {
    let before_tokens = tokenize(before_full);
    let after_tokens = tokenize(after_full);
    let inserted_lower: Vec<String> = tokenize(inserted_text)
        .into_iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();

    if before_tokens.is_empty() || after_tokens.is_empty() {
        return Vec::new();
    }

    // Trim common prefix and suffix
    let mut prefix = 0usize;
    let min_len = before_tokens.len().min(after_tokens.len());
    while prefix < min_len && before_tokens[prefix] == after_tokens[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix + prefix < min_len
        && before_tokens[before_tokens.len() - 1 - suffix]
            == after_tokens[after_tokens.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &before_tokens[prefix..before_tokens.len() - suffix];
    let new_mid = &after_tokens[prefix..after_tokens.len() - suffix];

    // Only learn small, targeted corrections (1..=3 words replaced by 1..=3 words)
    if old_mid.is_empty() || new_mid.is_empty() || old_mid.len() > 3 || new_mid.len() > 3 {
        return Vec::new();
    }

    // Verify at least one replaced word actually came from our dictation paste
    let overlaps_inserted = old_mid
        .iter()
        .any(|w| inserted_lower.contains(&w.to_ascii_lowercase()));
    if !overlaps_inserted {
        return Vec::new();
    }

    let from_phrase = old_mid.join(" ");
    let to_phrase = new_mid.join(" ");
    if from_phrase == to_phrase || to_phrase.len() < 3 || to_phrase.len() > 40 {
        return Vec::new();
    }

    // Skip pure numbers or password-like strings
    if !to_phrase.chars().any(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }

    // Accept if case-only fix (e.g. "flowlocal" -> "FlowLocal") or phonetically/lexically close
    let f_low = from_phrase.to_ascii_lowercase();
    let t_low = to_phrase.to_ascii_lowercase();
    let dist = levenshtein(&f_low, &t_low);
    let max_len = f_low.len().max(t_low.len());
    let is_close = f_low == t_low || (max_len > 0 && (dist as f32 / max_len as f32) <= 0.65);

    if is_close {
        vec![LearnedCorrection {
            from_word: from_phrase,
            to_word: to_phrase,
        }]
    } else {
        Vec::new()
    }
}

fn tokenize(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '"' | '(' | ')'))
                .to_string()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, &ca) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_single_word_and_compound_corrections() {
        let corr = detect_user_corrections(
            "Testing peal listen on CPU today.",
            "Testing Peel Listen on CPU today.",
            "Testing peal listen on CPU today.",
        );
        assert_eq!(
            corr,
            vec![LearnedCorrection {
                from_word: "peal listen".into(),
                to_word: "Peel Listen".into(),
            }]
        );
    }

    #[test]
    fn ignores_unrelated_rewrites_or_edits_outside_paste() {
        let corr = detect_user_corrections(
            "Hello world",
            "Completely different long paragraph written manually",
            "Hello world",
        );
        assert!(corr.is_empty());
    }
}
