use super::quirks::*;
use super::*;
use crate::inject::FocusEvent;
use crate::inject::lease::*;
use futures_util::FutureExt;
use futures_util::StreamExt;

/// A sandbox cannot see the daemon's process: the bus answers when its socket
/// takes a connection, and not when the address names one nobody listens on.
#[test]
fn the_bus_answers_only_while_its_socket_takes_connections() {
    let dir = std::env::temp_dir().join(format!("myna-ibus-answers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("bus");
    let address = format!("unix:path={}", socket.display());
    let env = |name: &str| (name == "IBUS_ADDRESS").then(|| address.clone());
    assert!(!bus_answers_in(&env));
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    assert!(bus_answers_in(&env));
    drop(listener);
    assert!(!bus_answers_in(&env));
    drop(std::fs::remove_dir_all(&dir));
}

/// The transport dying under a held connection (`IBus` restarted: an
/// input-source change, `ibus restart`, a GNOME Shell replace, logout)
/// must read as `Unavailable`, or `LazyInjector` keeps the corpse and
/// every later press fails the same way.
#[test]
fn a_closed_socket_is_unavailable_not_a_backend_error() {
    let io = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
    let err = classify("RegisterComponent", zbus::Error::InputOutput(Arc::new(io)));
    assert!(matches!(err, InjectError::Unavailable(_)), "{err:?}");
    assert!(err.to_string().contains("RegisterComponent"), "{err}");

    let err = classify(
        "SetGlobalEngine",
        zbus::Error::Failure("no such engine".into()),
    );
    assert!(matches!(err, InjectError::Backend(_)), "{err:?}");
}

/// R9: the preedit `IBusText` carries one semantic WHOLE hint spanning the
/// string, and the cursor/end index counts **chars**, not bytes.
#[test]
fn preedit_text_has_whole_hint_and_char_indexed() {
    let v = ibus_preedit_text("héllo w", true);
    let Value::Structure(s) = &v else {
        panic!("IBusText must be a structure")
    };
    assert_eq!(s.fields()[0], Value::from("IBusText"));
    assert_eq!(s.fields()[2], Value::from("héllo w"));
    // The attribute list is a variant (`v`) wrapping the IBusAttrList
    // structure — not an inline structure (daemon compatibility).
    let Value::Variant(attrs_box) = &s.fields()[3] else {
        panic!("attrs must be variant-wrapped")
    };
    let Value::Structure(attrs) = &**attrs_box else {
        panic!("attrs structure")
    };
    assert_eq!(attrs.fields()[0], Value::from("IBusAttrList"));
    let Value::Array(list) = &attrs.fields()[2] else {
        panic!("attr array")
    };
    assert_eq!(list.len(), 1, "exactly one (whole-preedit) attribute");
    // `av` elements are variant-wrapped.
    let Value::Variant(inner) = &list[0] else {
        panic!("attr variant")
    };
    let Value::Structure(attr) = &**inner else {
        panic!("attr structure")
    };
    assert_eq!(attr.fields()[0], Value::from("IBusAttribute"));
    assert_eq!(attr.fields()[2], Value::from(ATTR_TYPE_HINT));
    assert_eq!(attr.fields()[3], Value::from(ATTR_PREEDIT_WHOLE));
    assert_eq!(attr.fields()[4], Value::from(0u32));
    // "héllo w" is 7 chars but 8 bytes — the span must be 7.
    assert_eq!(attr.fields()[5], Value::from(7u32));
}

fn engine_state() -> Arc<EngineState> {
    Arc::new(EngineState::new())
}

/// The attributes of a serialized preedit `IBusText`.
fn preedit_attrs(v: &Value<'_>) -> usize {
    let Value::Structure(s) = v else {
        panic!("IBusText must be a structure")
    };
    let Value::Variant(attrs) = &s.fields()[3] else {
        panic!("attrs must be variant-wrapped")
    };
    let Value::Structure(attrs) = &**attrs else {
        panic!("attrs structure")
    };
    let Value::Array(list) = &attrs.fields()[2] else {
        panic!("attr array")
    };
    list.len()
}

/// #18: without the hint, preedit carries an empty attribute list.
#[test]
fn preedit_text_without_hint_has_no_attributes() {
    assert_eq!(preedit_attrs(&ibus_preedit_text("héllo w", false)), 0);
    assert_eq!(preedit_attrs(&ibus_preedit_text("héllo w", true)), 1);
}

fn focus_in(state: &Arc<EngineState>, path: &str, client: &str) {
    state.focus(FocusChange::In(Some(Context { path, client })));
}

/// #18: GNOME Shell's field and any unnamed field get no preedit hint
/// (safe default while `FocusInId` has not named `gnome-shell` yet);
/// named non-Shell fields do, and quirks never bleed across leases.
#[test]
fn preedit_hint_follows_the_focused_client() {
    let state = engine_state();
    let _lease = state.mint();
    assert!(
        !state.preedit_hint(),
        "unnamed/unknown client must take the safe no-attr path (#18)"
    );
    focus_in(&state, "/org/freedesktop/IBus/InputContext_2", "gtk3-im");
    assert!(state.preedit_hint());
    let _next = state.mint();
    state.focus(FocusChange::In(None));
    assert!(
        !state.preedit_hint(),
        "prior lease's client must not bleed into an unnamed lease"
    );
    focus_in(&state, "/org/freedesktop/IBus/InputContext_3", SHELL_CLIENT);
    assert!(!state.preedit_hint());
}

/// #73: only a lease bound to an XIM client splits commits; a later
/// unnamed or unfocused lease does not inherit XIM splitting (mutter#5087).
#[test]
fn commit_limit_follows_the_focused_client() {
    let state = engine_state();
    let _first = state.mint();
    assert_eq!(state.commit_limit(), None, "no field named yet");
    focus_in(&state, "/org/freedesktop/IBus/InputContext_2", XIM_CLIENT);
    assert_eq!(state.commit_limit(), Some(XIM_COMMIT_UNITS));
    focus_in(&state, "/org/freedesktop/IBus/InputContext_1", FAKE_CLIENT);
    assert_eq!(state.commit_limit(), None, "lost lease has no XIM limit");

    let _second = state.mint();
    state.focus(FocusChange::In(None));
    assert_eq!(
        state.commit_limit(),
        None,
        "prior XIM lease must not bleed into an unnamed lease"
    );
}

#[test]
fn commit_pieces_end_after_the_last_space_that_fits() {
    assert_eq!(commit_pieces("ab cd ef", 6), ["ab cd ", "ef"]);
    assert_eq!(commit_pieces("ab cd", 5), ["ab cd"], "fits whole");
    assert_eq!(commit_pieces("", 5), [""]);
}

#[test]
fn commit_pieces_cut_a_word_longer_than_the_limit() {
    assert_eq!(commit_pieces("abcdefg", 3), ["abc", "def", "g"]);
}

/// The limit counts UTF-16 units, as Windows does, and never splits a
/// character: `𝄞` is one character in two units.
#[test]
fn commit_pieces_count_utf16_units_whole_characters() {
    assert_eq!(commit_pieces("é𝄞x", 3), ["é𝄞", "x"]);
    assert_eq!(commit_pieces("ab𝄞", 3), ["ab", "𝄞"]);
}

/// A grapheme longer than the limit is cut between characters, and the first
/// piece takes as many as fit: a man, a joiner and a woman in a limit of 3
/// units are the man and the joiner, then the woman.
#[test]
fn commit_pieces_fill_a_piece_cut_out_of_a_long_grapheme() {
    let family = "\u{1f468}\u{200d}\u{1f469}";
    assert_eq!(commit_pieces(family, 3), ["\u{1f468}\u{200d}", "\u{1f469}"]);
}

/// Whatever text arrives, the pieces are exactly it, in order, and none is
/// longer than the limit in UTF-16 units.
#[test]
fn commit_pieces_lose_nothing_and_respect_the_limit_for_odd_text() {
    let samples = [
        "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd} \u{202e}abc\u{202c} \u{5e9}",
        "\u{1f1fa}\u{1f1f8}\u{1f1ec}\u{1f1e7}\u{1f1eb}\u{1f1f7}",
        "line\nline\r\nline\n\n",
        "   ",
        "\u{2003}\u{2003}x\u{2003}\u{2003}",
    ];
    for sample in samples {
        for limit in 2..=12 {
            let text = sample.repeat(6);
            let pieces = commit_pieces(&text, limit);
            assert_eq!(pieces.concat(), text, "{sample:?} at {limit}");
            for piece in &pieces {
                assert!(
                    piece.encode_utf16().count() <= limit,
                    "{piece:?} over {limit} in {sample:?}"
                );
            }
        }
    }
}

/// A character wider than the limit cannot be cut: it goes whole, and the
/// rest still follows. The walk never stands still.
#[test]
fn commit_pieces_always_make_progress() {
    assert_eq!(
        commit_pieces("\u{1d11e}\u{1d11e}", 1),
        ["\u{1d11e}", "\u{1d11e}"]
    );
    assert_eq!(commit_pieces("a\u{1d11e}b", 0), ["a", "\u{1d11e}", "b"]);
}

/// A commit that has to be cut keeps a combining mark, a joined emoji and a
/// flag with the character it belongs to when the text offers a place that
/// does not split them.
#[test]
fn commit_pieces_do_not_split_what_reads_as_one_character() {
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let text = format!("ab{family}");
    assert_eq!(commit_pieces(&text, 9), ["ab", family]);
    assert_eq!(commit_pieces("abe\u{301}", 3), ["ab", "e\u{301}"]);
}

fn engine(state: &Arc<EngineState>) -> EngineObject {
    EngineObject {
        state: Arc::clone(state),
    }
}

const FIELD: &str = "/org/freedesktop/IBus/InputContext_7";
const OTHER: &str = "/org/freedesktop/IBus/InputContext_8";
/// The daemon's own placeholder context, which it focuses after every
/// `FocusOut`. It is created before any application's, so it holds the
/// first path; the client string is what names it (traced against
/// ibus-daemon 1.5.34: every restore delivered
/// `FocusInId('/org/freedesktop/IBus/InputContext_1', 'fake')`).
const FAKE: &str = "/org/freedesktop/IBus/InputContext_1";

/// The two calls our own `SetGlobalEngine(prior)` delivers on release.
fn restore_focus_calls(engine: &EngineObject) {
    engine.focus_out();
    engine.focus_in_id(FAKE.into(), "fake".into());
}

/// The daemon delivers `FocusIn` *during* the `SetGlobalEngine` round trip
/// that triggers it, so `acquire` only starts waiting after the event has
/// already been dispatched. That must still count as focus received: with
/// the earlier `Notify::notify_waiters` this notification was dropped on
/// the floor (no task was parked yet), `focus_received` was false on every
/// acquire, and the content-type grace never ran.
#[tokio::test(start_paused = true)]
async fn focus_in_delivered_before_the_wait_starts_is_not_lost() {
    let state = engine_state();
    let lease = state.mint();

    // Happens inside `SetGlobalEngine`, before anyone awaits.
    engine(&state).focus_in_id(FIELD.into(), "app".into());

    let started = tokio::time::Instant::now();
    assert!(
        state.focus_arrived(lease).await,
        "FocusIn dispatched before the wait began must still be observed"
    );
    // Not just the right answer: focus already in hand must be seen at
    // once, or every utterance pays the whole grace before it starts.
    assert!(
        started.elapsed() < FOCUS_WAIT,
        "focus already in hand must not wait out FOCUS_WAIT"
    );
    assert!(state.holds(lease));
}

/// The flip side: with no `FocusIn` the wait times out rather than
/// reporting focus, so `acquire` keeps treating a silent context as the
/// ordinary-field case instead of claiming the grace period ran. The lease
/// never learned its context, so the next focus call of any kind ends it.
#[tokio::test(start_paused = true)]
async fn no_focus_in_times_out_and_any_later_focus_ends_the_lease() {
    let state = engine_state();
    let lease = state.mint();
    let started = tokio::time::Instant::now();
    assert!(!state.focus_arrived(lease).await);
    // Given up only after the whole grace, never early: a field the daemon
    // is slow to focus is still an ordinary field.
    assert!(
        started.elapsed() >= FOCUS_WAIT,
        "a silent context must be given the whole grace before giving up"
    );
    assert!(state.holds(lease));

    engine(&state).focus_in_id(FIELD.into(), "app".into());
    assert!(!state.holds(lease));
}

/// The daemon's first focus on a freshly activated engine arrives as plain
/// `FocusIn`, before it has read `ActiveSurroundingText`. The method has to
/// relay it: otherwise `acquire` waits out `FOCUS_WAIT` and treats a
/// focused ordinary field as a silent one.
#[tokio::test(start_paused = true)]
async fn a_plain_focus_in_is_relayed_by_the_engine_object() {
    let state = engine_state();
    let lease = state.mint();
    engine(&state).focus_in();

    let started = tokio::time::Instant::now();
    assert!(
        state.focus_arrived(lease).await,
        "a plain FocusIn is still focus"
    );
    assert!(started.elapsed() < FOCUS_WAIT);
    assert!(state.holds(lease));
}

/// The property *values*, not just their declarations: `FocusId` is what
/// makes ibus-daemon name the context in `FocusInId`/`FocusOutId`, and
/// `ActiveSurroundingText` is what makes it re-send that first focus as
/// `FocusInId`. The daemon discards error replies, so a wrong value here
/// costs the lease its context and fails silently.
#[tokio::test]
async fn the_engine_asks_the_daemon_to_identify_focus() {
    let engine = engine(&engine_state());
    assert!(
        engine.focus_id(),
        "FocusId=false leaves every focus unnamed"
    );
    assert!(
        engine.active_surrounding_text(),
        "ActiveSurroundingText=false leaves dictations unseparated"
    );
}

/// A stale `FocusIn` from the previous utterance must not satisfy the next
/// `acquire`: minting resets the binding before `SetGlobalEngine`.
#[tokio::test(start_paused = true)]
async fn focus_from_a_prior_session_does_not_carry_over() {
    let state = engine_state();
    let first = state.mint();
    engine(&state).focus_in_id(FIELD.into(), "app".into());
    assert!(state.focus_arrived(first).await);

    let next = state.mint();
    assert!(!state.focus_arrived(next).await);
}

#[tokio::test]
async fn refocusing_the_bound_context_keeps_the_lease() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FIELD.into(), "app".into());
    engine.focus_in_id(FIELD.into(), "app".into());
    assert!(state.holds(lease));
}

