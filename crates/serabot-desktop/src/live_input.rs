//! Input from the live browser view (0.74.38).
//!
//! Pointer, wheel and key events go through their own thread, not the console
//! state: they are batched ([`BATCH_EVERY`], at most [`MAX_BATCH_EVENTS`]),
//! mouse moves and wheel steps are coalesced, and nothing is ever reordered.
//! One request is in flight at a time. A server without the batch route gets
//! the older click, scroll, key and text inputs one by one. A failed request
//! is never replayed.

use crate::worker::Credentials;
use crate::{
    ApiClient, ApiError, BrowserInput, BrowserViewport, MAX_BATCH_EVENTS, MouseAction, MouseButton,
};
use secrecy::ExposeSecret;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

/// At most eight batches a second.
pub const BATCH_EVERY: Duration = Duration::from_millis(125);
/// At most thirty mouse moves a second are kept.
pub const MOVE_EVERY: Duration = Duration::from_millis(33);
/// A resize is sent once it has been still for this long.
pub const VIEWPORT_QUIET: Duration = Duration::from_millis(250);
/// Past this many waiting events, moves and wheel steps are dropped.
const SOFT_QUEUE: usize = 128;
const HARD_QUEUE: usize = 512;
const MAX_TEXT: usize = 2000;
const MAX_WHEEL: f64 = 5000.0;

/// Events waiting for the next batch, in the order they happened.
#[derive(Default)]
pub struct InputBatcher {
    queue: VecDeque<(Instant, BrowserInput)>,
    sent: Option<Instant>,
}

impl InputBatcher {
    pub fn push(&mut self, input: BrowserInput, now: Instant) {
        if let Some((at, last)) = self.queue.back_mut() {
            match (last, &input) {
                (
                    BrowserInput::Mouse {
                        action: MouseAction::Move,
                        x,
                        y,
                        button,
                        modifiers,
                    },
                    BrowserInput::Mouse {
                        action: MouseAction::Move,
                        x: new_x,
                        y: new_y,
                        button: new_button,
                        modifiers: new_modifiers,
                    },
                ) if button == new_button
                    && modifiers == new_modifiers
                    && now.saturating_duration_since(*at) < MOVE_EVERY =>
                {
                    (*x, *y) = (*new_x, *new_y);
                    return;
                }
                (
                    BrowserInput::Wheel { x, y, dx, dy },
                    BrowserInput::Wheel {
                        x: new_x,
                        y: new_y,
                        dx: more_x,
                        dy: more_y,
                    },
                ) => {
                    (*x, *y) = (*new_x, *new_y);
                    *dx = (*dx + more_x).clamp(-MAX_WHEEL, MAX_WHEEL);
                    *dy = (*dy + more_y).clamp(-MAX_WHEEL, MAX_WHEEL);
                    return;
                }
                (BrowserInput::Text { text }, BrowserInput::Text { text: more })
                    if text.chars().count() + more.chars().count() <= MAX_TEXT =>
                {
                    text.push_str(more);
                    return;
                }
                _ => {}
            }
        }
        // A button release or a key is never dropped before the hard limit.
        let droppable = matches!(
            input,
            BrowserInput::Wheel { .. }
                | BrowserInput::Mouse {
                    action: MouseAction::Move,
                    ..
                }
        );
        let limit = if droppable { SOFT_QUEUE } else { HARD_QUEUE };
        if self.queue.len() < limit {
            self.queue.push_back((now, input));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// How long until a batch is due; `None` while nothing waits.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        if self.queue.is_empty() {
            return None;
        }
        Some(self.sent.map_or(Duration::ZERO, |at| {
            BATCH_EVERY.saturating_sub(now.saturating_duration_since(at))
        }))
    }

    /// The next batch, whether or not it is due.
    pub fn take(&mut self, now: Instant) -> Vec<BrowserInput> {
        let count = self.queue.len().min(MAX_BATCH_EVENTS);
        if count > 0 {
            self.sent = Some(now);
        }
        self.queue.drain(..count).map(|(_, input)| input).collect()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }
}

/// The newest size, released once it stops changing.
#[derive(Default)]
pub struct ViewportDebounce {
    pending: Option<(Instant, BrowserViewport)>,
}

impl ViewportDebounce {
    pub fn push(&mut self, viewport: BrowserViewport, now: Instant) {
        self.pending = Some((now, viewport));
    }

    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.pending
            .map(|(at, _)| VIEWPORT_QUIET.saturating_sub(now.saturating_duration_since(at)))
    }

    pub fn take_due(&mut self, now: Instant) -> Option<BrowserViewport> {
        if self.wait(now) != Some(Duration::ZERO) {
            return None;
        }
        self.pending.take().map(|(_, viewport)| viewport)
    }

    pub fn clear(&mut self) {
        self.pending = None;
    }
}

