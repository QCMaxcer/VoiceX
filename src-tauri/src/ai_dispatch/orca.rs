use serde::Deserialize;
use std::{future::Future, path::PathBuf, pin::Pin, process::Stdio, time::Duration};
use tokio::{
    process::Command,
    time::{timeout_at, Instant},
};

use super::{BotTarget, DispatchStatus};

const SHORT_TIMEOUT: Duration = Duration::from_secs(20);
const TURN_TIMEOUT: Duration = Duration::from_secs(1800);
const WAIT_SLICE: Duration = Duration::from_secs(600);
const REPLY_WINDOW: usize = 100;

pub(super) type Job<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub(super) trait Executor: Send + Sync {
    fn run(&self, args: Vec<String>, deadline: Instant) -> Job<Result<CliOutput, RunError>>;
}

pub(super) struct CliOutput {
    pub code: Option<i32>,
    pub json: serde_json::Value,
}

#[derive(Debug)]
pub(super) enum RunError {
    MissingExecutable,
    Spawn,
    Timeout,
    LostOutput,
}

pub(super) struct ProcessExecutor;

impl Executor for ProcessExecutor {
    fn run(&self, args: Vec<String>, deadline: Instant) -> Job<Result<CliOutput, RunError>> {
        let Some(executable) = locate_orca() else {
            return Box::pin(async { Err(RunError::MissingExecutable) });
        };
        run_program(executable, &args, deadline)
    }
}

fn locate_orca() -> Option<PathBuf> {
    let name = if cfg!(windows) { "orca.exe" } else { "orca" };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| {
            let Ok(meta) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                meta.is_file() && meta.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            meta.is_file()
        })
}

fn run_program(
    executable: PathBuf,
    args: &[String],
    deadline: Instant,
) -> Job<Result<CliOutput, RunError>> {
    let child = command(executable, args)
        .spawn()
        .map_err(|_| RunError::Spawn);
    Box::pin(async move {
        let output = timeout_at(deadline, child?.wait_with_output())
            .await
            .map_err(|_| RunError::Timeout)?
            .map_err(|_| RunError::LostOutput)?;
        let json = serde_json::from_slice(&output.stdout).map_err(|_| RunError::LostOutput)?;
        Ok(CliOutput {
            code: output.status.code(),
            json,
        })
    })
}

fn command(executable: PathBuf, args: &[String]) -> Command {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // Desktop dictation is the local owner, not a caller inside an Orca agent or a paired host.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("ORCA_") {
            command.env_remove(name);
        }
    }
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
}

#[derive(Debug)]
pub(super) struct Chat {
    pub bot: String,
    pub id: String,
    pub uuid: uuid::Uuid,
}

