use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordingMode {
    Hold,
    HandsFree,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DictationState {
    Initializing(String),
    Idle,
    Recording(RecordingMode),
    Transcribing,
    Done(String),
    Error(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutAction {
    None,
    StartHold,
    StartHandsFree,
    StopAndTranscribe,
    Cancel,
}

/// Pure push-to-talk + optional double-tap hands-free controller.
pub struct RecordingStateMachine {
    state: DictationState,
    last_quick_tap: Option<Instant>,
    press_started_at: Option<Instant>,
}

impl Default for RecordingStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingStateMachine {
    pub fn new() -> Self {
        Self {
            state: DictationState::Initializing("Starting…".into()),
            last_quick_tap: None,
            press_started_at: None,
        }
    }

    pub fn state(&self) -> &DictationState {
        &self.state
    }

    pub fn set_state(&mut self, state: DictationState) {
        self.state = state;
    }

    pub fn on_chord_pressed(
        &mut self,
        now: Instant,
        hands_free_enabled: bool,
        double_tap_ms: u64,
    ) -> ShortcutAction {
        match self.state {
            DictationState::Idle | DictationState::Done(_) | DictationState::Error(_) => {
                let window = Duration::from_millis(double_tap_ms);
                let is_double_tap = hands_free_enabled
                    && self
                        .last_quick_tap
                        .is_some_and(|prev| now.saturating_duration_since(prev) <= window);
                self.last_quick_tap = None;
                self.press_started_at = Some(now);
                if is_double_tap {
                    self.state = DictationState::Recording(RecordingMode::HandsFree);
                    ShortcutAction::StartHandsFree
                } else {
                    self.state = DictationState::Recording(RecordingMode::Hold);
                    ShortcutAction::StartHold
                }
            }
            DictationState::Recording(RecordingMode::HandsFree) => {
                self.press_started_at = None;
                self.last_quick_tap = None;
                self.state = DictationState::Transcribing;
                ShortcutAction::StopAndTranscribe
            }
            DictationState::Initializing(_)
            | DictationState::Recording(RecordingMode::Hold)
            | DictationState::Transcribing => ShortcutAction::None,
        }
    }

    pub fn on_chord_released(
        &mut self,
        now: Instant,
        hands_free_enabled: bool,
        double_tap_ms: u64,
    ) -> ShortcutAction {
        match self.state {
            DictationState::Recording(RecordingMode::Hold) => {
                let held = self
                    .press_started_at
                    .take()
                    .map(|start| now.saturating_duration_since(start))
                    .unwrap_or_default();
                let tap_limit = Duration::from_millis(double_tap_ms.min(350));
                if hands_free_enabled && held <= tap_limit {
                    self.last_quick_tap = Some(now);
                    self.state = DictationState::Idle;
                    ShortcutAction::Cancel
                } else {
                    self.last_quick_tap = None;
                    self.state = DictationState::Transcribing;
                    ShortcutAction::StopAndTranscribe
                }
            }
            _ => ShortcutAction::None,
        }
    }

    pub fn on_cancel(&mut self) -> ShortcutAction {
        match self.state {
            DictationState::Recording(_) => {
                self.press_started_at = None;
                self.last_quick_tap = None;
                self.state = DictationState::Idle;
                ShortcutAction::Cancel
            }
            _ => ShortcutAction::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_and_release_transcribes() {
        let mut sm = RecordingStateMachine::new();
        sm.set_state(DictationState::Idle);
        let t0 = Instant::now();
        assert_eq!(
            sm.on_chord_pressed(t0, true, 400),
            ShortcutAction::StartHold
        );
        assert_eq!(
            sm.on_chord_released(t0 + Duration::from_millis(800), true, 400),
            ShortcutAction::StopAndTranscribe
        );
        assert_eq!(sm.state(), &DictationState::Transcribing);
    }

    #[test]
    fn double_tap_enters_hands_free_and_third_tap_stops() {
        let mut sm = RecordingStateMachine::new();
        sm.set_state(DictationState::Idle);
        let t0 = Instant::now();
        assert_eq!(
            sm.on_chord_pressed(t0, true, 400),
            ShortcutAction::StartHold
        );
        assert_eq!(
            sm.on_chord_released(t0 + Duration::from_millis(120), true, 400),
            ShortcutAction::Cancel
        );
        assert_eq!(
            sm.on_chord_pressed(t0 + Duration::from_millis(260), true, 400),
            ShortcutAction::StartHandsFree
        );
        // Releasing key while in hands-free does not stop recording.
        assert_eq!(
            sm.on_chord_released(t0 + Duration::from_millis(380), true, 400),
            ShortcutAction::None
        );
        // Next press stops and transcribes.
        assert_eq!(
            sm.on_chord_pressed(t0 + Duration::from_secs(3), true, 400),
            ShortcutAction::StopAndTranscribe
        );
    }

    #[test]
    fn escape_cancels_recording() {
        let mut sm = RecordingStateMachine::new();
        sm.set_state(DictationState::Idle);
        let t0 = Instant::now();
        sm.on_chord_pressed(t0, false, 400);
        assert_eq!(sm.on_cancel(), ShortcutAction::Cancel);
        assert_eq!(sm.state(), &DictationState::Idle);
    }
}
