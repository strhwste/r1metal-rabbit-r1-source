//! The device's own recognizer as the owner sees it: whether its files are on the device, and the download of them
//! that the owner's click asks for.

use crate::asr::fetch::Progress;

/// Where the recognizer's files stand.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    /// Not looked at yet.
    #[default]
    Unknown,
    /// Not on the device, or not whole.
    Absent,
    /// Being fetched, so far.
    Fetching(Progress),
    /// On the device and checked.
    Kept,
    /// The last download came to nothing; a click tries again.
    Failed,
}

impl Phase {
    // True where a click asks for a download.
    pub(crate) fn is_askable(self) -> bool {
        matches!(self, Phase::Absent | Phase::Failed)
    }
}

/// What the main loop takes of the download.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Report {
    /// Where the files stand, where it changed.
    pub phase: Option<Phase>,
}

/// The download's state, shared by its thread and the main loop.
#[derive(Debug, Default)]
pub struct State {
    // The count of the owner's asks last taken, and whether one waits for the thread.
    asks: u32,
    is_asked: bool,
    // Whether the thread fetches, and where the files stand.
    is_busy: bool,
    phase: Phase,
    report: Report,
}

impl State {
    /// Takes the count of the owner's asks; true where a new one is to be served.
    pub fn want(&mut self, asks: u32) -> bool {
        if asks == self.asks {
            return false;
        }
        self.asks = asks;
        self.is_asked = !self.is_busy && self.phase.is_askable();
        self.is_asked
    }

    /// The thread's next job: true for a download asked for, which it now does.
    pub fn take_job(&mut self) -> Option<()> {
        if !self.is_asked {
            return None;
        }
        self.is_asked = false;
        self.is_busy = true;
        Some(())
    }

    /// Notes where the files stand; true where the main loop is to be told.
    pub fn note(&mut self, phase: Phase) -> bool {
        if matches!(phase, Phase::Kept | Phase::Absent | Phase::Failed) {
            self.is_busy = false;
        }
        let is_same = match (self.phase, phase) {
            (Phase::Fetching(was), Phase::Fetching(now)) => was.percent() == now.percent(),
            (was, now) => was == now,
        };
        if !is_same {
            self.phase = phase;
            self.report.phase = Some(phase);
        }
        !is_same
    }

    /// Takes the report.
    pub fn take_report(&mut self) -> Report {
        core::mem::take(&mut self.report)
    }

    /// True while nothing is fetched.
    pub fn is_off(&self) -> bool {
        !self.is_busy && !self.is_asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_served_once() {
        let mut state = State::default();
        assert!(!state.want(1) && state.take_job().is_none(), "nothing is asked while the files are not looked at");
        let _ = state.note(Phase::Absent);
        assert!(state.want(2) && !state.is_off());
        assert_eq!(state.take_job(), Some(()));
        assert!(!state.want(3), "an ask while fetching is no second download");
        assert_eq!(state.take_job(), None);
        let _ = state.note(Phase::Fetching(Progress { done: 1, total: 2 }));
        assert!(!state.is_off());
        let _ = state.note(Phase::Failed);
        assert!(state.is_off() && state.want(4), "a failed download is asked again");
        assert!(!state.want(4), "the same count is no new ask");
    }

    #[test]
    fn report_tells_changes() {
        let mut state = State::default();
        let _ = state.note(Phase::Kept);
        assert_eq!(state.take_report().phase, Some(Phase::Kept));
        let _ = state.note(Phase::Kept);
        assert_eq!(state.take_report(), Report::default(), "no change, nothing told");
        let at = |done| Phase::Fetching(Progress { done, total: 1000 });
        let _ = state.note(at(10));
        let _ = state.note(at(15));
        assert_eq!(state.take_report().phase, Some(at(10)), "a step within the same percent is not told");
        let _ = state.note(at(20));
        assert_eq!(state.take_report().phase, Some(at(20)));
        assert!(!state.want(1), "files kept ask for nothing");
    }
}
