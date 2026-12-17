//! Exercise final ASR and the coordinator's commit boundary without desktop I/O.
use super::*;
use crate::{
    ai_dispatch::{
        testing::TestIo, BotTarget, DispatchConfig, DispatchStatus, ReplyAction, TapTrigger,
    },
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
        ui_language: "en-US".into(),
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
        reply_action: ReplyAction::Notify,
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

fn with_isolated_dispatch_db(test: &str) -> bool {
    const CHILD: &str = "VOICEX_DISPATCH_DB_TEST";
    if let Some(dir) = std::env::var_os(CHILD) {
        crate::storage::init_database(&std::path::Path::new(&dir).join("voicex.db")).unwrap();
        return true;
    }
    let root = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[test]
fn undelivered_or_discarded_hook_messages_release_reply_occupancy() {
    let (sender, receiver) = unbounded_channel();
    let activity = ReplyActivity::default();
    let coordinator = SessionCoordinator {
        sender,
        active: Arc::new(AtomicBool::new(false)),
        reply_activity: activity.clone(),
    };
    let message = || SessionMessage::HookHotkeyPressed {
        at: Instant::now(),
        busy: activity.reserve(),
    };
    coordinator.send(message());
    assert!(activity.is_busy());
    drop(receiver);
    assert!(
        !activity.is_busy(),
        "discarding the queued message releases its guard"
    );
    coordinator.send(message());
    assert!(!activity.is_busy(), "a failed send drops the guard");
}

#[test]
fn hook_occupancy_is_handed_to_the_coordinator_before_the_guard_is_released() {
    let mut state = AppState::new();
    // A press while finalizing is ignored by the handler; this isolates the
    // occupancy handoff from recording, foreground capture and storage.
    state.session_state = HotkeySessionState::Finalizing;
    let active = AtomicBool::new(false);
    let activity = ReplyActivity::default();
    let msg = SessionMessage::HookHotkeyPressed {
        at: Instant::now(),
        busy: activity.reserve(),
    };
    assert!(activity.is_busy() && !active.load(Ordering::SeqCst));
    SessionCoordinator::process(&SessionController::default(), &mut state, &active, msg);
    assert!(active.load(Ordering::SeqCst) && !activity.is_busy());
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
    if !with_isolated_dispatch_db(
        "session::dispatch_tests::dispatch_and_translation_override_each_other_and_commit_once",
    ) {
        return;
    }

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

    for (index, (active, status)) in [
        (false, DispatchStatus::Sent),
        (false, DispatchStatus::Uncertain),
        (true, DispatchStatus::Sent),
        (true, DispatchStatus::FailOther),
        (true, DispatchStatus::Uncertain),
    ]
    .into_iter()
    .enumerate()
    {
        let mut io = TestIo::new(false);
        let (controller, mut state, mut rx) =
            new_session(&io, config(TapTrigger::TripleTap, TapTrigger::DoubleTap), 3);
        assert_eq!(state.intent, ProcessingIntent::Assistant);
        assert!(matches!(state.output_target, OutputTarget::AiDispatch { .. }));
        controller.maybe_inject_final_state(&mut state);
        recv(&mut io.calls).await.home();
        let ready = recv(&mut rx).await;
        controller.handle_coordinated_message(&mut state, ready);
        let accepting = recv(&mut io.calls).await;
        assert_eq!(
            &accepting.args,
            &["agent", "send", "home-fixture", "--text=X", "--json"]
        );
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        let old_epoch = controller.current_audio_epoch();
        if !active && status == DispatchStatus::Sent {
            let submission_epoch = controller.injection_epoch.load(Ordering::SeqCst);
            // Send is still blocked, and the just-committed session is already idle.
            escape(&controller, &mut state);
            assert_eq!(state.session_state, HotkeySessionState::Idle);
            assert_eq!(
                controller.injection_epoch.load(Ordering::SeqCst),
                submission_epoch
            );
            assert!(!controller.injection_cancel_flag.load(Ordering::SeqCst));
        }
        // The history is already handed off while send is still blocked.
        let record_id = wait_for_dispatch_history(index + 1).await;
        if active {
            controller.handle_coordinated_message(
                &mut state,
                SessionMessage::HotkeyPressed { at: Instant::now() },
            );
            assert_eq!(state.session_state, HotkeySessionState::Pending);
            assert!(state.is_recording);
            assert!(matches!(
                recv(&mut rx).await,
                SessionMessage::AudioStartFailed { .. }
            ));
        }
        match status {
            DispatchStatus::Uncertain => accepting.lost(),
            DispatchStatus::FailOther => accepting.respond(1, json!({"ok":false,"error":{"code":"invalid_argument"}})),
            DispatchStatus::Sent => accepting.respond(0, json!({"ok":true,"result":{"status":"accepted","receipt":{"requestId":"request-fixture"}}})),
            _ => unreachable!(),
        }
        let SessionMessage::DispatchDone { receipt } = recv(&mut rx).await else {
            panic!("dispatch must not produce an injection receipt");
        };
        if status == DispatchStatus::FailOther {
            wait_for_history_write(&receipt).await;
        }
        controller.handle_coordinated_message(&mut state, SessionMessage::DispatchDone { receipt });
        if active {
            assert!(state.is_recording);
            assert!(io.hud.try_recv().is_err());
            assert!(io.copies.lock().unwrap().is_empty());
            match status {
                DispatchStatus::FailOther => assert_eq!(
                    recv(&mut io.notices).await,
                    "Not sent. The text is in VoiceX history."
                ),
                DispatchStatus::Uncertain => assert_eq!(
                    recv(&mut io.notices).await,
                    "Not sure it was sent. Check Orca."
                ),
                _ => assert!(io.notices.try_recv().is_err()),
            }
            escape(&controller, &mut state);
            assert_eq!(state.session_state, HotkeySessionState::Idle);
        } else {
            // A finalized dictation's queued message is still current for this audio epoch.
            controller.handle_coordinated_message(
                &mut state,
                SessionMessage::FinalizeHideReady {
                    audio_epoch: old_epoch,
                },
            );
            assert_eq!(state.session_state, HotkeySessionState::Idle);
            assert_eq!(controller.current_audio_epoch(), old_epoch);
            let notice = recv(&mut io.hud).await;
            assert_eq!(notice.status, status);
            assert!(!notice.copied, "failed copy must not be reported as copied");
            assert_eq!(
                io.copies.lock().unwrap().len(),
                usize::from(status != DispatchStatus::Sent)
            );
        }
        let rows = crate::storage::get_history(10, 0).unwrap();
        assert_eq!(rows.len(), index + 1);
        assert_eq!(rows.iter().filter(|row| row.id == record_id).count(), 1);
        if status == DispatchStatus::Sent {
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
                &["agent", "read", "home-fixture", "--limit", "100", "--json"]
            );
            reading.respond(0, json!({"ok":true,"result":{"state":"done","entries":[{"kind":"message","role":"user","text":"X"},{"kind":"message","role":"assistant","text":"A. B."}]}}));
            assert_eq!(recv(&mut io.notices).await, "A.");
        }
        assert!(io.calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn rejected_dispatch_does_not_claim_pending_or_failed_history() {
    if !with_isolated_dispatch_db(
        "session::dispatch_tests::rejected_dispatch_does_not_claim_pending_or_failed_history",
    ) {
        return;
    }
    crate::storage::with_db(|db| {
        db.execute_batch(
            "CREATE TRIGGER reject_dispatch_history BEFORE INSERT ON history_record
             BEGIN SELECT RAISE(ABORT, 'test rejects history'); END;",
        )?;
        Ok(())
    })
    .unwrap();

    for finish_before_notice in [false, true] {
        let (held, locked) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let db = std::thread::spawn(move || {
            crate::storage::with_db(|_| {
                held.send(()).unwrap();
                let _ = wait.recv();
                Ok(())
            })
            .unwrap();
        });
        tokio::time::timeout(Duration::from_secs(5), locked)
            .await
            .unwrap()
            .unwrap();
        let unblock = move || {
            release.send(()).unwrap();
            db.join().unwrap();
        };

        let mut io = TestIo::new(true);
        let (controller, mut state, mut rx) =
            new_session(&io, config(TapTrigger::DoubleTap, TapTrigger::Off), 2);
        controller.maybe_inject_final_state(&mut state);
        recv(&mut io.calls).await.home();
        controller.handle_coordinated_message(&mut state, recv(&mut rx).await);
        let accepting = recv(&mut io.calls).await;
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        controller.handle_coordinated_message(
            &mut state,
            SessionMessage::HotkeyPressed { at: Instant::now() },
        );
        assert!(state.is_recording);
        assert!(matches!(
            recv(&mut rx).await,
            SessionMessage::AudioStartFailed { .. }
        ));
        accepting.respond(1, json!({"ok":false,"error":{"code":"invalid_argument"}}));
        let SessionMessage::DispatchDone { receipt } = recv(&mut rx).await else {
            panic!("expected dispatch receipt while history remains blocked");
        };
        assert!(!receipt.history_write_finished());
        let mut unblock = Some(unblock);
        if finish_before_notice {
            unblock.take().unwrap()();
            wait_for_history_write(&receipt).await;
            assert!(crate::storage::get_history(10, 0).unwrap().is_empty());
        }
        controller.handle_coordinated_message(&mut state, SessionMessage::DispatchDone { receipt });
        assert_eq!(recv(&mut io.notices).await, "Not sent.");
        assert!(state.is_recording);
        assert!(io.hud.try_recv().is_err());
        assert!(io.copies.lock().unwrap().is_empty());
        assert!(io.calls.try_recv().is_err());
        if let Some(unblock) = unblock {
            unblock();
        }
    }
}

async fn wait_for_history_write(receipt: &crate::ai_dispatch::DispatchReceipt) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !receipt.history_write_finished() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("history task must finish");
}

async fn wait_for_dispatch_history(count: usize) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let rows = crate::storage::get_history(10, 0).unwrap();
            if rows.len() >= count {
                assert_eq!(rows.len(), count);
                assert_eq!(rows[0].text, "X");
                assert!(rows[0].target_app_key.is_none());
                break rows[0].id.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn dispatch_correction_does_not_log_request_or_reply_at_debug_level() {
    const CHILD: &str = "VOICEX_DISPATCH_LOG_TEST";
    const INPUT: &str = "dispatch-private-original-marker";
    const OUTPUT: &str = "dispatch-private-corrected-marker";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session::dispatch_tests::dispatch_correction_does_not_log_request_or_reply_at_debug_level", "--nocapture"])
            .env(CHILD, "1")
            .env("VOICEX_LLM_DIAG", "1")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .output()
            .unwrap();
        let logs = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "{logs}"
        );
        assert!(logs.contains("LLM correction done") && logs.contains("debug logger enabled"));
        assert!(
            !logs.contains(INPUT) && !logs.contains(OUTPUT),
            "dispatch markers leaked into logs"
        );
        return;
    }

    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Debug)
        .try_init()
        .unwrap();
    log::debug!("debug logger enabled");
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", server.local_addr().unwrap());
    let http = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = server.accept().await.unwrap();
        let mut buf = Vec::new();
        loop {
            let mut chunk = [0; 4096];
            let count = socket.read(&mut chunk).await.unwrap();
            assert_ne!(count, 0);
            buf.extend_from_slice(&chunk[..count]);
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let len: usize = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                if buf.len() >= end + 4 + len {
                    break;
                }
            }
        }
        assert!(String::from_utf8_lossy(&buf).contains(INPUT));
        let reply = json!({"choices":[{"message":{"role":"assistant","content":OUTPUT},"finish_reason":"stop"}]}).to_string();
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let mut io = TestIo::new(false);
    let (controller, mut state, mut rx) =
        new_session(&io, config(TapTrigger::DoubleTap, TapTrigger::Off), 2);
    state.bind_dictation(Arc::new(AppSettings {
        enable_llm_correction: true,
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "test-only".into(),
        llm_openai_base_url: url,
        remove_trailing_punctuation: false,
        ..Default::default()
    }));
    state.session_final_text = INPUT.into();
    controller.maybe_inject_final_state(&mut state);
    assert!(matches!(
        recv(&mut rx).await,
        SessionMessage::CorrectingStop { .. }
    ));
    recv(&mut io.calls).await.home();
    let SessionMessage::DispatchReady { submission, .. } = recv(&mut rx).await else {
        panic!("expected dispatch submission");
    };
    assert!(submission.final_text.llm_invoked && submission.final_text.corrected);
    assert_eq!(submission.final_text.text, OUTPUT);
    http.await.unwrap();
}

