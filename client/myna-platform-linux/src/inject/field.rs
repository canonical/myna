//! The shared, awaitable state of the field a backend writes into: the current
//! [`Lease`] and the clocks that end its blips.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::stream::{self, BoxStream, StreamExt};
use tokio::sync::watch;

use super::lease::{
    ACTIVATION_WINDOW, Binding, ContentType, FOCUS_BLIP_GRACE, Fake, FocusChange, Lease, Retired,
    Standing,
};
use super::{Activation, FocusEvent};

/// The focused field as an input method's calls describe it, relayed to the
/// injector and its targets.
pub(super) struct FieldState {
    /// The current lease. A `watch` retains it, so a wait or focus stream that
    /// starts late still observes a change: the daemon focuses the engine
    /// *during* the `SetGlobalEngine` round trip, before `acquire` waits.
    pub(super) lease: watch::Sender<Lease>,
    /// Source of lease ids. Only targets born here consult it.
    next_lease: AtomicU64,
    /// Source of blip ids, so a grace ends only the absence it was set for.
    next_blip: AtomicU64,
    /// Where a blip's grace runs out: the daemon's focus calls arrive on
    /// zbus's executor, which has no timer of tokio's. Without one, focus
    /// leaving is a loss at once.
    runtime: Option<tokio::runtime::Handle>,
}

