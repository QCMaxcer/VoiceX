use std::{
    borrow::Cow,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
        Arc, LazyLock, Mutex,
    },
    time::Duration,
};

use regex::{Captures, Regex};

use tokio::{
    sync::{mpsc, oneshot},
    time::{sleep, Instant},
};
use tokio_util::sync::CancellationToken;

use crate::{
    commands::settings::AppSettings,
    services::hud_service::ReadingPhase,
    tts::{
        controller::ReplySpeechEnd,
        llm_stage::{self, LlmStageError},
        summary::{strict_reading_llm_config, Detail},
        CancelToken, TtsController,
    },
    ui_locale::{resolve_ui_locale, LOCALE_ZH_CN},
};

use super::{notification::Notice, orca, Notify};

const SHORT_LIMIT: usize = 400;
const MAX_WAIT: Duration = Duration::from_secs(600);
const IDLE_WAIT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);

// tts.replyPathWord and tts.replyLinkWord are spoken, not UI labels.
const REFERENCE_WORDS_ZH: (&str, &str) = ("这个路径", "这个链接");
const REFERENCE_WORDS_EN: (&str, &str) = ("this path", "this link");

static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(`+)([^`\r\n]+)(`+)").unwrap());

static QUOTED_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"([^"\r\n]+)"|'([^'\r\n]+)'|“([^”\r\n]+)”|「([^」\r\n]+)」)"#).unwrap()
});

static SPOKEN_REFERENCES: LazyLock<Regex> = LazyLock::new(|| {
    let component = r"[\p{L}\p{N}_.~+@%$-]+";
    let ascii = r"[A-Za-z0-9_.~+@%$-]+";
    // Prefer an ASCII last component when it starts in ASCII, so a Latin
    // filename embedded in Chinese prose does not absorb the following words.
    let last = format!(
        r"(?:(?:{ascii})?[\p{{L}}&&[^[:ascii:]]]{component}?\.[A-Za-z0-9]+|{ascii}|[\p{{L}}&&[^[:ascii:]]](?:{component})?)"
    );
    let windows_dir = format!(r"{component}(?:\x20+{component})*");
    // A final component containing spaces needs a clear file extension. Do not
    // skip a dot and absorb words that follow an existing filename.
    let stem = r"[\p{L}\p{N}_~+@%$-]+";
    let windows_last = format!(r"(?:{stem}(?:\x20+{stem})+\.[A-Za-z0-9]+|{last})");
    let url_char = r"[A-Za-z0-9_~:/?\x23@!$&*+,;=.%+-]";
    Regex::new(&format!(
        r"(?x)
        (?P<link>(?i:https?://|file://)(?:\[[0-9A-Fa-f:.]+\]{url_char}*|{url_char}+)
                  | (?-u:\b)(?i:www\.)[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+{url_char}*)
        | (?P<windows> (?:(?:[A-Za-z]:|\.\.?|%[A-Za-z_][A-Za-z0-9_]*%)\\(?:{windows_dir}\\)*(?:{windows_last})?)
                      | (?:\\\\{component}\\(?:{windows_dir}\\)*{windows_last}\\?)
                      | (?:[A-Za-z]:/(?:{windows_dir}/)*(?:{windows_last})?) )
        | (?: (?:~|\.\.?)/ (?:{component}/)* {last}/? )
        | (?: /{component} (?:/{component})* /{last}/? )
        | (?P<relative> {ascii} (?:/{component})* /{last}/? )"
    ))
    .expect("built-in reply reference pattern")
});

fn mask_references(text: &str, chinese: bool) -> Cow<'_, str> {
    if !text.contains(['/', '\\', '`']) && !has_www(text) {
        return Cow::Borrowed(text);
    }
    let (path_word, link_word) = if chinese {
        REFERENCE_WORDS_ZH
    } else {
        REFERENCE_WORDS_EN
    };
    let code_removed = INLINE_CODE.replace_all(text, |code: &Captures<'_>| {
        if code[1].len() != code[3].len() {
            return code[0].to_owned();
        }
        let content = &code[2];
        // Code delimiters let us recognize a complete path containing spaces
        // without accidentally eating ordinary words that follow it.
        if is_delimited_path_with_spaces(content) {
            return path_word.to_owned();
        }
        content.to_owned()
    });
    let quoted_paths = QUOTED_PATH.replace_all(&code_removed, |quoted: &Captures<'_>| {
        let content = quoted.iter().skip(1).flatten().next().unwrap();
        if is_delimited_path_with_spaces(content.as_str()) {
            return path_word.to_owned();
        }
        quoted[0].to_owned()
    });
    let replaced = SPOKEN_REFERENCES.replace_all(&quoted_paths, |matched: &Captures<'_>| {
        let token = &matched[0];
        let bare = token.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if matched.name("relative").is_some() {
            let path = bare.trim_end_matches('/');
            // Dates and ratios have only numeric segments, unlike file paths.
            let digits =
                |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            if bare.split('/').all(|part| match part.split_once('.') {
                Some((integer, fraction)) => digits(integer) && digits(fraction),
                None => digits(part),
            }) {
                return token.to_owned();
            }
            if let Some((first, last)) = path.split_once('/') {
                let has_extension = |name: &str| {
                    name.rsplit_once('.').is_some_and(|(stem, ext)| {
                        !stem.is_empty() && !ext.is_empty() && ext.chars().any(char::is_alphabetic)
                    })
                };
                if !last.contains('/') && !has_extension(first) && !has_extension(last) {
                    return token.to_owned();
                }
            }
        }
        let word = if matched.name("link").is_some() {
            link_word
        } else {
            path_word
        };
        format!("{word}{}", &token[bare.len()..])
    });
    if let Cow::Owned(result) = replaced {
        return Cow::Owned(result);
    }
    match quoted_paths {
        Cow::Owned(result) => Cow::Owned(result),
        Cow::Borrowed(_) => code_removed,
    }
}