/// Focus reaching another context, the daemon's fake one included, means
/// it left ours; coming back does not restore the right to write.
#[tokio::test]
async fn focus_in_on_another_context_ends_the_lease() {
    for (path, client) in [(OTHER, "app"), (FAKE, "fake")] {
        let state = engine_state();
        let lease = state.mint();
        let engine = engine(&state);
        engine.focus_in_id(FIELD.into(), "app".into());
        engine.focus_in_id(path.into(), client.into());
        assert!(!state.holds(lease), "{client} took focus from the lease");

        engine.focus_in_id(FIELD.into(), "app".into());
        assert!(!state.holds(lease), "a lost lease stays lost");
    }
}

/// The first activation after ibus-daemon starts, by a key on X11: the
/// grab holds the fake context focused, and the daemon has not read
/// `FocusId` yet, so it focuses the engine with a plain `FocusIn`. ibus
/// 1.5.29 (noble) then names nothing until the key's release:
/// `FocusOutId(fake)`, `FocusInId(field)` (traced on Xubuntu noble).
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_that_leaves_before_any_write_binds_the_next_field() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in();
    assert!(state.focus_arrived(lease).await);

    engine.focus_out_id(FAKE.into());
    assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));
    engine.focus_in_id(FIELD.into(), APP.into());
    assert!(state.holds(lease));
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));

    // Bound to the field now: focus elsewhere ends it.
    engine.focus_out_id(FIELD.into());
    engine.focus_in_id(OTHER.into(), APP.into());
    assert!(!state.holds(lease));
}

/// ibus 1.5.34 re-sends the first focus as `FocusInId` once it has read
/// both properties, which names the fake context; the field comes at the
/// key's release.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_named_the_fake_context_waits_for_the_field() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in();
    engine.focus_in_id(FAKE.into(), "fake".into());
    assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));

    tokio::time::sleep(FOCUS_BLIP_GRACE.checked_sub(TICK).unwrap()).await;
    ungrab(&engine);
    assert!(state.holds(lease));
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));
}

/// While the lease waits for a field, the fake context passes, and a
/// focus the daemon still cannot name is the field's.
#[tokio::test(start_paused = true)]
async fn a_lease_waiting_after_an_unnamed_focus_skips_the_fake_context() {
    for named in [true, false] {
        let state = engine_state();
        let lease = state.mint();
        let engine = engine(&state);
        engine.focus_in();
        engine.focus_out();
        engine.focus_in_id(FAKE.into(), "fake".into());
        engine.focus_out_id(FAKE.into());
        if named {
            engine.focus_in_id(FIELD.into(), APP.into());
        } else {
            engine.focus_in();
        }
        assert!(state.holds(lease), "named: {named}");
        assert_eq!(standing_now(&state, lease), Some(Standing::Held));
    }
}

/// The wait for the field is bounded like a key grab's.
#[tokio::test(start_paused = true)]
async fn no_field_after_an_unnamed_focus_left_is_a_loss() {
    for named_fake in [false, true] {
        let state = engine_state();
        let lease = state.mint();
        let engine = engine(&state);
        engine.focus_in();
        if named_fake {
            engine.focus_in_id(FAKE.into(), "fake".into());
        } else {
            engine.focus_out_id(FAKE.into());
        }
        tokio::time::sleep(FOCUS_BLIP_GRACE + TICK).await;
        assert!(!state.holds(lease), "named fake: {named_fake}");
        engine.focus_in_id(FIELD.into(), APP.into());
        assert!(!state.holds(lease), "a lost lease stays lost");
    }
}

/// The first activation after ibus-daemon starts, with focus on a window
/// that has no input context (an X11 app without an `IBus` module): the
/// plain `FocusIn` turns out to be the fake context and no field follows.
/// That is no field, as the fake context focused by name is, not focus
/// that moved on.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_that_was_the_fake_context_is_no_field() {
    for named_fake in [true, false] {
        let state = engine_state();
        let lease = state.mint();
        let engine = engine(&state);
        engine.focus_in();
        if named_fake {
            engine.focus_in_id(FAKE.into(), "fake".into());
        } else {
            engine.focus_out_id(FAKE.into());
        }
        let started = tokio::time::Instant::now();
        state.left_settled(lease).await;
        let waited = started.elapsed();
        assert!(
            FOCUS_BLIP_GRACE <= waited && waited <= FOCUS_BLIP_GRACE + TICK,
            "named fake: {named_fake}: {waited:?}"
        );
        assert!(state.on_fake(lease), "named fake: {named_fake}");
    }
}