impl FieldState {
    pub(super) fn new() -> Self {
        Self {
            lease: watch::Sender::new(Lease::new(0, Binding::Lost)),
            next_lease: AtomicU64::new(1),
            next_blip: AtomicU64::new(1),
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }

    /// Mint the lease for the next target, ending any earlier one.
    pub(super) fn mint(&self) -> u64 {
        let id = self.next_lease.fetch_add(1, Ordering::Relaxed);
        self.lease
            .send_replace(Lease::new(id, Binding::Pending(Fake::None)));
        id
    }

    pub(super) fn holds(&self, id: u64) -> bool {
        self.lease.borrow().held_by(id)
    }

    pub(super) fn focus(self: &Arc<Self>, change: FocusChange<'_>) {
        let blip = self.next_blip.fetch_add(1, Ordering::Relaxed);
        let mut began = false;
        self.lease.send_modify(|lease| {
            let before = lease.binding.clone();
            lease.focus(change, blip);
            began = lease.away() == Some(blip);
            myna_core::dbg_log!(
                "inject",
                "lease {}: {change:?} (blip {blip}): {before:?} -> {:?}",
                lease.id,
                lease.binding
            );
        });
        if !began {
            return;
        }
        match &self.runtime {
            Some(runtime) => {
                let state = Arc::clone(self);
                runtime.spawn(async move {
                    let since = tokio::time::Instant::now();
                    tokio::time::sleep(ACTIVATION_WINDOW).await;
                    state.expire(blip, false);
                    while let Some(deadline) = state.blip_deadline(blip, since) {
                        if tokio::time::Instant::now() >= deadline {
                            state.expire(blip, true);
                            break;
                        }
                        tokio::time::sleep_until(deadline).await;
                    }
                });
            }
            None => self.expire(blip, true),
        }
    }

    /// When focus away in `blip` since `since` becomes a loss: the grace from
    /// then or from the last activation, whichever is later, so a held key's
    /// repeats keep it open. `None` once the blip is over.
    fn blip_deadline(
        &self,
        blip: u64,
        since: tokio::time::Instant,
    ) -> Option<tokio::time::Instant> {
        let lease = self.lease.borrow();
        (lease.away() == Some(blip)).then(|| {
            let last = lease.activated_at.map_or(since, |at| at.max(since));
            last + FOCUS_BLIP_GRACE
        })
    }

    /// End the lease if it is still away in `blip`, and, short of the grace,
    /// `even_activated`.
    pub(super) fn expire(&self, blip: u64, even_activated: bool) {
        self.lease.send_if_modified(|lease| {
            let expired = lease.away() == Some(blip)
                && (even_activated
                    || matches!(
                        lease.binding,
                        Binding::Away {
                            activated: false,
                            ..
                        }
                    ));
            if expired {
                myna_core::dbg_log!(
                    "inject",
                    "lease {}: blip {blip} expired ({:?}, last activation {:?} ago)",
                    lease.id,
                    lease.binding,
                    lease.activated_at.map(|at| at.elapsed())
                );
                lease.binding = if matches!(lease.binding, Binding::Left { .. }) {
                    Binding::NoField
                } else {
                    Binding::Lost
                };
            }
            expired
        });
    }

    /// Lease `id` put text or a preedit in front of the daemon.
    pub(super) fn wrote(&self, id: u64) {
        self.lease.send_if_modified(|lease| {
            if lease.id == id {
                if let Binding::Unnamed { wrote } = &mut lease.binding {
                    *wrote = true;
                }
            }
            false
        });
    }

    /// The user used Myna's activation while lease `id` (or any current lease
    /// when `None`) is held.
    pub(super) fn activated(&self, id: Option<u64>) {
        self.lease.send_if_modified(|lease| {
            let held = lease.held_by(id.unwrap_or(lease.id));
            if held {
                lease.activated();
            }
            held
        });
    }

    /// Where lease `id` stands for a write, waiting out a blip that came with
    /// an activation; with `sure`, any blip.
    pub(super) async fn standing(&self, id: u64, sure: bool) -> Standing {
        let mut rx = self.lease.subscribe();
        loop {
            let (now, until) = {
                let lease = rx.borrow_and_update();
                (lease.standing(id), lease.grab_until())
            };
            match now {
                Some(Standing::Unsure) if sure => {}
                Some(now) => return now,
                None => {}
            }
            // A held key's grab ends by itself, with no focus call to say so.
            let changed = match until {
                Some(until) if now == Some(Standing::Unsure) => {
                    tokio::time::timeout_at(until, rx.changed()).await
                }
                _ => Ok(rx.changed().await),
            };
            if matches!(changed, Ok(Err(_))) {
                return Standing::Lost;
            }
        }
    }

    /// Record the focused field's surrounding text, reduced at once to the
    /// one character the spacing needs. Ignored unless a lease is focused:
    /// anything earlier belongs to a field no lease writes to.
    pub(super) fn surrounding(&self, before_cursor: Option<char>) {
        self.lease.send_if_modified(|lease| {
            if matches!(
                lease.binding,
                Binding::Unnamed { .. } | Binding::Context { .. }
            ) {
                lease.before_cursor = before_cursor;
            }
            false
        });
    }

    /// The character before the cursor, while lease `id` is held.
    pub(super) fn before_cursor(&self, id: u64) -> Option<char> {
        let lease = self.lease.borrow();
        lease.before_cursor.filter(|_| lease.held_by(id))
    }

    /// End lease `id`, saying what ending it found.
    pub(super) fn retire(&self, id: u64) -> Retired {
        let mut retired = Retired::Superseded;
        self.lease.send_if_modified(|lease| {
            if lease.id != id {
                return false;
            }
            let held = lease.held_by(id);
            retired = if held { Retired::Held } else { Retired::Lost };
            lease.binding = Binding::Lost;
            held
        });
        retired
    }

    /// Whatever held the field is gone, and the current lease with it.
    pub(super) fn lose_any(&self) {
        let current = self.lease.borrow().id;
        self.lost(current);
    }

    /// Something other than the field's focus ended lease `id`: the input
    /// method it writes through is no longer ours, or is gone.
    pub(super) fn lost(&self, id: u64) {
        self.lease.send_if_modified(|lease| {
            let held = lease.held_by(id);
            if held {
                lease.binding = Binding::Lost;
            }
            held
        });
    }

    /// Whether the daemon focused the engine for lease `id`, waiting up to
    /// `FOCUS_WAIT`, or on the fake context up to `FOCUS_BLIP_GRACE` from the
    /// start or the last activation.
    pub(super) async fn focus_arrived(&self, id: u64) -> bool {
        let mut rx = self.lease.subscribe();
        let started = tokio::time::Instant::now();
        loop {
            let Some(deadline) = rx.borrow().pending_deadline(id, started) else {
                break;
            };
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            drop(
                tokio::time::timeout_at(
                    deadline,
                    rx.wait_for(|l| l.pending_deadline(id, started) != Some(deadline)),
                )
                .await,
            );
        }
        let mut settled = false;
        self.lease.send_if_modified(|lease| {
            if lease.id != id {
                return false;
            }
            match lease.binding {
                Binding::Pending(Fake::Held) => {
                    lease.binding = Binding::NoField;
                    true
                }
                Binding::Pending(_) => {
                    lease.binding = Binding::Unfocused;
                    true
                }
                Binding::Unnamed { .. }
                | Binding::Left { .. }
                | Binding::Context { .. }
                | Binding::Away { .. }
                | Binding::Unfocused
                | Binding::Lost
                | Binding::NoField => {
                    settled = true;
                    false
                }
            }
        });
        settled
    }

    /// Wait while lease `id` is `Left`: a field focused within the blip's
    /// grace binds it (and owes `CONTENT_TYPE_GRACE`), else the blip ends it.
    pub(super) async fn left_settled(&self, id: u64) -> bool {
        if !matches!(self.lease.borrow().binding, Binding::Left { .. }) {
            return false;
        }
        let mut rx = self.lease.subscribe();
        drop(
            rx.wait_for(|l| l.id != id || !matches!(l.binding, Binding::Left { .. }))
                .await,
        );
        self.holds(id)
    }

    /// Whether lease `id` never got past the daemon's fake context.
    pub(super) fn on_fake(&self, id: u64) -> bool {
        let lease = self.lease.borrow();
        lease.id == id
            && matches!(
                lease.binding,
                Binding::Pending(Fake::Held) | Binding::NoField
            )
    }

    /// Yields `FocusOut` once lease `id` is no longer held.
    pub(super) fn loss(&self, id: u64) -> BoxStream<'static, FocusEvent> {
        let mut rx = self.lease.subscribe();
        stream::once(async move {
            drop(rx.wait_for(|l| !l.held_by(id)).await);
            FocusEvent::FocusOut
        })
        .boxed()
    }

    pub(super) fn set_content_type(&self, content_type: ContentType) {
        self.lease.send_if_modified(|lease| {
            lease.content_type = content_type;
            false
        });
    }

    pub(super) fn content_type(&self) -> ContentType {
        self.lease.borrow().content_type
    }
}

/// What an injector's `activation` hands out: it marks whatever lease is
/// current, the one being acquired included.
pub(super) fn activation_for(state: &Arc<FieldState>) -> Activation {
    let state = Arc::clone(state);
    Activation::new(move || state.activated(None))
}
