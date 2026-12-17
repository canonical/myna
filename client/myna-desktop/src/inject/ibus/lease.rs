//! Pure `IBus` focus, blip-grace, content-type, and XIM chunking state machine.

use std::time::Duration;

use super::{ENGINE_NAME, SWITCHES};

/// The client string ibus-daemon gives its own placeholder input context, the
/// one it focuses after every `FocusOut` (1.5.34). The path it holds looks
/// like any other context's, so the client is what names it.
pub(super) const FAKE_CLIENT: &str = "fake";

/// The client string of GNOME Shell's input context, through which every
/// application on GNOME Wayland is focused. libibus 1.5.33 and 1.5.34 hand it
/// a preedit attribute list GJS frees twice, which crashes the Shell (#18), so
/// its preedit goes out with no attributes.
pub(super) const SHELL_CLIENT: &str = "gnome-shell";

/// The client string of ibus-x11's input contexts: X11 applications that take
/// text over XIM, Wine among them (#73).
pub(super) const XIM_CLIENT: &str = "xim";

/// The most UTF-16 units one commit to an XIM client carries. Wine hands each
/// commit to the application as one IME result string, and Windows
/// applications read it into fixed buffers: Qt's holds 256 units and drops
/// the rest without error. One unit short leaves room for a terminator.
pub(super) const XIM_COMMIT_UNITS: usize = 255;

/// How far apart a `FocusOut` and an activation may be to belong together. A
/// global key grab on X11 sends the focused window `FocusOut` on the key's
/// press, and the key's command reaches the daemon after it: 5-9 ms through
/// gdbus, about 80 ms through `myna.toggle` (Xubuntu noble). A `FocusOut`
/// with no activation this close is a loss, reported once the window is over.
pub(super) const ACTIVATION_WINDOW: Duration = Duration::from_millis(500);

/// How long focus may stay off the field after a `FocusOut` that came with an
/// activation, or after the last activation since: the grab ends, and
/// `FocusIn` returns, when the key is released, and a held key repeats its
/// activation until then.
pub(super) const FOCUS_BLIP_GRACE: Duration = Duration::from_millis(1000);

/// `IBusInputPurpose` values we refuse to inject into.
pub(super) const PURPOSE_PASSWORD: u32 = 8;
pub(super) const PURPOSE_PIN: u32 = 9;
pub(super) const PURPOSE_TERMINAL: u32 = 10;
/// `IBusInputPurpose::FREE_FORM` (1 is ALPHA, not a chat purpose).
pub(super) const PURPOSE_FREE_FORM: u32 = 0;
/// `IBusInputHints::MULTILINE`, available since `IBus` 1.5.34.
pub(super) const HINT_MULTILINE: u32 = 1 << 14;
/// `IBusInputHints::HIDDEN_TEXT`.
pub(super) const HINT_HIDDEN_TEXT: u32 = 1 << 12;

/// A field's `(purpose, hints)` as the daemon writes it to the engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ContentType {
    pub(super) purpose: u32,
    pub(super) hints: u32,
}

impl ContentType {
    /// `IBus` has no dedicated chat purpose. A free-form field that does not
    /// advertise multiline input may send on Enter, so prefer safety there.
    /// Older toolkits that omit MULTILINE need the explicit user override.
    pub(super) fn chat_like(self) -> bool {
        self.purpose == PURPOSE_FREE_FORM && self.hints & HINT_MULTILINE == 0
    }

    /// Fold processing steps' breaks before injection: terminals always
    /// suppress controls; chat-like fields suppress line breaks unless the
    /// user explicitly allows them. Ordinary documents keep their layout.
    pub(super) fn fold(self, text: &str, chat_newlines: bool) -> std::borrow::Cow<'_, str> {
        if self.purpose == PURPOSE_TERMINAL && text.contains(char::is_control) {
            text.replace(char::is_control, " ").into()
        } else if self.chat_like() && !chat_newlines && text.contains(['\n', '\r']) {
            text.replace(['\n', '\r'], " ").into()
        } else {
            text.into()
        }
    }

    /// Whether this is a secure field we refuse to inject into.
    pub(super) fn is_secure(self) -> bool {
        // GNOME Shell forwards no PIN purpose; PRIVATE alone is not refused.
        self.purpose == PURPOSE_PASSWORD
            || self.purpose == PURPOSE_PIN
            || self.hints & HINT_HIDDEN_TEXT != 0
    }
}

/// How long `acquire` waits for the daemon to focus our engine before checking
/// the content type. A slow or absent `FocusIn` is the ordinary-field case and
/// we proceed: a hard-fail here breaks dictation into fields `IBus` focuses
/// differently. The lease then cannot name its context, so the next focus call
/// ends it.
pub(super) const FOCUS_WAIT: Duration = Duration::from_millis(400);

