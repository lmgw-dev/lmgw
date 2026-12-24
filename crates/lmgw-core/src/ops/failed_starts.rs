//! The local models whose last start failed: when, and the line of what
//! the start said that names its cause ([`cause_line`]), kept per row until
//! its next start succeeds (`machine::after_start` clears it) so the Models
//! page can say so after the toast is gone (`/api/models/full`'s
//! `failed_starts`). In memory only.

use std::collections::HashMap;
use std::sync::Mutex;

use lmgw_api_types as dto;

use crate::runtime::registry::RuntimeError;
use crate::runtime::Class;

mod cause;
pub(crate) use cause::cause_line;

#[derive(Default)]
pub struct FailedStarts(Mutex<HashMap<(Class, String), dto::FailedStart>>);

impl FailedStarts {
    /// Keep `e` as `model_id`'s last failed start.
    pub(crate) fn record(&self, class: Class, model_id: &str, e: &RuntimeError) {
        let entry = dto::FailedStart {
            class: class.as_str().to_string(),
            model_id: model_id.to_string(),
            at: chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            line: cause_line(e),
        };
        self.lock().insert((class, model_id.to_string()), entry);
    }

    /// `model_id` started: its failure is over.
    pub(crate) fn clear(&self, class: Class, model_id: &str) {
        self.lock().remove(&(class, model_id.to_string()));
    }

    /// Every failed start kept, by class and model id.
    pub fn list(&self) -> Vec<dto::FailedStart> {
        let mut v: Vec<_> = self.lock().values().cloned().collect();
        v.sort_by(|a, b| (&a.class, &a.model_id).cmp(&(&b.class, &b.model_id)));
        v
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(Class, String), dto::FailedStart>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(logs: &[&str]) -> RuntimeError {
        RuntimeError::Start {
            class: Class::Chat,
            model_id: "m".into(),
            container_name: "c".into(),
            message: "the container exited with code 1 while the model was loading".into(),
            logs: logs.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn a_start_is_kept_until_the_next_one_succeeds() {
        let f = FailedStarts::default();
        f.record(Class::Chat, "m", &start(&["error: x"]));
        assert_eq!(f.list()[0].line, "error: x");
        assert_eq!(f.list().len(), 1);
        f.clear(Class::Chat, "m");
        assert!(f.list().is_empty());
    }
}
