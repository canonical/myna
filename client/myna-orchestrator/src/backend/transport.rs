//! The session pump both WebSocket dialects share. One task owns the
//! connection and polls an in-flight write alongside the read side, so a peer
//! that stops reading audio cannot hide its errors, and an abort never waits
//! behind queued audio.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use myna_core::TranscriptionEvent;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use super::{BackendError, BackendEvents, BackendSink, EventSender, Outbound, Outbox, channels};
use crate::task::TaskGuard;

pub(crate) type Ws = WebSocketStream<UnixStream>;

/// How one wire dialect frames a session.
pub(crate) trait Dialect: Send + 'static {
    fn encode(&mut self, item: Outbound) -> Message;

    /// Whether `hurry` is worth polling: the dialect has a frame to send the
    /// moment a stop is raised, whatever the audio queue holds.
    fn watches_hurry(&self) -> bool {
        false
    }

    /// The frame that tells the peer to drop the audio it has queued, once,
    /// when a stop has been raised.
    fn hurry(&mut self) -> Option<Message> {
        None
    }

    /// Decode one text frame. An `Err` ends the session.
    fn decode(&mut self, text: &str) -> Result<Vec<TranscriptionEvent>, BackendError>;
}

/// Pump `ws` for one session. The task lives as long as the returned events.
pub(crate) fn spawn<D: Dialect>(
    ws: Ws,
    dialect: D,
    outbound_capacity: usize,
    event_capacity: usize,
) -> (BackendSink, BackendEvents) {
    let (sink, outbox, events, ev_tx) = channels(outbound_capacity, event_capacity);
    let (activity, watched) = watch::channel(());
    let task = TaskGuard::spawn(pump(ws, dialect, outbox, ev_tx, activity));
    (sink, events.owning(task).watching(watched))
}

type Writer = SplitSink<Ws, Message>;
type Write = Pin<Box<dyn Future<Output = (Writer, Result<(), WsError>)> + Send>>;

/// How often a dialect that watches `hurry` looks at it.
const HURRY_POLL: Duration = Duration::from_millis(50);

/// How long a session whose write failed keeps reading. A peer that hung up
/// mid-write usually sent its error frame first, and that is already on its
/// way; nothing else can arrive that this session could still act on.
const WRITE_GRACE: Duration = Duration::from_secs(2);

async fn in_flight(write: &mut Option<Write>) -> (Writer, Result<(), WsError>) {
    match write {
        Some(write) => write.await,
        None => std::future::pending().await,
    }
}

/// A write that failed: the session can deliver no more audio, so it reports
/// this unless the peer says something terminal first.
struct Failed {
    error: String,
    grace: Pin<Box<dyn Future<Output = ()> + Send>>,
}

async fn out_of_grace(failed: &mut Option<Failed>) {
    match failed {
        Some(failed) => (&mut failed.grace).await,
        None => std::future::pending().await,
    }
}