/// The inputs an older server understands, for a batch: plain clicks, scrolls,
/// unmodified keys and text. A press and release becomes one click where it
/// was released.
pub fn legacy_inputs(events: &[BrowserInput]) -> Vec<BrowserInput> {
    const OLD_KEYS: &[&str] = &[
        "Enter",
        "Tab",
        "Escape",
        "Backspace",
        "Delete",
        "ArrowUp",
        "ArrowDown",
        "ArrowLeft",
        "ArrowRight",
        "Home",
        "End",
        "PageUp",
        "PageDown",
    ];
    let left = |button: &Option<MouseButton>| button.is_none_or(|b| b == MouseButton::Left);
    events
        .iter()
        .filter_map(|event| match event {
            BrowserInput::Click { x, y, button, .. } if left(button) => {
                Some(BrowserInput::click(*x, *y))
            }
            BrowserInput::Mouse {
                action: MouseAction::Up,
                x,
                y,
                button,
                ..
            } if left(button) => Some(BrowserInput::click(*x, *y)),
            BrowserInput::Wheel { dy, .. } if *dy != 0.0 => Some(BrowserInput::Scroll { dy: *dy }),
            BrowserInput::Key { key, modifiers }
                if modifiers.is_empty() && OLD_KEYS.contains(&key.as_str()) =>
            {
                Some(event.clone())
            }
            BrowserInput::Text { .. } | BrowserInput::Scroll { .. } => Some(event.clone()),
            _ => None,
        })
        .collect()
}

/// The browser the events are for.
#[derive(Clone)]
pub struct InputTarget {
    pub epoch: u64,
    pub id: String,
    pub credentials: Arc<Credentials>,
}

enum Message {
    Event(InputTarget, BrowserInput),
    Viewport(InputTarget, BrowserViewport),
    Copy(InputTarget),
    /// Control ended: forget what waits and give the page its usual size back.
    Release(InputTarget),
}

#[derive(Debug, PartialEq)]
pub enum InputOutcome {
    /// A batch was applied; the cursor under the pointer, when known.
    Applied(Option<String>),
    Copied(String),
    Failed(ApiError),
}

#[derive(Debug, PartialEq)]
pub struct InputDone {
    pub epoch: u64,
    pub id: String,
    pub outcome: InputOutcome,
}

/// The input thread. Dropping it ends the thread.
pub struct InputPump {
    messages: Sender<Message>,
    done: Receiver<InputDone>,
}

impl InputPump {
    pub fn start(wake: Arc<AtomicBool>) -> std::io::Result<Self> {
        let (messages, incoming) = mpsc::channel();
        let (results, done) = mpsc::channel();
        std::thread::Builder::new()
            .name("serabot-input".into())
            .spawn(move || Runner::new(results, wake).run(incoming))?;
        Ok(Self { messages, done })
    }

    pub fn send(&self, target: InputTarget, input: BrowserInput) {
        let _ = self.messages.send(Message::Event(target, input));
    }

    pub fn viewport(&self, target: InputTarget, viewport: BrowserViewport) {
        let _ = self.messages.send(Message::Viewport(target, viewport));
    }

    /// Read the page's selection, after the events already waiting.
    pub fn copy(&self, target: InputTarget) {
        let _ = self.messages.send(Message::Copy(target));
    }

    pub fn release(&self, target: InputTarget) {
        let _ = self.messages.send(Message::Release(target));
    }

    pub fn try_recv(&self) -> Option<InputDone> {
        self.done.try_recv().ok()
    }
}

struct Runner {
    results: Sender<InputDone>,
    wake: Arc<AtomicBool>,
    batcher: InputBatcher,
    viewport: ViewportDebounce,
    /// The browser the waiting events are for.
    target: Option<InputTarget>,
    /// The size last given to a page, and that page.
    resized: Option<(String, u64, BrowserViewport)>,
    /// The server (this connection) has no batch route.
    legacy: Option<u64>,
    client: Option<ApiClient>,
}

impl Runner {
    fn new(results: Sender<InputDone>, wake: Arc<AtomicBool>) -> Self {
        Self {
            results,
            wake,
            batcher: InputBatcher::default(),
            viewport: ViewportDebounce::default(),
            target: None,
            resized: None,
            legacy: None,
            client: None,
        }
    }

