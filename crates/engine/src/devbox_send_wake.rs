//! Crew: a send to a chat on a sleeping Boat devbox wakes the box
//! (docs/crew/crew-devboxes.md, "Wake on send"), as Crew 0.2's composer did
//! before it sent. Here the send goes first and waits durably: its command
//! is in the chat, and the Edge keeps the host's nudge until the host joins.
//! What a sleeping box lacks is someone to start it. This desktop's
//! remote-wake delivery (`doc_host_delivery`) says what the Edge answered:
//!
//! - no host connected (`delivered: false`, or a device room no host has
//!   claimed): the box is woken now;
//! - a host connected: the Edge counts one live for 75 s after it last spoke,
//!   so a box that has just stopped still looks it. The chat is looked at
//!   from [`RECHECK`] after its latest send until [`GIVE_UP`] after it: once
//!   nothing waits there it's left alone, and once the box's presence stops
//!   (as this desktop's connected registry sees it) the box is woken.
//!
//! A wake is [`crate::devbox::wake_signed_in`], the one Settings → Devices
//! runs: this build's channel, the exact engine awaited, the sign-in fenced.
//! One runs per device at a time, for the messages waiting for its host
//! (runs and steers it hasn't taken, queued rows, sends this desktop still
//! holds), and each message gets one: a send's retried nudges, or a box that
//! stops again before taking it, wake the box again only for a message that
//! wasn't waiting before. A wake that may pass when tried again (Boat still
//! saving the box, a step out of time, a provider error) is tried again,
//! backing off, until [`GIVE_UP`] after the latest new message; a refusal
//! (the sign-in, billing) is logged.
//!
//! A person's desktop wakes devboxes, with its own Boat sign-in: not a
//! sandbox host, a Cloud runner or a devbox. A send that no desktop makes
//! (from a phone, say) wakes nothing.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use zeron_harness::CancellationToken;
use zeron_proto::DeviceEnvironment;
use zeron_rpc::{LinkCache, PeerLiveness};

use crate::devbox::{HostChannel, WakeError};

/// How long after a chat's latest send to a connected host it's first looked
/// at: longer than the Edge counts a silent host live (`HOST_LIVENESS_MS`,
/// 75 s).
const RECHECK: Duration = Duration::from_secs(90);
/// How often it's looked at after that, while its host is live.
const LOOK: Duration = Duration::from_secs(30);
/// The first wait before a wake is tried again; it doubles.
const RETRY: Duration = Duration::from_secs(30);
const RETRY_CAP: Duration = Duration::from_secs(5 * 60);
/// How long after a chat's latest send, or a device's latest new waiting
/// message, the box is still looked after.
const GIVE_UP: Duration = Duration::from_secs(30 * 60);

/// The messages of a send's chat that wait for its host, by id; empty once
/// none does.
pub(crate) type Waiting = Arc<dyn Fn() -> HashSet<String> + Send + Sync>;

pub(crate) type WakeFuture = Pin<Box<dyn Future<Output = Result<(), WakeError>> + Send>>;

/// What a send's wake reads and does: this engine's devices, or a test's.
pub(crate) trait Devboxes: Send + Sync + 'static {
    /// Whether `device` is a Boat devbox (its row's binding).
    fn boat(&self, device: &str) -> bool;
    /// Whether `device`'s presence has stopped. None while this desktop
    /// can't tell: with its registry room down, no device's presence is
    /// fresh.
    fn asleep(&self, device: &str) -> Option<bool>;
    /// Wake `device` and wait for its exact engine.
    fn wake(&self, device: &str) -> WakeFuture;
}

/// This engine's devices, woken with this desktop's Boat CLI as the person
/// signed in here.
struct EngineDevboxes {
    auth: crate::Auth,
    workspace: crate::WorkspaceHost,
    links: Arc<LinkCache>,
    channel: HostChannel,
}

impl Devboxes for EngineDevboxes {
    fn boat(&self, device: &str) -> bool {
        self.workspace
            .crew_device_devbox(device)
            .is_some_and(|binding| binding.provider == DeviceEnvironment::Boat)
    }

    fn asleep(&self, device: &str) -> Option<bool> {
        self.workspace
            .sync_status()
            .is_some_and(|room| room.connected)
            .then(|| self.workspace.peer_liveness(device) != PeerLiveness::Live)
    }

