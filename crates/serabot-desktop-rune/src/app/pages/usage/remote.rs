//! Data the usage page asks the server for itself: fetched on a thread, read
//! by the view, never awaited on the UI thread.

use std::sync::{Arc, Mutex, MutexGuard};

use serabot_desktop::ApiClient;

use crate::app::App;

pub const OFFLINE: &str = "Not connected to the server.";

#[derive(Debug)]
pub struct Slot<T> {
    pub value: Option<T>,
    pub busy: bool,
    pub error: Option<String>,
    /// What the last action said, such as "Sent.".
    pub notice: Option<String>,
    /// What `value` was asked for, so it is asked again when that changes.
    key: String,
    /// Grows each time `value` changes, so text fields can follow it.
    pub revision: u64,
    /// A snapshot or test put `value` here: never fetch over it.
    seeded: bool,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            value: None,
            busy: false,
            error: None,
            notice: None,
            key: String::new(),
            revision: 0,
            seeded: false,
        }
    }
}

pub struct Remote<T>(Arc<Mutex<Slot<T>>>);

impl<T> Default for Remote<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

/// A client for the signed-in server.
pub fn client(app: &App) -> Option<ApiClient> {
    let credentials = app.session.credentials.clone()?;
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone()).ok()
}

impl<T: Send + 'static> Remote<T> {
    pub fn get(&self) -> MutexGuard<'_, Slot<T>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn busy(&self) -> bool {
        self.get().busy
    }

    pub fn seed(&self, value: T) {
        let mut slot = self.get();
        slot.value = Some(value);
        slot.seeded = true;
        slot.revision += 1;
    }

    /// Fetch for `key`. A value already there stays on screen meanwhile.
    pub fn load(&self, key: &str, run: impl FnOnce() -> Result<T, String> + Send + 'static) {
        {
            let mut slot = self.get();
            if slot.seeded || slot.busy {
                return;
            }
            slot.key = key.to_owned();
        }
        self.spawn(run, None);
    }

    /// A change the person asked for. `done` is shown once it succeeds.
    pub fn act(
        &self,
        run: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: Option<&'static str>,
    ) {
        if !self.get().busy {
            self.spawn(run, done);
        }
    }

    pub fn fail(&self, message: impl Into<String>) {
        let mut slot = self.get();
        slot.error = Some(message.into());
        slot.notice = None;
    }

    fn spawn(
        &self,
        run: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: Option<&'static str>,
    ) {
        {
            let mut slot = self.get();
            slot.busy = true;
            slot.error = None;
            slot.notice = None;
        }
        let shared = Arc::clone(&self.0);
        std::thread::spawn(move || {
            let result = run();
            let mut slot = shared.lock().unwrap_or_else(|e| e.into_inner());
            slot.busy = false;
            match result {
                Ok(value) => {
                    slot.value = Some(value);
                    slot.revision += 1;
                    slot.notice = done.map(str::to_owned);
                }
                Err(error) => slot.error = Some(error),
            }
        });
    }
}
