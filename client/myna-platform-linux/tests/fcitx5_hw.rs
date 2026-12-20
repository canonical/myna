//! Env-gated fcitx5 integration suite (`MYNA_FCITX5_TESTS=1`).
//!
//! A real fcitx5 with Myna's addon loaded, and a real fcitx5 input context as
//! an application's field holds one: a case asserts the text that reaches the
//! field, not that a request was sent. `dev/gated-tests.sh` builds the addon
//! and stands both up on a private bus:
//!
//! ```sh
//! make test-client-gated
//! # or scoped, from client/ inside the workshop:
//! ../dev/gated-tests.sh cargo test -p myna-desktop --test fcitx5_hw
//! ```
//!
//! It skips when the gate is unset. With the gate set and no fcitx5 it fails.

#![expect(clippy::expect_used, reason = "integration test helpers")]

use std::time::Duration;

use async_trait::async_trait;
use futures_util::{FutureExt, StreamExt};
use myna_platform::conformance::text_input::{self as suite, FieldKind, FieldView};
use myna_platform_linux::inject::fcitx5::{Fcitx5Injector, default_socket_path};
use myna_platform_linux::inject::{InjectError, Injector};
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, MessageStream};

const FCITX5: &str = "org.fcitx.Fcitx5";
const IM_PATH: &str = "/org/freedesktop/portal/inputmethod";
const IM_IFACE: &str = "org.fcitx.Fcitx.InputMethod1";
const IC_IFACE: &str = "org.fcitx.Fcitx.InputContext1";
const MYNA: &str = "com.canonical.Myna.Dictation";

/// `CapabilityFlag`.
const PREEDIT: u64 = 1 << 1;
const PASSWORD: u64 = 1 << 3;
const FORMATTED_PREEDIT: u64 = 1 << 4;
const SURROUNDING_TEXT: u64 = 1 << 6;
const TERMINAL: u64 = 1 << 32;
const PLAIN: u64 = PREEDIT | FORMATTED_PREEDIT | SURROUNDING_TEXT;

/// `TextFormatFlag::DontCommit`.
const DONT_COMMIT: i32 = 1 << 5;

/// Guards a hang only.
const HANG_GUARD: Duration = Duration::from_secs(10);
/// A key grab's blip, as X11 sends one for a short press.
const BLIP: Duration = Duration::from_millis(50);

macro_rules! skip_unless_fcitx5 {
    () => {
        if std::env::var("MYNA_FCITX5_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set MYNA_FCITX5_TESTS=1 (needs fcitx5 with Myna's addon)");
            return;
        }
    };
}

/// One fcitx5 and one socket: one case at a time.
static FCITX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The daemon's side: the backend listening, and the bus name that tells the
/// addon so.
async fn daemon() -> (Fcitx5Injector, Connection) {
    let injector = Fcitx5Injector::listen(default_socket_path());
    let name = own_name().await;
    until_connected(&injector).await;
    (injector, name)
}

async fn own_name() -> Connection {
    zbus::conn::Builder::session()
        .expect("a session bus")
        .name(MYNA)
        .expect("a bus name")
        .replace_existing_names(true)
        .allow_name_replacements(true)
        .build()
        .await
        .expect("own the daemon's name")
}

async fn until_connected(injector: &Fcitx5Injector) {
    tokio::time::timeout(HANG_GUARD, async {
        while !injector.connected().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the addon never connected: run through dev/gated-tests.sh");
}

struct Field {
    conn: Connection,
    signals: MessageStream,
    ic: OwnedObjectPath,
    view: FieldView,
}

impl Field {
    async fn open(capabilities: u64) -> Self {
        let conn = Connection::session().await.expect("a session bus");
        let signals = MessageStream::from(&conn);
        let (ic, _uuid): (OwnedObjectPath, Vec<u8>) = conn
            .call_method(
                Some(FCITX5),
                IM_PATH,
                Some(IM_IFACE),
                "CreateInputContext",
                &(vec![("program", "myna-fcitx5-hw")],),
            )
            .await
            .expect("CreateInputContext")
            .body()
            .deserialize()
            .expect("an input context");
        let field = Self {
            conn,
            signals,
            ic,
            view: FieldView::default(),
        };
        field.call("SetCapability", &(capabilities,)).await;
        field.call("FocusIn", &()).await;
        field
    }

    async fn call(
        &self,
        member: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) {
        self.conn
            .call_method(Some(FCITX5), &self.ic, Some(IC_IFACE), member, body)
            .await
            .unwrap_or_else(|e| unreachable!("{member}: {e}"));
    }

    /// What fcitx5 has delivered by now. A call it answers comes back behind
    /// every signal it sent before.
    async fn view(&mut self) -> FieldView {
        self.conn
            .call_method(Some(FCITX5), IM_PATH, Some(IM_IFACE), "Version", &())
            .await
            .expect("fcitx5 answers");
        while let Some(Some(message)) = self.signals.next().now_or_never() {
            let message = message.expect("a message");
            let header = message.header();
            if header.path().map(zbus::zvariant::ObjectPath::as_str) != Some(self.ic.as_str()) {
                continue;
            }
            let body = message.body();
            match header.member().map(zbus::names::MemberName::as_str) {
                Some("CommitString") => {
                    self.view.text += &body.deserialize::<String>().expect("CommitString (s)");
                }
                Some("UpdateFormattedPreedit") => {
                    let (parts, _cursor): (Vec<(String, i32)>, i32) =
                        body.deserialize().expect("UpdateFormattedPreedit (a(si)i)");
                    self.view.preedit = parts.into_iter().map(|(text, _)| text).collect();
                }
                _ => {}
            }
        }
        self.view.clone()
    }
}

/// The suite's hand on a [`Field`].
struct SuiteField(
    Field,
    #[expect(dead_code, reason = "held: owns the daemon's name")] Connection,
);

#[async_trait]
impl suite::Field for SuiteField {
    async fn lose_focus(&mut self) {
        self.0.call("FocusOut", &()).await;
    }

    async fn focus(&mut self) {
        self.0.call("FocusIn", &()).await;
    }

    async fn blip(&mut self) {
        self.0.call("FocusOut", &()).await;
        tokio::time::sleep(BLIP).await;
        self.0.call("FocusIn", &()).await;
    }

    async fn grab(&mut self) {
        self.0.call("FocusOut", &()).await;
    }

    async fn ungrab(&mut self) {
        self.0.call("FocusIn", &()).await;
    }

    async fn turn_secure(&mut self) {
        self.0.call("SetCapability", &(PLAIN | PASSWORD,)).await;
    }

    async fn observe(&mut self) -> Option<FieldView> {
        Some(self.0.view().await)
    }
}

struct Fixture;

#[async_trait]
impl suite::Fixture for Fixture {
    async fn setup(&mut self, kind: FieldKind) -> (Box<dyn Injector>, Box<dyn suite::Field>) {
        let (injector, name) = daemon().await;
        let field = Field::open(match kind {
            FieldKind::Plain => PLAIN,
            FieldKind::Secure => PLAIN | PASSWORD,
        })
        .await;
        (Box::new(injector), Box::new(SuiteField(field, name)))
    }
}

/// The suite every text input backend passes.
#[tokio::test]
async fn the_fcitx5_backend_conforms() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let report = suite::run(&mut Fixture).await;
    assert!(report.unobserved.is_empty(), "{report:?}");
    assert_eq!(report.not_applicable, ["preedit_without_support_is_inert"]);
}

#[tokio::test]
async fn with_no_field_focused_there_is_no_target() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let (mut injector, _name) = daemon().await;
    assert!(matches!(
        injector.acquire().await,
        Err(InjectError::NoTarget)
    ));
}

