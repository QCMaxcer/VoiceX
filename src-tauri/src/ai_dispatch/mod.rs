mod config;
mod notification;
mod orca;

#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
pub(crate) use config::TapTrigger;
pub(crate) use config::{BotTarget, ConfigFile, DispatchConfig};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum OutputTarget {
    #[default]
    Cursor,
    AiDispatch(BotTarget),
}

use std::{fmt, sync::Arc};
use tauri::AppHandle;
use tokio_util::sync::CancellationToken;

use crate::state::{ProcessingIntent, RecordingStyle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchStatus {
    Sent,
    FailOrca,
    FailBot,
    FailOther,
    Uncertain,
}

impl DispatchStatus {
    pub(crate) fn hud_key(self) -> &'static str {
        match self {
            Self::Sent => "dispatchSent",
            Self::FailOrca => "dispatchFailOrca",
            Self::FailBot => "dispatchFailBot",
            Self::FailOther => "dispatchFailOther",
            Self::Uncertain => "dispatchUncertain",
        }
    }
}

#[derive(Debug)]
pub struct DispatchNotice {
    pub(crate) status: DispatchStatus,
    pub(crate) bot: String,
    pub(crate) copied: bool,
}

pub struct Submission {
    pub(crate) epoch: u64,
    pub(crate) final_text: FinalText,
}

pub(crate) struct FinalText {
    pub(crate) text: String,
    pub(crate) original: Option<String>,
    pub(crate) corrected: bool,
    pub(crate) llm_invoked: bool,
    pub(crate) recording_style: Option<RecordingStyle>,
    pub(crate) duration_ms: Option<u64>,
    pub(crate) audio_path: Option<String>,
    pub(crate) intent: ProcessingIntent,
}

impl fmt::Debug for Submission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DispatchSubmission")
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

pub struct LookupResult {
    bot: BotTarget,
    chat: Result<orca::Chat, DispatchStatus>,
}

impl fmt::Debug for LookupResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DispatchLookupResult")
            .finish_non_exhaustive()
    }
}

impl LookupResult {
    pub(crate) fn commit(
        self,
        service: DispatchService,
        submission: Submission,
        locale: String,
    ) -> impl std::future::Future<Output = (Submission, DispatchNotice)> + Send + 'static {
        let mut bot = self.bot.name;
        let pending = self.chat.map(|chat| {
            let receipt = orca::start_send(
                service.executor.as_ref(),
                &chat,
                &submission.final_text.text,
            );
            (chat, receipt)
        });
        async move {
            let status = match pending {
                Ok((chat, receipt)) => match receipt.await {
                    Ok(request_id) => {
                        bot.clone_from(&chat.bot);
                        service.follow(
                            chat,
                            request_id,
                            submission.final_text.text.clone(),
                            locale,
                        );
                        DispatchStatus::Sent
                    }
                    Err(status) => status,
                },
                Err(status) => status,
            };
            let copied =
                status != DispatchStatus::Sent && (service.copy)(&submission.final_text.text);
            (
                submission,
                DispatchNotice {
                    status,
                    bot,
                    copied,
                },
            )
        }
    }
}

type CopyText = dyn Fn(&str) -> bool + Send + Sync;
type Notify = dyn Fn(&orca::Chat, &str, orca::TurnResult) + Send + Sync;

#[derive(Clone)]
pub(crate) struct DispatchService {
    executor: Arc<dyn orca::Executor>,
    copy: Arc<CopyText>,
    notify: Arc<Notify>,
    shutdown: CancellationToken,
}

impl DispatchService {
    pub(crate) fn desktop(app: &AppHandle) -> tauri_plugin_notification::Result<Self> {
        let executor = Arc::new(orca::ProcessExecutor);
        let shutdown = CancellationToken::new();
        let notify = notification::register(app, executor.clone(), shutdown.clone())?;
        Ok(Self {
            executor,
            copy: Arc::new(|text| {
                // Same arboard write used by "Copy last dictation" in the tray.
                match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)) {
                    Ok(()) => true,
                    Err(_) => {
                        log::warn!("Could not copy unsent dispatch to the clipboard");
                        false
                    }
                }
            }),
            notify: Arc::new(notify),
            shutdown,
        })
    }

    pub(crate) fn shutdown(&self) {
        self.shutdown.cancel();
    }

    pub(crate) async fn lookup(&self, bot: BotTarget) -> LookupResult {
        let chat = orca::lookup(self.executor.as_ref(), &bot).await;
        LookupResult { bot, chat }
    }

    fn follow(&self, chat: orca::Chat, request_id: String, text: String, locale: String) {
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::select! {
                biased;
                _ = service.shutdown.cancelled() => {}
                result = orca::wait_for_reply(service.executor.as_ref(), &chat, &request_id, &text) => {
                    if !service.shutdown.is_cancelled() {
                        (service.notify)(&chat, &locale, result);
                    }
                }
            }
        });
    }
}
