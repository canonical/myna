//! `Fcitx5Injector` - text input through fcitx5.
//!
//! fcitx5 has no call that lets another process type, so Myna ships an addon
//! that fcitx5 loads (`client/fcitx5-addon`, in the myna-config deb). The addon
//! connects to the socket this backend listens on, in the daemon's own runtime
//! directory (under `myna/`): the snap needs no interface for it, and a connection is what says
//! fcitx5 is the session's input method. The user's input method stays active
//! throughout; nothing is switched and nothing needs restoring.
//!
//! Focus follows the rules `IBus` focus does ([`super::lease`]). One thing is
//! stricter: each write names the last focus change read here, and the addon
//! refuses it when focus has changed since ([`Wrote::Stale`]), so text in
//! flight never lands in the next field.

mod protocol;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, mpsc};

use super::field::{FieldState, activation_for};
use super::lease::{ContentType, Context, FAKE_CLIENT, FocusChange, Retired};
use super::target::{HeldTarget, Wire, Wrote};
use super::{Activation, InjectError, Injector, Support, Target, TextInputCapabilities};
use protocol::{Event, PROTOCOL, Request};

pub const CAPABILITIES: TextInputCapabilities = TextInputCapabilities {
    preedit: true,
    surrounding_text: true,
    secure_field_detection: Support::Supported,
};

/// In a directory of its own, so a sandbox can be granted the socket and
/// nothing else of the runtime directory.
const SOCKET_NAME: &str = "myna/fcitx5.sock";
/// fcitx5 answers from its event loop, between keys. One that takes longer is
/// hung, and its connection is dropped.
const ANSWER: Duration = Duration::from_secs(2);

/// Where the addon looks: `$XDG_RUNTIME_DIR`, the snap's own when confined.
pub fn default_socket_path() -> PathBuf {
    let dir =
        std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    dir.join(SOCKET_NAME)
}

/// A live addon: where requests go, and what answers them.
struct Addon {
    /// Tells a connection's end from a newer one's.
    id: u64,
    writer: OwnedWriteHalf,
    answers: mpsc::UnboundedReceiver<Event>,
}

struct Shared {
    field: Arc<FieldState>,
    /// The last focus change read. Stored after the lease it changed, so a
    /// write that names it was decided on that lease or a later one.
    epoch: AtomicU32,
    /// Held for a request and its answer.
    addon: Mutex<Option<Addon>>,
}

impl Shared {
    /// Send `request` and wait for its answer. Any failure ends the
    /// connection: an answer read late would be taken for the next request's.
    async fn ask(&self, request: Request<'_>) -> Result<Event, InjectError> {
        let mut slot = self.addon.lock().await;
        let Some(addon) = slot.as_mut() else {
            return Err(InjectError::Unavailable(
                "Myna's fcitx5 addon is not connected".into(),
            ));
        };
        let exchange = async {
            addon.writer.write_all(&request.frame()).await.ok()?;
            addon.answers.recv().await
        };
        if let Ok(Some(answer)) = myna_clock::timeout(ANSWER, exchange).await {
            return Ok(answer);
        }
        *slot = None;
        Err(InjectError::Unavailable("fcitx5 stopped answering".into()))
    }

    /// Ask for a write, and say how it went.
    async fn write(&self, request: Request<'_>) -> Result<Wrote, InjectError> {
        match self.ask(request).await? {
            Event::Wrote(wrote) => Ok(wrote),
            Event::Secure => Err(InjectError::SecureField),
            other @ (Event::FocusIn { .. }
            | Event::FocusOut { .. }
            | Event::Field { .. }
            | Event::NoField
            | Event::Done) => Err(InjectError::Backend(format!(
                "fcitx5 addon answered a write with {other:?}"
            ))),
        }
    }

    fn apply(&self, event: Event) -> Option<Event> {
        match event {
            Event::FocusIn {
                epoch,
                content_type,
                context,
                program,
            } => {
                // Before the focus, which is what an acquire waits for.
                self.field.set_content_type(content_type);
                let context = context.escape_ascii().to_string();
                self.field.focus(FocusChange::In(Some(Context {
                    path: &context,
                    client: &program,
                })));
                self.epoch.store(epoch, Ordering::Release);
                None
            }
            Event::FocusOut { epoch } => {
                self.field.focus(FocusChange::Out(None));
                self.epoch.store(epoch, Ordering::Release);
                None
            }
            Event::Field {
                content_type,
                before_cursor,
            } => {
                self.field.set_content_type(content_type);
                self.field.surrounding(before_cursor);
                None
            }
            // As IBus says it, so a start key that holds focus off the field
            // is waited out the same way.
            Event::NoField => {
                self.field.focus(FocusChange::In(Some(Context {
                    path: "",
                    client: FAKE_CLIENT,
                })));
                None
            }
            answer @ (Event::Done | Event::Wrote(_) | Event::Secure) => Some(answer),
        }
    }

