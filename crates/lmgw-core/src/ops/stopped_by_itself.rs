//! The local models whose container ended while they were ready, without
//! lmgw stopping it (`runtime::registry::exit_watch`): when, and the
//! sentence that says why ("stopped by itself: …"), kept per row until its
//! next start, which succeeds or fails, so the Models page can say so after
//! the live frame that dropped its "ready" (`/api/models/full`'s
//! `stopped_by_itself`). In memory only.

use std::collections::HashMap;
use std::sync::Mutex;

use lmgw_api_types as dto;

use crate::runtime::Class;

#[derive(Default)]
pub struct StoppedByItself(Mutex<HashMap<(Class, String), dto::StoppedByItself>>);

impl StoppedByItself {
    /// Keep `line` as `model_id`'s last end that lmgw did not cause.
    pub(crate) fn record(&self, class: Class, model_id: &str, line: &str) {
        let entry = dto::StoppedByItself {
            class: class.as_str().to_string(),
            model_id: model_id.to_string(),
            at: chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            line: line.to_string(),
        };
        self.lock().insert((class, model_id.to_string()), entry);
    }

    /// `model_id` was started again: what ended it is over.
    pub(crate) fn clear(&self, class: Class, model_id: &str) {
        self.lock().remove(&(class, model_id.to_string()));
    }

    /// Every one kept, by class and model id.
    pub fn list(&self) -> Vec<dto::StoppedByItself> {
        let mut v: Vec<_> = self.lock().values().cloned().collect();
        v.sort_by(|a, b| (&a.class, &a.model_id).cmp(&(&b.class, &b.model_id)));
        v
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(Class, String), dto::StoppedByItself>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