fn is_delimited_path_with_spaces(text: &str) -> bool {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:(?:[A-Za-z]:|\.\.?|%[A-Za-z_][A-Za-z0-9_]*%)\\[^/:*?"<>|]+|\\\\[^\\/:*?"<>|]+\\[^/:*?"<>|]+|(?:~|\.\.?)/(?:[^/:"<>|]+/)*[^/:"<>|]+|/(?:[^/:"<>|]+/)+[^/:"<>|]+)$"#)
            .unwrap()
    });
    text.contains(' ') && PATH.is_match(text)
}

/// Counts key presses in transit and dispatch receipts in flight. A new turn
/// owns its own guard, including when an old receipt arrives during that turn.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReplyActivity(Arc<Work>);

#[derive(Debug, Default)]
struct Work {
    count: AtomicUsize,
    revision: AtomicU64,
}

impl ReplyActivity {
    pub(crate) fn reserve(&self) -> ReplyBusyGuard {
        self.0.count.fetch_add(1, SeqCst);
        self.0.revision.fetch_add(1, SeqCst);
        ReplyBusyGuard {
            activity: self.clone(),
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.0.count.load(SeqCst) != 0
    }

    fn revision(&self) -> u64 {
        self.0.revision.load(SeqCst)
    }
}

#[derive(Debug)]
pub struct ReplyBusyGuard {
    activity: ReplyActivity,
}

impl Drop for ReplyBusyGuard {
    fn drop(&mut self) {
        self.activity.0.count.fetch_sub(1, SeqCst);
    }
}

struct Reply {
    chat: orca::Chat,
    text: Arc<str>,
    locale: String,
    arrived: Instant,
    manual_revision: u64,
}

impl Reply {
    fn notify(&self, notify: &Notify) {
        notify(
            &self.chat.bot,
            &self.locale,
            Notice::Reply(Some(orca::first_sentence(&self.text))),
            Some(&self.chat),
        );
    }
}

trait Speech: Send + Sync {
    // Slot busy, speech-start revision, manual-stop revision.
    fn activity(&self) -> (bool, u64, u64);
    fn start(
        &self,
        reply: &Reply,
        may_claim: &dyn Fn() -> bool,
    ) -> Result<oneshot::Receiver<ReplySpeechEnd>, ReplySpeechEnd>;
}

impl Speech for TtsController {
    fn activity(&self) -> (bool, u64, u64) {
        self.reply_speech_activity()
    }