pub(super) enum TurnResult {
    Reply(Option<String>),
    Timeout,
    Failed,
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn result(output: &CliOutput) -> Option<&serde_json::Value> {
    (output.json["ok"].as_bool() == Some(true)).then(|| &output.json["result"])
}

impl CliOutput {
    fn error_code(&self) -> Option<&str> {
        (self.json["ok"].as_bool() == Some(false)).then_some(())?;
        self.json["error"]["code"].as_str()
    }
}

#[derive(Deserialize)]
struct BotList {
    bots: Vec<BotRow>,
}

#[derive(Deserialize)]
struct BotRow {
    id: uuid::Uuid,
    name: String,
}

pub(super) async fn list_bots(executor: &dyn Executor) -> Result<Vec<BotTarget>, String> {
    let output = executor
        .run(
            args(&["bot", "list", "--json"]),
            Instant::now() + SHORT_TIMEOUT,
        )
        .await
        .map_err(|err| {
            log::warn!("Orca bot list process failed: {err:?}");
            "Orca unavailable".to_owned()
        })?;
    if output.code != Some(0) {
        log::warn!(
            "Orca bot list exited with {:?}, error={:?}",
            output.code,
            output.error_code()
        );
        return Err("Orca unavailable".to_owned());
    }
    let found: BotList = serde_json::from_value(
        result(&output)
            .ok_or_else(|| "Orca returned invalid bot list".to_owned())?
            .clone(),
    )
    .map_err(|_| "Orca returned invalid bot list".to_owned())?;
    Ok(found
        .bots
        .into_iter()
        .filter(|row| !row.name.is_empty())
        .map(|row| BotTarget {
            uuid: row.id,
            name: row.name,
        })
        .collect())
}

#[derive(Deserialize)]
struct Chats {
    bot: String,
    chats: Vec<ChatRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatRow {
    id: String,
    home: bool,
    home_of: Option<String>,
    closed: bool,
}

pub(super) async fn lookup(
    executor: &dyn Executor,
    target: &BotTarget,
) -> Result<Chat, DispatchStatus> {
    let output = executor
        .run(
            args(&["bot", "chats", "--bot", &target.uuid.to_string(), "--json"]),
            Instant::now() + SHORT_TIMEOUT,
        )
        .await
        .map_err(|err| {
            log::warn!("Orca chat lookup process failed: {err:?}");
            if matches!(err, RunError::MissingExecutable) {
                DispatchStatus::FailOrca
            } else {
                DispatchStatus::FailOther
            }
        })?;
    if output.code != Some(0) {
        return Err(match output.error_code() {
            Some("runtime_unavailable") => DispatchStatus::FailOrca,
            // The CLI first resolves the UUID with bots.list, returning invalid_argument if it is gone.
            Some("invalid_argument" | "bot_not_found") => DispatchStatus::FailBot,
            _ => DispatchStatus::FailOther,
        });
    }
    let found: Chats =
        serde_json::from_value(result(&output).ok_or(DispatchStatus::FailOther)?.clone())
            .map_err(|_| DispatchStatus::FailOther)?;
    let mut homes = found
        .chats
        .into_iter()
        .filter(|row| row.home && row.home_of.as_deref() == Some("owner") && !row.closed);
    let home = homes.next().ok_or(DispatchStatus::FailBot)?;
    if homes.next().is_some() || home.id.is_empty() || found.bot.is_empty() {
        return Err(DispatchStatus::FailOther);
    }
    Ok(Chat {
        bot: found.bot,
        id: home.id,
        uuid: target.uuid,
    })
}

fn send_args(id: &str, text: &str) -> Vec<String> {
    // Orca treats a leading "--" as a flag even in positional arguments.
    args(&["agent", "send", id, &format!("--text={text}"), "--json"])
}

pub(super) fn start_send(
    executor: &dyn Executor,
    chat: &Chat,
    text: &str,
) -> impl Future<Output = Result<String, DispatchStatus>> + Send + 'static + use<> {
    let pending = executor.run(send_args(&chat.id, text), Instant::now() + SHORT_TIMEOUT);
    async move {
        let output = pending.await.map_err(|err| {
            log::warn!("Orca send process failed: {err:?}");
            match err {
                RunError::MissingExecutable => DispatchStatus::FailOrca,
                RunError::Spawn => DispatchStatus::FailOther,
                RunError::Timeout | RunError::LostOutput => DispatchStatus::Uncertain,
            }
        })?;
        if let Some(payload) = result(&output) {
            if payload["status"].as_str() == Some("accepted") && output.code == Some(0) {
                if let Some(id) = payload["receipt"]["requestId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                {
                    return Ok(id.to_owned());
                }
            }
            return Err(DispatchStatus::Uncertain);
        }
        let error_data = &output.json["error"]["data"];
        Err(match output.error_code() {
            Some("runtime_unavailable") if error_data["requestSent"].as_bool() == Some(false) => {
                DispatchStatus::FailOrca
            }
            Some(
                "runtime_unavailable" | "runtime_timeout" | "operation_unknown" | "runtime_error",
            )
            | None => DispatchStatus::Uncertain,
            // The CLI forwards the host's definitive refusal as an error.
            Some(_) => DispatchStatus::FailOther,
        })
    }
}

pub(super) async fn wait_for_reply(
    executor: &dyn Executor,
    chat: &Chat,
    request: &str,
    text: &str,
) -> TurnResult {
    let end = Instant::now() + TURN_TIMEOUT;
    loop {
        if Instant::now() >= end {
            return TurnResult::Timeout;
        }
        // The CLI itself allows ten seconds to receive the host's 600 s timeout reply.
        let deadline = end.min(Instant::now() + WAIT_SLICE + Duration::from_secs(10));
        let output = match executor
            .run(
                args(&["agent", "wait", request, "--timeout", "600", "--json"]),
                deadline,
            )
            .await
        {
            Ok(output) => output,
            Err(RunError::Timeout) if Instant::now() >= end => return TurnResult::Timeout,
            Err(_) => return TurnResult::Failed,
        };
        let payload = result(&output);
        if output.code == Some(2) && payload.and_then(|p| p["status"].as_str()) == Some("timed_out")
        {
            continue;
        }
        if output.code == Some(0)
            && payload.is_some_and(|p| p["status"] == "done" && p["outcome"] == "success")
        {
            let limit = REPLY_WINDOW.to_string();
            let reply = executor
                .run(
                    args(&["agent", "read", &chat.id, "--limit", &limit, "--json"]),
                    Instant::now() + SHORT_TIMEOUT,
                )
                .await
                .ok()
                .filter(|output| output.code == Some(0))
                .and_then(|output| bound_reply(result(&output)?, text).map(str::to_owned));
            return TurnResult::Reply(reply);
        }
        return TurnResult::Failed;
    }
}

pub(super) async fn open(executor: &dyn Executor, id: &str, uuid: uuid::Uuid) {
    let output = executor
        .run(
            args(&[
                "bot",
                "chats",
                "open",
                id,
                "--bot",
                &uuid.to_string(),
                "--focus",
                "--json",
            ]),
            Instant::now() + SHORT_TIMEOUT,
        )
        .await;
    if !output.is_ok_and(|output| {
        output.code == Some(0) && result(&output).is_some_and(|p| p["focused"] == true)
    }) {
        log::warn!("Orca notification click did not focus the chat");
    }
}

fn bound_reply<'a>(payload: &'a serde_json::Value, text: &str) -> Option<&'a str> {
    if payload["state"] != "done" {
        return None;
    }
    let entries = payload["entries"].as_array()?;
    let mut matched = false;
    let mut answer = None;
    for entry in entries
        .iter()
        .skip(entries.len().saturating_sub(REPLY_WINDOW))
        .filter(|entry| entry["kind"] == "message")
    {
        match entry["role"].as_str() {
            Some("user") => {
                if matched || entry["shortened"] == true {
                    return None;
                }
                matched = entry["text"].as_str() == Some(text);
            }
            Some("assistant") if matched => {
                answer = if entry["shortened"] == true {
                    None
                } else {
                    entry["text"].as_str()
                };
            }
            _ => {}
        }
    }
    let answer = answer?;
    (!answer.trim().is_empty()).then_some(answer)
}