/// A field that takes focus within the grace binds the lease at once.
#[tokio::test(start_paused = true)]
async fn a_field_after_an_unnamed_fake_focus_settles_the_wait() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in();
    engine.focus_in_id(FAKE.into(), "fake".into());
    let settled = tokio::spawn({
        let state = Arc::clone(&state);
        async move { state.left_settled(lease).await }
    });
    tokio::time::sleep(FOCUS_BLIP_GRACE / 2).await;
    engine.focus_in_id(FIELD.into(), APP.into());
    tokio::time::sleep(TICK).await;
    assert!(
        settled.is_finished(),
        "the field's focus did not end the wait"
    );
    assert!(state.holds(lease));
    assert!(!state.on_fake(lease));
}

/// Focus moving to another field is a loss, not a missing field.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_lost_to_another_field_is_not_on_fake() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    engine.focus_in();
    engine.focus_in_id(OTHER.into(), APP.into());
    engine.focus_in_id(FIELD.into(), APP.into());
    assert!(!state.holds(lease));
    assert!(!state.on_fake(lease));
}

/// Once something was written, the unnamed focus was a field: focus
/// leaving it with no activation, or turning out to be the fake context,
/// ends the lease.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_written_to_does_not_move() {
    for named_fake in [false, true] {
        let state = engine_state();
        let lease = state.mint();
        let engine = engine(&state);
        engine.focus_in();
        state.wrote(lease);
        if named_fake {
            engine.focus_in_id(FAKE.into(), "fake".into());
        } else {
            engine.focus_out_id(FIELD.into());
            engine.focus_in_id(OTHER.into(), APP.into());
        }
        assert!(!state.holds(lease), "named fake: {named_fake}");
    }
}

/// With no activation around it, once the window is over.
#[tokio::test(start_paused = true)]
async fn focus_out_of_the_bound_context_ends_the_lease() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FIELD.into(), "app".into());
    engine.focus_out_id(FIELD.into());
    tokio::time::sleep(ACTIVATION_WINDOW + TICK).await;
    assert!(!state.holds(lease));
}

/// A `FocusOut` before any focus arrived is never the user's: the daemon
/// handles a focus change it sees before our engine is attached without
/// telling the engine at all, and delivers no `FocusOut` during our own
/// `SetGlobalEngine(myna-stt)` (traced, ibus 1.5.34). What does arrive
/// there is the previous release's restore, so the pending lease ignores
/// it and still binds the focus it is waiting for.
#[tokio::test(start_paused = true)]
async fn focus_out_while_pending_is_our_own_restore_and_is_ignored() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_out();
    assert!(state.holds(lease), "a pending lease survives it");

    engine.focus_in_id(FIELD.into(), "app".into());
    assert!(state.holds(lease), "the real focus still binds the lease");
    // Plain `FocusOut`, which is what the daemon sends our engine: the
    // identified form has its own case below.
    engine.focus_out();
    tokio::time::sleep(ACTIVATION_WINDOW + TICK).await;
    assert!(
        !state.holds(lease),
        "once focused, a FocusOut ends the lease"
    );
}

/// Both halves of the restore, dispatched *after* the next press minted
/// its lease - nothing orders the object server's dispatch against
/// `mint`. Neither may be taken for this lease's own focus: the
/// `FocusOut` would report a focus loss on a good press, and binding the
/// fake context would kill the lease at the daemon's next call.
#[tokio::test]
async fn a_restore_dispatched_after_the_next_mint_leaves_that_lease_alone() {
    let state = engine_state();
    let engine = engine(&state);
    let first = state.mint();
    engine.focus_in_id(FIELD.into(), "app".into());
    state.retire(first);

    let next = state.mint();
    restore_focus_calls(&engine);
    assert!(
        state.holds(next),
        "our own restore must not end a fresh lease"
    );

    engine.focus_in_id(OTHER.into(), "app".into());
    engine.focus_in_id(OTHER.into(), "app".into());
    assert!(
        state.holds(next),
        "the lease must have bound the real context, not the fake one"
    );
}

/// ibus-daemon reads `FocusId` asynchronously the first time it activates
/// an engine name: that focus arrives plain, then again as `FocusInId`
/// with no `FocusOut` between. The resend names the context once.
#[tokio::test]
async fn plain_focus_in_is_named_by_the_daemons_resend() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in();
    engine.focus_in_id(FIELD.into(), "app".into());
    assert!(state.holds(lease));

    engine.focus_in_id(OTHER.into(), "app".into());
    assert!(!state.holds(lease));
}

/// A field focused unnamed and written to, stopped by key on X11: by then
/// the daemon names contexts, so the grab's `FocusOutId` names the field,
/// and the blip around the activation is ridden out as for a named one.
#[tokio::test(start_paused = true)]
async fn a_blip_on_an_unnamed_field_written_to_is_ridden_out() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in();
    state.wrote(lease);

    grab(&engine);
    state.activated(Some(lease));
    tokio::time::sleep(EDGE_AFTER).await;
    engine.focus_out_id(FAKE.into());
    engine.focus_in_id(FIELD.into(), APP.into());
    tokio::time::sleep(FOCUS_BLIP_GRACE).await;
    assert!(state.holds(lease));
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));
}

/// A second plain focus is a focus change the daemon could not name, as
/// is a plain `FocusOut` once something was written (unwritten, it may be
/// the fake context's: see the unnamed focus cases above).
#[tokio::test]
async fn plain_focus_calls_after_the_first_end_the_lease() {
    for (second, wrote) in [
        (FocusChange::In(None), false),
        (FocusChange::Out(None), true),
    ] {
        let state = engine_state();
        let lease = state.mint();
        state.focus(FocusChange::In(None));
        if wrote {
            state.wrote(lease);
        }
        state.focus(second);
        assert!(!state.holds(lease), "{second:?}");
    }
}

#[tokio::test]
async fn a_newer_lease_ends_the_older() {
    let state = engine_state();
    let older = state.mint();
    engine(&state).focus_in_id(FIELD.into(), "app".into());
    let newer = state.mint();
    assert!(!state.holds(older));
    assert!(state.holds(newer));
}

/// Release retires its lease before restoring the prior engine, whose
/// switch focuses our engine out and then focuses its fake context in;
/// neither call may reach the lease the next acquire mints.
#[tokio::test]
async fn restore_does_not_trip_a_live_lease() {
    let state = engine_state();
    let engine = engine(&state);
    let first = state.mint();
    engine.focus_in_id(FIELD.into(), "app".into());
    state.retire(first);
    restore_focus_calls(&engine);
    let next = state.mint();
    assert!(state.holds(next));
}

/// Release has to know why a lease ended: only a superseded target leaves
/// the engine to the target that displaced it.
#[tokio::test(start_paused = true)]
async fn retire_says_whether_the_lease_was_held_lost_or_superseded() {
    let state = engine_state();
    let engine = engine(&state);

    let held = state.mint();
    engine.focus_in_id(FIELD.into(), "app".into());
    assert_eq!(state.retire(held), Retired::Held);

    let lost = state.mint();
    engine.focus_in_id(FIELD.into(), "app".into());
    engine.focus_out_id(FIELD.into());
    tokio::time::sleep(ACTIVATION_WINDOW + TICK).await;
    assert_eq!(state.retire(lost), Retired::Lost);

    let older = state.mint();
    let newer = state.mint();
    assert_eq!(state.retire(older), Retired::Superseded);
    assert!(
        state.holds(newer),
        "retiring a superseded lease must not end the live one"
    );
}

#[test]
fn only_a_superseded_target_leaves_the_engine_to_its_successor() {
    assert!(Retired::Held.restores());
    assert!(
        Retired::Lost.restores(),
        "focus left, but this target still displaced the engine"
    );
    assert!(!Retired::Superseded.restores());
}

const USER_ENGINE: &str = "xkb:us::eng";

/// The user's input method is displaced once per connection, not once per
/// utterance: the activation that supersedes a live lease reads `myna-stt`
/// from `GetGlobalEngine`, and recording that would lose the user's engine
/// for the rest of the session.
#[test]
fn a_superseding_activation_keeps_what_the_first_one_displaced() {
    let state = engine_state();
    state.displace(Some(USER_ENGINE.into()));
    state.displace(Some(ENGINE_NAME.into()));
    assert_eq!(
        state.reclaim(Retired::Held).as_deref(),
        Some(USER_ENGINE),
        "the second activation recorded our own engine over the user's"
    );
}

/// Restoring `myna-stt` restores nothing, so no path may record it, nor
/// the empty name a daemon with no global engine answers with.
#[test]
fn our_own_engine_is_never_recorded_as_something_to_restore() {
    for current in [Some(ENGINE_NAME.to_owned()), Some(String::new()), None] {
        let state = engine_state();
        state.displace(current.clone());
        assert_eq!(state.reclaim(Retired::Held), None, "{current:?}");
    }
}

/// One displacement, one restore: the release that hands the engine back
/// consumes the record, so a later release does not switch again.
#[test]
fn the_restoring_release_consumes_the_displaced_engine_once() {
    let state = engine_state();
    state.displace(Some(USER_ENGINE.into()));
    assert_eq!(state.reclaim(Retired::Lost).as_deref(), Some(USER_ENGINE));
    assert_eq!(state.reclaim(Retired::Held), None);
}

/// A superseded release restores nothing and keeps the record for the live
/// target, which is the one still writing into the user's field.
#[test]
fn a_superseded_release_leaves_the_displaced_engine_for_the_live_target() {
    let state = engine_state();
    state.displace(Some(USER_ENGINE.into()));
    assert_eq!(state.reclaim(Retired::Superseded), None);
    assert_eq!(state.reclaim(Retired::Held).as_deref(), Some(USER_ENGINE));
}

