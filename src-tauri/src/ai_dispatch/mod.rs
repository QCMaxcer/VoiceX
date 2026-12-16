mod config;
mod notification;
mod orca;

#[cfg(test)]
pub(crate) mod testing;

pub use config::{BotTarget, DispatchConfig, TapTrigger};
pub(crate) use config::ConfigFile;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum OutputTarget {
    #[default]
    Cursor,
    AiDispatch {
        bot: BotTarget,
        reply_notification: bool,
    },
}

use futures_util::FutureExt;
use std::{fmt, sync::Arc};
use tauri::AppHandle;
use tokio_util::sync::CancellationToken;

use crate::{
    services::history_service::HistoryWrite,
    state::{ProcessingIntent, RecordingStyle},
};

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
    reply_notification: bool,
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
        text: String,
        locale: String,
        history_write: HistoryWrite,
    ) -> impl std::future::Future<Output = DispatchReceipt> + Send + 'static {
        let pending = self.chat.map(|chat| {
            let receipt = orca::start_send(service.executor.as_ref(), &chat, &text);
            (chat, receipt)
        });
        let reply_notification = self.reply_notification;
        async move {
            let mut bot = self.bot.name;
            let mut destination = None;
            let status = match pending {
                Ok((chat, receipt)) => match receipt.await {
                    Ok(request_id) => {
                        bot.clone_from(&chat.bot);
                        if reply_notification {
                            service.follow(chat, request_id, text.clone(), locale.clone());
                        }
                        DispatchStatus::Sent
                    }
                    Err(status) => {
                        destination = Some(chat);
                        status
                    }
                },
                Err(status) => status,
            };
            DispatchReceipt {
                bot,
                text,
                status,
                locale,
                service,
                destination,
                history_write,
            }
        }
    }
}

/// The background receipt can observe its own history write, but cannot change it.
pub struct DispatchReceipt {
    bot: String,
    text: String,
    status: DispatchStatus,
    locale: String,
    service: DispatchService,
    destination: Option<orca::Chat>,
    history_write: HistoryWrite,
}

impl fmt::Debug for DispatchReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DispatchReceipt")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl DispatchReceipt {
    pub(crate) fn sent(&self) -> bool {
        self.status == DispatchStatus::Sent
    }

    // Called only while the HUD is reserved for this receipt.
    pub(crate) fn notice(&self) -> DispatchNotice {
        DispatchNotice {
            status: self.status,
            bot: self.bot.clone(),
            copied: !self.sent() && (self.service.copy)(&self.text),
        }
    }

    #[cfg(test)]
    pub(crate) fn show_in_test_hud(&self) -> bool {
        self.service
            .test_hud
            .as_ref()
            .is_some_and(|hud| hud.send(self.notice()).is_ok())
    }

    #[cfg(test)]
    pub(crate) fn history_write_finished(&self) -> bool {
        self.history_write
            .as_ref()
            .is_ok_and(|task| task.inner().is_finished())
    }

    pub(crate) fn notify_if_unsent(self) {
        if !self.sent() && !self.service.shutdown.is_cancelled() {
            let notice = if self.status == DispatchStatus::Uncertain {
                notification::Notice::SendUncertain
            } else if matches!(
                self.history_write.ok().and_then(FutureExt::now_or_never),
                Some(Ok(Ok(true)))
            ) {
                notification::Notice::SendFailed
            } else {
                // Do not delay the notification or claim a pending/failed write succeeded.
                notification::Notice::SendFailedPlain
            };
            (self.service.notify)(&self.bot, &self.locale, notice, self.destination.as_ref());
        }
    }
}

type CopyText = dyn Fn(&str) -> bool + Send + Sync;
type Notify = dyn Fn(&str, &str, notification::Notice, Option<&orca::Chat>) + Send + Sync;

#[derive(Clone)]
pub(crate) struct DispatchService {
    executor: Arc<dyn orca::Executor>,
    copy: Arc<CopyText>,
    notify: Arc<Notify>,
    shutdown: CancellationToken,
    #[cfg(test)]
    test_hud: Option<tokio::sync::mpsc::UnboundedSender<DispatchNotice>>,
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
            #[cfg(test)]
            test_hud: None,
        })
    }

    pub(crate) fn shutdown(&self) {
        self.shutdown.cancel();
    }

    pub(crate) async fn lookup(&self, bot: BotTarget, reply_notification: bool) -> LookupResult {
        let chat = orca::lookup(self.executor.as_ref(), &bot).await;
        LookupResult {
            bot,
            reply_notification,
            chat,
        }
    }

    pub(crate) async fn list_bots(&self) -> Result<Vec<BotTarget>, String> {
        orca::list_bots(self.executor.as_ref()).await
    }

    fn follow(&self, chat: orca::Chat, request_id: String, text: String, locale: String) {
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::select! {
                biased;
                _ = service.shutdown.cancelled() => {}
                result = orca::wait_for_reply(service.executor.as_ref(), &chat, &request_id, &text) => {
                    if !service.shutdown.is_cancelled() {
                        (service.notify)(&chat.bot, &locale, notification::Notice::Turn(result), Some(&chat));
                    }
                }
            }
        });
    }
}

#[tauri::command]
pub fn get_ai_dispatch_config(
    config: tauri::State<'_, ConfigFile>,
) -> Result<DispatchConfig, String> {
    config.read().map_err(|err| {
        log::warn!("Cannot read ai-dispatch.json: {err}");
        "read_error".to_owned()
    })
}

#[tauri::command]
pub fn save_ai_dispatch_config(
    config: DispatchConfig,
    file: tauri::State<'_, ConfigFile>,
) -> Result<DispatchConfig, String> {
    file.save(&config)
}

#[tauri::command]
pub async fn list_ai_dispatch_bots(
    service: tauri::State<'_, DispatchService>,
) -> Result<Vec<BotTarget>, String> {
    service.list_bots().await
}
