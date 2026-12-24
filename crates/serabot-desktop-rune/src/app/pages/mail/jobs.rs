//! Mail's background requests. Each call runs on its own thread with the
//! member's own credentials; the answer is applied on the UI thread when the
//! page next pumps. A deferred call (move, delete) keeps its own timer, so it
//! still reaches the server if the member leaves Mail during the Undo window.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use rune::Tx;
use serabot_desktop::ApiClient;

use crate::app::App;

type Payload = Box<dyn Any + Send>;
type Then = Box<dyn FnOnce(&mut App, Payload, &mut Tx)>;
type Reply = (u64, Option<Payload>);

pub struct Jobs {
    send: Sender<Reply>,
    recv: Receiver<Reply>,
    arrived: Arc<AtomicUsize>,
    taken: usize,
    next: u64,
    waiting: HashMap<u64, (&'static str, Then)>,
    /// Every call made, by name, for tests.
    #[cfg(test)]
    pub log: Vec<&'static str>,
}

impl Default for Jobs {
    fn default() -> Self {
        let (send, recv) = channel();
        Self {
            send,
            recv,
            arrived: Arc::default(),
            taken: 0,
            next: 0,
            waiting: HashMap::new(),
            #[cfg(test)]
            log: Vec::new(),
        }
    }
}

impl Jobs {
    /// Answers are waiting to be applied.
    pub fn ready(&self) -> bool {
        self.arrived.load(Ordering::Acquire) > self.taken
    }

    pub fn busy(&self) -> bool {
        !self.waiting.is_empty()
    }

    fn register(&mut self, name: &'static str, then: Then) -> u64 {
        self.next += 1;
        self.waiting.insert(self.next, (name, then));
        #[cfg(test)]
        self.log.push(name);
        self.next
    }
}

fn typed<T: Send + 'static>(
    then: impl FnOnce(&mut App, Result<T, String>, &mut Tx) + 'static,
) -> Then {
    Box::new(move |app, payload, tx| {
        if let Ok(result) = payload.downcast::<Result<T, String>>() {
            then(app, *result, tx);
        }
    })
}

/// Queues `job` and applies `then` with its answer.
pub fn call<T: Send + 'static>(
    app: &mut App,
    name: &'static str,
    job: impl FnOnce(&ApiClient) -> Result<T, String> + Send + 'static,
    then: impl FnOnce(&mut App, Result<T, String>, &mut Tx) + 'static,
) {
    start(app, name, None, job, then);
}

/// [`call`] that waits `delay` first. `ctl` cancels it (`true`) or sends it
/// now (`false`).
pub fn call_later<T: Send + 'static>(
    app: &mut App,
    name: &'static str,
    ctl: Receiver<bool>,
    delay: Duration,
    job: impl FnOnce(&ApiClient) -> Result<T, String> + Send + 'static,
    then: impl FnOnce(&mut App, Result<T, String>, &mut Tx) + 'static,
) {
    start(app, name, Some((ctl, delay)), job, then);
}

fn start<T: Send + 'static>(
    app: &mut App,
    name: &'static str,
    wait: Option<(Receiver<bool>, Duration)>,
    job: impl FnOnce(&ApiClient) -> Result<T, String> + Send + 'static,
    then: impl FnOnce(&mut App, Result<T, String>, &mut Tx) + 'static,
) {
    let creds = app.session.credentials.clone();
    let jobs = &mut app.ui.mail.jobs;
    let id = jobs.register(name, typed(then));
    let (send, arrived) = (jobs.send.clone(), jobs.arrived.clone());
    let finish = move |payload: Option<Payload>| {
        if send.send((id, payload)).is_ok() {
            arrived.fetch_add(1, Ordering::Release);
        }
    };
    let Some(creds) = creds else {
        // Tests answer by hand. A running app is always signed in here.
        if !cfg!(test) {
            finish(Some(Box::new(Err::<T, String>(
                "Not signed in.".to_owned(),
            ))));
        }
        return;
    };
    let work = move || {
        if let Some((ctl, delay)) = wait {
            match ctl.recv_timeout(delay) {
                Ok(true) => return finish(None),
                Ok(false) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
            }
        }
        let result = ApiClient::new(creds.endpoint.clone(), creds.token.clone())
            .map_err(|e| e.to_string())
            .and_then(|client| job(&client));
        finish(Some(Box::new(result)));
    };
    if let Err(err) = std::thread::Builder::new()
        .name("serabot-mail".into())
        .spawn(work)
    {
        app.session.push_toast(
            serabot_desktop::session::ToastTone::Error,
            format!("Could not start the request: {err}"),
        );
    }
}

/// Applies every answer that has arrived.
pub fn drain(app: &mut App, tx: &mut Tx) {
    loop {
        let jobs = &mut app.ui.mail.jobs;
        let Ok((id, payload)) = jobs.recv.try_recv() else {
            return;
        };
        jobs.taken += 1;
        if let Some((_, then)) = jobs.waiting.remove(&id)
            && let Some(payload) = payload
        {
            then(app, payload, tx);
        }
    }
}

/// Answers the oldest waiting call named `name`, as the server would.
#[cfg(test)]
pub fn answer<T: Send + 'static>(
    app: &mut App,
    tx: &mut Tx,
    name: &str,
    result: Result<T, String>,
) {
    let id = app
        .ui
        .mail
        .jobs
        .waiting
        .iter()
        .filter(|(_, (n, _))| *n == name)
        .map(|(id, _)| *id)
        .min()
        .unwrap_or_else(|| panic!("no call named {name} is waiting"));
    let (_, then) = app.ui.mail.jobs.waiting.remove(&id).expect("waiting");
    then(app, Box::new(result), tx);
}
