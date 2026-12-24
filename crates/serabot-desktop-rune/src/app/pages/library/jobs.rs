//! Work off the UI thread for the Library and Projects pages.
//!
//! The copied `Session` has no calls for these pages, so each request runs on
//! its own thread and hands a closure back. Rune has no cross-thread wake for
//! a page, so while a request is out the page asks for the next presented
//! frame and collects the replies there.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::Tx;
use serabot_desktop::ApiClient;
use serabot_desktop::worker::Credentials;

use crate::app::App;

pub const NOT_SIGNED_IN: &str = "You are not signed in. Sign in and try again.";

type Done = Box<dyn FnOnce(&mut App, &mut Tx) + Send>;
/// Where a page keeps its queue.
pub type Get = fn(&mut App) -> &mut Jobs;

pub struct Jobs {
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    pending: usize,
    pumping: bool,
}

impl Default for Jobs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Jobs {
            tx,
            rx,
            pending: 0,
            pumping: false,
        }
    }
}

/// Runs `work` on a thread and `done` back on the UI thread.
pub fn spawn<T: Send + 'static>(
    app: &mut App,
    tx: &mut Tx,
    get: Get,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut App, T, &mut Tx) + Send + 'static,
) {
    let jobs = get(app);
    let sender = jobs.tx.clone();
    let started = std::thread::Builder::new()
        .name("serabot-rune-files".into())
        .spawn(move || {
            let value = work();
            let _ = sender.send(Box::new(move |app: &mut App, tx: &mut Tx| {
                done(app, value, tx)
            }));
        });
    if started.is_ok() {
        jobs.pending += 1;
        pump(app, tx, get);
    }
}

/// A server call for the signed-in account. Without one, `done` gets the
/// signed-out sentence at once. A reply for a previous account is dropped.
pub fn call<T: Send + 'static>(
    app: &mut App,
    tx: &mut Tx,
    get: Get,
    work: impl FnOnce(&ApiClient) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&mut App, Result<T, String>, &mut Tx) + Send + 'static,
) {
    with_credentials(
        app,
        tx,
        get,
        move |creds| {
            let client = ApiClient::new(creds.endpoint.clone(), creds.token.clone())
                .map_err(|e| e.to_string())?;
            work(&client)
        },
        done,
    );
}

/// Like [`call`] for helpers that take the credentials themselves.
pub fn with_credentials<T: Send + 'static>(
    app: &mut App,
    tx: &mut Tx,
    get: Get,
    work: impl FnOnce(&Credentials) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&mut App, Result<T, String>, &mut Tx) + Send + 'static,
) {
    let Some(creds) = app.session.credentials.clone() else {
        done(app, Err(NOT_SIGNED_IN.to_owned()), tx);
        return;
    };
    let owner = creds.clone();
    spawn(
        app,
        tx,
        get,
        move || work(&creds),
        move |app, result, tx| {
            if same_account(app.session.credentials.as_ref(), &owner) {
                done(app, result, tx);
            }
        },
    );
}

fn same_account(now: Option<&Arc<Credentials>>, then: &Arc<Credentials>) -> bool {
    now.is_some_and(|now| Arc::ptr_eq(now, then))
}

/// Delivers the replies that have arrived.
pub fn drain(app: &mut App, tx: &mut Tx, get: Get) {
    loop {
        let jobs = get(app);
        let Ok(done) = jobs.rx.try_recv() else { break };
        jobs.pending = jobs.pending.saturating_sub(1);
        done(app, tx);
    }
}

/// Starts collecting replies, unless that is already under way.
fn pump(app: &mut App, tx: &mut Tx, get: Get) {
    let jobs = get(app);
    if jobs.pumping {
        return;
    }
    jobs.pumping = true;
    next_frame(tx, get);
}

fn next_frame(tx: &mut Tx, get: Get) {
    tx.hold_frame(Duration::from_millis(100));
    tx.after_presented(move |app: &mut App, _, tx: &mut Tx| {
        drain(app, tx, get);
        let jobs = get(app);
        if jobs.pending > 0 {
            next_frame(tx, get);
        } else {
            jobs.pumping = false;
        }
    });
}

/// Picks the collection loop up again when the page comes back on screen
/// with requests still out (the frame callback may have been discarded).
pub fn resume(app: &mut App, tx: &mut Tx, get: Get) {
    drain(app, tx, get);
    let jobs = get(app);
    jobs.pumping = false;
    if jobs.pending > 0 {
        pump(app, tx, get);
    }
}

/// Today's UTC date as `YYYY-MM-DD`.
pub fn today() -> String {
    day_of(serabot_desktop::workflows::now_secs() as i64)
}

/// The UTC date of a Unix time (civil-from-days).
pub fn day_of(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}
