//! Against a stand-in for the addon, for what the real one cannot be made to
//! do on cue. What reaches a field through fcitx5 itself is
//! `tests/fcitx5_hw.rs`.

use super::*;
use crate::inject::FocusEvent;
use futures_util::StreamExt;
use std::sync::atomic::AtomicU64;
use tokio::io::AsyncReadExt;

struct FakeAddon {
    stream: UnixStream,
}

const FIELD: [u8; 16] = [7; 16];

impl FakeAddon {
    async fn connect(path: &Path, protocol: u32) -> Self {
        let stream = loop {
            if let Ok(stream) = UnixStream::connect(path).await {
                break stream;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        let mut addon = Self { stream };
        addon.say(b'H', &protocol.to_le_bytes()).await;
        addon
    }

    async fn say(&mut self, tag: u8, payload: &[u8]) {
        let length = u32::try_from(payload.len() + 1).expect("a short frame");
        let mut frame = length.to_le_bytes().to_vec();
        frame.push(tag);
        frame.extend(payload);
        self.stream.write_all(&frame).await.expect("say");
    }

    /// The next request's tag and payload.
    async fn hear(&mut self) -> (u8, Vec<u8>) {
        let length = self.stream.read_u32_le().await.expect("a request");
        let mut body = vec![0; usize::try_from(length).expect("a short frame")];
        self.stream.read_exact(&mut body).await.expect("a request");
        (body[0], body[1..].to_vec())
    }

    async fn focus_in(&mut self, epoch: u32, secure: bool) {
        let mut payload = epoch.to_le_bytes().to_vec();
        payload.extend([u8::from(secure), 0, 0]);
        payload.extend(FIELD);
        payload.extend(b"gedit");
        self.say(b'I', &payload).await;
    }

    async fn answer_acquire(&mut self, secure: bool) {
        assert_eq!(self.hear().await.0, b'A');
        self.focus_in(1, secure).await;
        self.say(b'D', &[]).await;
    }
}

async fn connected(protocol: u32) -> (Fcitx5Injector, FakeAddon) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "myna-fcitx5-{}-{}.sock",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let injector = Fcitx5Injector::listen(path.clone());
    let addon = FakeAddon::connect(&path, protocol).await;
    (injector, addon)
}

async fn until_connected(injector: &Fcitx5Injector) {
    while !injector.connected().await {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn acquired(secure: bool) -> (Result<Box<dyn Target>, InjectError>, FakeAddon) {
    let (mut injector, mut addon) = connected(PROTOCOL).await;
    until_connected(&injector).await;
    let (target, ()) = tokio::join!(injector.acquire(), async {
        addon.answer_acquire(secure).await;
        if secure {
            assert_eq!(addon.hear().await.0, b'R', "a refused field is let go");
            addon.say(b'D', &[]).await;
        }
    });
    // Its listener outlives it only as long as the connection is needed.
    std::mem::forget(injector);
    (target, addon)
}

#[tokio::test]
async fn without_an_addon_acquiring_is_unavailable_at_once() {
    let path = std::env::temp_dir().join(format!("myna-fcitx5-none-{}.sock", std::process::id()));
    let mut injector = Fcitx5Injector::listen(path);
    assert!(matches!(
        injector.acquire().await,
        Err(InjectError::Unavailable(_))
    ));
}

#[tokio::test]
async fn an_addon_of_another_protocol_is_never_used() {
    let (injector, mut addon) = connected(PROTOCOL + 1).await;
    let mut end = [0];
    assert_eq!(addon.stream.read(&mut end).await.expect("eof"), 0);
    assert!(!injector.connected().await);
}

#[tokio::test]
async fn a_password_field_is_refused_and_let_go() {
    let (target, _addon) = acquired(true).await;
    assert!(matches!(target, Err(InjectError::SecureField)));
}

/// Focus left and came back while the text was on its way: the addon refuses
/// it, and it lands only because the user's activation explains the blip.
#[tokio::test]
async fn text_overtaken_by_a_focus_blip_is_written_again_on_the_new_focus() {
    let (target, mut addon) = acquired(false).await;
    let mut target = target.expect("a plain field");
    target.activated();
    let (wrote, ()) = tokio::join!(target.commit("hi"), async {
        let (tag, payload) = addon.hear().await;
        assert_eq!((tag, &payload[..4]), (b'C', &1u32.to_le_bytes()[..]));
        addon.say(b'O', &2u32.to_le_bytes()).await;
        addon.focus_in(3, false).await;
        addon.say(b'K', &[1]).await;
        let (tag, payload) = addon.hear().await;
        assert_eq!((tag, &payload[..4]), (b'C', &3u32.to_le_bytes()[..]));
        assert_eq!(&payload[4..], b"hi");
        addon.say(b'K', &[0]).await;
    });
    wrote.expect("the text lands");
}

#[tokio::test]
async fn text_overtaken_by_a_focus_loss_is_dropped() {
    let (target, mut addon) = acquired(false).await;
    let mut target = target.expect("a plain field");
    let (wrote, ()) = tokio::join!(
        async {
            let held = target.commit("hi").await;
            held.and(target.release().await)
        },
        async {
            assert_eq!(addon.hear().await.0, b'C');
            addon.say(b'O', &2u32.to_le_bytes()).await;
            addon.say(b'K', &[1]).await;
            assert_eq!(addon.hear().await.0, b'R', "never written again");
            addon.say(b'D', &[]).await;
        }
    );
    assert!(matches!(wrote, Err(InjectError::FocusLost)), "{wrote:?}");
}

#[tokio::test]
async fn fcitx5_going_away_ends_the_utterance() {
    let (target, addon) = acquired(false).await;
    let mut target = target.expect("a plain field");
    drop(addon);
    assert_eq!(
        target.focus_events().next().await,
        Some(FocusEvent::FocusOut)
    );
    assert!(target.commit("late").await.is_err());
}

#[tokio::test]
async fn a_hung_fcitx5_is_given_up_on() {
    let (target, _addon) = acquired(false).await;
    let mut target = target.expect("a plain field");
    tokio::time::pause();
    let wrote = target.commit("hi").await;
    assert!(
        matches!(wrote, Err(InjectError::Unavailable(_))),
        "{wrote:?}"
    );
}