    fn wake(&self, device: &str) -> WakeFuture {
        let (auth, workspace, links, channel) =
            (self.auth.clone(), self.workspace.clone(), self.links.clone(), self.channel);
        let device = device.to_owned();
        Box::pin(async move {
            crate::devbox::wake_signed_in(&auth, &workspace, &links, &device, channel)
                .await
                .map(drop)
        })
    }
}

/// A desktop's wakes for its sends to sleeping devboxes.
pub(crate) struct DevboxSendWake {
    inner: Arc<Inner>,
}

struct Inner {
    devboxes: Box<dyn Devboxes>,
    state: Mutex<State>,
    stop: CancellationToken,
}

#[derive(Default)]
struct State {
    /// The devices being woken (or waiting to try again), and for which sends.
    waking: HashMap<String, Sends>,
    /// The messages each device's latest wake was for.
    woken_for: HashMap<String, HashSet<String>>,
    /// Chats sent to through a connected host and being looked at, by device
    /// and chat: when the latest send was.
    looking: HashMap<(String, String), Instant>,
}

struct Sends {
    /// By chat (a send's retried nudges ask again for the same messages).
    waiting: HashMap<String, Waiting>,
    /// The messages this wake is for.
    messages: HashSet<String>,
    /// [`GIVE_UP`] after the latest new one.
    until: Instant,
    /// Whether the box was woken (or tried) for them.
    tried: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `device`'s wake is over: the messages it was woken for have had theirs.
fn finish(state: &mut State, device: &str) {
    if let Some(sends) = state.waking.remove(device)
        && sends.tried
    {
        state.woken_for.insert(device.to_owned(), sends.messages);
    }
}

impl DevboxSendWake {
    /// A person's desktop's: a build with a devbox channel, signed in to a
    /// synced workspace. None for a sandbox host, a Cloud runner or a devbox.
    pub(crate) fn install(
        config: &crate::EngineConfig,
        auth: &crate::Auth,
        workspace: crate::WorkspaceHost,
        links: Arc<LinkCache>,
    ) -> Option<Arc<Self>> {
        if auth.device_mode()
            || config.device.is_some()
            || auth.runner_identity().is_some()
            || !matches!(crate::devbox::host_binding(), Ok(None))
        {
            return None;
        }
        let channel = HostChannel::for_build().ok()?;
        Some(Arc::new(Self::with(Box::new(EngineDevboxes { auth: auth.clone(), workspace, links, channel }))))
    }

    pub(crate) fn with(devboxes: Box<dyn Devboxes>) -> Self {
        Self {
            inner: Arc::new(Inner {
                devboxes,
                state: Mutex::default(),
                stop: CancellationToken::new(),
            }),
        }
    }

    pub(crate) fn shutdown(&self) {
        self.inner.stop.cancel();
    }

    /// This adapter as an owned handle (its state is shared).
    fn handle(&self) -> Self {
        Self { inner: self.inner.clone() }
    }

    /// A send to `chat` reached the Edge for its host `device`, which had
    /// that host connected (`connected`) or not. A Boat devbox's is woken now
    /// if it wasn't, and looked at from [`RECHECK`] on if it was.
    pub(crate) fn sent(&self, chat: &str, device: &str, connected: bool, waiting: Waiting) {
        if self.inner.stop.is_cancelled() || !self.inner.devboxes.boat(device) {
            return;
        }
        if connected {
            self.look(chat, device, waiting);
        } else {
            self.wake(chat, device, waiting);
        }
    }

    /// Look at `chat` from [`RECHECK`] after its latest send to `device`
    /// until [`GIVE_UP`] after it.
    fn look(&self, chat: &str, device: &str, waiting: Waiting) {
        let key = (device.to_owned(), chat.to_owned());
        // One look per chat at a time, following its latest send.
        if lock(&self.inner.state).looking.insert(key.clone(), Instant::now()).is_some() {
            return;
        }
        let this = self.handle();
        tokio::spawn(async move {
            tokio::select! {
                _ = this.inner.stop.cancelled() => {}
                () = this.look_while_waiting(&key, waiting) => {}
            }
        });
    }