/// Another engine found global ends the lease at once, reports the loss,
/// and leaves no restore to undo the user's choice with.
#[tokio::test]
async fn an_engine_taken_ends_the_lease_and_its_restore() {
    let state = engine_state();
    let lease = state.mint();
    state.displace(Some(USER_ENGINE.into()));
    let mut loss = state.loss(lease);
    state.taken(lease);
    assert!(!state.holds(lease));
    assert_eq!(loss.next().now_or_never(), Some(Some(FocusEvent::FocusOut)));
    assert_eq!(state.reclaim(state.retire(lease)), None);
}

/// Found by a superseded target, it still cancels the restore: the
/// engine is no longer the live target's either.
#[test]
fn an_engine_taken_from_a_superseded_lease_cancels_the_restore() {
    let state = engine_state();
    let old = state.mint();
    state.displace(Some(USER_ENGINE.into()));
    let live = state.mint();
    state.taken(old);
    assert!(
        state.holds(live),
        "the live lease learns of it at its own check"
    );
    assert_eq!(state.reclaim(state.retire(live)), None);
}

/// An engine made global over the first switch is claimed back once;
/// one that takes it again wins. A failed switch is retried only when
/// another engine became global since.
#[test]
fn an_acquire_claims_the_engine_back_once() {
    const SHELL: Option<&str> = Some(USER_ENGINE);
    let fresh = Switched::Failed { before: None };
    let same = Switched::Failed { before: SHELL };
    assert!(
        reclaims(1, Switched::Answered, SHELL),
        "taken over the switch"
    );
    assert!(
        !reclaims(2, Switched::Answered, SHELL),
        "taken over the claim back"
    );
    assert!(
        !reclaims(1, Switched::Answered, None),
        "no engine named is no taker"
    );
    assert!(!reclaims(1, Switched::Answered, Some(ENGINE_NAME)));
    assert!(!reclaims(1, Switched::Answered, Some("")));
    assert!(
        reclaims(1, fresh, SHELL),
        "cancelled for the Shell's switch"
    );
    assert!(!reclaims(1, same, SHELL), "failed with nothing taken");
    assert!(!reclaims(2, fresh, SHELL));
}

#[tokio::test(start_paused = true)]
async fn switched_since_polls_until_the_taker_lands_or_times_out() {
    let mut answers = Vec::from([None, None, Some(USER_ENGINE.to_owned())]).into_iter();
    let started = tokio::time::Instant::now();
    let landed = switched_since(None, || std::future::ready(answers.next().flatten())).await;
    assert_eq!(landed.as_deref(), Some(USER_ENGINE));
    assert_eq!(started.elapsed(), SWITCH_POLL * 2);

    let started = tokio::time::Instant::now();
    let unchanged = switched_since(Some(USER_ENGINE), || {
        std::future::ready(Some(USER_ENGINE.into()))
    })
    .await;
    assert_eq!(unchanged.as_deref(), Some(USER_ENGINE));
    assert!(started.elapsed() >= FOCUS_WAIT);
}

const APP: &str = "gtk4-im:mousepad";
/// When the key's command reaches the daemon after its grab's `FocusOut`.
const EDGE_AFTER: Duration = Duration::from_millis(20);
const TICK: Duration = Duration::from_millis(1);

/// A lease focused on `FIELD`.
fn focused() -> (Arc<EngineState>, EngineObject, u64) {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FIELD.into(), APP.into());
    (state, engine, lease)
}

/// The field out, then the daemon's fake context in (traced, 1.5.34).
fn grab(engine: &EngineObject) {
    engine.focus_out_id(FIELD.into());
    engine.focus_in_id(FAKE.into(), "fake".into());
}

/// The fake context out, the field in: the key's release.
fn ungrab(engine: &EngineObject) {
    engine.focus_out_id(FAKE.into());
    engine.focus_in_id(FIELD.into(), APP.into());
}

fn standing_now(state: &EngineState, lease: u64) -> Option<Standing> {
    state.lease.borrow().standing(lease)
}

/// How often a held key repeats on Xubuntu.
const REPEAT: Duration = Duration::from_millis(50);

/// A key held for longer than the grace repeats its activation all the
/// while, and the blip lasts as long.
#[tokio::test(start_paused = true)]
async fn repeats_keep_a_blip_open_past_the_grace() {
    let (state, engine, lease) = focused();
    grab(&engine);
    state.activated(Some(lease));
    let held = tokio::time::Instant::now();
    while held.elapsed() < 3 * FOCUS_BLIP_GRACE {
        tokio::time::sleep(REPEAT).await;
        assert!(
            state.holds(lease),
            "lost {:?} into the hold",
            held.elapsed()
        );
        state.activated(Some(lease));
    }
    ungrab(&engine);
    assert!(state.holds(lease));
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));
}

/// Once the repeats stop, focus has the grace from the last one.
#[tokio::test(start_paused = true)]
async fn a_blip_ends_a_grace_after_the_last_repeat() {
    let (state, engine, lease) = focused();
    grab(&engine);
    state.activated(Some(lease));
    for _ in 0..30 {
        tokio::time::sleep(REPEAT).await;
        state.activated(Some(lease));
    }
    tokio::time::sleep(FOCUS_BLIP_GRACE.checked_sub(TICK).unwrap()).await;
    assert!(
        state.holds(lease),
        "ended before the grace from the last repeat"
    );
    tokio::time::sleep(2 * TICK).await;
    assert!(
        !state.holds(lease),
        "outlived the grace from the last repeat"
    );
}

/// The Toggle reaches the daemon after the grab's `FocusOut`, and the key
/// may be released before or after it.
#[tokio::test(start_paused = true)]
async fn a_blip_around_an_activation_keeps_the_lease() {
    for released_first in [false, true] {
        let (state, engine, lease) = focused();
        let mut loss = state.loss(lease);
        grab(&engine);
        tokio::time::sleep(EDGE_AFTER).await;
        if released_first {
            ungrab(&engine);
            assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));
            state.activated(Some(lease));
        } else {
            state.activated(Some(lease));
            assert_eq!(standing_now(&state, lease), None, "writes wait");
            ungrab(&engine);
        }
        assert_eq!(standing_now(&state, lease), Some(Standing::Held));
        tokio::time::sleep(FOCUS_BLIP_GRACE * 2).await;
        assert!(state.holds(lease), "released first: {released_first}");
        assert!(loss.next().now_or_never().is_none(), "a blip was reported");
    }
}

/// An activation just before the `FocusOut` counts as well.
#[tokio::test(start_paused = true)]
async fn an_activation_just_before_the_focus_out_counts() {
    let (state, engine, lease) = focused();
    state.activated(Some(lease));
    tokio::time::sleep(ACTIVATION_WINDOW.checked_sub(TICK).unwrap()).await;
    grab(&engine);
    ungrab(&engine);
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));

    tokio::time::sleep(ACTIVATION_WINDOW + TICK).await;
    grab(&engine);
    assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));
}

/// Without an activation the blip may be an application moving focus
/// between fields that share one context: a loss once the window is over.
#[tokio::test(start_paused = true)]
async fn a_blip_without_an_activation_is_a_loss_when_the_window_ends() {
    let (state, engine, lease) = focused();
    grab(&engine);
    ungrab(&engine);
    tokio::time::sleep(ACTIVATION_WINDOW.checked_sub(TICK).unwrap()).await;
    assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));
    tokio::time::sleep(TICK * 2).await;
    assert!(!state.holds(lease));

    state.activated(Some(lease));
    assert!(!state.holds(lease), "a late activation revived it");
}

#[tokio::test(start_paused = true)]
async fn focus_away_past_the_grace_ends_the_lease_even_after_an_activation() {
    let (state, engine, lease) = focused();
    grab(&engine);
    state.activated(Some(lease));
    tokio::time::sleep(FOCUS_BLIP_GRACE.checked_sub(TICK).unwrap()).await;
    assert!(state.holds(lease), "ended before the grace ran out");
    tokio::time::sleep(TICK * 2).await;
    assert!(!state.holds(lease));

    ungrab(&engine);
    assert!(!state.holds(lease), "focus back too late revived it");
}

#[tokio::test(start_paused = true)]
async fn focus_arriving_anywhere_else_during_a_blip_ends_the_lease() {
    let others = [
        FocusChange::In(Some(Context {
            path: OTHER,
            client: APP,
        })),
        FocusChange::In(None),
    ];
    for activated in [false, true] {
        for other in others {
            let (state, engine, lease) = focused();
            grab(&engine);
            if activated {
                state.activated(Some(lease));
            }
            state.focus(other);
            assert!(!state.holds(lease), "{other:?}, activated: {activated}");
        }
    }
}

/// Focus out again before the activation: it is not back any more.
#[tokio::test(start_paused = true)]
async fn focus_out_again_before_the_activation_is_still_away() {
    let (state, engine, lease) = focused();
    grab(&engine);
    ungrab(&engine);
    grab(&engine);
    state.activated(Some(lease));
    assert_eq!(standing_now(&state, lease), None, "writes wait");
    ungrab(&engine);
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));
}

/// The grace of an earlier blip must not cut a later one short.
#[tokio::test(start_paused = true)]
async fn a_grace_ends_only_its_own_blip() {
    let (state, engine, lease) = focused();
    let half = FOCUS_BLIP_GRACE / 2;
    grab(&engine);
    state.activated(Some(lease));
    tokio::time::sleep(half).await;
    ungrab(&engine);
    grab(&engine);
    state.activated(Some(lease));
    tokio::time::sleep(half + TICK).await;
    assert!(
        state.holds(lease),
        "the first blip's grace ended the second"
    );
    tokio::time::sleep(half).await;
    assert!(!state.holds(lease));
}

