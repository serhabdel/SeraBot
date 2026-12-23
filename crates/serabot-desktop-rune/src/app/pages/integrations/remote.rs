//! Server calls that `Session` has no method for (mail, WhatsApp link, custom
//! MCP servers, the social browser, the network relay, canary runs). A handler
//! starts the call on its own thread; a short watch loop hands the answer back
//! to the UI thread. Nothing here draws.

use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use rune::Tx;
use serabot_desktop::ApiClient;
use serabot_desktop::worker::Credentials;

use crate::app::App;

type Poll = Box<dyn FnMut(&mut App, &mut Tx) -> bool>;

/// Calls still waiting for an answer. One per page.
#[derive(Default)]
pub struct Inbox {
    pending: Vec<Poll>,
    watching: bool,
}

/// Which page's inbox a call belongs to.
pub type Slot = fn(&mut App) -> &mut Inbox;

/// Runs `job` off the UI thread and then `apply` on it. Without a sign-in the
/// answer is an error at once, so a button never stays busy.
pub fn run<T: Send + 'static>(
    app: &mut App,
    tx: &mut Tx,
    slot: Slot,
    job: impl FnOnce(Arc<Credentials>) -> Result<T, String> + Send + 'static,
    apply: impl FnOnce(&mut App, &mut Tx, Result<T, String>) + 'static,
) {
    let Some(credentials) = app.session.credentials.clone() else {
        apply(app, tx, Err("Not signed in.".to_owned()));
        return;
    };
    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("page-call".into())
        .spawn(move || {
            let _ = sender.send(job(credentials));
        });
    if let Err(error) = spawned {
        apply(app, tx, Err(error.to_string()));
        return;
    }
    let mut apply = Some(apply);
    let inbox = slot(app);
    inbox.pending.push(Box::new(move |app, tx| {
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("The request stopped early.".to_owned()),
        };
        if let Some(apply) = apply.take() {
            apply(app, tx, result);
        }
        true
    }));
    if !inbox.watching {
        inbox.watching = true;
        watch(tx, slot);
    }
}

fn watch(tx: &mut Tx, slot: Slot) {
    tx.after_presented(move |app: &mut App, _, tx| {
        let mut waiting = std::mem::take(&mut slot(app).pending);
        waiting.retain_mut(|poll| !poll(app, tx));
        // An `apply` may have started another call meanwhile.
        let inbox = slot(app);
        waiting.append(&mut inbox.pending);
        inbox.pending = waiting;
        if inbox.pending.is_empty() {
            inbox.watching = false;
        } else {
            watch(tx, slot);
        }
    });
}

/// A client for the signed-in server, for use inside a job.
pub fn client(credentials: &Credentials) -> Result<ApiClient, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())
}