/// After `FocusIn`, how long to let the `ContentType` write land. The daemon
/// writes it after `FocusIn` to a newly activated engine, asynchronously.
pub(super) const CONTENT_TYPE_GRACE: Duration = Duration::from_millis(50);

/// The input context an identified focus call names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Context<'a> {
    pub(super) path: &'a str,
    pub(super) client: &'a str,
}

impl Context<'_> {
    pub(super) fn is_fake(self) -> bool {
        self.client == FAKE_CLIENT
    }
}

/// What one focus call from the daemon says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FocusChange<'a> {
    /// `FocusInId(path, client)`, or plain `FocusIn` (`None`).
    In(Option<Context<'a>>),
    /// `FocusOutId(path)`, or plain `FocusOut` (`None`).
    Out(Option<&'a str>),
}

/// Whether the daemon's `fake` context grabbed focus while acquiring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fake {
    None,
    Held,
    Released(tokio::time::Instant),
}

/// The input context a lease may write to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Binding {
    /// Minted before the engine switch; ignores the prior release's restore.
    Pending(Fake),
    /// Focused through plain `FocusIn`, before the daemon read `FocusId`.
    Unnamed { wrote: bool },
    /// An unnamed focus turned out to be `fake` or left before any write.
    Left { blip: u64 },
    /// Focused on `path` (`client` is the daemon's client name).
    Context { path: String, client: String },
    /// Focus left `path`; rides out an activation blip back to `path` (`back`
    /// holds the returning client name when `FocusInId` precedes activation).
    Away {
        path: String,
        blip: u64,
        activated: bool,
        back: Option<String>,
    },
    /// No focus arrived while acquiring, so any focus call ends the lease.
    Unfocused,
    /// Never got past the daemon's `fake` context: no editable target focused.
    NoField,
    /// Focus left, a newer lease was minted, or the target was released.
    Lost,
}

/// What ending a lease found, which is what a releasing target knows about
/// its own standing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Retired {
    Held,
    Lost,
    Superseded,
}

impl Retired {
    pub(super) fn restores(self) -> bool {
        self != Retired::Superseded
    }
}

/// One utterance's right to write, as the daemon's focus calls shape it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Lease {
    pub(super) id: u64,
    pub(super) binding: Binding,
    pub(super) content_type: ContentType,
    pub(super) before_cursor: Option<char>,
    pub(super) activated_at: Option<tokio::time::Instant>,
}

/// Where a target stands for its next write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    Held,
    Unsure,
    Lost,
}

impl Lease {
    pub(super) fn new(id: u64, binding: Binding) -> Self {
        Self {
            id,
            binding,
            content_type: ContentType::default(),
            before_cursor: None,
            activated_at: None,
        }
    }

    pub(super) fn held_by(&self, id: u64) -> bool {
        self.id == id && !matches!(self.binding, Binding::Lost | Binding::NoField)
    }

    pub(super) fn client(&self) -> Option<&str> {
        if let Binding::Context { client, .. } = &self.binding {
            Some(client)
        } else {
            None
        }
    }

    pub(super) fn pending_deadline(
        &self,
        id: u64,
        started: tokio::time::Instant,
    ) -> Option<tokio::time::Instant> {
        if self.id != id {
            return None;
        }
        match self.binding {
            Binding::Pending(Fake::None) => Some(started + FOCUS_WAIT),
            Binding::Pending(Fake::Held) => {
                let last = self.activated_at.map_or(started, |at| at.max(started));
                Some(last + FOCUS_BLIP_GRACE)
            }
            Binding::Pending(Fake::Released(at)) => Some(at + FOCUS_WAIT),
            Binding::Unnamed { .. }
            | Binding::Left { .. }
            | Binding::Context { .. }
            | Binding::Away { .. }
            | Binding::Unfocused
            | Binding::Lost
            | Binding::NoField => None,
        }
    }