async fn pump<D: Dialect>(
    ws: Ws,
    mut dialect: D,
    mut outbox: Outbox,
    events: EventSender,
    activity: watch::Sender<()>,
) {
    let (writer, mut read) = ws.split();
    let mut idle = Some(writer);
    let mut writing: Option<Write> = None;
    let mut outbound_open = true;
    let mut failed: Option<Failed> = None;
    let mut hurry_poll = tokio::time::interval(HURRY_POLL);
    let watching = dialect.watches_hurry();
    loop {
        tokio::select! {
            biased;
            // Abort is the socket ending: the owner drops these events right
            // after aborting, which would cancel any close handshake anyway.
            () = outbox.abort.aborted() => {
                myna_core::dbg_log!("ws", "-> abort");
                return;
            }
            (writer, sent) = in_flight(&mut writing), if writing.is_some() => {
                writing = None;
                // A failed write stops writing, not reading: the peer may
                // have sent its error just before hanging up. It gets
                // WRITE_GRACE to arrive, then the write error is the answer -
                // a peer that never closes cannot leave the session waiting
                // on a queue nothing will ever take from again.
                match sent {
                    Ok(()) => idle = Some(writer),
                    Err(e) => {
                        myna_core::dbg_log!("ws", "-> write failed: {e}");
                        failed = Some(Failed {
                            error: e.to_string(),
                            grace: Box::pin(crate::clock::sleep(WRITE_GRACE)),
                        });
                    }
                }
            }
            () = out_of_grace(&mut failed), if failed.is_some() => {
                #[expect(
                    clippy::expect_used,
                    reason = "select! arm guard checks failed.is_some()"
                )]
                let error = failed.take().expect("a failed write is the arm's precondition").error;
                drop(events.send(Err(BackendError::Transport(error))).await);
                return;
            }
            // A stop must reach the peer when the end of the audio went out
            // before it, not wait for a commit that is already behind it.
            _ = hurry_poll.tick(), if watching && idle.is_some() => {
                if let Some(message) = dialect.hurry() {
                    #[expect(
                        clippy::expect_used,
                        reason = "select! arm guard checks idle.is_some()"
                    )]
                    let mut writer = idle.take().expect("an idle writer is the arm's precondition");
                    writing = Some(Box::pin(async move {
                        let _z = myna_core::zone::enter("ws.send");
                        let sent = writer.send(message).await;
                        (writer, sent)
                    }));
                }
            }
            item = outbox.queue.recv(), if outbound_open && idle.is_some() => match item {
                Some(item) => {
                    let message = dialect.encode(item);
                    #[expect(
                        clippy::expect_used,
                        reason = "select! arm guard checks idle.is_some()"
                    )]
                    let mut writer = idle.take().expect("an idle writer is the arm's precondition");
                    writing = Some(Box::pin(async move {
                        let _z = myna_core::zone::enter("ws.send");
                        let sent = writer.send(message).await;
                        (writer, sent)
                    }));
                }
                // Every sink is gone: stop sending, keep reading (commit-drain).
                None => outbound_open = false,
            },
            incoming = read.next() => {
                // Any data frame shows the backend alive, even one no event
                // comes of; a keepalive ping only shows the socket is.
                if let Some(Ok(Message::Text(_) | Message::Binary(_))) = &incoming {
                    activity.send_replace(());
                }
                match incoming {
                    Some(Ok(Message::Text(text))) => match dialect.decode(&text) {
                        Ok(decoded) => {
                            for event in decoded {
                                let terminal = event.is_terminal();
                                if events.send(Ok(event)).await.is_err() || terminal {
                                    return;
                                }
                            }
                        }
                        Err(e) => {
                            drop(events.send(Err(e)).await);
                            return;
                        }
                    },
                    // A close before the terminal ends the event stream without
                    // one: the FSM reads that as a failure, never a `done`.
                    Some(Ok(Message::Close(_))) | None => return,
                    Some(Ok(_)) => {} // binary, ping, pong
                    Some(Err(e)) => {
                        drop(events.send(Err(BackendError::Transport(e.to_string()))).await);
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::{AudioFormat, PcmChunk};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

    /// The frames themselves do not matter here, only that they are written.
    struct Frames;

    impl Dialect for Frames {
        fn encode(&mut self, item: Outbound) -> Message {
            match item {
                Outbound::Audio(chunk) => Message::binary(chunk.data),
                Outbound::Finish => Message::text("finish"),
            }
        }

        fn decode(&mut self, _text: &str) -> Result<Vec<TranscriptionEvent>, BackendError> {
            Ok(Vec::new())
        }
    }

    /// A dialect that has a frame for a stop sends it as soon as the stop is
    /// raised, with nothing queued behind it and the audio already ended.
    struct Hurried(Arc<AtomicBool>, bool);

    impl Dialect for Hurried {
        fn encode(&mut self, _item: Outbound) -> Message {
            Message::text("finish")
        }

        fn watches_hurry(&self) -> bool {
            true
        }

        fn hurry(&mut self) -> Option<Message> {
            let raised = self.0.load(Ordering::SeqCst) && !self.1;
            self.1 |= raised;
            raised.then(|| Message::text("clear"))
        }

        fn decode(&mut self, _text: &str) -> Result<Vec<TranscriptionEvent>, BackendError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_reaches_the_peer_after_the_end_of_the_audio() {
        let (ours, theirs) = UnixStream::pair().expect("a socket pair");
        let ws = WebSocketStream::from_raw_socket(ours, Role::Client, None).await;
        let mut peer = WebSocketStream::from_raw_socket(theirs, Role::Server, None).await;
        let hurry = Arc::new(AtomicBool::new(false));
        let (sink, _events) = spawn(ws, Hurried(Arc::clone(&hurry), false), 4, 4);
        sink.reserve().await.expect("open").send(Outbound::Finish);
        assert_eq!(peer.next().await.unwrap().unwrap(), Message::text("finish"));
        hurry.store(true, Ordering::SeqCst);
        let heard = tokio::time::timeout(Duration::from_secs(1), peer.next())
            .await
            .expect("the stop is sent within a second");
        assert_eq!(heard.unwrap().unwrap(), Message::text("clear"));
    }

    /// A write can fail without the connection ending: here the write buffer
    /// cannot hold the frame, as it cannot when a peer stops reading. The
    /// session can never deliver audio again, so it ends on the write error
    /// instead of leaving the driver gated on a queue nothing will empty.
    #[tokio::test(start_paused = true)]
    async fn a_failed_write_ends_a_session_its_peer_never_answers() {
        let (ours, _theirs) = UnixStream::pair().expect("a socket pair");
        let config = WebSocketConfig::default()
            .write_buffer_size(0)
            .max_write_buffer_size(1024);
        let ws = WebSocketStream::from_raw_socket(ours, Role::Client, Some(config)).await;
        let (sink, mut events) = spawn(ws, Frames, 4, 4);

        let chunk = PcmChunk::new(vec![0u8; 3200], AudioFormat::default());
        sink.reserve()
            .await
            .expect("the session is open")
            .send(Outbound::Audio(chunk));

        // The peer is alive and silent throughout: only the write error can
        // end this, and a session that never ends is the bug, so it is bounded
        // (on a paused clock, WRITE_GRACE comes first or nothing does).
        let ended = tokio::time::timeout(WRITE_GRACE * 30, events.next())
            .await
            .expect("the failed write ends the session");
        match ended {
            Some(Err(BackendError::Transport(_))) => {}
            other => panic!("expected the write error, got {other:?}"),
        }
        assert!(events.next().await.is_none(), "the session is over");
    }
}