pub(super) fn first_sentence(answer: &str) -> String {
    let answer = answer.trim();
    // Keep punctuation; a paragraph break is a boundary even without punctuation.
    let mut chars = answer.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let end = match c {
            '\n' | '\r' => i,
            '。' | '！' | '？' | '!' | '?' => i + c.len_utf8(),
            '.' if chars.peek().is_none_or(|(_, next)| next.is_whitespace()) => i + c.len_utf8(),
            _ => continue,
        };
        if end > 0 {
            return answer[..end].trim_end().to_owned();
        }
    }
    answer.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entries(items: &[(&str, &str)]) -> serde_json::Value {
        json!({"state":"done","entries": items.iter().map(|(role, text)| json!({"kind":"message","role":role,"text":text})).collect::<Vec<_>>()})
    }

    #[test]
    fn binds_only_the_last_reply_after_a_unique_user_message() {
        assert_eq!(
            bound_reply(
                &entries(&[
                    ("user", "X"),
                    ("assistant", "A"),
                    ("user", "X"),
                    ("assistant", "B")
                ]),
                "X"
            ),
            None
        );
        assert_eq!(
            bound_reply(
                &entries(&[
                    ("user", "X"),
                    ("assistant", "Progress"),
                    ("assistant", "收到。下一句")
                ]),
                "X"
            ),
            Some("收到。下一句")
        );
        assert_eq!(first_sentence(" 收到。下一句"), "收到。");
        let mut history = vec![("user", "X")];
        history.extend([("assistant", "Progress"); REPLY_WINDOW]);
        assert_eq!(bound_reply(&entries(&history), "X"), None);
        assert_eq!(
            bound_reply(
                &entries(&[
                    ("user", "X"),
                    ("assistant", "A"),
                    ("user", "Y"),
                    ("assistant", "B")
                ]),
                "X"
            ),
            None
        );
    }

    #[test]
    fn binding_counts_tools_and_never_falls_back_to_a_progress_message() {
        let mut read = entries(&[
            ("user", "X"),
            ("assistant", "Progress"),
            ("assistant", "Final"),
        ]);
        let window = read["entries"].as_array_mut().unwrap();
        window.splice(1..1, (0..REPLY_WINDOW - 3).map(|_| json!({"kind":"tool"})));
        assert_eq!(bound_reply(&read, "X"), Some("Final"));
        read["state"] = json!("working");
        assert_eq!(bound_reply(&read, "X"), None);
        read["state"] = json!("done");
        read["entries"][REPLY_WINDOW - 1]["shortened"] = json!(true);
        assert_eq!(bound_reply(&read, "X"), None);
        read["entries"]
            .as_array_mut()
            .unwrap()
            .insert(1, json!({"kind":"tool"}));
        read["entries"][REPLY_WINDOW]["shortened"] = json!(false);
        assert_eq!(
            bound_reply(&read, "X"),
            None,
            "the user message is now outside the window"
        );
    }

    #[test]
    fn overlapping_dispatches_do_not_bind_the_other_reply() {
        let read = entries(&[
            ("user", "X"),
            ("assistant", "A"),
            ("user", "Y"),
            ("assistant", "B"),
        ]);
        assert_eq!(bound_reply(&read, "X"), None);
        assert_eq!(bound_reply(&read, "Y"), Some("B"));

        // Accepted ambiguity: the only matching user message in the window is
        // a later typed echo of the original, which fell outside the window.
        let mut read = entries(&[("user", "X"), ("user", "X"), ("assistant", "Later")]);
        read["entries"]
            .as_array_mut()
            .unwrap()
            .splice(1..1, (0..REPLY_WINDOW - 2).map(|_| json!({"kind":"tool"})));
        assert_eq!(bound_reply(&read, "X"), Some("Later"));
    }

    // Invoked as an inert executable by the argv test. It has no Orca code path.
    #[test]
    fn captures_argv_as_a_fake_program() {
        let Some(file) = std::env::var_os("VOICEX_TEST_CAPTURE_ARGV") else {
            return;
        };
        let args = std::env::args()
            .skip_while(|arg| arg != "--")
            .skip(1)
            .collect::<Vec<_>>();
        std::fs::write(file, serde_json::to_vec(&args).unwrap()).unwrap();
    }

    struct StubExecutor {
        expected_args: Vec<String>,
        response: Result<(Option<i32>, serde_json::Value), RunError>,
    }

    impl Executor for StubExecutor {
        fn run(&self, received: Vec<String>, _deadline: Instant) -> Job<Result<CliOutput, RunError>> {
            assert_eq!(received, self.expected_args);
            let reply = match &self.response {
                Ok((code, json)) => Ok(CliOutput {
                    code: *code,
                    json: json.clone(),
                }),
                Err(RunError::MissingExecutable) => Err(RunError::MissingExecutable),
                Err(RunError::Spawn) => Err(RunError::Spawn),
                Err(RunError::Timeout) => Err(RunError::Timeout),
                Err(RunError::LostOutput) => Err(RunError::LostOutput),
            };
            Box::pin(async move { reply })
        }
    }

    #[tokio::test]
    async fn lists_bots_from_fake_cli_and_handles_unavailable_orca() {
        let first_id = uuid::Uuid::from_u128(1);
        let second_id = uuid::Uuid::from_u128(2);
        let executor = StubExecutor {
            expected_args: args(&["bot", "list", "--json"]),
            response: Ok((
                Some(0),
                json!({
                    "ok": true,
                    "result": {
                        "bots": [
                            { "id": first_id, "name": "Alpha" },
                            { "id": second_id, "name": "Beta" },
                            { "id": uuid::Uuid::from_u128(3), "name": "" }
                        ]
                    }
                }),
            )),
        };
        let bots = list_bots(&executor).await.unwrap();
        assert_eq!(
            bots,
            vec![
                BotTarget {
                    uuid: first_id,
                    name: "Alpha".into()
                },
                BotTarget {
                    uuid: second_id,
                    name: "Beta".into()
                },
            ]
        );

        let offline = StubExecutor {
            expected_args: args(&["bot", "list", "--json"]),
            response: Ok((
                Some(1),
                json!({
                    "ok": false,
                    "error": { "code": "runtime_unavailable" }
                }),
            )),
        };
        assert!(list_bots(&offline).await.is_err());

        let missing = StubExecutor {
            expected_args: args(&["bot", "list", "--json"]),
            response: Err(RunError::MissingExecutable),
        };
        assert!(list_bots(&missing).await.is_err());
    }

    #[tokio::test]
    async fn sends_literal_text_as_one_native_argument() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("args.json");
        for text in ["a \"quoted\" line\nnext line \\", "--xxx", "中文"] {
            let send = send_args("chat-fixture", text);
            let mut args = args(&[
                "--exact",
                "ai_dispatch::orca::tests::captures_argv_as_a_fake_program",
                "--",
            ]);
            args.extend(send.clone());
            let output = command(std::env::current_exe().unwrap(), &args)
                .env("VOICEX_TEST_CAPTURE_ARGV", &file)
                .output()
                .await
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let received: Vec<String> =
                serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!(received, send);
            assert_eq!(received[3].strip_prefix("--text="), Some(text));
            std::fs::remove_file(&file).unwrap();
        }
    }
}
