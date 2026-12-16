use super::{
    notification,
    orca::{CliOutput, Executor, Job, RunError},
    DispatchNotice, DispatchService,
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

pub(crate) struct Invocation {
    pub args: Vec<String>,
    reply: oneshot::Sender<Result<CliOutput, RunError>>,
}

impl Invocation {
    pub fn respond(self, code: i32, json: serde_json::Value) {
        assert!(self
            .reply
            .send(Ok(CliOutput {
                code: Some(code),
                json
            }))
            .is_ok());
    }

    pub fn lost(self) {
        assert!(self.reply.send(Err(RunError::LostOutput)).is_ok());
    }

    pub fn home(self) {
        assert_eq!(&self.args[..3], &["bot", "chats", "--bot"]);
        self.respond(
            0,
            json!({"ok":true,"result":{
                "bot": uuid::Uuid::new_v4().simple().to_string(),
                "chats":[
                    {"id":"closed", "home":true,"homeOf":"owner","closed":true},
                    {"id":"side", "home":false,"closed":false},
                    {"id":"other", "home":true,"homeOf":"teammate","closed":false},
                    {"id":"home-fixture", "home":true,"homeOf":"owner","closed":false}
                ]
            }}),
        );
    }
}

struct Fake(mpsc::UnboundedSender<Invocation>);

impl Executor for Fake {
    fn run(&self, args: Vec<String>, _: Instant) -> Job<Result<CliOutput, RunError>> {
        let (reply, rx) = oneshot::channel();
        assert!(self.0.send(Invocation { args, reply }).is_ok());
        Box::pin(async move { rx.await.expect("test driver replies") })
    }
}

pub(crate) struct TestIo {
    pub service: DispatchService,
    pub calls: mpsc::UnboundedReceiver<Invocation>,
    pub copies: Arc<Mutex<Vec<String>>>,
    pub notices: mpsc::UnboundedReceiver<String>,
    pub hud: mpsc::UnboundedReceiver<DispatchNotice>,
}

impl TestIo {
    pub fn new(copy_ok: bool) -> Self {
        let (sender, calls) = mpsc::unbounded_channel();
        let (notify, notices) = mpsc::unbounded_channel();
        let (show, hud) = mpsc::unbounded_channel();
        let copies = Arc::<Mutex<Vec<String>>>::default();
        let copy = copies.clone();
        let service = DispatchService {
            executor: Arc::new(Fake(sender)),
            copy: Arc::new(move |text| {
                copy.lock().unwrap().push(text.to_owned());
                copy_ok
            }),
            notify: Arc::new(move |_, locale, notice, _| {
                let _ = notify.send(notification::notification_body(locale, notice));
            }),
            test_hud: Some(show),
            shutdown: CancellationToken::new(),
            reader: None,
        };
        Self {
            service,
            calls,
            copies,
            notices,
            hud,
        }
    }
}