    fn start(
        &self,
        reply: &Reply,
        may_claim: &dyn Fn() -> bool,
    ) -> Result<oneshot::Receiver<ReplySpeechEnd>, ReplySpeechEnd> {
        let text = reply.text.clone();
        self.speak_text(may_claim, move |settings, token, phase| {
            prepare(&text, settings, token, phase)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Stage {
    Direct,
    Clean,
    Summary,
}

fn stage(text: &str) -> Stage {
    // The shared direct check already rejects both slash types, including all
    // paths and links recognized by the reply filter.
    if text.chars().take(SHORT_LIMIT + 1).count() > SHORT_LIMIT {
        Stage::Summary
    } else if TtsController::is_direct_text(text) && !has_spoken_formatting(text) {
        Stage::Direct
    } else {
        Stage::Clean
    }
}

// The shared prose check catches Markdown numeric lists. Also keep Chinese
// ordered steps and inline markup it doesn't check on the cleanup path.
fn has_spoken_formatting(text: &str) -> bool {
    text.contains(['_', '~', '@'])
        || has_www(text)
        || text.lines().any(|line| {
            line.trim().split_once('、').is_some_and(|(index, _)| {
                !index.is_empty() && index.chars().all(|c| "一二三四五六七八九十".contains(c))
            })
        })
}

fn has_www(text: &str) -> bool {
    text.as_bytes()
        .windows(4)
        .any(|part| part.eq_ignore_ascii_case(b"www."))
}

fn prepare(
    text: &str,
    settings: &mut AppSettings,
    token: &CancelToken,
    phase: &Mutex<ReadingPhase>,
) -> Result<(String, i64), LlmStageError> {
    prepare_with_models(
        text,
        settings,
        token,
        phase,
        llm_stage::run_llm_stage,
        TtsController::generate_text_summary,
    )
}

fn prepare_with_models(
    text: &str,
    settings: &mut AppSettings,
    token: &CancelToken,
    phase: &Mutex<ReadingPhase>,
    cleanup: impl FnOnce(
        crate::llm::LLMConfig,
        &str,
        &str,
        &CancelToken,
    ) -> Result<String, LlmStageError>,
    summarize: impl FnOnce(
        &AppSettings,
        &str,
        &CancelToken,
        &Mutex<ReadingPhase>,
    ) -> Result<(String, i64), LlmStageError>,
) -> Result<(String, i64), LlmStageError> {
    let chinese = resolve_ui_locale(&settings.ui_language) == LOCALE_ZH_CN;
    match stage(text) {
        Stage::Direct => Ok((mask_references(text.trim(), chinese).into_owned(), 0)),
        Stage::Clean => {
            #[derive(serde::Deserialize)]
            struct Prompt {
                zh: String,
                en: String,
            }
            #[derive(serde::Deserialize)]
            struct Prompts {
                #[serde(rename = "ttsPreprocess")]
                preprocess: Prompt,
            }
            static PROMPTS: std::sync::LazyLock<Prompts> = std::sync::LazyLock::new(|| {
                serde_json::from_str(include_str!("../../../src/shared/defaultPrompts.json"))
                    .expect("bundled default prompts must be valid")
            });
            let prompt = if chinese {
                &PROMPTS.preprocess.zh
            } else {
                &PROMPTS.preprocess.en
            };
            let (path_word, link_word) = if chinese {
                REFERENCE_WORDS_ZH
            } else {
                REFERENCE_WORDS_EN
            };
            let reply_instructions = if chinese {
                format!("已有顺序的操作步骤用口语表达序号，例如「第一步……第二步……」，保留原顺序和原文语言。\n\n\
                 文件路径、网址、命令、代码、哈希和 ID 一律不逐字念。用一句话说明它是什么或做什么，例如「打开配置文件」；\
                 不知道具体用途时，路径说「{path_word}」，链接说「{link_word}」。不要保留原串供朗读。")
            } else {
                format!("Speak the numbering of ordered instructions (for example, “Step one… Step two…”), preserving their order and original language.\n\n\
                 Never read paths, URLs, commands, code, hashes or IDs verbatim. Describe what each one is or does in one sentence, for example, \
                 “Open the configuration file”. If the purpose is unclear, say “{path_word}” or “{link_word}”. Do not leave the original string in the script.")
            };
            let prompt = format!("{prompt}\n\n{reply_instructions}");
            let config = strict_reading_llm_config(settings).ok_or(LlmStageError::NotConfigured)?;
            let result = cleanup(config, &prompt, text, token)?;
            Ok((mask_references(&result, chinese).into_owned(), 1))
        }
        Stage::Summary => {
            settings.tts_summary_prompt_template = None;
            settings.tts_summary_detail = Detail::Brief;
            let (script, calls) = summarize(settings, text, token, phase)?;
            let script = mask_references(script.trim_end(), chinese);
            // tts.replyReadTail (spoken in Rust, not displayed in the settings UI).
            let tail = if chinese {
                "完整内容去 Orca 看。"
            } else {
                "Full reply is in Orca."
            };
            Ok((format!("{script}\n{tail}"), calls))
        }
    }
}

#[derive(Clone)]
pub(super) struct ReplyReader {
    incoming: mpsc::UnboundedSender<Reply>,
    speech: Arc<dyn Speech>,
    activity: ReplyActivity,
}

impl ReplyReader {
    pub(super) fn desktop(
        tts: TtsController,
        dictation: Arc<AtomicBool>,
        activity: ReplyActivity,
        notify: Arc<Notify>,
        shutdown: CancellationToken,
    ) -> Self {
        let (incoming, receiver) = mpsc::unbounded_channel();
        let speech: Arc<dyn Speech> = Arc::new(tts);
        tauri::async_runtime::spawn(run_queue(
            receiver,
            speech.clone(),
            dictation,
            activity.clone(),
            notify,
            shutdown,
        ));
        Self {
            incoming,
            speech,
            activity,
        }
    }

    pub(super) fn reserve(&self) -> ReplyBusyGuard {
        self.activity.reserve()
    }

    pub(super) fn enqueue(&self, chat: orca::Chat, text: String, locale: String) {
        let _ = self.incoming.send(Reply {
            chat,
            text: text.into(),
            locale,
            arrived: Instant::now(),
            manual_revision: self.speech.activity().2,
        });
    }
}

async fn run_queue(
    mut incoming: mpsc::UnboundedReceiver<Reply>,
    speech: Arc<dyn Speech>,
    dictation: Arc<AtomicBool>,
    activity: ReplyActivity,
    notify: Arc<Notify>,
    shutdown: CancellationToken,
) {
    let mut waiting = VecDeque::<Reply>::new();
    let mut running: Option<(Reply, oneshot::Receiver<ReplySpeechEnd>)> = None;
    let mut idle_since = Some(Instant::now());
    let (_, start_revision, _) = speech.activity();
    let mut revision = (activity.revision(), start_revision);
    let dictation_busy = || activity.is_busy() || dictation.load(SeqCst);

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            end = async {
                match running.as_mut() {
                    Some((_, result)) => result.await.unwrap_or(ReplySpeechEnd::Failed),
                    None => std::future::pending().await,
                }
            } => {
                let (reply, _) = running.take().unwrap();
                finish(end, reply, &mut waiting, notify.as_ref());
                idle_since = None;
            }
            reply = incoming.recv() => match reply {
                Some(reply) => waiting.push_back(reply),
                None => return,
            },
            _ = sleep(POLL), if !waiting.is_empty() => {}
        }

        let now = Instant::now();
        let (speech_busy, speech_revision, manual_revision) = speech.activity();
        waiting.retain(|reply| {
            if reply.manual_revision != manual_revision {
                return false;
            }
            if now.duration_since(reply.arrived) >= MAX_WAIT {
                reply.notify(notify.as_ref());
                return false;
            }
            true
        });

        let current_revision = (activity.revision(), speech_revision);
        let changed = revision != current_revision;
        revision = current_revision;
        if dictation_busy() || speech_busy || running.is_some() {
            idle_since = None;
            continue;
        }
        if changed {
            idle_since = Some(now);
        }

        if now.duration_since(*idle_since.get_or_insert(now)) >= IDLE_WAIT {
            if let Some(reply) = waiting.pop_front() {
                match speech.start(&reply, &|| {
                    let (_, start_revision, manual_revision) = speech.activity();
                    !dictation_busy()
                        && activity.revision() == revision.0
                        && start_revision == speech_revision
                        && manual_revision == reply.manual_revision
                }) {
                    Ok(result) => running = Some((reply, result)),
                    Err(end) => finish(end, reply, &mut waiting, notify.as_ref()),
                }
                idle_since = None;
            }
        }
    }
}

fn finish(end: ReplySpeechEnd, reply: Reply, waiting: &mut VecDeque<Reply>, notify: &Notify) {
    match end {
        ReplySpeechEnd::Finished | ReplySpeechEnd::Dictation => {}
        ReplySpeechEnd::ManualStop => {
            // A new reply can arrive after the stop but before its result is
            // observed. The stop clears only the entries already waiting.
            waiting.retain(|queued| queued.manual_revision != reply.manual_revision);
        }
        ReplySpeechEnd::Rejected => waiting.push_front(reply),
        ReplySpeechEnd::Failed => reply.notify(notify),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_dispatch::{testing::TestIo, BotTarget, ReplyAction};
    use serde_json::json;

    struct FakeSpeech {
        started: mpsc::UnboundedSender<Started>,
        state: Arc<(AtomicBool, AtomicU64, AtomicU64)>,
        reject: AtomicBool,
        brief_claim: AtomicBool,
        model_settings: Option<AppSettings>,
        model_calls: AtomicUsize,
    }

    struct Started {
        text: Arc<str>,
        done: oneshot::Sender<ReplySpeechEnd>,
        state: Arc<(AtomicBool, AtomicU64, AtomicU64)>,
    }

    impl Started {
        fn end(self, end: ReplySpeechEnd) {
            if end == ReplySpeechEnd::ManualStop {
                self.state.2.fetch_add(1, SeqCst);
            }
            self.state.0.store(false, SeqCst);
            self.done.send(end).unwrap();
        }
    }

    impl Speech for FakeSpeech {
        fn activity(&self) -> (bool, u64, u64) {
            (
                self.state.0.load(SeqCst),
                self.state.1.load(SeqCst),
                self.state.2.load(SeqCst),
            )
        }

        fn start(
            &self,
            reply: &Reply,
            may_claim: &dyn Fn() -> bool,
        ) -> Result<oneshot::Receiver<ReplySpeechEnd>, ReplySpeechEnd> {
            if self.brief_claim.swap(false, SeqCst) {
                // Preview claims the slot and fails before the occupancy
                // callback runs, all within a single clock tick.
                assert!(!self.state.0.swap(true, SeqCst));
                self.state.1.fetch_add(1, SeqCst);
                self.state.0.store(false, SeqCst);
            }
            if self.reject.swap(false, SeqCst) || !may_claim() {
                return Err(ReplySpeechEnd::Rejected);
            }
            if let Some(mut settings) = self.model_settings.clone() {
                let token = crate::tts::SessionSlot::default().claim();
                prepare_with_models(
                    &reply.text,
                    &mut settings,
                    &token,
                    &Mutex::new(ReadingPhase::Preparing),
                    |_, _, text, _| {
                        self.model_calls.fetch_add(1, SeqCst);
                        Ok(text.to_owned())
                    },
                    |_, _, _, _| panic!("short reply must not invoke summarization"),
                )
                .map_err(|_| ReplySpeechEnd::Failed)?;
            }
            assert!(!self.state.0.swap(true, SeqCst));
            self.state.1.fetch_add(1, SeqCst);
            let (done, result) = oneshot::channel();
            self.started
                .send(Started {
                    text: reply.text.clone(),
                    done,
                    state: self.state.clone(),
                })
                .unwrap();
            Ok(result)
        }
    }

    struct Fixture {
        reader: ReplyReader,
        dictation: Arc<AtomicBool>,
        speech: Arc<FakeSpeech>,
        starts: mpsc::UnboundedReceiver<Started>,
        notices: mpsc::UnboundedReceiver<String>,
    }

    impl Fixture {
        async fn new() -> Self {
            Self::with_model_settings(None).await
        }

        async fn with_model_settings(model_settings: Option<AppSettings>) -> Self {
            let (incoming, receiver) = mpsc::unbounded_channel();
            let (started, starts) = mpsc::unbounded_channel();
            let (notice, notices) = mpsc::unbounded_channel();
            let dictation = Arc::new(AtomicBool::new(false));
            let speech = Arc::new(FakeSpeech {
                started,
                state: Arc::default(),
                reject: AtomicBool::new(false),
                brief_claim: AtomicBool::new(false),
                model_settings,
                model_calls: AtomicUsize::new(0),
            });
            let activity = ReplyActivity::default();
            tokio::spawn(run_queue(
                receiver,
                speech.clone(),
                dictation.clone(),
                activity.clone(),
                Arc::new(move |_, locale, n, _| {
                    notice
                        .send(super::super::notification::notification_body(locale, n))
                        .unwrap();
                }),
                CancellationToken::new(),
            ));
            let reader = ReplyReader {
                incoming,
                speech: speech.clone(),
                activity,
            };
            tokio::task::yield_now().await;
            Self {
                reader,
                dictation,
                speech,
                starts,
                notices,
            }
        }

        fn enqueue(&self, text: &str) {
            self.reader.enqueue(
                orca::Chat {
                    bot: "Fixture".into(),
                    id: "fixture".into(),
                    uuid: uuid::Uuid::nil(),
                },
                text.into(),
                "en-US".into(),
            );
        }

        fn expect_start(&mut self, text: &str) -> Started {
            let start = self.starts.try_recv().expect("reply should start");
            assert_eq!(&*start.text, text);
            start
        }
    }

    async fn tick(elapsed: Duration) {
        tokio::task::yield_now().await;
        tokio::time::advance(elapsed).await;
        tokio::task::yield_now().await;
    }

    #[tokio::test]
    async fn unproven_read_turns_use_only_the_generic_notification() {
        let f = Fixture::new().await;
        let mut io = TestIo::new(false);
        io.service.reader = Some(f.reader.clone());
        for (state, shortened) in [("working", false), ("done", true)] {
            io.service.follow(
                orca::Chat {
                    bot: "Fixture".into(),
                    id: "fixture".into(),
                    uuid: uuid::Uuid::nil(),
                },
                "fixture-request".into(),
                "X".into(),
                "en-US".into(),
                ReplyAction::Read,
            );
            tokio::time::timeout(Duration::from_secs(5), async {
                io.calls.recv().await.unwrap().respond(0, json!({
                    "ok": true, "result": { "status": "done", "outcome": "success" }
                }));
                let read = io.calls.recv().await.unwrap();
                assert_eq!(&read.args[0..5], &["agent", "read", "fixture", "--limit", "100"]);
                read.respond(0, json!({
                    "ok": true, "result": { "state": state, "entries": [
                        {"kind":"message", "role":"user", "text":"X"},
                        {"kind":"message", "role":"assistant", "text":"Progress."},
                        {"kind":"message", "role":"assistant", "text":"Final.", "shortened":shortened}
                    ]}
                }));
                assert_eq!(io.notices.recv().await.unwrap(), "Done. Check Orca for the reply.");
                assert!(io.notices.try_recv().is_err());
                assert!(!f.speech.state.0.load(SeqCst));
            }).await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn dispatch_commit_owns_the_guard_until_each_receipt_is_consumed() {
        let mut f = Fixture::new().await;
        let mut io = TestIo::new(false);
        io.service.reader = Some(f.reader.clone());
        let bot = BotTarget {
            uuid: uuid::Uuid::new_v4(),
            name: "Fixture".into(),
        };
        let lookup = || io.service.lookup(bot.clone(), ReplyAction::Off);
        let (first, ()) = tokio::join!(lookup(), async {
            io.calls.recv().await.unwrap().home();
        });
        let (second, ()) = tokio::join!(lookup(), async {
            io.calls.recv().await.unwrap().home();
        });
        let commit = |lookup: crate::ai_dispatch::LookupResult| {
            lookup.commit(
                io.service.clone(),
                "Expression".into(),
                "en-US".into(),
                Err("fixture".into()),
            )
        };
        let older = commit(first);
        let newer = commit(second);
        f.enqueue("Queued reply.");
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        io.calls.recv().await.unwrap().respond(
            0,
            json!({
                "ok":true,"result":{"status":"accepted","receipt":{"requestId":"first"}}
            }),
        );
        let old_receipt = older.await;
        assert!(old_receipt.sent());
        drop(old_receipt);
        io.calls.recv().await.unwrap().respond(
            0,
            json!({
                "ok":true,"result":{"status":"accepted","receipt":{"requestId":"second"}}
            }),
        );
        let new_receipt = newer.await;
        assert!(new_receipt.sent());
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        drop(new_receipt);
        tick(POLL).await;
        tick(IDLE_WAIT).await;
        f.expect_start("Queued reply.")
            .end(ReplySpeechEnd::Finished);
    }

    #[test]
    fn masks_paths_and_links_without_changing_surrounding_prose() {
        assert_eq!(
            mask_references(
                r"Open C:\Fixture\settings.ini then consult example.test.",
                false
            ),
            "Open this path then consult example.test."
        );
        assert_eq!(
            mask_references(
                r"Open C:\Mock\config file.ini or C:/Mock/settings.ini.",
                false
            ),
            "Open this path or this path."
        );
        assert_eq!(
            mask_references(r"Open \\host\share\ or visit http://[::1].", false),
            "Open this path or visit this link."
        );
        for (input, expected) in [
            (
                r"打开C:\Fixture\settings.ini，然后保存。",
                "打开这个路径，然后保存。",
            ),
            (
                r"将C:\Fixture\settings.ini复制过去。",
                "将这个路径复制过去。",
            ),
            (
                r"Open C:\Program Files\Fixture\settings.ini now.",
                "Open 这个路径 now.",
            ),
            (r"打开\\host\share\settings.ini。", "打开这个路径。"),
            ("参阅/usr/local/settings.ini即可。", "参阅这个路径即可。"),
            ("参阅./docs/guide.md。", "参阅这个路径。"),
            ("参阅docs/guide.md。", "参阅这个路径。"),
            ("访问file:///C:/Fixture/settings.ini。", "访问这个链接。"),
            ("访问http://example.test/docs。", "访问这个链接。"),
            (
                "访问https://example.test/docs?q=sample#part。",
                "访问这个链接。",
            ),
            (r"打开`C:\Fixture\settings.ini`。", "打开这个路径。"),
            (r"打开``C:\Fixture\settings.ini``。", "打开这个路径。"),
            ("打开 `/mock path/example.txt`。", "打开 这个路径。"),
            (
                r#"打开"C:\Mock Folder\config file.ini"。"#,
                "打开这个路径。",
            ),
            (
                "选择和/或，然后输入 1/2 或 and/or。",
                "选择和/或，然后输入 1/2 或 and/or。",
            ),
            ("把 `ready` 念出来。", "把 ready 念出来。"),
        ] {
            assert_eq!(mask_references(input, true), expected, "{input}");
        }
        assert_eq!(
            mask_references("Open `/opt/fixture` or https://example.test/docs.", false),
            "Open this path or this link."
        );
    }

    #[test]
    fn path_forms_do_not_bypass_cleanup() {
        for text in [
            r"Open C:\Fixture\settings.ini.",
            r"Open \\host\share\settings.ini.",
            "Open /opt/fixture.",
            "Open docs/guide.md.",
            "Read file:///C:/Fixture/settings.ini.",
            "Read https://example.test/docs.",
        ] {
            assert_eq!(stage(text), Stage::Clean, "{text}");
        }
        assert_eq!(stage("Open the settings."), Stage::Direct);
    }

    #[test]
    fn short_reply_cleanup_does_not_speak_a_literal_path_echoed_by_the_model() {
        let text = r"Open C:\Fixture\settings.ini or visit https://example.test/docs.";
        assert_eq!(stage(text), Stage::Clean);
        let token = crate::tts::SessionSlot::default().claim();
        let mut settings = AppSettings {
            ui_language: "en-US".into(),
            tts_llm_provider_key: "openai".into(),
            llm_openai_api_key: "fixture".into(),
            ..Default::default()
        };
        let staged = prepare_with_models(
            text,
            &mut settings,
            &token,
            &Mutex::new(ReadingPhase::Preparing),
            |_, prompt, input, _| {
                assert_eq!(input, text);
                assert!(prompt
                    .contains("Never read paths, URLs, commands, code, hashes or IDs verbatim."));
                Ok(input.to_owned())
            },
            |_, _, _, _| panic!("short reply must not invoke summarization"),
        )
        .unwrap();
        assert_eq!(staged, ("Open this path or visit this link.".to_owned(), 1));
    }

    #[test]
    fn model_echoes_are_filtered_before_speech_with_the_summary_tail_preserved() {
        let mut settings = AppSettings {
            ui_language: "zh-CN".into(),
            tts_llm_provider_key: "openai".into(),
            llm_openai_api_key: "fixture".into(),
            ..Default::default()
        };
        let token = crate::tts::SessionSlot::default().claim();
        let phase = Mutex::new(ReadingPhase::Preparing);
        for (input, expected) in [
            (r"打开 .\config\settings.ini", "打开 这个路径"),
            (r"打开 ..\config\settings.ini", "打开 这个路径"),
            (r"打开 %APPDATA%\Fixture\settings.json", "打开 这个路径"),
            ("打开 ~/settings.ini", "打开 这个路径"),
            ("访问 www.example.test", "访问 这个链接"),
            ("访问WWW.example.test", "访问这个链接"),
            (
                "查看 Windows/macOS、HTTP/2、和/或、1/2。",
                "查看 Windows/macOS、HTTP/2、和/或、1/2。",
            ),
            (
                "查看 docs/guide.md 和 src/tts/mod。",
                "查看 这个路径 和 这个路径。",
            ),
            (
                "截止日期是 2026/12/17。查看 docs/guide.md 和 src/tts/mod。",
                "截止日期是 2026/12/17。查看 这个路径 和 这个路径。",
            ),
        ] {
            let staged = prepare_with_models(
                input,
                &mut settings,
                &token,
                &phase,
                |_, _, text, _| Ok(text.to_owned()),
                |_, _, _, _| panic!("short reply must not invoke summarization"),
            )
            .unwrap();
            assert_eq!((staged.0.as_str(), staged.1), (expected, 1), "{input}");
        }

        let staged = prepare_with_models(
            &"字".repeat(401),
            &mut settings,
            &token,
            &phase,
            |_, _, _, _| panic!("long reply must not invoke cleanup"),
            |settings, _, _, _| {
                assert_eq!(settings.tts_summary_detail, Detail::Brief);
                Ok((
                    r"截止日期是 2026/12/17，比例是 3.5/5，评分是 3.5/4/5。请打开 C:\Fixture\settings.ini，查看 docs/guide.md 和 src/tts/mod。".into(),
                    2,
                ))
            },
        )
        .unwrap();
        assert_eq!(
            (staged.0.as_str(), staged.1),
            (
                "截止日期是 2026/12/17，比例是 3.5/5，评分是 3.5/4/5。请打开 这个路径，查看 这个路径 和 这个路径。\n完整内容去 Orca 看。",
                2,
            )
        );
    }

    #[tokio::test(start_paused = true)]
    async fn invalid_reading_model_notifies_once_without_invoking_model_or_speech() {
        for key in ["custom:removed", "unknown-provider"] {
            let settings: AppSettings = serde_json::from_value(json!({
                "ttsLlmProviderKey": key,
                "llmCustomEndpoints": [{
                    "id": "remaining", "name": "Fixture", "baseUrl": "https://example.test",
                    "apiKey": "fixture", "model": "fixture", "apiMode": "chat_completions"
                }]
            }))
            .unwrap();
            assert_eq!(settings.tts_llm_provider_key, key);
            let mut f = Fixture::with_model_settings(Some(settings)).await;
            f.enqueue(r"Open C:\Fixture\settings.ini. This is the second sentence.");
            tick(IDLE_WAIT).await;
            assert_eq!(f.speech.model_calls.load(SeqCst), 0);
            assert!(f.starts.try_recv().is_err());
            assert_eq!(
                f.notices.try_recv().unwrap(),
                r"Open C:\Fixture\settings.ini."
            );
            tick(IDLE_WAIT).await;
            assert!(f.notices.try_recv().is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn brief_slot_claim_after_sampling_restarts_the_full_stability_interval() {
        let mut f = Fixture::new().await;
        f.speech.brief_claim.store(true, SeqCst);
        f.enqueue("Reply A.");
        f.enqueue("Reply B.");
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        tick(POLL).await;
        tick(IDLE_WAIT - POLL).await;
        assert!(f.starts.try_recv().is_err());
        tick(POLL).await;
        f.expect_start("Reply A.").end(ReplySpeechEnd::Finished);
        assert!(f.notices.try_recv().is_err());
    }

    #[test]
    fn chooses_direct_cleanup_and_summary_at_the_original_length_boundary() {
        assert_eq!(stage("This is ordinary prose."), Stage::Direct);
        assert_eq!(stage("1. Open `file.txt`\n2. Read the file."), Stage::Clean);
        assert_eq!(stage("一、打开。二、保存。"), Stage::Clean);
        assert_eq!(stage("_plain_"), Stage::Clean);
        assert_eq!(stage(&"字".repeat(400)), Stage::Clean);
        assert_eq!(stage(&"字".repeat(401)), Stage::Summary);
    }

    #[tokio::test(start_paused = true)]
    async fn a_then_b_play_in_order_but_a_manual_stop_clears_b() {
        for end in [ReplySpeechEnd::Finished, ReplySpeechEnd::ManualStop] {
            let mut f = Fixture::new().await;
            f.enqueue("Reply A.");
            f.enqueue("Reply B.");
            tick(IDLE_WAIT).await;
            f.expect_start("Reply A.").end(end);
            tick(IDLE_WAIT).await;
            if end == ReplySpeechEnd::Finished {
                f.expect_start("Reply B.").end(ReplySpeechEnd::Finished);
            } else {
                assert!(f.starts.try_recv().is_err());
            }
            assert!(f.notices.try_recv().is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn physical_press_reserves_an_idle_slot_before_the_coordinator_and_receipts_overlap() {
        let mut f = Fixture::new().await;
        tick(IDLE_WAIT).await;
        let physical = f.reader.reserve();
        f.enqueue("Reply A.");
        tick(POLL).await;
        assert!(f.starts.try_recv().is_err());
        f.dictation.store(true, SeqCst);
        drop(physical);
        let old = f.reader.reserve();
        f.dictation.store(false, SeqCst); // first dispatch reset; receipt still in flight
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        let newer = f.reader.reserve(); // second dispatch committed
        drop(old);
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        drop(newer);
        tick(POLL).await; // observe idle
        tick(IDLE_WAIT - POLL).await;
        assert!(f.starts.try_recv().is_err());
        tick(POLL).await;
        f.expect_start("Reply A.").end(ReplySpeechEnd::Finished);
    }

    #[tokio::test(start_paused = true)]
    async fn dictation_drops_only_the_current_reply_without_notification() {
        let mut f = Fixture::new().await;
        f.enqueue("Reply A.");
        f.enqueue("Reply B.");
        tick(IDLE_WAIT).await;
        let a = f.expect_start("Reply A.");
        let pressed = f.reader.reserve();
        a.end(ReplySpeechEnd::Dictation);
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        assert!(f.notices.try_recv().is_err());
        drop(pressed);
        tick(POLL).await;
        tick(IDLE_WAIT).await;
        f.expect_start("Reply B.").end(ReplySpeechEnd::Finished);
    }

    #[tokio::test(start_paused = true)]
    async fn replies_expire_independently_while_busy() {
        let mut f = Fixture::new().await;
        f.dictation.store(true, SeqCst);
        f.enqueue("Reply A. More.");
        tick(MAX_WAIT / 2).await;
        f.enqueue("Reply B. More.");
        tick(MAX_WAIT / 2).await;
        assert_eq!(f.notices.try_recv().unwrap(), "Reply A.");
        assert!(f.notices.try_recv().is_err());
        tick(MAX_WAIT / 2).await;
        assert_eq!(f.notices.try_recv().unwrap(), "Reply B.");
        assert!(f.starts.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn rejection_requeues_at_head_and_failures_notify_each_reply_once() {
        let mut f = Fixture::new().await;
        f.speech.reject.store(true, SeqCst);
        f.enqueue("Reply A. More.");
        f.enqueue("Reply B. More.");
        tick(IDLE_WAIT).await;
        assert!(f.starts.try_recv().is_err());
        tick(POLL).await;
        tick(IDLE_WAIT).await;
        f.expect_start("Reply A. More.").end(ReplySpeechEnd::Failed);
        tick(IDLE_WAIT).await;
        assert_eq!(f.notices.try_recv().unwrap(), "Reply A.");
        f.expect_start("Reply B. More.").end(ReplySpeechEnd::Failed);
        tick(IDLE_WAIT).await;
        assert_eq!(f.notices.try_recv().unwrap(), "Reply B.");
        assert!(f.notices.try_recv().is_err());
        assert!(f.starts.try_recv().is_err());
    }
}