#[tokio::test(start_paused = true)]
async fn writes_hold_until_the_activation_then_wait_until_focus_is_back() {
    for back in [true, false] {
        let (state, engine, lease) = focused();
        grab(&engine);
        assert_eq!(
            state.standing(lease, false).now_or_never(),
            Some(Standing::Unsure),
            "an unsure write must not wait: the loop has the Toggle to read"
        );
        assert!(state.standing(lease, true).now_or_never().is_none());
        state.activated(Some(lease));
        let waiting = tokio::spawn({
            let state = Arc::clone(&state);
            async move { state.standing(lease, false).await }
        });
        tokio::time::sleep(FOCUS_BLIP_GRACE / 2).await;
        assert!(!waiting.is_finished(), "a write went out during the blip");
        if back {
            ungrab(&engine);
        }
        tokio::time::sleep(FOCUS_BLIP_GRACE).await;
        let expected = if back { Standing::Held } else { Standing::Lost };
        assert_eq!(waiting.await.unwrap(), expected);
    }
    let (state, _engine, lease) = focused();
    assert_eq!(
        state.standing(lease, true).now_or_never(),
        Some(Standing::Held)
    );
}

/// A superseded target's write is refused at once, whatever the newer
/// lease is waiting out.
#[tokio::test(start_paused = true)]
async fn a_superseded_lease_never_waits_on_the_newer_ones_blip() {
    let (state, engine, older) = focused();
    let newer = state.mint();
    engine.focus_in_id(FIELD.into(), APP.into());
    grab(&engine);
    state.activated(Some(older));
    assert_eq!(
        state.standing(older, true).now_or_never(),
        Some(Standing::Lost)
    );
    assert_eq!(standing_now(&state, newer), Some(Standing::Unsure));
}

#[tokio::test(start_paused = true)]
async fn surrounding_text_from_elsewhere_during_a_blip_is_ignored() {
    let (state, engine, lease) = focused();
    state.surrounding(Some('a'));
    grab(&engine);
    state.surrounding(Some('z'));
    state.activated(Some(lease));
    ungrab(&engine);
    assert_eq!(state.before_cursor(lease), Some('a'));
}

/// Starting by key: the grab has moved focus to the daemon's fake context
/// when the engine is switched, and the field gets it back only when the
/// key is released, which may be past `FOCUS_WAIT`.
#[tokio::test(start_paused = true)]
async fn a_start_key_held_past_the_focus_wait_still_binds_the_field() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    let arrived = tokio::spawn({
        let state = Arc::clone(&state);
        async move { state.focus_arrived(lease).await }
    });
    tokio::time::sleep(FOCUS_WAIT + Duration::from_millis(100)).await;
    ungrab(&engine);
    assert!(arrived.await.unwrap(), "the field's focus was missed");
    assert!(state.holds(lease));
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));
}

/// Releasing the start key just before `FOCUS_WAIT` sends `FocusOutId(fake)`
/// ahead of `FOCUS_WAIT` and `FocusInId(field)` ~6 ms later (past
/// `FOCUS_WAIT`). That transition is the field arriving, not `Unfocused`.
#[tokio::test(start_paused = true)]
async fn a_start_key_released_just_before_the_focus_wait_still_binds_the_field() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    let arrived = tokio::spawn({
        let state = Arc::clone(&state);
        async move { state.focus_arrived(lease).await }
    });
    tokio::time::sleep(FOCUS_WAIT.checked_sub(Duration::from_millis(3)).unwrap()).await;
    engine.focus_out_id(FAKE.into());
    tokio::time::sleep(Duration::from_millis(6)).await;
    engine.focus_in_id(FIELD.into(), APP.into());
    assert!(arrived.await.unwrap(), "ungrab in flight became Unfocused");
    assert!(state.holds(lease), "the field's own FocusInId killed it");
}

/// Start-key repeats during `acquire` keep the grab wait open, and are
/// consumed once the field binds: an unactivated focus hop right after
/// acquiring is still a focus loss.
#[tokio::test(start_paused = true)]
async fn start_key_repeats_do_not_excuse_a_focus_move_after_acquiring() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    activation_for(&state).signal();
    ungrab(&engine);
    assert!(state.holds(lease));

    tokio::time::sleep(Duration::from_millis(50)).await;
    grab(&engine);
    ungrab(&engine);
    tokio::time::sleep(ACTIVATION_WINDOW + TICK).await;
    assert!(
        !state.holds(lease),
        "start-key activation excused a post-acquire focus hop"
    );
}

/// A start key held for longer than the grace: its repeats, signalled
/// through the injector while it acquires, keep the wait for the field
/// open until the key is released.
#[tokio::test(start_paused = true)]
async fn repeats_keep_an_acquire_waiting_for_the_field() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    let arrived = tokio::spawn({
        let state = Arc::clone(&state);
        async move { state.focus_arrived(lease).await }
    });
    let activation = activation_for(&state);
    let held = tokio::time::Instant::now();
    while held.elapsed() < 3 * FOCUS_BLIP_GRACE {
        tokio::time::sleep(REPEAT).await;
        activation.signal();
    }
    ungrab(&engine);
    assert!(
        arrived.await.unwrap(),
        "the wait ended while the key was held"
    );
    assert!(state.holds(lease));
}

/// Once the repeats stop, the field has the grace from the last one.
#[tokio::test(start_paused = true)]
async fn an_acquire_waits_a_grace_after_the_last_repeat() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    let started = tokio::time::Instant::now();
    let arrived = tokio::spawn({
        let state = Arc::clone(&state);
        async move { state.focus_arrived(lease).await }
    });
    let activation = activation_for(&state);
    for _ in 0..30 {
        tokio::time::sleep(REPEAT).await;
        activation.signal();
    }
    let last = tokio::time::Instant::now();
    assert!(!arrived.await.unwrap());
    let waited = started.elapsed();
    let expected = last - started + FOCUS_BLIP_GRACE;
    assert!(
        expected <= waited && waited <= expected + TICK,
        "{waited:?}"
    );
}

/// Shape 1 of the held-key start on X11: the key's grab keeps the fake context
/// focused and the daemon names nothing, so the focus is unnamed. Text written
/// then goes to the fake context, and the field that comes back at the key's
/// release is no longer the lease's. While the key's activations come, an
/// unnamed focus is not written to; it binds the field at the release.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_under_a_held_key_is_not_written_to() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    let activation = activation_for(&state);
    activation.signal();
    engine.focus_in();
    assert!(state.focus_arrived(lease).await);
    assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));

    for _ in 0..30 {
        tokio::time::sleep(REPEAT).await;
        activation.signal();
        assert_eq!(standing_now(&state, lease), Some(Standing::Unsure));
    }
    ungrab(&engine);
    assert!(state.holds(lease), "the field's return ended the lease");
    assert_eq!(standing_now(&state, lease), Some(Standing::Held));
}

/// The grab ends by itself when no key is held: nothing then says so, and a
/// write that waits for it must not wait for a focus call that never comes.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_is_written_to_once_the_key_is_let_go() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    activation_for(&state).signal();
    engine.focus_in();
    assert!(state.focus_arrived(lease).await);
    let started = tokio::time::Instant::now();
    assert_eq!(state.standing(lease, true).await, Standing::Held);
    let waited = started.elapsed();
    assert!(
        ACTIVATION_WINDOW <= waited && waited <= ACTIVATION_WINDOW + TICK,
        "{waited:?}"
    );
}

/// A key never released, or a desktop with no field focused: the fake
/// context keeps focus, which is no field to dictate into.
#[tokio::test(start_paused = true)]
async fn focus_left_on_the_fake_context_is_no_field() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FAKE.into(), "fake".into());
    let started = tokio::time::Instant::now();
    assert!(!state.focus_arrived(lease).await);
    let waited = started.elapsed();
    assert!(FOCUS_BLIP_GRACE <= waited && waited <= FOCUS_BLIP_GRACE + TICK);
    assert!(state.on_fake(lease));

    // Focus gone from the fake context again: the usual wait.
    let next = state.mint();
    engine.focus_in_id(FAKE.into(), "fake".into());
    engine.focus_out();
    let started = tokio::time::Instant::now();
    assert!(!state.focus_arrived(next).await);
    assert!(started.elapsed() < FOCUS_BLIP_GRACE);
    assert!(!state.on_fake(next));
}

/// No timer to end a blip, so none is begun.
#[test]
fn without_a_runtime_focus_leaving_is_a_loss_at_once() {
    let state = engine_state();
    let lease = state.mint();
    let field = Context {
        path: FIELD,
        client: APP,
    };
    state.focus(FocusChange::In(Some(field)));
    state.activated(Some(lease));
    state.focus(FocusChange::Out(None));
    assert!(!state.holds(lease));
}

/// A focus stream taken after the loss still reports it.
#[tokio::test]
async fn loss_is_reported_to_a_stream_taken_afterwards() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in_id(FIELD.into(), "app".into());
    let mut live = state.loss(lease);
    assert!(FutureExt::now_or_never(live.next()).is_none());

    engine.focus_out_id(FIELD.into());
    let mut late = state.loss(lease);
    assert_eq!(late.next().await, Some(FocusEvent::FocusOut));
    assert_eq!(live.next().await, Some(FocusEvent::FocusOut));
}