    fn run(mut self, incoming: Receiver<Message>) {
        loop {
            let now = Instant::now();
            let wait = [self.batcher.wait(now), self.viewport.wait(now)]
                .into_iter()
                .flatten()
                .min();
            let message = match wait {
                Some(wait) => match incoming.recv_timeout(wait) {
                    Ok(message) => Some(message),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
                None => match incoming.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return,
                },
            };
            if let Some(message) = message {
                self.take(message);
                // Queue everything that already arrived before sending.
                while let Ok(message) = incoming.try_recv() {
                    self.take(message);
                }
            }
            let now = Instant::now();
            if self.batcher.wait(now) == Some(Duration::ZERO) {
                self.flush_one();
            }
            if let Some(viewport) = self.viewport.take_due(Instant::now()) {
                self.resize(viewport);
            }
        }
    }

    /// Point at another browser, sending what waits for the previous one.
    fn aim(&mut self, target: InputTarget) {
        if let Some(old) = &self.target
            && (old.id != target.id || old.epoch != target.epoch)
        {
            if old.epoch == target.epoch {
                self.flush_all();
            }
            self.batcher.clear();
            self.viewport.clear();
        }
        self.target = Some(target);
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Event(target, input) => {
                self.aim(target);
                self.batcher.push(input, Instant::now());
            }
            Message::Viewport(target, viewport) => {
                self.aim(target);
                self.viewport.push(viewport, Instant::now());
            }
            Message::Copy(target) => {
                self.aim(target.clone());
                self.flush_all();
                let result = self
                    .client(&target)
                    .and_then(|client| client.browser_copy(&target.id));
                self.report(
                    &target,
                    result.map_or_else(InputOutcome::Failed, InputOutcome::Copied),
                );
            }
            Message::Release(target) => {
                self.batcher.clear();
                self.viewport.clear();
                if self
                    .resized
                    .as_ref()
                    .is_some_and(|(id, epoch, _)| id == &target.id && *epoch == target.epoch)
                {
                    self.resized = None;
                    if let Ok(client) = self.client(&target) {
                        // Best effort: the browser may be closed already.
                        let _ = client.browser_viewport(&target.id, BrowserViewport::DEFAULT);
                    }
                }
            }
        }
    }

    fn client(&mut self, target: &InputTarget) -> Result<&ApiClient, ApiError> {
        let credentials = &target.credentials;
        let reuse = self
            .client
            .as_ref()
            .is_some_and(|c| c.targets(&credentials.endpoint, &credentials.token));
        if !reuse {
            self.client = Some(ApiClient::new(
                credentials.endpoint.clone(),
                secrecy::SecretString::new(credentials.token.expose_secret().clone()),
            )?);
        }
        self.client.as_ref().ok_or(ApiError::Transport)
    }

    fn report(&self, target: &InputTarget, outcome: InputOutcome) {
        let sent = self.results.send(InputDone {
            epoch: target.epoch,
            id: target.id.clone(),
            outcome,
        });
        if sent.is_ok() {
            self.wake.store(true, Ordering::Release);
        }
    }

    fn flush_all(&mut self) {
        while !self.batcher.is_empty() {
            self.flush_one();
        }
    }

    fn flush_one(&mut self) {
        let events = self.batcher.take(Instant::now());
        let Some(target) = self.target.clone() else {
            return;
        };
        if events.is_empty() {
            return;
        }
        let legacy = self.legacy == Some(target.epoch);
        let result = self.client(&target).and_then(|client| {
            if !legacy {
                match client.browser_input_batch(&target.id, &events) {
                    Ok(ack) => return Ok((ack.cursor, false)),
                    // No such route: nothing was applied, so the older inputs
                    // can be sent instead.
                    Err(ApiError::Http(404 | 405)) => {}
                    Err(error) => return Err(error),
                }
            }
            let older = legacy_inputs(&events);
            for input in &older {
                client.browser_session_input(&target.id, input)?;
            }
            Ok((None, !older.is_empty()))
        });
        match result {
            Ok((cursor, older)) => {
                if older {
                    self.legacy = Some(target.epoch);
                }
                self.report(&target, InputOutcome::Applied(cursor));
            }
            Err(error) => {
                // What came after depended on this batch: drop it.
                self.batcher.clear();
                self.report(&target, InputOutcome::Failed(error));
            }
        }
    }

    fn resize(&mut self, viewport: BrowserViewport) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let same = self.resized.as_ref().is_some_and(|(id, epoch, last)| {
            id == &target.id && *epoch == target.epoch && *last == viewport
        });
        if same || self.legacy == Some(target.epoch) {
            return;
        }
        // An older server has no such route; the picture simply keeps its size.
        if self
            .client(&target)
            .and_then(|client| client.browser_viewport(&target.id, viewport))
            .is_ok()
        {
            self.resized = Some((target.id.clone(), target.epoch, viewport));
            self.wake.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Modifier;

    fn mouse(action: MouseAction, x: f64) -> BrowserInput {
        BrowserInput::Mouse {
            action,
            x,
            y: 0.0,
            button: Some(MouseButton::Left),
            modifiers: Vec::new(),
        }
    }

    fn wheel(dy: f64) -> BrowserInput {
        BrowserInput::Wheel {
            x: Some(1.0),
            y: Some(2.0),
            dx: 0.0,
            dy,
        }
    }

    #[test]
    fn moves_and_wheel_coalesce_without_reordering() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut batcher = InputBatcher::default();
        batcher.push(mouse(MouseAction::Down, 0.0), t0);
        batcher.push(mouse(MouseAction::Move, 1.0), t0);
        batcher.push(mouse(MouseAction::Move, 2.0), t0 + ms(10));
        batcher.push(mouse(MouseAction::Move, 3.0), t0 + ms(40));
        batcher.push(mouse(MouseAction::Up, 3.0), t0 + ms(41));
        batcher.push(wheel(10.0), t0 + ms(42));
        batcher.push(wheel(9000.0), t0 + ms(43));
        batcher.push(BrowserInput::key("a"), t0 + ms(44));
        batcher.push(wheel(1.0), t0 + ms(45));
        assert_eq!(
            batcher.take(t0 + ms(50)),
            vec![
                mouse(MouseAction::Down, 0.0),
                mouse(MouseAction::Move, 2.0),
                mouse(MouseAction::Move, 3.0),
                mouse(MouseAction::Up, 3.0),
                wheel(5000.0),
                BrowserInput::key("a"),
                wheel(1.0),
            ]
        );
    }

    #[test]
    fn batches_are_spaced_and_capped() {
        let t0 = Instant::now();
        let mut batcher = InputBatcher::default();
        assert_eq!(batcher.wait(t0), None);
        for _ in 0..40 {
            batcher.push(BrowserInput::key("a"), t0);
        }
        assert_eq!(batcher.wait(t0), Some(Duration::ZERO));
        assert_eq!(batcher.take(t0).len(), MAX_BATCH_EVENTS);
        assert_eq!(batcher.wait(t0), Some(BATCH_EVERY));
        assert_eq!(batcher.wait(t0 + BATCH_EVERY), Some(Duration::ZERO));
        assert_eq!(batcher.take(t0 + BATCH_EVERY).len(), 8);
        // A full queue still takes the release, not another move.
        for n in 0..SOFT_QUEUE {
            batcher.push(BrowserInput::key(if n % 2 == 0 { "a" } else { "b" }), t0);
        }
        batcher.push(mouse(MouseAction::Move, 1.0), t0);
        batcher.push(mouse(MouseAction::Up, 1.0), t0);
        let mut all = Vec::new();
        while !batcher.is_empty() {
            all.extend(batcher.take(t0));
        }
        assert_eq!(all.len(), SOFT_QUEUE + 1);
        assert_eq!(all.last(), Some(&mouse(MouseAction::Up, 1.0)));
    }

    #[test]
    fn resizes_wait_for_quiet() {
        let t0 = Instant::now();
        let mut debounce = ViewportDebounce::default();
        debounce.push(BrowserViewport::clamped(100.0, 5000.0, 3.0), t0);
        let later = t0 + Duration::from_millis(200);
        debounce.push(BrowserViewport::clamped(800.0, 600.0, 1.25), later);
        assert_eq!(debounce.take_due(t0 + VIEWPORT_QUIET), None);
        let due = debounce.take_due(later + VIEWPORT_QUIET).unwrap();
        assert_eq!((due.width, due.height, due.dpr), (800, 600, 1.25));
        let clamped = BrowserViewport::clamped(100.0, 5000.0, 3.0);
        assert_eq!(
            (clamped.width, clamped.height, clamped.dpr),
            (320, 1200, 2.0)
        );
    }

    #[test]
    fn an_older_server_gets_the_older_inputs() {
        let events = [
            mouse(MouseAction::Down, 1.0),
            mouse(MouseAction::Move, 2.0),
            mouse(MouseAction::Up, 3.0),
            BrowserInput::Click {
                x: 4.0,
                y: 5.0,
                button: Some(MouseButton::Right),
                count: Some(1),
                modifiers: Vec::new(),
            },
            wheel(7.0),
            BrowserInput::Key {
                key: "a".into(),
                modifiers: vec![Modifier::Ctrl],
            },
            BrowserInput::key("Enter"),
        ];
        assert_eq!(
            legacy_inputs(&events),
            vec![
                BrowserInput::click(3.0, 0.0),
                BrowserInput::Scroll { dy: 7.0 },
                BrowserInput::key("Enter"),
            ]
        );
    }
}
