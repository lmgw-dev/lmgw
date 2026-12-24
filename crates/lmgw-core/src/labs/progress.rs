//! Where a lab's running job stands (video-generation design §5): the
//! latest report of each group whose request is out, for the page that
//! asked. A clip takes minutes, and the run route answers once, at the end:
//! the page reads this meanwhile.
//!
//! Only the latest report is kept, and only while the run's handler lives:
//! its [`Reporting`] removes the group when dropped, whether the run was
//! answered or its request went away. On the gateway's state rather than in
//! a `static`, for [`super::claims::CellClaims`]'s reason.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use lmgw_api_types::chat_media::ToolProgressFrame;

type Live = Arc<Mutex<HashMap<i64, Option<ToolProgressFrame>>>>;

/// The groups whose jobs run now, each with its latest report.
#[derive(Debug, Default, Clone)]
pub struct LabProgress {
    live: Live,
}

/// One running group's reports; the group leaves [`LabProgress`] when this
/// is dropped.
#[derive(Debug)]
pub struct Reporting {
    live: Live,
    group: i64,
}

impl LabProgress {
    /// Group `group`'s run begins: it is running, with no report yet.
    pub fn begin(&self, group: i64) -> Reporting {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(group, None);
        Reporting {
            live: self.live.clone(),
            group,
        }
    }

    /// Whether group `group` runs now, and its latest report.
    pub fn of(&self, group: i64) -> (bool, Option<ToolProgressFrame>) {
        match self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&group)
        {
            Some(latest) => (true, latest.clone()),
            None => (false, None),
        }
    }
}

impl Reporting {
    /// The group's latest report is `frame`.
    pub fn set(&self, frame: ToolProgressFrame) {
        if let Some(slot) = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&self.group)
        {
            *slot = Some(frame);
        }
    }
}

impl Drop for Reporting {
    fn drop(&mut self) {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmgw_api_types::chat_media::MediaPhase;

    #[test]
    fn a_group_reports_while_its_run_lives() {
        let all = LabProgress::default();
        assert_eq!(all.of(7), (false, None));
        let reporting = all.begin(7);
        assert_eq!(all.of(7), (true, None), "running, nothing said yet");
        reporting.set(ToolProgressFrame {
            call_id: "7".into(),
            phase: Some(MediaPhase::Generating),
            step: Some(3),
            ..Default::default()
        });
        reporting.set(ToolProgressFrame {
            call_id: "7".into(),
            phase: Some(MediaPhase::Generating),
            step: Some(4),
            ..Default::default()
        });
        let (running, latest) = all.of(7);
        assert!(running);
        assert_eq!(latest.and_then(|f| f.step), Some(4), "the latest only");
        assert_eq!(all.of(8), (false, None), "another group");
        drop(reporting);
        assert_eq!(all.of(7), (false, None), "gone with its run");
    }
}