/// A field that was only passed through leaves no content type behind: the
/// next field is judged by its own, never by a password field's.
#[tokio::test(start_paused = true)]
async fn an_unnamed_focus_that_leaves_forgets_its_content_type() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.focus_in();
    assert!(state.focus_arrived(lease).await);
    let secure = ContentType {
        purpose: PURPOSE_PASSWORD,
        hints: 0,
    };
    state.set_content_type(secure);
    assert!(state.content_type().is_secure());

    engine.focus_out_id(FAKE.into());
    assert_eq!(state.content_type(), ContentType::default());
}

/// The input method going away ends whichever lease is current, and a
/// stream that was already waiting says so.
#[tokio::test(start_paused = true)]
async fn losing_the_input_method_ends_the_current_lease_and_tells_its_stream() {
    let state = engine_state();
    let lease = state.mint();
    engine(&state).focus_in_id(FIELD.into(), "app".into());
    let mut live = state.loss(lease);
    assert!(FutureExt::now_or_never(live.next()).is_none());

    state.lose_any();
    assert!(!state.holds(lease));
    assert_eq!(live.next().await, Some(FocusEvent::FocusOut));
    assert_eq!(state.before_cursor(lease), None);
}

/// I5/FR-021: which content types `acquire`, `commit` and `set_preedit`
/// refuse.
#[test]
fn a_terminal_is_given_a_line_break_only_when_the_user_allows_it() {
    let ct = |purpose| ContentType { purpose, hints: 0 };
    let breaks = |chat, terminal| Breaks { chat, terminal };
    assert_eq!(
        ct(10).fold("ls\n\nrm\t-r\r", Breaks::default()),
        "ls  rm -r "
    );
    assert_eq!(
        ct(10).fold("ls\n\nrm\t-r\r", breaks(false, false)),
        "ls  rm -r "
    );
    assert_eq!(
        ct(10).fold("ls\n\nrm\t-r\r", breaks(true, true)),
        "ls\n\nrm -r "
    );
    assert_eq!(ct(10).fold("ls -l", breaks(false, true)), "ls -l");
    assert_eq!(ct(1).fold("Hi\n\nthere", Breaks::default()), "Hi  there");
    assert_eq!(ct(0).fold("Hi\n\nthere", Breaks::default()), "Hi\n\nthere");
}

/// Text with no line break in it goes through untouched, borrowed and not
/// copied, in a single-line field and in a chat field with breaks off.
#[test]
fn text_without_a_line_break_is_not_copied_by_the_fold() {
    let off = Breaks {
        chat: false,
        terminal: false,
    };
    let single_line = ContentType {
        purpose: 1,
        hints: 0,
    };
    for content in [single_line, ContentType::default()] {
        assert!(matches!(
            content.fold("no breaks here", off),
            std::borrow::Cow::Borrowed("no breaks here")
        ));
    }
}

/// A dictated line break is one break, whichever way it is spelled.
#[test]
fn a_line_break_folds_to_one_space_however_it_is_spelled() {
    let chat = ContentType::default();
    let off = Breaks {
        chat: false,
        terminal: false,
    };
    for text in [
        "a\r\nb",
        "a\nb",
        "a\rb",
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{85}b",
    ] {
        assert_eq!(chat.fold(text, off), "a b", "chat {text:?}");
    }
    let terminal = ContentType {
        purpose: 10,
        hints: 0,
    };
    for text in ["a\r\nb", "a\u{2028}b", "a\u{2029}b", "a\u{85}b"] {
        assert_eq!(
            terminal.fold(text, Breaks::default()),
            "a b",
            "terminal {text:?}"
        );
    }
}

/// A line break never goes into a single-line field: a space in a name or a
/// number, nothing in a URL or an email, which hold no space. GTK reports a
/// `GtkEntry` and a `GtkTextView` as free-form alike, so free-form is not
/// single-line; the purposes below name one.
#[test]
fn a_single_line_field_never_takes_a_line_break() {
    let ct = |purpose| ContentType { purpose, hints: 0 };
    let on = Breaks {
        chat: true,
        terminal: true,
    };
    for purpose in [1, 2, 3, 4, 7] {
        assert_eq!(
            ct(purpose).fold("a\r\nb\nc", on),
            "a b c",
            "purpose {purpose}"
        );
    }
    for purpose in [5, 6] {
        assert_eq!(
            ct(purpose).fold("a\r\nb\nc", on),
            "abc",
            "purpose {purpose}"
        );
    }
    assert_eq!(ct(0).fold("a\nb", on), "a\nb", "free-form stays");
}

/// A terminal that allows breaks keeps `\n`, and a CRLF is one of them; the
/// other spellings are not Enter there and become a space.
#[test]
fn a_terminal_that_allows_breaks_keeps_one_newline_per_crlf() {
    let terminal = ContentType {
        purpose: 10,
        hints: 0,
    };
    let on = Breaks {
        chat: false,
        terminal: true,
    };
    assert_eq!(terminal.fold("a\r\nb\nc", on), "a\nb\nc");
    for text in ["a\rb", "a\u{2028}b", "a\u{2029}b", "a\u{85}b"] {
        assert_eq!(terminal.fold(text, on), "a b", "{text:?}");
    }
}

#[test]
fn chat_fields_keep_command_breaks_by_default_and_fold_when_disabled() {
    let chat = ContentType::default(); // IBus FREE_FORM = 0, no MULTILINE
    let document = ContentType {
        purpose: 0,
        hints: 1 << 14, // IBus MULTILINE
    };
    assert!(chat.chat_like());
    assert!(!document.chat_like());
    let alpha = ContentType {
        purpose: 1,
        hints: 0,
    }; // IBus ALPHA
    assert!(!alpha.chat_like());
    for answer in ["\n", "\n\n", "Hello\n\nthere", "Hello\r\nthere"] {
        let (off, on) = (
            Breaks {
                chat: false,
                terminal: false,
            },
            Breaks {
                chat: true,
                terminal: false,
            },
        );
        let single = answer.replace("\r\n", "\n");
        assert_eq!(chat.fold(answer, off), single.replace(['\n', '\r'], " "));
        assert_eq!(chat.fold(answer, on), answer);
        let schema = myna_settings::settings::Settings::default();
        assert_eq!(
            Breaks::default(),
            Breaks {
                chat: schema.chat_newlines,
                terminal: false
            }
        );
        assert_eq!(chat.fold(answer, Breaks::default()), answer);
        assert_eq!(document.fold(answer, off), answer);
        assert_eq!(
            ContentType {
                purpose: 10,
                hints: 0
            }
            .fold(answer, on),
            single.replace(char::is_control, " ")
        );
    }
}

#[test]
fn secure_content_type_classification() {
    let ct = |purpose, hints| ContentType { purpose, hints };
    for refused in [ct(8, 0), ct(9, 0), ct(0, 4096), ct(0, 6144), ct(1, 4096)] {
        assert!(refused.is_secure(), "{refused:?} must be refused");
    }
    let mut accepted = vec![ct(0, 0), ct(0, 2048), ct(0, u32::MAX ^ 4096)];
    accepted.extend((0..=7).chain([10, 15]).map(|purpose| ct(purpose, 0)));
    for accepted in accepted {
        assert!(!accepted.is_secure(), "{accepted:?} must be injectable");
    }
}

