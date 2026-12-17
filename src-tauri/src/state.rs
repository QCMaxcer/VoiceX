//! Application state machine

use crate::ai_dispatch::{DispatchConfig, OutputTarget};
use crate::asr::{AsrConfig, AsrFailure, AsrProviderType};
use crate::commands::settings::{AppSettings, ReplacementRule};
use crate::foreground_app::ForegroundAppInfo;
use crate::services::post_processing_service::CompiledReplacementRule;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Recording session state
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum HotkeySessionState {
    Idle,
    Pending,
    PushToTalk,
    HandsFree,
    Finalizing,
}

impl Default for HotkeySessionState {
    fn default() -> Self {
        Self::Idle
    }
}

/// Recording style
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum RecordingStyle {
    PushToTalk,
    HandsFree,
}

/// Processing intent for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessingIntent {
    Assistant,
    TranslateEn,
}

impl Default for ProcessingIntent {
    fn default() -> Self {
        Self::Assistant
    }
}

impl ProcessingIntent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::TranslateEn => "translate_en",
        }
    }
}

pub(crate) const UPGRADE_HOLD_MS: u64 = 300;

/// Held only for the current dictation. Neither the settings nor their
/// credentials belong in session messages, logs, or history.
pub(crate) struct DictationConfig {
    pub settings: Arc<AppSettings>,
    pub asr: AsrConfig,
}

/// Application state
pub struct AppState {
    // Session state
    pub session_state: HotkeySessionState,
    pub recording_style: Option<RecordingStyle>,
    pub intent: ProcessingIntent,
    pub(crate) output_target: OutputTarget,
    pub is_recording: bool,
    pub is_correcting: bool,
    pub transcript_text: String,

    // Session data
    pub(crate) dictation: Option<DictationConfig>,
    pub(crate) session_id: Option<uuid::Uuid>,
    pub(crate) session_record_id: Option<uuid::Uuid>,
    pub(crate) session_start: Option<Instant>,
    pub(crate) audio_capture_started: bool,
    pub(crate) audio_feedback: Option<crate::session::AudioFeedback>,
    pub(crate) transcribe_prewarm_guard:
        Option<crate::asr::transcribe_local_client::ModelHoldGuard>,
    pub(crate) session_audio_path: Option<PathBuf>,
    pub(crate) session_refinement_audio_path: Option<PathBuf>,
    pub(crate) session_duration_ms: Option<u64>,
    pub(crate) session_sample_rate: Option<u32>,
    pub(crate) session_channels: Option<u16>,
    pub(crate) session_final_text: String,
    pub(crate) session_asr_model_name: Option<String>,
    pub(crate) session_llm_model_name: Option<String>,
    pub(crate) session_target_app: Option<ForegroundAppInfo>,
    pub(crate) terminal_error_message: Option<String>,
    pub(crate) terminal_asr_failure: Option<AsrFailure>,

    // Control flags
    is_hotkey_down: bool,
    hands_free_stop_armed: bool,

    // Configuration
    pub(crate) hold_threshold_ms: u64,
    pub(crate) max_recording_minutes: u32,
    pub(crate) max_recording_countdown: Option<u32>,
    pub(crate) has_final_result: bool,
    pub(crate) final_injected: bool,
    pub(crate) injection_in_progress: bool,
    pub(crate) asr_stream_finished: bool,
    pub(crate) asr_received_event: bool,
    pub(crate) asr_startup_retry_count: u32,
    pub(crate) asr_reconnect_retry_count: u32,
    pub(crate) asr_reconnect_in_progress: bool,
    pub(crate) asr_reconnect_prefix_text: String,
    pub(crate) asr_refinement_in_progress: bool,
    pub(crate) asr_refinement_done: bool,
    pub(crate) refinement_fallback_notice: Option<String>,
    pub(crate) active_asr_refinement_provider: Option<AsrProviderType>,

    // Post-processing
    replacement_rules: Vec<ReplacementRule>,
    pub(crate) compiled_replacement_rules: Arc<[CompiledReplacementRule]>,