    async fn look_while_waiting(&self, key: &(String, String), waiting: Waiting) {
        let (device, chat) = key;
        let mut at = Instant::now() + RECHECK;
        loop {
            tokio::time::sleep_until(at).await;
            let Some(latest) = lock(&self.inner.state).looking.get(key).copied() else {
                return;
            };
            if Instant::now() < latest + RECHECK {
                // A later send's host was counted live from then.
                at = latest + RECHECK;
                continue;
            }
            // Read outside the lock: it opens the chat.
            let waits = Instant::now() < latest + GIVE_UP && !waiting().is_empty();
            let asleep = self.inner.devboxes.asleep(device);
            let wake = {
                let mut state = lock(&self.inner.state);
                if state.looking.get(key) != Some(&latest) {
                    // A send meanwhile: look from it.
                    at = Instant::now();
                    continue;
                }
                if waits && asleep != Some(true) {
                    // A live host takes its messages (or queues them behind
                    // a turn); one that can't be told about yet may be.
                    at = Instant::now() + LOOK;
                    continue;
                }
                // Settled in the lock a send takes, so one after this looks
                // for itself.
                state.looking.remove(key);
                waits
            };
            if wake {
                tracing::info!(%device, %chat, "crew: a send's devbox went quiet; waking it");
                self.wake(chat, device, waiting);
            }
            return;
        }
    }

    fn wake(&self, chat: &str, device: &str, waiting: Waiting) {
        {
            let mut state = lock(&self.inner.state);
            if let Some(sends) = state.waking.get_mut(device) {
                // Read before the device's next try.
                sends.waiting.insert(chat.to_owned(), waiting);
                return;
            }
            let sends = Sends {
                waiting: HashMap::from([(chat.to_owned(), waiting)]),
                messages: HashSet::new(),
                until: Instant::now() + GIVE_UP,
                tried: false,
            };
            state.waking.insert(device.to_owned(), sends);
        }
        let this = self.handle();
        let device = device.to_owned();
        tokio::spawn(async move {
            tokio::select! {
                _ = this.inner.stop.cancelled() => {}
                () = this.wake_while_waiting(&device) => {}
            }
        });
    }

    /// Wake `device` for the messages waiting for it, once each, trying again
    /// after a failure that may pass until [`GIVE_UP`] after the latest new
    /// message.
    async fn wake_while_waiting(&self, device: &str) {
        let mut backoff = RETRY;
        loop {
            let Some(waiting) = self.read_waiting(device) else {
                return;
            };
            {
                let mut state = lock(&self.inner.state);
                let State { waking, woken_for, .. } = &mut *state;
                let Some(sends) = waking.get_mut(device) else {
                    return;
                };
                let now = Instant::now();
                if !waiting.is_subset(&sends.messages) {
                    sends.messages.extend(waiting.iter().cloned());
                    sends.until = now + GIVE_UP;
                }
                // Each message waiting has had its wake: the send's nudge
                // tried again, or the box stopped again before taking them.
                let had_theirs = woken_for.get(device).is_some_and(|woken| waiting.is_subset(woken));
                if had_theirs || now >= sends.until {
                    if !had_theirs {
                        tracing::warn!(%device, "crew: a send's devbox wasn't woken in time");
                    }
                    finish(&mut state, device);
                    return;
                }
                sends.tried = true;
            }
            tracing::info!(%device, "crew: waking a devbox for a send");
            match self.inner.devboxes.wake(device).await {
                Ok(()) => tracing::info!(%device, "crew: a send's devbox is awake"),
                Err(error) if error.is_transient() => {
                    tracing::info!(%device, %error, retry_in = ?backoff, "crew: a send's devbox isn't awake yet; trying again");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(RETRY_CAP);
                    continue;
                }
                Err(error) => tracing::warn!(%device, %error, "crew: a send's devbox wasn't woken"),
            }
            finish(&mut lock(&self.inner.state), device);
            return;
        }
    }