/// The daemon only `Properties.Set`s `ContentType (uu)` and drops the
/// error, so a method of that name is never called.
#[test]
fn engine_takes_content_type_as_a_write_only_property() {
    let engine = EngineObject {
        state: engine_state(),
    };
    let mut xml = String::new();
    zbus::object_server::Interface::introspect_to_writer(&engine, &mut xml, 0);
    assert!(
        xml.contains(r#"<property name="ContentType" type="(uu)" access="write">"#),
        "{xml}"
    );
    assert!(!xml.contains("SetContentType"), "{xml}");
}

/// Declared as `ibus-engine-simple` does (`readonly (b) FocusId`,
/// `FocusInId(s object_path, s client)`, `FocusOutId(s object_path)`), and
/// dispatched in order: zbus spawns a task per call by default, which could
/// apply a `FocusOutId` after the `FocusInId` that followed it.
#[test]
fn engine_asks_for_identified_focus_and_handles_it_in_order() {
    let engine = EngineObject {
        state: engine_state(),
    };
    let mut xml = String::new();
    zbus::object_server::Interface::introspect_to_writer(&engine, &mut xml, 0);
    for property in ["FocusId", "ActiveSurroundingText"] {
        assert!(
            xml.contains(&format!(
                r#"<property name="{property}" type="b" access="read""#
            )),
            "{xml}"
        );
    }
    let method = |name: &str| {
        let start = xml
            .find(&format!(r#"<method name="{name}">"#))
            .unwrap_or_else(|| panic!("{name} missing: {xml}"));
        let end = start
            + xml
                .get(start..)
                .expect("start")
                .find("</method>")
                .expect("method end");
        xml.get(start..end).expect("method").to_string()
    };
    let focus_in = method("FocusInId");
    assert!(
        focus_in.contains(r#"name="object_path" type="s""#),
        "{focus_in}"
    );
    assert!(focus_in.contains(r#"name="client" type="s""#), "{focus_in}");
    let focus_out = method("FocusOutId");
    assert!(
        focus_out.contains(r#"name="object_path" type="s""#),
        "{focus_out}"
    );
    assert!(!zbus::object_server::Interface::spawn_tasks_for_methods(
        &engine
    ));
}

#[tokio::test(start_paused = true)]
async fn the_character_before_the_cursor_is_kept_for_the_focused_lease() {
    let state = engine_state();
    let lease = state.mint();
    let engine = engine(&state);
    engine.set_surrounding_text(ibus_text("stale").try_into().unwrap(), 5, 5);
    assert_eq!(
        state.before_cursor(lease),
        None,
        "text before focus is another field's"
    );

    engine.focus_in_id(FIELD.into(), "app".into());
    engine.set_surrounding_text(ibus_text("Hi there. ").try_into().unwrap(), 9, 9);
    assert_eq!(state.before_cursor(lease), Some('.'));
    engine.set_surrounding_text(ibus_text("Hi there. ").try_into().unwrap(), 10, 10);
    assert_eq!(state.before_cursor(lease), Some(' '));
    engine.set_surrounding_text(ibus_text("Hi there. ").try_into().unwrap(), 8, 3);
    assert_eq!(
        state.before_cursor(lease),
        Some(' '),
        "a commit replaces the selection, so what precedes it counts"
    );

    engine.focus_out_id(FIELD.into());
    tokio::time::sleep(ACTIVATION_WINDOW + TICK).await;
    assert_eq!(
        state.before_cursor(lease),
        None,
        "a lost lease says nothing"
    );
    let next = state.mint();
    assert_eq!(state.before_cursor(next), None, "nor carries over");
}

#[test]
fn the_character_before_is_counted_in_characters() {
    let text = ibus_text("ça va");
    assert_eq!(char_before(&text, 0), None, "start of the field");
    assert_eq!(char_before(&text, 1), Some('ç'));
    assert_eq!(char_before(&text, 2), Some('a'));
    assert_eq!(char_before(&text, 5), Some('a'));
    assert_eq!(char_before(&text, 6), None, "past the end");
    assert_eq!(char_before(&Value::from("not IBusText"), 1), None);
}

#[tokio::test]
async fn content_type_write_updates_the_snapshot() {
    let state = engine_state();
    let engine = EngineObject {
        state: Arc::clone(&state),
    };
    engine.set_content_type((8, 1 << 11));
    assert_eq!(
        state.content_type(),
        ContentType {
            purpose: 8,
            hints: 1 << 11
        }
    );
    engine.set_content_type((0, 0));
    assert_eq!(state.content_type(), ContentType::default());
}

/// An `IBus` daemon on a private bus that answers what an acquire asks of it:
/// the global engine is `global`, and each `SetGlobalEngine` of ours is
/// refused, by naming `taker` global as the daemon does for a newer switch,
/// until `refusals` are used up.
struct FakeIbus {
    global: Arc<std::sync::Mutex<Option<String>>>,
    switches: Arc<std::sync::atomic::AtomicU32>,
    refusals: u32,
    taker: Option<&'static str>,
}

#[zbus::interface(name = "org.freedesktop.IBus")]
impl FakeIbus {
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn register_component(&self, component: OwnedValue) {
        drop(component);
    }

    fn get_global_engine(&self) -> zbus::fdo::Result<OwnedValue> {
        let name = self.global.lock().unwrap().clone();
        let name = name.ok_or_else(|| zbus::fdo::Error::Failed("no engine".into()))?;
        Ok(Value::from(("IBusEngineDesc", empty_attach(), name))
            .try_into()
            .unwrap())
    }

    fn set_global_engine(&self, name: String) -> zbus::fdo::Result<()> {
        let nth = self
            .switches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if nth <= self.refusals {
            *self.global.lock().unwrap() = self.taker.map(str::to_owned);
            return Err(zbus::fdo::Error::Failed("switch cancelled".into()));
        }
        *self.global.lock().unwrap() = Some(name);
        Ok(())
    }
}

/// What a test holds of a [`FakeIbus`]: the bus and the daemon live as long
/// as it does.
struct Rig {
    global: Arc<std::sync::Mutex<Option<String>>>,
    injector: IbusInjector,
    switches: Arc<std::sync::atomic::AtomicU32>,
    address: String,
    _bus: myna_freedesktop::testing::Bus,
    _daemon: Connection,
}

/// The injector connected to a [`FakeIbus`].
async fn injector_on(refusals: u32, taker: Option<&'static str>) -> Rig {
    injector_with(Some("xkb:us::eng"), refusals, taker, None).await
}

/// The injector connected to a [`FakeIbus`] whose global engine is `global`
/// with its state in `record`.
async fn injector_with(
    global: Option<&str>,
    refusals: u32,
    taker: Option<&'static str>,
    record: Option<std::path::PathBuf>,
) -> Rig {
    let (bus, address) = myna_freedesktop::testing::bus();
    let switches = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let global = Arc::new(std::sync::Mutex::new(global.map(str::to_owned)));
    let fake = FakeIbus {
        global: Arc::clone(&global),
        switches: Arc::clone(&switches),
        refusals,
        taker,
    };
    let daemon = zbus::conn::Builder::address(address.as_str())
        .name(IBUS_SERVICE)
        .serve_at(IBUS_PATH, fake)
        .build()
        .await
        .unwrap();
    let state = Arc::new(EngineState::with_record(Some(record.unwrap_or_else(
        || {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            record_file(&format!(
                "rig-{}",
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))
        },
    ))));
    let injector = IbusInjector::connect_with(address.parse().unwrap(), state)
        .await
        .unwrap();
    Rig {
        global,
        injector,
        switches,
        address,
        _bus: bus,
        _daemon: daemon,
    }
}

/// A switch the daemon refused with nothing else made global is the end of
/// it: there is no engine to claim back from.
#[tokio::test]
async fn a_refused_switch_that_nothing_took_is_not_tried_again() {
    let mut rig = injector_on(1, Some("xkb:us::eng")).await;
    let err = rig.injector.acquire().await.err();
    assert!(matches!(err, Some(InjectError::Backend(_))), "{err:?}");
    assert_eq!(rig.switches.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// One the daemon cancelled for another engine, which is global now, is
/// claimed back.
#[tokio::test]
async fn a_refused_switch_that_another_engine_took_is_claimed_back() {
    let mut rig = injector_on(1, Some("xkb:fr::fra")).await;
    let acquired = rig.injector.acquire().await;
    assert!(acquired.is_ok(), "{:?}", acquired.err());
    assert_eq!(rig.switches.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// The calls ibus-daemon sends an engine that this one ignores are all
/// answered, and `CreateEngine` names the engine the injector serves.
#[tokio::test]
async fn the_engine_answers_the_calls_it_ignores() {
    let rig = injector_on(0, None).await;
    let caller = zbus::conn::Builder::address(rig.address.as_str())
        .build()
        .await
        .unwrap();
    let ours = rig.injector.conn.unique_name().unwrap().to_string();
    let engine_call = |member: &'static str| {
        let caller = caller.clone();
        let ours = ours.clone();
        async move {
            caller
                .call_method(
                    Some(ours.as_str()),
                    ENGINE_PATH,
                    Some(ENGINE_IFACE),
                    member,
                    &(),
                )
                .await
                .unwrap_or_else(|e| panic!("{member}: {e}"))
        }
    };
    for member in [
        "Enable",
        "Disable",
        "Reset",
        "PageUp",
        "PageDown",
        "CursorUp",
        "CursorDown",
    ] {
        engine_call(member).await;
    }
    caller
        .call_method(
            Some(ours.as_str()),
            ENGINE_PATH,
            Some(ENGINE_IFACE),
            "SetCapabilities",
            &(7u32,),
        )
        .await
        .unwrap();
    caller
        .call_method(
            Some(ours.as_str()),
            ENGINE_PATH,
            Some(ENGINE_IFACE),
            "SetCursorLocation",
            &(1i32, 2i32, 3i32, 4i32),
        )
        .await
        .unwrap();
    caller
        .call_method(
            Some(ours.as_str()),
            ENGINE_PATH,
            Some(ENGINE_IFACE),
            "PropertyActivate",
            &("p", 1u32),
        )
        .await
        .unwrap();
    caller
        .call_method(
            Some(ours.as_str()),
            ENGINE_PATH,
            Some(ENGINE_IFACE),
            "CandidateClicked",
            &(0u32, 1u32, 0u32),
        )
        .await
        .unwrap();
    let reply = caller
        .call_method(
            Some(ours.as_str()),
            FACTORY_PATH,
            Some("org.freedesktop.IBus.Factory"),
            "CreateEngine",
            &"myna",
        )
        .await
        .unwrap();
    let path: zbus::OwnedObjectPath = reply.body().deserialize().unwrap();
    assert_eq!(path.as_str(), ENGINE_PATH);
}

/// Every key the person types passes through to the application: an engine
/// that answers true swallows it.
#[tokio::test]
async fn the_engine_lets_every_key_through() {
    let rig = injector_on(0, None).await;
    let caller = zbus::conn::Builder::address(rig.address.as_str())
        .build()
        .await
        .unwrap();
    let ours = rig.injector.conn.unique_name().unwrap().to_string();
    for (keyval, keycode, state) in [(0x61u32, 38u32, 0u32), (0xff0d, 36, 0), (0x61, 38, 1 << 30)] {
        let reply = caller
            .call_method(
                Some(ours.as_str()),
                ENGINE_PATH,
                Some(ENGINE_IFACE),
                "ProcessKeyEvent",
                &(keyval, keycode, state),
            )
            .await
            .unwrap();
        let handled: bool = reply.body().deserialize().unwrap();
        assert!(!handled, "key {keyval:#x} was swallowed");
    }
}

/// A record file in the test's own temp path, gone first.
fn record_file(name: &str) -> std::path::PathBuf {
    let path =
        std::env::temp_dir().join(format!("myna-ibus-displaced-{}-{name}", std::process::id()));
    drop(std::fs::remove_file(&path));
    drop(std::fs::remove_file(path.with_file_name(format!(
        "{}-last",
        path.file_name().unwrap().to_string_lossy()
    ))));
    path
}

/// A pid no process has.
const DEAD_PID: u32 = u32::MAX;

/// A daemon killed while our engine is global leaves `myna-stt` global with
/// nobody behind it: its successor gets the user's engine to hand back from
/// the record, once.
#[test]
fn a_successor_gets_the_engine_a_dead_daemon_displaced() {
    let path = record_file("successor");
    let dead = EngineState::with_owner(Some(path.clone()), DEAD_PID);
    dead.displace(Some(USER_ENGINE.into()));
    let successor = EngineState::with_record(Some(path.clone()));
    assert_eq!(successor.left_behind().as_deref(), Some(USER_ENGINE));
    assert_eq!(successor.left_behind(), None);
    assert!(path.exists(), "the record went before the engine was set");
    successor.handed_back();
    assert!(!path.exists(), "the record outlived its hand-back");
}

/// A restart killed after taking the engine and before setting it must not
/// lose it: the next restart still finds the record.
#[test]
fn a_restart_killed_mid_hand_back_leaves_the_record_to_the_next() {
    let path = record_file("midhandback");
    EngineState::with_owner(Some(path.clone()), DEAD_PID).displace(Some(USER_ENGINE.into()));
    let killed = EngineState::with_owner(Some(path.clone()), DEAD_PID - 1);
    assert_eq!(killed.left_behind().as_deref(), Some(USER_ENGINE));
    let next = EngineState::with_record(Some(path.clone()));
    assert_eq!(next.left_behind().as_deref(), Some(USER_ENGINE));
}

/// A restarted daemon knows at startup, without consuming the record, that it
/// owes the person's engine, so it can hand it back before any press.
#[test]
fn a_restart_knows_the_engine_it_owes_without_taking_it() {
    let path = record_file("owes");
    let successor = EngineState::with_record(Some(path.clone()));
    assert!(!successor.owes_a_hand_back());
    EngineState::with_owner(Some(path.clone()), DEAD_PID).displace(Some(USER_ENGINE.into()));
    let restarted = EngineState::with_record(Some(path.clone()));
    assert!(restarted.owes_a_hand_back());
    assert!(restarted.owes_a_hand_back());
    assert!(path.exists(), "asking consumed the record");
}

/// A second connection while a live daemon owns the engine hands nothing back
/// and leaves that daemon's record alone.
#[test]
fn a_live_daemons_record_is_not_handed_back() {
    let path = record_file("live");
    let live = EngineState::with_record(Some(path.clone()));
    live.displace(Some(USER_ENGINE.into()));
    let second = EngineState::with_owner(Some(path.clone()), std::process::id() + 1);
    assert_eq!(second.left_behind(), None);
    assert!(path.exists(), "a live daemon's record was removed");
    let same_process = EngineState::with_record(Some(path.clone()));
    assert_eq!(same_process.left_behind(), None);
    assert!(path.exists());
}

/// The restore that happens, or a user who picks another engine, ends the
/// record: a later daemon must not undo that choice.
#[test]
fn a_restore_or_a_taken_engine_ends_the_record() {
    let path = record_file("ends");
    let state = EngineState::with_record(Some(path.clone()));
    state.displace(Some(USER_ENGINE.into()));
    assert!(path.exists());
    assert_eq!(state.reclaim(Retired::Held).as_deref(), Some(USER_ENGINE));
    assert!(!path.exists(), "restored, but the record stayed");
    state.displace(Some(USER_ENGINE.into()));
    state.taken(1);
    assert!(
        !path.exists(),
        "taken by another engine, but the record stayed"
    );
}

/// Our own engine is never what a record holds.
#[test]
fn a_record_naming_our_own_engine_is_no_record() {
    let path = record_file("own");
    std::fs::write(&path, format!("{DEAD_PID} {ENGINE_NAME}")).unwrap();
    assert_eq!(
        EngineState::with_record(Some(path.clone())).left_behind(),
        None
    );
}

/// A daemon killed between the switch and its bookkeeping still leaves the
/// engine it displaced: the note is written before the switch, and a failed
/// switch takes it back.
#[test]
fn the_displaced_engine_is_noted_before_the_switch_and_unnoted_on_failure() {
    let path = record_file("note");
    let state = EngineState::with_record(Some(path.clone()));
    state.note(Some(USER_ENGINE));
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .ends_with(USER_ENGINE)
    );
    state.unnote();
    assert!(!path.exists(), "a failed switch left its note");
    state.displace(Some(USER_ENGINE.into()));
    state.note(Some(ENGINE_NAME));
    state.unnote();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .ends_with(USER_ENGINE)
    );
}

/// An activation that finds `myna-stt` stale, or no engine, owes the person
/// the last engine of theirs seen, never `none`.
#[tokio::test]
async fn a_press_on_a_stale_engine_hands_back_the_last_real_one() {
    for stale in [Some(ENGINE_NAME), None] {
        let path = record_file("stale-press");
        let last = path.with_file_name(format!(
            "{}-last",
            path.file_name().unwrap().to_string_lossy()
        ));
        std::fs::write(&last, format!("{DEAD_PID} xkb:fr::fra")).unwrap();
        let mut rig = injector_with(stale, 0, None, Some(path)).await;
        release(&mut rig).await;
        assert_eq!(
            rig.global.lock().unwrap().as_deref(),
            Some("xkb:fr::fra"),
            "{stale:?}"
        );
    }
}

/// A real engine overwrites the last-known record, and a hand-back does not
/// delete it.
#[test]
fn the_last_real_engine_is_overwritten_by_real_ones_only() {
    let path = record_file("last");
    let dead = EngineState::with_owner(Some(path.clone()), DEAD_PID);
    let successor = || EngineState::with_record(Some(path.clone()));
    assert_eq!(successor().last_user_engine(), None);
    dead.note(Some(USER_ENGINE));
    dead.note(Some(ENGINE_NAME));
    dead.note(Some(""));
    dead.note(None);
    assert_eq!(successor().last_user_engine().as_deref(), Some(USER_ENGINE));
    dead.displace(Some(USER_ENGINE.into()));
    dead.reclaim(Retired::Held);
    dead.handed_back();
    assert_eq!(successor().last_user_engine().as_deref(), Some(USER_ENGINE));
    dead.note(Some("xkb:fr::fra"));
    assert_eq!(
        successor().last_user_engine().as_deref(),
        Some("xkb:fr::fra")
    );
}

/// Only a crash's successor is owed the last engine: not the process that
/// wrote it (another test, or a person who has changed layout since), not
/// a daemon that still lives, and not a record from long ago.
#[test]
fn the_last_engine_is_owed_only_to_the_successor_of_a_dead_daemon_soon_after() {
    let path = record_file("last-scope");
    let owner = std::process::id();
    let own = EngineState::with_owner(Some(path.clone()), owner);
    own.note(Some("xkb:fr::fra"));
    assert_eq!(own.last_user_engine(), None, "its own record");
    assert_eq!(
        EngineState::with_owner(Some(path.clone()), owner + 1).last_user_engine(),
        None,
        "a live daemon's record"
    );
    EngineState::with_owner(Some(path.clone()), DEAD_PID).note(Some("xkb:fr::fra"));
    let last = path.with_file_name(format!(
        "{}-last",
        path.file_name().unwrap().to_string_lossy()
    ));
    let successor = EngineState::with_record(Some(path));
    assert_eq!(successor.last_user_engine().as_deref(), Some("xkb:fr::fra"));
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&last)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(successor.last_user_engine(), None, "an hour-old record");
}

/// One dictation: acquire, then release, which hands the engine back.
async fn release(rig: &mut Rig) {
    if let Ok(target) = rig.injector.acquire().await {
        drop(target.release().await);
    }
}

/// With no engine of theirs global and none on record there is nothing
/// to hand back: a guess can be the wrong layout, which is worse than none.
#[tokio::test]
async fn a_press_with_no_engine_and_no_record_hands_back_nothing() {
    let path = record_file("nothing");
    let mut rig = injector_with(None, 0, None, Some(path)).await;
    release(&mut rig).await;
    assert_eq!(rig.global.lock().unwrap().as_deref(), Some(ENGINE_NAME));
}

/// A restart that owes nothing still gives the last real engine back to a
/// person left on `myna-stt` or none, and leaves a real engine alone.
#[tokio::test]
async fn a_restart_hands_the_last_engine_to_a_person_left_on_none() {
    for (global, expected) in [
        (Some(ENGINE_NAME), "xkb:fr::fra"),
        (None, "xkb:fr::fra"),
        (Some("xkb:de::deu"), "xkb:de::deu"),
    ] {
        let path = record_file("startup");
        let last = path.with_file_name(format!(
            "{}-last",
            path.file_name().unwrap().to_string_lossy()
        ));
        std::fs::write(&last, format!("{DEAD_PID} xkb:fr::fra")).unwrap();
        let rig = injector_with(global, 0, None, Some(path)).await;
        rig.injector.restore_stale_engine().await;
        assert_eq!(
            rig.global.lock().unwrap().as_deref(),
            Some(expected),
            "{global:?}"
        );
    }
}

/// A press that claims the engine while a startup hand-back is still
/// retrying keeps it: the retries must not give the person's engine back
/// in the middle of the dictation (the dictation suite's step 9).
#[tokio::test]
async fn a_hand_back_leaves_an_engine_this_process_claimed() {
    let path = record_file("claimed");
    let rig = injector_with(Some(ENGINE_NAME), 0, None, Some(path)).await;
    rig.injector.state.note(Some("xkb:fr::fra"));
    hand_back(&rig.injector.conn, "xkb:fr::fra", &rig.injector.state).await;
    assert_eq!(rig.global.lock().unwrap().as_deref(), Some(ENGINE_NAME));
}
