//! Pure focus, blip-grace and content-type state machine: one utterance's
//! right to write, as an input method's focus calls shape it. The calls and
//! content types are `IBus`'s; another framework's are mapped onto them.

use std::time::Duration;

/// The client string ibus-daemon gives its own placeholder input context, the
/// one it focuses after every `FocusOut` (1.5.34). The path it holds looks
/// like any other context's, so the client is what names it.
pub(super) const FAKE_CLIENT: &str = "fake";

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
/// `IBusInputPurpose` values of a single-line entry: alpha, digits, number,
/// phone, URL, email and name. GTK reports a `GtkEntry` and a `GtkTextView`
/// alike as free-form, so only these name a field that cannot hold a break.
const PURPOSE_URL: u32 = 5;
const PURPOSE_EMAIL: u32 = 6;
const SINGLE_LINE: std::ops::RangeInclusive<u32> = 1..=7;
/// `IBusInputHints::MULTILINE`, available since `IBus` 1.5.34.
pub(super) const HINT_MULTILINE: u32 = 1 << 14;
/// `IBusInputHints::HIDDEN_TEXT`.
pub(super) const HINT_HIDDEN_TEXT: u32 = 1 << 12;

/// A line break in any spelling a step may produce.
pub(super) fn is_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

pub(super) fn has_break(text: &str) -> bool {
    text.contains(is_break)
}

/// `text` with each line break, a CRLF counting as one, replaced by `gap`.
fn fold_breaks(text: &str, gap: &str) -> String {
    fold_each(text, |c| is_break(c).then_some(gap))
}

/// `text` with each character `rewrite` names a replacement for replaced by
/// it, a CRLF counting as one character.
fn fold_each<'a>(text: &str, rewrite: impl Fn(char) -> Option<&'a str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            continue;
        }
        match rewrite(c) {
            Some(replacement) => out.push_str(replacement),
            None => out.push(c),
        }
    }
    out
}

/// Where the user lets processing steps' line breaks through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Breaks {
    pub(super) chat: bool,
    pub(super) terminal: bool,
}

impl Default for Breaks {
    /// The schema's defaults.
    fn default() -> Self {
        Self {
            chat: true,
            terminal: false,
        }
    }
}

/// A field's `(purpose, hints)` as the daemon writes it to the engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ContentType {
    pub(super) purpose: u32,
    pub(super) hints: u32,
}

impl ContentType {
    /// `IBus` has no dedicated chat purpose. A free-form field that does not
    /// advertise multiline input may send on Enter. This heuristic also
    /// matches older editors, so line breaks remain enabled by default.
    pub(super) fn chat_like(self) -> bool {
        self.purpose == PURPOSE_FREE_FORM && self.hints & HINT_MULTILINE == 0
    }

    /// Fold processing steps' breaks before injection: control characters
    /// become spaces in terminals, except the line breaks the user allowed
    /// there; chat-like fields lose line breaks only when the user turns
    /// them off; single-line fields never take one (none at all in a URL or
    /// an email, which hold no space). Ordinary documents keep their layout.
    pub(super) fn fold(self, text: &str, breaks: Breaks) -> std::borrow::Cow<'_, str> {
        if self.purpose == PURPOSE_TERMINAL {
            let kept = |c: char| breaks.terminal && c == '\n';
            if text.contains(|c: char| c.is_control() || is_break(c)) {
                return fold_each(text, |c| match c {
                    _ if kept(c) => Some("\n"),
                    _ if c.is_control() || is_break(c) => Some(" "),
                    _ => None,
                })
                .into();
            }
        } else if SINGLE_LINE.contains(&self.purpose) {
            if has_break(text) {
                let gap = if matches!(self.purpose, PURPOSE_URL | PURPOSE_EMAIL) {
                    ""
                } else {
                    " "
                };
                return fold_breaks(text, gap).into();
            }
        } else if self.chat_like() && !breaks.chat && has_break(text) {
            return fold_breaks(text, " ").into();
        }
        text.into()
    }

    pub(super) fn is_terminal(self) -> bool {
        self.purpose == PURPOSE_TERMINAL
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

    /// When the key's hold stops excusing a write to an unnamed focus: the
    /// grace after its last activation, while that focus has not been written
    /// to. `None` when it does not apply.
    pub(super) fn grab_until(&self) -> Option<tokio::time::Instant> {
        match self.binding {
            Binding::Unnamed { wrote: false } => self.activated_at.map(|at| at + ACTIVATION_WINDOW),
            Binding::Pending(_)
            | Binding::Unnamed { wrote: true }
            | Binding::Left { .. }
            | Binding::Context { .. }
            | Binding::Away { .. }
            | Binding::Unfocused
            | Binding::NoField
            | Binding::Lost => None,
        }
    }

    pub(super) fn standing(&self, id: u64) -> Option<Standing> {
        if !self.held_by(id) {
            return Some(Standing::Lost);
        }
        if self
            .grab_until()
            .is_some_and(|until| tokio::time::Instant::now() < until)
        {
            return Some(Standing::Unsure);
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