    /// Serve one addon connection until it ends.
    async fn serve(&self, id: u64, stream: UnixStream) {
        let (reader, writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        match myna_clock::timeout(ANSWER, protocol::read_hello(&mut reader)).await {
            Ok(Ok(PROTOCOL)) => {}
            other => {
                myna_core::info_log!(
                    "inject",
                    "refused an fcitx5 addon ({other:?}, protocol {PROTOCOL} expected): \
                     restart fcitx5 after updating myna-config"
                );
                return;
            }
        }
        let (tx, answers) = mpsc::unbounded_channel();
        *self.addon.lock().await = Some(Addon {
            id,
            writer,
            answers,
        });
        myna_core::info_log!(
            "inject",
            "fcitx5 addon connected: typing goes through fcitx5"
        );
        let end = self.read(&mut reader, &tx).await;
        // Ends a request waiting for its answer, which holds the lock.
        drop(tx);
        let mut slot = self.addon.lock().await;
        if slot.as_ref().is_none_or(|addon| addon.id == id) {
            *slot = None;
            self.field.lose_any();
        }
        myna_core::info_log!("inject", "fcitx5 addon disconnected ({end})");
    }

    async fn read(
        &self,
        reader: &mut BufReader<OwnedReadHalf>,
        answers: &mpsc::UnboundedSender<Event>,
    ) -> std::io::Error {
        loop {
            match protocol::read_event(reader).await {
                Ok(event) => {
                    if let Some(answer) = self.apply(event) {
                        if let Err(unheard) = answers.send(answer) {
                            return std::io::Error::other(format!(
                                "given up on before it answered: {:?}",
                                unheard.0
                            ));
                        }
                    }
                }
                Err(err) => return err,
            }
        }
    }
}

/// fcitx5 text input, live while the addon is connected. `acquire` answers
/// `Unavailable` at once while it is not.
pub struct Fcitx5Injector {
    shared: Arc<Shared>,
    server: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Fcitx5Injector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fcitx5Injector").finish_non_exhaustive()
    }
}

impl Drop for Fcitx5Injector {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fcitx5Injector {
    /// Listen for the addon at `path`, retrying the bind as the control socket
    /// does. Call within a tokio runtime.
    pub fn listen(path: PathBuf) -> Self {
        let shared = Arc::new(Shared {
            field: Arc::new(FieldState::new()),
            epoch: AtomicU32::new(0),
            addon: Mutex::new(None),
        });
        let server = tokio::spawn(serve(path, Arc::clone(&shared)));
        Self { shared, server }
    }

    /// Whether an addon is connected.
    pub async fn connected(&self) -> bool {
        self.shared.addon.lock().await.is_some()
    }
}

async fn serve(path: PathBuf, shared: Arc<Shared>) {
    let (listener, _guard): (UnixListener, _) =
        crate::bind::bind_retrying("inject", "fcitx5 addon socket", &path).await;
    // Connections end with the listener.
    let mut connections = tokio::task::JoinSet::new();
    let mut id = 0;
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                id += 1;
                let shared = Arc::clone(&shared);
                connections.spawn(async move { shared.serve(id, stream).await });
            }
            Err(err) => {
                myna_core::dbg_log!("inject", "accept on {}: {err}", Path::display(&path));
                myna_clock::sleep(Duration::from_secs(1)).await;
            }
        }
        while connections.try_join_next().is_some() {}
    }
}

#[async_trait]
impl Injector for Fcitx5Injector {
    async fn acquire(&mut self) -> Result<Box<dyn Target>, InjectError> {
        let field = &self.shared.field;
        let lease = field.mint();
        if let Err(err) = self.shared.ask(Request::Acquire).await {
            field.retire(lease);
            return Err(err);
        }
        let focused = field.focus_arrived(lease).await;
        let content_type: ContentType = field.content_type();
        let refusal = if field.on_fake(lease) || !focused {
            Some(InjectError::NoTarget)
        } else if !field.holds(lease) {
            Some(InjectError::FocusLost)
        } else if content_type.is_secure() {
            Some(InjectError::SecureField)
        } else {
            None
        };
        if let Some(err) = refusal {
            myna_core::dbg_log!("inject", "fcitx5 acquire refused: {err}");
            field.retire(lease);
            drop(self.shared.ask(Request::Release).await);
            return Err(err);
        }
        myna_core::dbg_log!("inject", "fcitx5 acquire ok: {content_type:?}");
        Ok(Box::new(HeldTarget::new(
            field,
            lease,
            Fcitx5Wire {
                shared: Arc::clone(&self.shared),
                epoch: 0,
            },
        )))
    }

    fn capabilities(&self) -> TextInputCapabilities {
        CAPABILITIES
    }

    fn activation(&self) -> Activation {
        activation_for(&self.shared.field)
    }
}

struct Fcitx5Wire {
    shared: Arc<Shared>,
    /// The focus change the next write is based on.
    epoch: u32,
}

#[async_trait]
impl Wire for Fcitx5Wire {
    fn observe(&mut self) {
        self.epoch = self.shared.epoch.load(Ordering::Acquire);
    }

    async fn commit(&mut self, text: &str) -> Result<Wrote, InjectError> {
        let epoch = self.epoch;
        self.shared.write(Request::Commit { epoch, text }).await
    }

    async fn show_preedit(&mut self, text: &str) -> bool {
        let epoch = self.epoch;
        let wrote = self.shared.write(Request::Preedit { epoch, text }).await;
        matches!(wrote, Ok(Wrote::Yes))
    }

    async fn hide_preedit(&mut self) {
        self.show_preedit("").await;
    }

    /// A newer lease has the addon already.
    async fn hand_back(&mut self, retired: Retired) {
        if retired != Retired::Superseded {
            drop(self.shared.ask(Request::Release).await);
        }
    }
}