    /// Advance binding on a daemon focus call. A `Pending` lease ignores the
    /// `FocusOut` and `fake` `FocusInId` our own prior restore may still be
    /// delivering; once bound, focus anywhere else ends the lease unless it is
    /// an activation blip returning to the same context.
    pub(super) fn focus(&mut self, change: FocusChange<'_>, blip: u64) {
        let recent = self
            .activated_at
            .is_some_and(|at| at.elapsed() <= ACTIVATION_WINDOW);
        let next = match (&mut self.binding, change) {
            (Binding::Pending(fake), FocusChange::Out(_)) => {
                if *fake != Fake::None {
                    *fake = Fake::Released(tokio::time::Instant::now());
                }
                return;
            }
            (Binding::Pending(fake), FocusChange::In(Some(ctx))) if ctx.is_fake() => {
                *fake = Fake::Held;
                return;
            }
            (Binding::Away { back, .. }, FocusChange::Out(_)) => {
                *back = None;
                return;
            }
            (Binding::Away { .. } | Binding::Left { .. }, FocusChange::In(Some(ctx)))
                if ctx.is_fake() =>
            {
                return;
            }
            (Binding::Left { .. }, FocusChange::Out(_)) => return,
            (Binding::Pending(_) | Binding::Left { .. }, FocusChange::In(None)) => {
                Binding::Unnamed { wrote: false }
            }
            (
                Binding::Unnamed { wrote: false },
                FocusChange::Out(_)
                | FocusChange::In(Some(Context {
                    client: FAKE_CLIENT,
                    ..
                })),
            ) => {
                self.content_type = ContentType::default();
                Binding::Left { blip }
            }
            (Binding::Unnamed { .. }, FocusChange::Out(Some(path))) => Binding::Away {
                path: path.to_owned(),
                blip,
                activated: recent,
                back: None,
            },
            (
                Binding::Pending(_) | Binding::Unnamed { .. } | Binding::Left { .. },
                FocusChange::In(Some(ctx)),
            ) if !ctx.is_fake() => {
                self.activated_at = None;
                Binding::Context {
                    path: ctx.path.to_owned(),
                    client: ctx.client.to_owned(),
                }
            }
            (Binding::Context { path, client }, FocusChange::In(Some(ctx)))
                if *path == ctx.path =>
            {
                client.clone_from(&ctx.client.to_owned());
                return;
            }
            (Binding::Context { path, .. }, FocusChange::Out(_)) => Binding::Away {
                path: std::mem::take(path),
                blip,
                activated: recent,
                back: None,
            },
            (
                Binding::Away {
                    path,
                    activated,
                    back,
                    ..
                },
                FocusChange::In(Some(ctx)),
            ) if *path == ctx.path => {
                if !*activated {
                    *back = Some(ctx.client.to_owned());
                    return;
                }
                Binding::Context {
                    path: std::mem::take(path),
                    client: ctx.client.to_owned(),
                }
            }
            _ => Binding::Lost,
        };
        self.binding = next;
    }

    pub(super) fn activated(&mut self) {
        self.activated_at = Some(tokio::time::Instant::now());
        if let Binding::Away {
            path,
            activated,
            back,
            ..
        } = &mut self.binding
        {
            *activated = true;
            if let Some(client) = back.take() {
                self.binding = Binding::Context {
                    path: std::mem::take(path),
                    client,
                };
            }
        }
    }

    /// The blip this lease is away in, if it is. Blip ids are the engine's,
    /// so one names its lease too.
    pub(super) fn away(&self) -> Option<u64> {
        match self.binding {
            Binding::Away { blip, .. } | Binding::Left { blip } => Some(blip),
            Binding::Pending(_)
            | Binding::Unnamed { .. }
            | Binding::Context { .. }
            | Binding::Unfocused
            | Binding::Lost
            | Binding::NoField => None,
        }
    }

    pub(super) fn standing(&self, id: u64) -> Option<Standing> {
        if !self.held_by(id) {
            return Some(Standing::Lost);
        }
        Some(match self.binding {
            Binding::Away {
                activated: false, ..
            }
            | Binding::Left { .. } => Standing::Unsure,
            Binding::Away { .. } => return None,
            Binding::Pending(_)
            | Binding::Unnamed { .. }
            | Binding::Context { .. }
            | Binding::Unfocused
            | Binding::Lost
            | Binding::NoField => Standing::Held,
        })
    }
}

/// `text` in pieces of at most `limit` UTF-16 units, each ending after its
/// last whitespace when it has one, so no word is split across commits.
pub(super) fn commit_pieces(text: &str, limit: usize) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while rest.encode_utf16().count() > limit {
        let mut units = 0;
        let mut cut = 0;
        let mut after_space = None;
        for (i, c) in rest.char_indices() {
            units += c.len_utf16();
            if units > limit {
                break;
            }
            cut = i + c.len_utf8();
            if c.is_whitespace() {
                after_space = Some(cut);
            }
        }
        let cut = after_space.unwrap_or(cut);
        let Some((head, tail)) = rest.split_at_checked(cut) else {
            break;
        };
        pieces.push(head);
        rest = tail;
    }
    pieces.push(rest);
    pieces
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Switched<'a> {
    Answered,
    /// The daemon failed it; `before` was global before the press.
    Failed {
        before: Option<&'a str>,
    },
}

/// Whether an acquire switches to our engine again, its `switch`th switch
/// (from 1) having left `now` global. Before capture starts the taker is
/// nearly always GNOME Shell re-applying its source to a new `IBus` daemon, so
/// the engine is claimed back, once: an engine that keeps taking it wins. A
/// failed switch counts only when another engine became global since, which
/// is how the daemon cancels a switch for a newer one.
pub(super) fn reclaims(switch: u32, switched: Switched<'_>, now: Option<&str>) -> bool {
    let Some(now) = now.filter(|now| !now.is_empty() && *now != ENGINE_NAME) else {
        return false;
    };
    switch < SWITCHES
        && match switched {
            Switched::Answered => true,
            Switched::Failed { before } => before != Some(now),
        }
}