#[tokio::test]
async fn reply_action_off_skips_wait_even_if_enabled_mid_recording() {
    let mut io = TestIo::new(true);
    let mut cfg = config(TapTrigger::DoubleTap, TapTrigger::Off);
    cfg.reply_action = ReplyAction::Off;
    let (controller, mut state, mut rx) = new_session(&io, cfg, 2);

    // Changing the switch after upgrade must not affect the frozen session.
    state.dispatch_config.reply_action = ReplyAction::Notify;
    controller.maybe_inject_final_state(&mut state);
    recv(&mut io.calls).await.home();
    let msg = recv(&mut rx).await;
    controller.handle_coordinated_message(&mut state, msg);

    let send = recv(&mut io.calls).await;
    assert_eq!(&send.args[..2], &["agent", "send"]);
    send.respond(
        0,
        json!({"ok":true,"result":{"status":"accepted","receipt":{"requestId":"req-silent"}}}),
    );

    let done = recv(&mut rx).await;
    controller.handle_coordinated_message(&mut state, done);
    assert_eq!(recv(&mut io.hud).await.status, DispatchStatus::Sent);

    tokio::task::yield_now().await;
    assert!(
        io.calls.try_recv().is_err(),
        "must not start agent wait when reply_action is off"
    );
    assert!(
        io.notices.try_recv().is_err(),
        "must not send reply/timeout/failed notification when reply_action is off"
    );
}