/// A focus move inside one window, whose fields share an input context: the
/// text on its way must not land in the next field.
#[tokio::test]
async fn text_never_lands_after_focus_left_and_came_back_unexplained() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let (mut injector, _name) = daemon().await;
    let mut field = Field::open(PLAIN).await;
    let mut target = injector.acquire().await.expect("a plain field");
    field.call("FocusOut", &()).await;
    field.call("FocusIn", &()).await;
    let held = target.commit("stray").await;
    let released = target.release().await;
    assert!(matches!(held.and(released), Err(InjectError::FocusLost)));
    assert_eq!(field.view().await, FieldView::default());
}

/// The spacing between dictations needs the one character before the cursor,
/// counted in characters, and nothing from a password field.
#[tokio::test]
async fn the_character_before_the_cursor_is_known() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let (mut injector, _name) = daemon().await;
    let field = Field::open(PLAIN).await;
    field
        .call("SetSurroundingText", &("你好 x", 2u32, 2u32))
        .await;
    let target = injector.acquire().await.expect("a plain field");
    assert_eq!(target.char_before_cursor(), Some('好'));
    target.release().await.expect("release");
}

/// The connection ends while the daemon lives on, as it ends one that stopped
/// answering: the addon comes back without either being restarted.
#[tokio::test]
async fn the_addon_comes_back_to_a_daemon_that_hung_up() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let (injector, _name) = daemon().await;
    drop(injector);
    let mut injector = Fcitx5Injector::listen(default_socket_path());
    until_connected(&injector).await;
    let mut field = Field::open(PLAIN).await;
    let mut target = injector.acquire().await.expect("a plain field");
    target.commit("back").await.expect("commit");
    assert_eq!(field.view().await.text, "back");
    target.release().await.expect("release");
}

#[tokio::test]
async fn a_terminal_never_gets_a_line_break() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let (mut injector, _name) = daemon().await;
    let mut field = Field::open(PLAIN | TERMINAL).await;
    let mut target = injector.acquire().await.expect("a terminal");
    target.commit("ls\nrm").await.expect("commit");
    assert_eq!(field.view().await.text, "ls rm");
    target.release().await.expect("release");
}

/// Focus leaving a field discards the hypothesis: what fcitx5 shows then is
/// marked as never to be committed.
#[tokio::test]
async fn the_preedit_is_marked_never_to_be_committed() {
    skip_unless_fcitx5!();
    let _serial = FCITX.lock().await;
    let (mut injector, _name) = daemon().await;
    let mut field = Field::open(PLAIN).await;
    let mut target = injector.acquire().await.expect("a plain field");
    target.set_preedit("maybe").await;
    let flags = tokio::time::timeout(HANG_GUARD, async {
        loop {
            let message = field.signals.next().await.expect("open").expect("message");
            if message
                .header()
                .member()
                .map(zbus::names::MemberName::as_str)
                == Some("UpdateFormattedPreedit")
            {
                let (parts, _): (Vec<(String, i32)>, i32) =
                    message.body().deserialize().expect("(a(si)i)");
                break parts;
            }
        }
    })
    .await
    .expect("a preedit");
    assert!(
        matches!(&flags[..], [(text, flags)] if text == "maybe" && flags & DONT_COMMIT != 0),
        "{flags:?}"
    );
    target.release().await.expect("release");
}
