//! The clipboard handshake with the session component that owns it.
//!
//! The daemon is confined and unfocused, so it cannot set the selection
//! itself. It publishes a request id in the `ClipboardRequest` property (the
//! one push that crosses confinement), and the component that owns the
//! clipboard (the GNOME shell extension, or the status surface on X11)
//! fetches the text with `TakeClipboard(id)`, sets the selection and answers
//! `ClipboardOwned(id, ok)`. The text itself is never broadcast: only the
//! first caller of `TakeClipboard` gets it, once.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use myna_platform::clipboard::{Clipboard, ClipboardError};
use tokio::sync::{mpsc, oneshot};

/// How long a request waits for a component to take it, and then to say
/// whether the desktop holds it.
const WITHIN: Duration = Duration::from_secs(2);

struct Slot {
    text: Option<String>,
    taken: Option<oneshot::Sender<()>>,
    done: Option<oneshot::Sender<bool>>,
}

pub struct Broker {
    next: AtomicU64,
    requests: Mutex<HashMap<String, Slot>>,
    announce: Mutex<Option<mpsc::UnboundedSender<String>>>,
    within: Duration,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Broker").finish_non_exhaustive()
    }
}

impl Default for Broker {
    fn default() -> Self {
        Self::within(WITHIN)
    }
}

impl Broker {
    fn within(within: Duration) -> Self {
        Self {
            next: AtomicU64::new(0),
            requests: Mutex::default(),
            announce: Mutex::default(),
            within,
        }
    }

    /// Ids are published on `tx` once the bus serves them; until then a
    /// request is unavailable.
    pub fn announce_on(&self, tx: mpsc::UnboundedSender<String>) {
        *self
            .announce
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
    }

    /// `TakeClipboard`: the text of request `id`, to the first asker only.
    pub fn take(&self, id: &str) -> Option<String> {
        let mut requests = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = requests.get_mut(id)?;
        let text = slot.text.take()?;
        if let Some(taken) = slot.taken.take() {
            let _sent = taken.send(());
        }
        Some(text)
    }

    /// `ClipboardOwned`: whether the desktop now holds request `id`'s text.
    pub fn owned(&self, id: &str, ok: bool) {
        let mut requests = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(done) = requests.get_mut(id).and_then(|s| s.done.take()) {
            let _sent = done.send(ok);
        }
    }

    fn fresh_id(&self) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{nanos:x}-{}", self.next.fetch_add(1, Ordering::Relaxed))
    }
}

#[async_trait]
impl Clipboard for Broker {
    async fn set_text(&self, text: &str) -> Result<(), ClipboardError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let announce = self
            .announce
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(announce) = announce else {
            return Err(ClipboardError::Unavailable("the bus is not served".into()));
        };
        let id = self.fresh_id();
        let (taken_tx, taken_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id.clone(),
                Slot {
                    text: Some(text.to_owned()),
                    taken: Some(taken_tx),
                    done: Some(done_tx),
                },
            );
        let result = async {
            announce
                .send(id.clone())
                .ok()
                .ok_or_else(|| ClipboardError::Unavailable("the bus is gone".into()))?;
            tokio::time::timeout(self.within, taken_rx)
                .await
                .ok()
                .ok_or_else(|| ClipboardError::Unavailable("nothing took the request".into()))?
                .ok()
                .ok_or_else(|| ClipboardError::Unavailable("the request was dropped".into()))?;
            match tokio::time::timeout(self.within, done_rx).await {
                Ok(Ok(true)) => Ok(()),
                Ok(Ok(false)) => Err(ClipboardError::Refused("the desktop refused it".into())),
                _ => Err(ClipboardError::Unavailable(
                    "no answer after taking it".into(),
                )),
            }
        }
        .await;
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_platform::conformance::clipboard::{Fixture, run};
    use std::sync::Arc;

    /// A component that sets `held` the way the extension would.
    fn component(broker: Arc<Broker>, held: Arc<Mutex<String>>, ok: bool) {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        broker.announce_on(tx);
        tokio::spawn(async move {
            while let Some(id) = rx.recv().await {
                if let Some(text) = broker.take(&id) {
                    if ok {
                        *held.lock().unwrap() = text;
                    }
                    broker.owned(&id, ok);
                }
            }
        });
    }

    struct Desk(Arc<Mutex<String>>);

    impl Fixture for Desk {
        fn setup(&mut self, before: &str) -> Box<dyn Clipboard> {
            *self.0.lock().unwrap() = before.to_owned();
            let broker = Arc::new(Broker::default());
            component(Arc::clone(&broker), Arc::clone(&self.0), true);
            Box::new(Shared(broker))
        }

        fn contents(&mut self) -> String {
            self.0.lock().unwrap().clone()
        }
    }

    struct Shared(Arc<Broker>);

    #[async_trait]
    impl Clipboard for Shared {
        async fn set_text(&self, text: &str) -> Result<(), ClipboardError> {
            self.0.set_text(text).await
        }
    }

    #[tokio::test]
    async fn the_broker_conforms() {
        let report = run(&mut Desk(Arc::default())).await;
        assert_eq!(report.passed.len(), 3);
    }

    #[tokio::test]
    async fn no_bus_no_component_and_a_refusal_are_told_apart() {
        let broker = Broker::within(Duration::from_millis(50));
        assert!(matches!(
            broker.set_text("Hi.").await,
            Err(ClipboardError::Unavailable(_))
        ));
        let (tx, _rx) = mpsc::unbounded_channel();
        broker.announce_on(tx);
        assert!(matches!(
            broker.set_text("Hi.").await,
            Err(ClipboardError::Unavailable(_))
        ));
        let broker = Arc::new(Broker::within(Duration::from_millis(200)));
        component(Arc::clone(&broker), Arc::default(), false);
        assert!(matches!(
            broker.set_text("Hi.").await,
            Err(ClipboardError::Refused(_))
        ));
        assert!(
            broker.requests.lock().unwrap().is_empty(),
            "nothing lingers"
        );
    }

    #[test]
    fn the_text_goes_to_the_first_taker_once() {
        let broker = Broker::default();
        broker.requests.lock().unwrap().insert(
            "a".into(),
            Slot {
                text: Some("Secret.".into()),
                taken: None,
                done: None,
            },
        );
        assert_eq!(broker.take("a").as_deref(), Some("Secret."));
        assert_eq!(broker.take("a"), None);
        assert_eq!(broker.take("unknown"), None);
    }
}