    /// The messages waiting for `device`, read from each send that asked for
    /// it; a send whose chat has none left is dropped. None, and the device's
    /// wake over, once nothing waits.
    fn read_waiting(&self, device: &str) -> Option<HashSet<String>> {
        loop {
            // Read outside the lock: each read opens its chat. A send asking
            // meanwhile finds its chat gone and adds it again, to be read too.
            let sends = std::mem::take(&mut lock(&self.inner.state).waking.get_mut(device)?.waiting);
            let reads: Vec<(String, Waiting, HashSet<String>)> = sends
                .into_iter()
                .map(|(chat, waiting)| {
                    let messages = waiting();
                    (chat, waiting, messages)
                })
                .collect();
            let mut state = lock(&self.inner.state);
            let sends = state.waking.get_mut(device)?;
            let asked_meanwhile = !sends.waiting.is_empty();
            let mut waiting = HashSet::new();
            for (chat, read, messages) in reads {
                if !messages.is_empty() {
                    sends.waiting.entry(chat).or_insert(read);
                    waiting.extend(messages);
                }
            }
            if asked_meanwhile {
                continue;
            }
            if waiting.is_empty() {
                // Nothing waits. Settled in the lock a send takes, so one
                // after this starts a wake of its own.
                finish(&mut state, device);
                return None;
            }
            return Some(waiting);
        }
    }
}

/// A test's devices: which are Boat devboxes, which are live, and what each
/// wake answers.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeDevboxes {
    pub(crate) boats: Mutex<HashSet<String>>,
    pub(crate) live: Mutex<HashSet<String>>,
    /// This desktop's registry room is down: no presence can be told.
    pub(crate) disconnected: std::sync::atomic::AtomicBool,
    /// The next wakes' answers, in order; `Ok` once they run out.
    pub(crate) answers: Mutex<std::collections::VecDeque<Result<(), WakeError>>>,
    /// The devices woken, in order.
    pub(crate) woken: Mutex<Vec<String>>,
}

#[cfg(test)]
impl FakeDevboxes {
    pub(crate) fn boat(device: &str) -> Arc<Self> {
        let fake = Arc::new(Self::default());
        fake.boats.lock().unwrap().insert(device.to_owned());
        fake
    }