#[tokio::test]
async fn reply_action_off_still_notifies_late_unsent_failures() {
    for (outcome, expected_fragment) in [
        (DispatchStatus::FailOther, "Not sent."),
        (DispatchStatus::Uncertain, "Not sure"),
    ] {
        let mut io = TestIo::new(false);
        let mut cfg = config(TapTrigger::DoubleTap, TapTrigger::Off);
        cfg.reply_action = ReplyAction::Off;
        let (controller, mut state, mut rx) = new_session(&io, cfg, 2);

        controller.maybe_inject_final_state(&mut state);
        recv(&mut io.calls).await.home();
        let msg = recv(&mut rx).await;
        controller.handle_coordinated_message(&mut state, msg);

        let send = recv(&mut io.calls).await;
        match outcome {
            DispatchStatus::FailOther => {
                send.respond(1, json!({"ok":false,"error":{"code":"refused"}}));
            }
            DispatchStatus::Uncertain => {
                send.lost();
            }
            _ => unreachable!(),
        }

        // Simulate the user starting a new recording before the late receipt arrives.
        state.is_recording = true;
        let done = recv(&mut rx).await;
        controller.handle_coordinated_message(&mut state, done);
        let notice = recv(&mut io.notices).await;
        assert!(
            notice.contains(expected_fragment),
            "expected late unsent notice containing {expected_fragment:?}, got {notice:?}"
        );
    }
}
