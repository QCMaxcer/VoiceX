//! Exercise final ASR and the coordinator's commit boundary without desktop I/O.
use super::*;
use crate::{
    ai_dispatch::{testing::TestIo, BotTarget, DispatchConfig, DispatchStatus, TapTrigger},
    commands::settings::{AppSettings, ReplacementRule},
    state::ProcessingIntent,
};
use serde_json::json;

fn new_session(
    io: &TestIo,
    config: DispatchConfig,
    taps: u32,
) -> (
    SessionController,
    AppState,
    tokio::sync::mpsc::UnboundedReceiver<SessionMessage>,
) {
    let controller = SessionController {
        dispatch_service_override: Some(io.service.clone()),
        ..SessionController::default()
    };
    let (tx, rx) = unbounded_channel();
    controller.attach_sender(tx);
    let mut state = AppState::new();
    state.dispatch_config = config;
    let t = Instant::now();
    state.handle_hotkey_pressed_at(t);
    state.bind_dictation(Arc::new(AppSettings {
        asr_provider_type: "google".into(),
        enable_llm_correction: false,
        remove_trailing_punctuation: false,
        ..Default::default()
    }));
    state.handle_hotkey_released_at(t + Duration::from_millis(30));
    for tap in 1..taps {
        let at = t + Duration::from_millis(80 * u64::from(tap));
        state.handle_hotkey_pressed_at(at);
        state.handle_hotkey_released_at(at + Duration::from_millis(30));
    }
    let stop = t + Duration::from_secs(1);
    state.handle_hotkey_pressed_at(stop);
    state.handle_hotkey_released_at(stop + Duration::from_millis(30));
    assert_eq!(state.session_state, HotkeySessionState::Finalizing);
    state.asr_stream_finished = true;
    state.asr_refinement_done = true;
    state.session_final_text = "X".into();
    state.has_final_result = true;
    (controller, state, rx)
}

fn config(dispatch: TapTrigger, translation: TapTrigger) -> DispatchConfig {
    DispatchConfig {
        ai_dispatch_trigger: dispatch,
        translation_trigger: translation,
        target: Some(BotTarget {
            uuid: uuid::Uuid::new_v4(),
            name: uuid::Uuid::new_v4().simple().to_string(),
        }),
    }
}

async fn recv<T>(rx: &mut tokio::sync::mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("expected message")
        .unwrap()
}

fn escape(controller: &SessionController, state: &mut AppState) {
    controller.handle_coordinated_message(
        state,
        SessionMessage::CancelSession(CancelReason::EscapeKey),
    );
}

