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
//!   so a box that has just stopped still looks it. [`RECHECK`] later, if the
//!   message still waits and the device's presence isn't live, it's woken.
//!
//! A wake is [`crate::devbox::wake_signed_in`], the one Settings → Devices
//! runs: this build's channel, the exact engine awaited, the sign-in fenced.
//! One runs per device at a time, and only while a send's message (a run or
//! a steer) waits for it. A wake that waiting can fix (the box still saving
//! its snapshot, a step out of time) is tried again, backing off, for up to
//! [`GIVE_UP`] after the latest send; any other failure is logged, and a
//! later send tries again.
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

/// How long after a send to a connected host it's looked at again: longer
/// than the Edge counts a silent host live (`HOST_LIVENESS_MS`, 75 s).
const RECHECK: Duration = Duration::from_secs(90);
/// The first wait before a wake that waiting can fix is tried again; it doubles.
const RETRY: Duration = Duration::from_secs(30);
const RETRY_CAP: Duration = Duration::from_secs(5 * 60);
/// How long after its latest send a devbox is still woken for it.
const GIVE_UP: Duration = Duration::from_secs(30 * 60);
/// How long after a device's wake ended (woken, or failed for good) later
/// sends leave it alone: a send's nudge is retried until its rows are at the
/// Edge, and a device room no host has claimed answers each one 404.
const WAKE_GAP: Duration = Duration::from_secs(30);

/// Whether a send's message still waits for its host: a run or a steer the
/// host hasn't taken.
pub(crate) type Waiting = Arc<dyn Fn() -> bool + Send + Sync>;

pub(crate) type WakeFuture = Pin<Box<dyn Future<Output = Result<(), WakeError>> + Send>>;

/// What a send's wake reads and does: this engine's devices, or a test's.
pub(crate) trait Devboxes: Send + Sync + 'static {
    /// Whether `device` is a Boat devbox (its row's binding).
    fn boat(&self, device: &str) -> bool;
    /// Whether `device`'s presence is live.
    fn live(&self, device: &str) -> bool;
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

    fn live(&self, device: &str) -> bool {
        self.workspace.peer_liveness(device) == PeerLiveness::Live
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
    /// When each device's latest wake ended.
    ended: HashMap<String, Instant>,
    /// Sends to a connected host waiting to be looked at again, by device
    /// and chat.
    rechecks: HashSet<(String, String)>,
}

struct Sends {
    /// By chat (a send's retried nudges ask again for the same message).
    waiting: HashMap<String, Waiting>,
    /// [`GIVE_UP`] after the latest.
    until: Instant,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// if it wasn't, and looked at again after [`RECHECK`] if it was.
    pub(crate) fn sent(&self, chat: &str, device: &str, connected: bool, waiting: Waiting) {
        if self.inner.stop.is_cancelled() || !self.inner.devboxes.boat(device) {
            return;
        }
        if connected {
            self.recheck(chat, device, waiting);
        } else {
            self.wake(chat, device, waiting);
        }
    }

    fn recheck(&self, chat: &str, device: &str, waiting: Waiting) {
        let key = (device.to_owned(), chat.to_owned());
        if !lock(&self.inner.state).rechecks.insert(key.clone()) {
            return;
        }
        let this = self.handle();
        tokio::spawn(async move {
            tokio::select! {
                _ = this.inner.stop.cancelled() => return,
                _ = tokio::time::sleep(RECHECK) => {}
            }
            lock(&this.inner.state).rechecks.remove(&key);
            let (device, chat) = key;
            if !this.inner.devboxes.live(&device) && waiting() {
                tracing::info!(%device, %chat, "crew: a send's devbox went quiet; waking it");
                this.wake(&chat, &device, waiting);
            }
        });
    }