    pub(crate) fn woken(&self) -> Vec<String> {
        self.woken.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl Devboxes for Arc<FakeDevboxes> {
    fn boat(&self, device: &str) -> bool {
        self.boats.lock().unwrap().contains(device)
    }

    fn asleep(&self, device: &str) -> Option<bool> {
        let disconnected = self.disconnected.load(std::sync::atomic::Ordering::SeqCst);
        (!disconnected).then(|| !self.live.lock().unwrap().contains(device))
    }

    fn wake(&self, device: &str) -> WakeFuture {
        self.woken.lock().unwrap().push(device.to_owned());
        let answer = self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()));
        Box::pin(async move { answer })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    /// A chat's waiting messages, which the test changes.
    #[derive(Clone, Default)]
    struct Chat(Arc<Mutex<HashSet<String>>>);

    impl Chat {
        fn with(messages: &[&str]) -> Self {
            let chat = Self::default();
            chat.set(messages);
            chat
        }

        fn set(&self, messages: &[&str]) {
            *self.0.lock().unwrap() = messages.iter().map(|id| (*id).to_owned()).collect();
        }

        fn waiting(&self) -> Waiting {
            let messages = self.0.clone();
            Arc::new(move || messages.lock().unwrap().clone())
        }
    }

    /// Long enough for every spawned wake to run (a paused clock moves on
    /// only once all of them are idle).
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Failure modes: a send to a sleeping box wakes nothing, so its message
    // waits until someone notices; or each send (and each retried nudge) wakes
    // the box again, for as long as the Edge answers them.
    #[tokio::test(start_paused = true)]
    async fn a_send_no_host_took_wakes_its_boat_devbox_once_per_message() {
        let fake = FakeDevboxes::boat("box");
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let (a, b) = (Chat::with(&["m1"]), Chat::with(&["m2"]));
        wakes.sent("a", "box", false, a.waiting());
        wakes.sent("a", "box", false, a.waiting());
        wakes.sent("b", "box", false, b.waiting());
        // Not a Boat devbox: a desktop, a Namespace box or a sandbox host.
        wakes.sent("c", "desktop", false, a.waiting());
        settle().await;
        assert_eq!(fake.woken(), ["box"]);
        // The sends' nudges, tried again (a device room no host has claimed
        // answers each one 404, for as long as it's unclaimed).
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_secs(16)).await;
            wakes.sent("a", "box", false, a.waiting());
            wakes.sent("b", "box", false, b.waiting());
        }
        settle().await;
        assert_eq!(fake.woken(), ["box"]);
        // A new message: its engine may have stopped since.
        a.set(&["m1", "m3"]);
        wakes.sent("a", "box", false, a.waiting());
        settle().await;
        assert_eq!(fake.woken(), ["box", "box"]);
        wakes.shutdown();
    }

    // Failure mode: an interrupt, or a message the box already took, starts
    // a machine nobody needs.
    #[tokio::test(start_paused = true)]
    async fn a_send_whose_message_no_longer_waits_wakes_nothing() {
        let fake = FakeDevboxes::boat("box");
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        wakes.sent("a", "box", false, Chat::default().waiting());
        settle().await;
        assert!(fake.woken().is_empty());
        wakes.shutdown();
    }

    // Failure mode: a box that stopped within the Edge's 75 s of host
    // liveness takes the nudge as connected, and its message waits for good.
    #[tokio::test(start_paused = true)]
    async fn a_send_a_host_took_is_looked_at_and_a_quiet_box_woken() {
        let fake = FakeDevboxes::boat("box");
        fake.live.lock().unwrap().insert("box".into());
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let a = Chat::with(&["m1"]);
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(RECHECK + Duration::from_secs(1)).await;
        assert!(fake.woken().is_empty(), "a live host takes its own messages");
        a.set(&[]);
        tokio::time::sleep(LOOK).await;

        a.set(&["m2"]);
        fake.live.lock().unwrap().clear();
        wakes.sent("a", "box", true, a.waiting());
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(RECHECK - Duration::from_secs(1)).await;
        assert!(fake.woken().is_empty(), "looked at only after the Edge's liveness ran out");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(fake.woken(), ["box"]);

        a.set(&[]);
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(RECHECK + Duration::from_secs(1)).await;
        assert_eq!(fake.woken(), ["box"], "nothing waits any more");
        wakes.shutdown();
    }

    // Failure mode: a second send, to a box that stopped between the two,
    // finds the first send's look under way, and that look (live then) ends
    // before the second send's host stops counting as live.
    #[tokio::test(start_paused = true)]
    async fn a_look_follows_the_chat_s_latest_send() {
        let fake = FakeDevboxes::boat("box");
        fake.live.lock().unwrap().insert("box".into());
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let a = Chat::with(&["m1"]);
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(Duration::from_secs(70)).await;
        // The box stops; the Edge still counts its host live.
        a.set(&["m1", "m2"]);
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(Duration::from_secs(21)).await;
        assert!(fake.woken().is_empty(), "live at the first send's look");
        fake.live.lock().unwrap().clear();
        tokio::time::sleep(RECHECK).await;
        assert_eq!(fake.woken(), ["box"]);
        wakes.shutdown();
    }

    // Failure mode: a turn that runs past the first look holds the message in
    // the queue, and a box that stops during that turn is never woken for it.
    #[tokio::test(start_paused = true)]
    async fn a_live_box_is_looked_at_until_its_message_is_taken_or_time_runs_out() {
        let fake = FakeDevboxes::boat("box");
        fake.live.lock().unwrap().insert("box".into());
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let a = Chat::with(&["queued"]);
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        assert!(fake.woken().is_empty());
        fake.live.lock().unwrap().clear();
        tokio::time::sleep(LOOK + Duration::from_secs(1)).await;
        assert_eq!(fake.woken(), ["box"]);

        // Live throughout: given up GIVE_UP after the send.
        fake.live.lock().unwrap().insert("box".into());
        let b = Chat::with(&["held"]);
        wakes.sent("b", "box", true, b.waiting());
        tokio::time::sleep(GIVE_UP + LOOK).await;
        fake.live.lock().unwrap().clear();
        tokio::time::sleep(GIVE_UP).await;
        assert_eq!(fake.woken(), ["box"]);
        wakes.shutdown();
    }

    // Failure mode: a desktop whose registry room dropped sees every device's
    // presence go stale, and wakes boxes that are running.
    #[tokio::test(start_paused = true)]
    async fn a_box_is_not_called_asleep_while_the_registry_is_down() {
        let fake = FakeDevboxes::boat("box");
        fake.disconnected.store(true, Ordering::SeqCst);
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let a = Chat::with(&["m1"]);
        wakes.sent("a", "box", true, a.waiting());
        tokio::time::sleep(RECHECK * 3).await;
        assert!(fake.woken().is_empty());
        // Back, and the box's presence stopped: it's asleep.
        fake.disconnected.store(false, Ordering::SeqCst);
        tokio::time::sleep(LOOK + Duration::from_secs(1)).await;
        assert_eq!(fake.woken(), ["box"]);
        wakes.shutdown();
    }

    // Failure mode: a send just after the box stopped finds Boat still saving
    // it, and that one refusal leaves the message waiting.
    #[tokio::test(start_paused = true)]
    async fn a_wake_that_may_pass_is_tried_again_while_the_message_waits() {
        let fake = FakeDevboxes::boat("box");
        let saving = || Err(WakeError::transient("Boat is still saving this machine"));
        fake.answers.lock().unwrap().extend([saving(), saving()]);
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let a = Chat::with(&["m1"]);
        wakes.sent("a", "box", false, a.waiting());
        settle().await;
        assert_eq!(fake.woken().len(), 1);
        tokio::time::sleep(RETRY).await;
        assert_eq!(fake.woken().len(), 2);
        tokio::time::sleep(RETRY * 2).await;
        assert_eq!(fake.woken().len(), 3, "the third try wakes it");
        tokio::time::sleep(GIVE_UP).await;
        assert_eq!(fake.woken().len(), 3);

        // Never passes: tried until GIVE_UP after the message, then left
        // alone, through its nudges and through later sends for it.
        fake.answers.lock().unwrap().extend((0..100).map(|_| saving()));
        a.set(&["m2"]);
        wakes.sent("a", "box", false, a.waiting());
        tokio::time::sleep(GIVE_UP + RETRY_CAP).await;
        let tries = fake.woken().len() - 3;
        assert!((3..=10).contains(&tries), "{tries} tries");
        wakes.sent("a", "box", false, a.waiting());
        tokio::time::sleep(GIVE_UP).await;
        assert_eq!(fake.woken().len() - 3, tries);

        // A new message meanwhile: tried for GIVE_UP after it.
        a.set(&["m3"]);
        wakes.sent("a", "box", false, a.waiting());
        tokio::time::sleep(GIVE_UP / 2).await;
        a.set(&["m3", "m4"]);
        wakes.sent("a", "box", false, a.waiting());
        tokio::time::sleep(GIVE_UP / 2 + RETRY_CAP).await;
        let before = fake.woken().len();
        tokio::time::sleep(RETRY_CAP).await;
        assert!(fake.woken().len() > before, "still tried past the first message's GIVE_UP");

        // Its messages taken meanwhile (woken some other way): no more tries.
        let before = fake.woken().len();
        a.set(&[]);
        tokio::time::sleep(GIVE_UP).await;
        assert_eq!(fake.woken().len(), before);
        wakes.shutdown();
    }

    // Failure mode: a wake that can't succeed (signed out of Boat, billing)
    // runs again on every retried nudge.
    #[tokio::test(start_paused = true)]
    async fn a_wake_refused_for_good_waits_for_a_new_message() {
        let fake = FakeDevboxes::boat("box");
        fake.answers.lock().unwrap().push_back(Err(WakeError::from("Devbox authentication failed")));
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let a = Chat::with(&["m1"]);
        wakes.sent("a", "box", false, a.waiting());
        settle().await;
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(16)).await;
            wakes.sent("a", "box", false, a.waiting());
        }
        settle().await;
        assert_eq!(fake.woken().len(), 1);
        a.set(&["m1", "m2"]);
        wakes.sent("a", "box", false, a.waiting());
        settle().await;
        assert_eq!(fake.woken().len(), 2);
        wakes.shutdown();
    }

    #[tokio::test(start_paused = true)]
    async fn a_stopped_engine_wakes_nothing() {
        let fake = FakeDevboxes::boat("box");
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        wakes.shutdown();
        wakes.sent("a", "box", false, Chat::with(&["m1"]).waiting());
        settle().await;
        assert!(fake.woken().is_empty());
    }
}