#[tokio::test]
async fn cancel_before_commit_sends_and_copies_nothing() {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let _post_edit_guard = crate::post_edit::diagnostics::TEST_LOCK.lock().unwrap();
    for lookup_succeeds in [true, false] {
        let mut io = TestIo::new(true);
        let (controller, mut state, mut rx) =
            new_session(&io, config(TapTrigger::DoubleTap, TapTrigger::Off), 2);
        controller.maybe_inject_final_state(&mut state);
        let lookup = recv(&mut io.calls).await;
        escape(&controller, &mut state);
        if lookup_succeeds {
            lookup.home();
        } else {
            lookup.respond(
                1,
                json!({"ok":false,"error":{"code":"runtime_unavailable"}}),
            );
        }
        let ready = recv(&mut rx).await;
        assert!(matches!(ready, SessionMessage::DispatchReady { .. }));
        controller.handle_coordinated_message(&mut state, ready);
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(io.calls.try_recv().is_err());
        assert!(io.copies.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn postprocessing_blank_uses_existing_empty_result_without_orca_or_copy() {
    let mut io = TestIo::new(true);
    let (controller, mut state, mut rx) =
        new_session(&io, config(TapTrigger::DoubleTap, TapTrigger::Off), 2);
    state.set_replacement_rules(&[ReplacementRule {
        id: "fixture".into(),
        keyword: "^X$".into(),
        replacement: String::new(),
        match_mode: "regex".into(),
        enabled: true,
    }]);
    controller.maybe_inject_final_state(&mut state);
    let ready = recv(&mut rx).await;
    assert!(matches!(
        ready,
        SessionMessage::DispatchReady { lookup: None, .. }
    ));
    controller.handle_coordinated_message(&mut state, ready);
    assert!(state.terminal_error_message.is_some());
    assert!(!state.injection_in_progress);
    assert!(io.calls.try_recv().is_err());
    assert!(io.copies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn dispatch_and_translation_override_each_other_and_commit_once() {
    const CHILD: &str = "VOICEX_DISPATCH_DB_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session::dispatch_tests::dispatch_and_translation_override_each_other_and_commit_once", "--nocapture"])
            .env(CHILD, root.path()).output().unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    crate::storage::init_database(&std::path::Path::new(&dir).join("voicex.db")).unwrap();

    let mut io = TestIo::new(false);
    let (controller, mut state, mut rx) =
        new_session(&io, config(TapTrigger::DoubleTap, TapTrigger::TripleTap), 3);
    assert_eq!(
        (state.intent, &state.output_target),
        (ProcessingIntent::TranslateEn, &OutputTarget::Cursor)
    );
    // Prove the final route without a live translation service.
    state.bind_dictation(Arc::new(AppSettings {
        translation_enabled: false,
        ..Default::default()
    }));
    controller.maybe_inject_final_state(&mut state);
    assert!(matches!(
        recv(&mut rx).await,
        SessionMessage::InjectDone {
            intent: ProcessingIntent::TranslateEn,
            ..
        }
    ));
    assert!(io.calls.try_recv().is_err());

    for (index, is_lost) in [false, true].into_iter().enumerate() {
        let mut io = TestIo::new(false);
        let (controller, mut state, mut rx) =
            new_session(&io, config(TapTrigger::TripleTap, TapTrigger::DoubleTap), 3);
        assert_eq!(state.intent, ProcessingIntent::Assistant);
        assert!(matches!(state.output_target, OutputTarget::AiDispatch(_)));
        controller.maybe_inject_final_state(&mut state);
        recv(&mut io.calls).await.home();
        let ready = recv(&mut rx).await;
        controller.handle_coordinated_message(&mut state, ready);

        let accepting = recv(&mut io.calls).await;
        assert_eq!(
            &accepting.args,
            &["agent", "send", "home-fixture", "--text=X", "--json"]
        );
        let epoch = controller.injection_epoch.load(Ordering::SeqCst);
        escape(&controller, &mut state);
        assert!(state.dispatch_committed && state.injection_in_progress);
        assert_eq!(controller.injection_epoch.load(Ordering::SeqCst), epoch);
        if is_lost {
            accepting.lost();
        } else {
            accepting.respond(0, json!({"ok":true,"result":{"status":"accepted","receipt":{"requestId":"request-fixture"}}}));
        }
        let done = recv(&mut rx).await;
        let SessionMessage::DispatchDone { submission, notice } = done else {
            panic!("dispatch must not produce an injection receipt");
        };
        let expected = if is_lost {
            DispatchStatus::Uncertain
        } else {
            DispatchStatus::Sent
        };
        assert_eq!(notice.status, expected);
        assert!(!notice.copied, "failed copy must not be reported as copied");
        assert_eq!(io.copies.lock().unwrap().len(), usize::from(is_lost));
        controller.handle_coordinated_message(
            &mut state,
            SessionMessage::DispatchDone { submission, notice },
        );
        assert!(state.dispatch_notice_visible);
        assert!(!state.injection_in_progress);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let rows = crate::storage::get_history(10, 0).unwrap();
                if rows.len() > index {
                    assert_eq!(rows.len(), index + 1);
                    assert_eq!(rows[0].text, "X");
                    assert!(rows[0].target_app_key.is_none());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        if !is_lost {
            let waiting = recv(&mut io.calls).await;
            assert_eq!(
                &waiting.args,
                &[
                    "agent",
                    "wait",
                    "request-fixture",
                    "--timeout",
                    "600",
                    "--json"
                ]
            );
            waiting.respond(2, json!({"ok":true,"result":{"status":"timed_out"}}));
            recv(&mut io.calls).await.respond(
                0,
                json!({"ok":true,"result":{"status":"done","outcome":"success"}}),
            );
            let reading = recv(&mut io.calls).await;
            assert_eq!(
                &reading.args,
                &["agent", "read", "home-fixture", "--limit", "20", "--json"]
            );
            reading.respond(0, json!({"ok":true,"result":{"entries":[{"kind":"message","role":"user","text":"X"},{"kind":"message","role":"assistant","text":"A. B."}]}}));
            assert_eq!(recv(&mut io.notices).await, ("reply", "A.".into()));
        }
        assert!(io.calls.try_recv().is_err());
    }
}