    // Gesture/intent settings
    pub(crate) translation_enabled: bool,
    pub(crate) dispatch_config: DispatchConfig,
    pub(crate) double_tap_window_ms: u64,

    // Gesture runtime
    gesture_press_started_at: Option<Instant>,
    tap_upgrade_deadline: Option<Instant>,
    tap_count: u8,
    upgrade_press: bool,
    gesture_generation: u64,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            session_state: HotkeySessionState::Idle,
            recording_style: None,
            intent: ProcessingIntent::Assistant,
            output_target: OutputTarget::Cursor,
            is_recording: false,
            is_correcting: false,
            transcript_text: String::new(),
            session_start: None,
            audio_capture_started: false,
            audio_feedback: None,
            transcribe_prewarm_guard: None,
            session_audio_path: None,
            session_refinement_audio_path: None,
            dictation: None,
            session_id: None,
            session_record_id: None,
            session_duration_ms: None,
            session_sample_rate: None,
            session_channels: None,
            session_final_text: String::new(),
            session_asr_model_name: None,
            session_llm_model_name: None,
            session_target_app: None,
            terminal_error_message: None,
            terminal_asr_failure: None,
            is_hotkey_down: false,
            hands_free_stop_armed: false,
            hold_threshold_ms: 1000,
            max_recording_minutes: 5,
            max_recording_countdown: None,
            has_final_result: false,
            final_injected: false,
            injection_in_progress: false,
            asr_stream_finished: false,
            asr_received_event: false,
            asr_startup_retry_count: 0,
            asr_reconnect_retry_count: 0,
            asr_reconnect_in_progress: false,
            asr_reconnect_prefix_text: String::new(),
            asr_refinement_in_progress: false,
            asr_refinement_done: false,
            refinement_fallback_notice: None,
            active_asr_refinement_provider: None,
            replacement_rules: Vec::new(),
            compiled_replacement_rules: Arc::from([]),
            translation_enabled: true,
            dispatch_config: DispatchConfig::default(),
            double_tap_window_ms: 400,
            gesture_press_started_at: None,
            tap_upgrade_deadline: None,
            tap_count: 0,
            upgrade_press: false,
            gesture_generation: 0,
        }
    }

    pub(crate) fn set_replacement_rules(&mut self, rules: &[ReplacementRule]) {
        if self.replacement_rules != rules {
            self.compiled_replacement_rules =
                crate::services::post_processing_service::PostProcessingService::compile_rules(
                    rules,
                );
            self.replacement_rules = rules.to_vec();
        }
    }

    pub(crate) fn bind_dictation(&mut self, settings: Arc<AppSettings>) {
        use crate::services::history_service::HistoryService;
        self.hold_threshold_ms = u64::from(settings.hold_threshold_ms);
        self.max_recording_minutes = settings.max_recording_minutes;
        self.translation_enabled = settings.translation_enabled;
        self.double_tap_window_ms = u64::from(settings.double_tap_window_ms);
        self.set_replacement_rules(&settings.replacement_rules);
        let asr = AsrConfig::from(settings.as_ref());
        self.session_asr_model_name = HistoryService::initial_asr_model(&asr);
        self.session_llm_model_name = HistoryService::resolve_llm_model_name(&settings);
        self.dictation = Some(DictationConfig { settings, asr });
    }

    pub(crate) fn session_asr(&self) -> Option<&AsrConfig> {
        self.dictation.as_ref().map(|session| &session.asr)
    }

    pub(crate) fn session_is_batch(&self) -> bool {
        self.session_asr().is_some_and(AsrConfig::is_batch)
    }

    /// Handle hotkey pressed event
    pub fn handle_hotkey_pressed(&mut self) {
        self.handle_hotkey_pressed_at(Instant::now());
    }

    pub fn handle_hotkey_pressed_at(&mut self, now: Instant) {
        log::debug!("handle_hotkey_pressed: state={:?}", self.session_state);

        if self.session_state == HotkeySessionState::Finalizing || self.is_hotkey_down {
            log::debug!("Ignoring press during Finalizing");
            return;
        }

        self.is_hotkey_down = true;
        self.gesture_press_started_at = Some(now);
        self.gesture_generation = self.gesture_generation.wrapping_add(1);

        match self.session_state {
            HotkeySessionState::Idle => {
                self.session_id = Some(uuid::Uuid::new_v4());
                self.session_record_id = Some(uuid::Uuid::new_v4());
                self.session_state = HotkeySessionState::Pending;
                self.hands_free_stop_armed = false;
                self.recording_style = None;
                self.set_tap_mode(1);
                self.tap_count = 1;
                self.is_recording = true;
                self.session_start = Some(now);
                self.audio_capture_started = false;
                self.session_audio_path = None;
                self.session_refinement_audio_path = None;
                self.session_duration_ms = None;
                self.session_sample_rate = None;
                self.session_channels = None;
                self.session_final_text.clear();
                self.transcript_text.clear();
                self.terminal_error_message = None;
                self.terminal_asr_failure = None;
                self.session_target_app = None;
                self.max_recording_countdown = None;
                self.final_injected = false;
                self.has_final_result = false;
                self.tap_upgrade_deadline = None;
                self.upgrade_press = false;
                self.asr_received_event = false;
                self.asr_startup_retry_count = 0;
                self.asr_reconnect_retry_count = 0;
                self.asr_reconnect_in_progress = false;
                self.asr_reconnect_prefix_text.clear();
                self.asr_refinement_in_progress = false;
                self.asr_refinement_done = false;
                self.refinement_fallback_notice = None;
                self.active_asr_refinement_provider = None;
                // TODO: Start recording and schedule hold threshold check
            }
            HotkeySessionState::HandsFree => {
                self.upgrade_press = self
                    .tap_upgrade_deadline
                    .take()
                    .is_some_and(|end| now <= end);
                self.hands_free_stop_armed = !self.upgrade_press;
                if self.upgrade_press {
                    self.tap_count += 1;
                    self.set_tap_mode(self.tap_count);
                }
            }
            _ => {}
        }
    }

    /// Handle hotkey released event
    pub fn handle_hotkey_released(&mut self) {
        self.handle_hotkey_released_at(Instant::now());
    }

    pub fn handle_hotkey_released_at(&mut self, now: Instant) {
        if !self.is_hotkey_down {
            return;
        }
        self.is_hotkey_down = false;
        let elapsed = now
            .saturating_duration_since(self.gesture_press_started_at.take().expect("active press"));
        match self.session_state {
            HotkeySessionState::Pending => self.transition_to_hands_free(now),
            HotkeySessionState::HandsFree | HotkeySessionState::PushToTalk
                if self.upgrade_press =>
            {
                if elapsed >= Duration::from_millis(UPGRADE_HOLD_MS) {
                    self.recording_style = Some(RecordingStyle::PushToTalk);
                    self.transition_to_finalizing();
                } else {
                    self.transition_to_hands_free(now);
                }
            }
            HotkeySessionState::PushToTalk => self.transition_to_finalizing(),
            HotkeySessionState::HandsFree if self.hands_free_stop_armed => {
                self.transition_to_finalizing()
            }
            _ => {}
        }
    }

    pub fn on_hold_threshold_reached(&mut self) {
        if self.session_state == HotkeySessionState::Pending && self.is_hotkey_down {
            self.show_push_to_talk();
        }
    }

    pub(crate) fn upgrade_hold_generation(&self) -> Option<u64> {
        (self.upgrade_press && self.is_hotkey_down).then_some(self.gesture_generation)
    }

    pub(crate) fn on_upgrade_hold(&mut self, generation: u64) -> bool {
        if self.upgrade_hold_generation() != Some(generation) {
            return false;
        }
        self.show_push_to_talk();
        true
    }

    fn show_push_to_talk(&mut self) {
        self.session_state = HotkeySessionState::PushToTalk;
        self.recording_style = Some(RecordingStyle::PushToTalk);
    }

    fn translation_count(&self) -> u8 {
        if self.translation_enabled {
            self.dispatch_config.translation_trigger.count()
        } else {
            0
        }
    }

    fn set_tap_mode(&mut self, count: u8) {
        (self.intent, self.output_target) = if let Some(bot) = self
            .dispatch_config
            .target
            .as_ref()
            .filter(|_| self.dispatch_config.ai_dispatch_trigger.count() == count && count > 0)
        {
            (
                ProcessingIntent::Assistant,
                OutputTarget::AiDispatch {
                    bot: bot.clone(),
                    reply_action: self.dispatch_config.reply_action,
                },
            )
        } else if count == self.translation_count() && count > 0 {
            (ProcessingIntent::TranslateEn, OutputTarget::Cursor)
        } else {
            (ProcessingIntent::Assistant, OutputTarget::Cursor)
        };
    }

    fn transition_to_hands_free(&mut self, now: Instant) {
        self.session_state = HotkeySessionState::HandsFree;
        self.recording_style = Some(RecordingStyle::HandsFree);
        self.hands_free_stop_armed = false;
        self.upgrade_press = false;
        let last_bound = self
            .translation_count()
            .max(self.dispatch_config.dispatch_count());
        self.tap_upgrade_deadline = (last_bound > self.tap_count && self.double_tap_window_ms > 0)
            .then(|| now + Duration::from_millis(self.double_tap_window_ms));
    }

    pub fn transition_to_finalizing(&mut self) {
        log::info!("Transitioning to Finalizing");
        self.session_state = HotkeySessionState::Finalizing;
        self.is_hotkey_down = false;
        self.hands_free_stop_armed = false;
        self.upgrade_press = false;
        self.tap_upgrade_deadline = None;
        self.is_recording = false;
        self.max_recording_countdown = None;
    }

    /// Reset to idle state
    pub fn reset(&mut self) {
        self.session_state = HotkeySessionState::Idle;
        self.recording_style = None;
        self.set_tap_mode(0);
        self.is_recording = false;
        self.is_correcting = false;
        self.transcript_text.clear();
        self.session_start = None;
        self.audio_capture_started = false;
        self.audio_feedback = None;
        self.transcribe_prewarm_guard = None;
        self.dictation = None;
        self.session_id = None;
        self.session_record_id = None;
        self.session_audio_path = None;
        self.session_refinement_audio_path = None;
        self.session_duration_ms = None;
        self.session_sample_rate = None;
        self.session_channels = None;
        self.session_final_text.clear();
        self.session_asr_model_name = None;
        self.session_llm_model_name = None;
        self.session_target_app = None;
        self.terminal_error_message = None;
        self.terminal_asr_failure = None;
        self.is_hotkey_down = false;
        self.hands_free_stop_armed = false;
        self.max_recording_countdown = None;
        self.final_injected = false;
        self.has_final_result = false;
        self.injection_in_progress = false;
        self.asr_stream_finished = false;
        self.asr_received_event = false;
        self.asr_startup_retry_count = 0;
        self.asr_reconnect_retry_count = 0;
        self.asr_reconnect_in_progress = false;
        self.asr_reconnect_prefix_text.clear();
        self.asr_refinement_in_progress = false;
        self.asr_refinement_done = false;
        self.refinement_fallback_notice = None;
        self.active_asr_refinement_provider = None;
        self.gesture_press_started_at = None;
        self.tap_upgrade_deadline = None;
        self.tap_count = 0;
        self.upgrade_press = false;
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_dispatch::{BotTarget, ReplyAction, TapTrigger};

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn session_and_history_ids_are_stable_until_reset_and_unique_per_recording() {
        let mut state = AppState::new();
        let t = Instant::now();
        state.handle_hotkey_pressed_at(t);
        let first = (state.session_id.unwrap(), state.session_record_id.unwrap());
        state.handle_hotkey_pressed_at(t + ms(10));
        assert_eq!(
            (state.session_id.unwrap(), state.session_record_id.unwrap()),
            first
        );
        state.reset();
        assert!(state.session_id.is_none() && state.session_record_id.is_none());
        state.handle_hotkey_pressed_at(t + ms(20));
        assert_ne!(state.session_id.unwrap(), first.0);
        assert_ne!(state.session_record_id.unwrap(), first.1);
    }

    #[test]
    fn single_tap_starts_hands_free_assistant() {
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(120));

        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert_eq!(state.recording_style, Some(RecordingStyle::HandsFree));
        assert_eq!(state.intent, ProcessingIntent::Assistant);
    }

    #[test]
    fn long_press_enters_push_to_talk() {
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.on_hold_threshold_reached();
        assert_eq!(state.session_state, HotkeySessionState::PushToTalk);

        state.handle_hotkey_released_at(t0 + ms(1500));
        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
    }

    #[test]
    fn double_tap_upgrades_to_translate_mode() {
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert_eq!(state.intent, ProcessingIntent::Assistant);

        state.handle_hotkey_pressed_at(t0 + ms(220));
        state.handle_hotkey_released_at(t0 + ms(280));

        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert_eq!(state.intent, ProcessingIntent::TranslateEn);
    }

    #[test]
    fn second_tap_after_window_stops_hands_free() {
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);

        state.handle_hotkey_pressed_at(t0 + ms(550));
        state.handle_hotkey_released_at(t0 + ms(620));

        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        assert_eq!(state.intent, ProcessingIntent::Assistant);
    }

    #[test]
    fn translation_trigger_off_treats_second_tap_as_stop() {
        let mut state = AppState::new();
        state.dispatch_config.translation_trigger = TapTrigger::Off;
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);

        state.handle_hotkey_pressed_at(t0 + ms(180));
        state.handle_hotkey_released_at(t0 + ms(240));

        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
    }

    #[test]
    fn long_second_press_in_upgrade_window_finalizes_upgraded_mode() {
        let mut state = AppState::new();
        state.dispatch_config.translation_trigger = TapTrigger::DoubleTap;
        let t0 = Instant::now();
        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert_eq!(state.intent, ProcessingIntent::Assistant);

        // The second press upgrades before release and holds the upgraded mode.
        state.handle_hotkey_pressed_at(t0 + ms(220));
        assert_eq!(state.intent, ProcessingIntent::TranslateEn);
        state.handle_hotkey_released_at(t0 + ms(520));

        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
    }

    #[test]
    fn repeated_press_while_pending_still_resolves_as_single_tap() {
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_pressed_at(t0 + ms(10));
        state.handle_hotkey_released_at(t0 + ms(90));

        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert_eq!(state.recording_style, Some(RecordingStyle::HandsFree));
        assert_eq!(state.intent, ProcessingIntent::Assistant);
    }

    #[test]
    fn third_tap_after_translation_upgrade_stops_hands_free() {
        let mut state = AppState::new();
        state.dispatch_config.translation_trigger = TapTrigger::DoubleTap;
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);

        state.handle_hotkey_pressed_at(t0 + ms(220));
        state.handle_hotkey_released_at(t0 + ms(280));
        assert_eq!(state.intent, ProcessingIntent::TranslateEn);
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);

        state.handle_hotkey_pressed_at(t0 + ms(340));
        state.handle_hotkey_released_at(t0 + ms(400));

        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        assert!(!state.is_recording);
    }

    fn target() -> BotTarget {
        BotTarget {
            uuid: uuid::Uuid::new_v4(),
            name: uuid::Uuid::new_v4().simple().to_string(),
        }
    }

    #[test]
    fn deadline_is_inclusive_and_rolls_forward_after_each_short_tap() {
        for (offset, upgrades) in [(399, true), (400, true), (401, false)] {
            let mut state = AppState::new();
            state.dispatch_config = DispatchConfig {
                ai_dispatch_trigger: TapTrigger::DoubleTap,
                translation_trigger: TapTrigger::TripleTap,
                target: Some(target()),
                reply_action: ReplyAction::Off,
            };
            let t = Instant::now();
            state.handle_hotkey_pressed_at(t);
            state.handle_hotkey_released_at(t + ms(50));
            let second = t + ms(50 + offset);
            state.handle_hotkey_pressed_at(second);
            assert_eq!(
                matches!(state.output_target, OutputTarget::AiDispatch { .. }),
                upgrades
            );
            let release = second + ms(20);
            state.handle_hotkey_released_at(release);
            if upgrades {
                state.handle_hotkey_pressed_at(release + ms(400));
                assert_eq!(
                    (state.intent, &state.output_target),
                    (ProcessingIntent::TranslateEn, &OutputTarget::Cursor)
                );
            } else {
                assert_eq!(state.session_state, HotkeySessionState::Finalizing);
            }
        }
    }

    #[test]
    fn hook_times_decide_upgrade_hold_even_when_timer_arrives_out_of_order() {
        for (duration, timer_first) in [(299, false), (299, true), (300, false), (300, true)] {
            let mut state = AppState::new();
            state.dispatch_config.translation_trigger = TapTrigger::TripleTap;
            // Both Hook messages have already been queued for seconds.
            let t = Instant::now() - ms(5000);
            state.handle_hotkey_pressed_at(t);
            state.handle_hotkey_released_at(t + ms(50));
            state.handle_hotkey_pressed_at(t + ms(100));
            let older = state.upgrade_hold_generation().unwrap();
            if timer_first {
                assert!(state.on_upgrade_hold(older));
                assert_eq!(state.recording_style, Some(RecordingStyle::PushToTalk));
            }
            state.handle_hotkey_released_at(t + ms(100 + duration));
            assert_eq!(
                (state.intent, &state.output_target),
                (ProcessingIntent::Assistant, &OutputTarget::Cursor)
            );
            assert!(!state.on_upgrade_hold(older));
            if duration == 300 {
                assert_eq!(state.session_state, HotkeySessionState::Finalizing);
                assert_eq!(state.recording_style, Some(RecordingStyle::PushToTalk));
                assert!(state.tap_upgrade_deadline.is_none());
            } else {
                assert_eq!(state.session_state, HotkeySessionState::HandsFree);
                state.handle_hotkey_pressed_at(t + ms(430));
                assert!(!state.on_upgrade_hold(older));
                assert_eq!(state.recording_style, Some(RecordingStyle::HandsFree));
                assert_eq!(state.intent, ProcessingIntent::TranslateEn);
            }
        }
    }

    #[test]
    fn dispatch_target_is_frozen_at_upgrade_and_cleared_on_reset() {
        let mut state = AppState::new();
        let frozen = target();
        state.dispatch_config = DispatchConfig {
            ai_dispatch_trigger: TapTrigger::DoubleTap,
            translation_trigger: TapTrigger::Off,
            target: Some(frozen.clone()),
            reply_action: ReplyAction::Off,
        };
        let t = Instant::now();
        state.handle_hotkey_pressed_at(t);
        state.handle_hotkey_released_at(t + ms(10));
        state.handle_hotkey_pressed_at(t + ms(20));
        let old_timer = state.upgrade_hold_generation().unwrap();
        state.dispatch_config.target = Some(target());
        state.dispatch_config.reply_action = ReplyAction::Notify;
        state.handle_hotkey_released_at(t + ms(320));
        assert_eq!(
            state.output_target,
            OutputTarget::AiDispatch {
                bot: frozen,
                reply_action: ReplyAction::Off,
            }
        );
        state.reset();
        state.handle_hotkey_pressed_at(t + ms(500));
        assert_eq!(
            (state.intent, &state.output_target),
            (ProcessingIntent::Assistant, &OutputTarget::Cursor)
        );
        assert!(!state.on_upgrade_hold(old_timer));
    }

    #[test]
    fn unselected_dispatch_does_not_open_an_upgrade_window() {
        let mut state = AppState::new();
        state.dispatch_config = DispatchConfig {
            ai_dispatch_trigger: TapTrigger::DoubleTap,
            translation_trigger: TapTrigger::Off,
            target: None,
            reply_action: ReplyAction::Off,
        };
        let t = Instant::now();
        state.handle_hotkey_pressed_at(t);
        state.handle_hotkey_released_at(t + ms(10));
        state.handle_hotkey_pressed_at(t + ms(20));
        state.handle_hotkey_released_at(t + ms(30));
        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        assert_eq!(state.output_target, OutputTarget::Cursor);
    }
}
