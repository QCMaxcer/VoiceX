use std::sync::Arc;
use tauri::AppHandle;
use tauri_plugin_notification::{ActionPerformed, NotificationExt, Result};
use tokio_util::sync::CancellationToken;

use super::orca::{self, Chat, Executor, TurnResult};

const CHAT_KEY: &str = "voicexDispatchChat";
const BOT_KEY: &str = "voicexDispatchBot";

pub(super) fn register(
    app: &AppHandle,
    executor: Arc<dyn Executor>,
    shutdown: CancellationToken,
) -> Result<impl Fn(&Chat, &str, TurnResult) + Send + Sync + 'static> {
    app.notification().on_action(move |action| {
        if shutdown.is_cancelled() {
            return;
        }
        let Some((id, uuid)) = tapped_chat(action) else {
            return;
        };
        let id = id.to_owned();
        let executor = executor.clone();
        let shutdown = shutdown.clone();
        tauri::async_runtime::spawn(async move {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => {}
                _ = orca::open(executor.as_ref(), &id, uuid) => {}
            }
        });
    })?;
    let app = app.clone();
    Ok(move |chat: &Chat, locale: &str, turn| {
        let body = notification_body(locale, turn);
        if app
            .notification()
            .builder()
            .title(&chat.bot)
            .body(body)
            .extra(CHAT_KEY, &chat.id)
            .extra(BOT_KEY, chat.uuid.to_string())
            .show()
            .is_err()
        {
            log::warn!("Could not show dispatch reply notification");
        }
    })
}

fn tapped_chat(action: &ActionPerformed) -> Option<(&str, uuid::Uuid)> {
    if action.action_id() != "tap" {
        return None;
    }
    let extra = action.notification()?.extra();
    let id = extra.get(CHAT_KEY)?.as_str()?;
    let uuid = uuid::Uuid::parse_str(extra.get(BOT_KEY)?.as_str()?).ok()?;
    Some((id, uuid))
}

fn notification_body(locale: &str, turn: TurnResult) -> String {
    let chinese = crate::ui_locale::resolve_ui_locale(locale) == crate::ui_locale::LOCALE_ZH_CN;
    match (turn, chinese) {
        (TurnResult::Reply(Some(reply)), _) => return reply,
        (TurnResult::Reply(None), true) => "回完了，去 Orca 看",
        (TurnResult::Reply(None), false) => "Done. Check Orca for the reply.",
        (TurnResult::Timeout, true) => "还在处理，结果去 Orca 看",
        (TurnResult::Timeout, false) => "Still working. Check Orca for the result.",
        (TurnResult::Failed, true) => "这次没回成功，去 Orca 看看",
        (TurnResult::Failed, false) => "The reply didn't finish. Check Orca.",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_dispatch::testing::TestIo;
    use serde_json::json;

    #[tokio::test]
    async fn only_a_tap_opens_the_chat_bound_to_the_notification() {
        let uuid = uuid::Uuid::new_v4();
        let action = |action_id| {
            serde_json::from_value(json!({
                "actionId": action_id,
                "notification": {
                    "id": 23,
                    "extra": { (CHAT_KEY): "home-fixture", (BOT_KEY): uuid }
                }
            }))
            .unwrap()
        };
        assert_eq!(tapped_chat(&action("dismiss")), None);
        let tap = action("tap");
        let (id, bot) = tapped_chat(&tap).unwrap();
        let mut io = TestIo::new(false);
        let driver = async {
            let call = io.calls.recv().await.unwrap();
            assert_eq!(
                call.args,
                [
                    "bot",
                    "chats",
                    "open",
                    "home-fixture",
                    "--bot",
                    &uuid.to_string(),
                    "--focus",
                    "--json"
                ]
            );
            call.respond(
                0,
                json!({"ok":true,"result":{"chatId":"home-fixture","focused":true}}),
            );
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(orca::open(io.service.executor.as_ref(), id, bot), driver);
        })
        .await
        .unwrap();
    }
}