    fn wake(&self, chat: &str, device: &str, waiting: Waiting) {
        {
            let mut state = lock(&self.inner.state);
            let until = Instant::now() + GIVE_UP;
            if let Some(sends) = state.waking.get_mut(device) {
                sends.waiting.insert(chat.to_owned(), waiting);
                sends.until = until;
                return;
            }
            if state.ended.get(device).is_some_and(|at| at.elapsed() < WAKE_GAP) {
                return;
            }
            let waiting = HashMap::from([(chat.to_owned(), waiting)]);
            state.waking.insert(device.to_owned(), Sends { waiting, until });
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

    /// Wake `device` while a send's message waits for it, trying again after
    /// a failure that waiting can fix until [`GIVE_UP`] after the latest send.
    async fn wake_while_waiting(&self, device: &str) {
        let mut backoff = RETRY;
        loop {
            // The sends whose messages still wait (read outside the lock: each
            // opens its chat).
            let sends = lock(&self.inner.state)
                .waking
                .get_mut(device)
                .map(|sends| std::mem::take(&mut sends.waiting))
                .unwrap_or_default();
            let still: Vec<(String, Waiting)> = sends.into_iter().filter(|(_, waiting)| waiting()).collect();
            {
                let mut state = lock(&self.inner.state);
                let Some(sends) = state.waking.get_mut(device) else { return };
                for (chat, waiting) in still {
                    // A send to that chat meanwhile asks for itself.
                    sends.waiting.entry(chat).or_insert(waiting);
                }
                if sends.waiting.is_empty() {
                    // Nothing waits. Settled in the lock a new send takes, so
                    // one after this starts a wake of its own.
                    state.waking.remove(device);
                    return;
                }
            }
            tracing::info!(%device, "crew: waking a devbox for a send");
            match self.inner.devboxes.wake(device).await {
                Ok(()) => tracing::info!(%device, "crew: a send's devbox is awake"),
                Err(error) if error.is_transient() => {
                    let until = lock(&self.inner.state).waking.get(device).map(|sends| sends.until);
                    if until.is_some_and(|until| Instant::now() + backoff < until) {
                        tracing::info!(%device, %error, retry_in = ?backoff, "crew: a send's devbox isn't awake yet; trying again");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(RETRY_CAP);
                        continue;
                    }
                    tracing::warn!(%device, %error, "crew: a send's devbox wasn't woken in time");
                }
                Err(error) => tracing::warn!(%device, %error, "crew: a send's devbox wasn't woken"),
            }
            let mut state = lock(&self.inner.state);
            state.waking.remove(device);
            state.ended.insert(device.to_owned(), Instant::now());
            return;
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

    fn live(&self, device: &str) -> bool {
        self.live.lock().unwrap().contains(device)
    }

    fn wake(&self, device: &str) -> WakeFuture {
        self.woken.lock().unwrap().push(device.to_owned());
        let answer = self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()));
        Box::pin(async move { answer })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    fn message(waits: bool) -> (Arc<AtomicBool>, Waiting) {
        let flag = Arc::new(AtomicBool::new(waits));
        let read = flag.clone();
        (flag, Arc::new(move || read.load(Ordering::SeqCst)))
    }

    /// Long enough for every spawned wake to run (a paused clock moves on
    /// only once all of them are idle).
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Failure modes: a send to a sleeping box wakes nothing, so its message
    // waits until someone notices; or each send (and each retried nudge) wakes
    // the box again while one wake is under way.
    #[tokio::test(start_paused = true)]
    async fn a_send_no_host_took_wakes_its_boat_devbox_once() {
        let fake = FakeDevboxes::boat("box");
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let (_, waits) = message(true);
        wakes.sent("a", "box", false, waits.clone());
        wakes.sent("a", "box", false, waits.clone());
        wakes.sent("b", "box", false, waits.clone());
        // Not a Boat devbox: a desktop, a Namespace box or a sandbox host.
        wakes.sent("c", "desktop", false, waits.clone());
        settle().await;
        assert_eq!(fake.woken(), ["box"]);
        // The send's retried nudges, while its rows reach the Edge.
        wakes.sent("a", "box", false, waits.clone());
        settle().await;
        assert_eq!(fake.woken(), ["box"]);
        // Its engine may have stopped since: a later send wakes it again.
        tokio::time::sleep(WAKE_GAP).await;
        wakes.sent("a", "box", false, waits);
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
        let (_, taken) = message(false);
        wakes.sent("a", "box", false, taken);
        settle().await;
        assert!(fake.woken().is_empty());
        wakes.shutdown();
    }

    // Failure mode: a box that stopped within the Edge's 75 s of host
    // liveness takes the nudge as connected, and its message waits for good.
    #[tokio::test(start_paused = true)]
    async fn a_send_a_host_took_is_looked_at_again_and_a_quiet_box_woken() {
        let fake = FakeDevboxes::boat("box");
        fake.live.lock().unwrap().insert("box".into());
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let (taken, waits) = message(true);
        wakes.sent("a", "box", true, waits.clone());
        tokio::time::sleep(RECHECK + Duration::from_secs(1)).await;
        assert!(fake.woken().is_empty(), "a live host takes its own messages");

        fake.live.lock().unwrap().clear();
        wakes.sent("a", "box", true, waits.clone());
        wakes.sent("a", "box", true, waits.clone());
        tokio::time::sleep(RECHECK - Duration::from_secs(1)).await;
        assert!(fake.woken().is_empty(), "looked at again only after the Edge's liveness ran out");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(fake.woken(), ["box"]);

        taken.store(false, Ordering::SeqCst);
        wakes.sent("b", "box", true, waits);
        tokio::time::sleep(RECHECK + Duration::from_secs(1)).await;
        assert_eq!(fake.woken(), ["box"], "nothing waits any more");
        wakes.shutdown();
    }

    // Failure mode: a send just after the box stopped finds Boat still saving
    // it, and that one refusal leaves the message waiting.
    #[tokio::test(start_paused = true)]
    async fn a_wake_waiting_can_fix_is_tried_again_while_the_message_waits() {
        let fake = FakeDevboxes::boat("box");
        let saving = || Err(WakeError::transient("Boat is still saving this machine"));
        fake.answers.lock().unwrap().extend([saving(), saving()]);
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let (taken, waits) = message(true);
        wakes.sent("a", "box", false, waits.clone());
        settle().await;
        assert_eq!(fake.woken().len(), 1);
        tokio::time::sleep(RETRY).await;
        assert_eq!(fake.woken().len(), 2);
        tokio::time::sleep(RETRY * 2).await;
        assert_eq!(fake.woken().len(), 3, "the third try wakes it");
        tokio::time::sleep(GIVE_UP).await;
        assert_eq!(fake.woken().len(), 3);

        // Never fixed: tried until GIVE_UP after the send, then left alone.
        fake.answers.lock().unwrap().extend((0..100).map(|_| saving()));
        wakes.sent("a", "box", false, waits.clone());
        tokio::time::sleep(GIVE_UP + RETRY_CAP).await;
        let tries = fake.woken().len() - 3;
        assert!((3..=10).contains(&tries), "{tries} tries");
        tokio::time::sleep(GIVE_UP).await;
        assert_eq!(fake.woken().len() - 3, tries);

        // Its message taken meanwhile (woken some other way): no more tries.
        tokio::time::sleep(WAKE_GAP).await;
        wakes.sent("a", "box", false, waits);
        settle().await;
        let before = fake.woken().len();
        taken.store(false, Ordering::SeqCst);
        tokio::time::sleep(RETRY_CAP).await;
        assert_eq!(fake.woken().len(), before);
        wakes.shutdown();
    }

    // Failure mode: a wake that can't succeed (signed out of Boat, billing)
    // runs again on every retried nudge.
    #[tokio::test(start_paused = true)]
    async fn a_wake_that_failed_for_good_waits_for_a_later_send() {
        let fake = FakeDevboxes::boat("box");
        fake.answers.lock().unwrap().push_back(Err(WakeError::from("Devbox authentication failed")));
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        let (_, waits) = message(true);
        wakes.sent("a", "box", false, waits.clone());
        settle().await;
        wakes.sent("a", "box", false, waits.clone());
        settle().await;
        assert_eq!(fake.woken().len(), 1);
        tokio::time::sleep(WAKE_GAP).await;
        wakes.sent("a", "box", false, waits);
        settle().await;
        assert_eq!(fake.woken().len(), 2);
        wakes.shutdown();
    }

    #[tokio::test(start_paused = true)]
    async fn a_stopped_engine_wakes_nothing() {
        let fake = FakeDevboxes::boat("box");
        let wakes = DevboxSendWake::with(Box::new(fake.clone()));
        wakes.shutdown();
        let (_, waits) = message(true);
        wakes.sent("a", "box", false, waits);
        settle().await;
        assert!(fake.woken().is_empty());
    }
}
