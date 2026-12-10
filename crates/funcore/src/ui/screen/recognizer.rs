//! The line of the device's own recognizer among the notes' settings: where its files stand, and the click that fetches them.

use crate::asr::fetch::Progress;
use crate::domain::recognizer::{Phase, Report};
use crate::domain::uses::Use;
use crate::ui::Ui;
use alloc::string::String;
use core::fmt::Write;

const LOOKING: &str = "LOOKING";
const KEPT: &str = "ON THE DEVICE";
const FAILED: &str = "FAILED, CLICK TO TRY AGAIN";
const MEGABYTE: u64 = 1_000_000;

impl Ui {
    /// The count of the owner's asks for the recognizer's download, which the part takes.
    pub const fn recognizer_asks(&self) -> u32 {
        self.recognizer_asks
    }

    // A click on the line: a download asked for where the files are missing or the last one failed.
    pub(super) fn ask_recognizer(&mut self) {
        if self.recognizer.is_askable() {
            self.recognizer_asks = self.recognizer_asks.wrapping_add(1);
        }
    }

    pub(super) fn write_recognizer(&self, text: &mut String) {
        match self.recognizer {
            Phase::Unknown => text.push_str(LOOKING),
            Phase::Absent => {
                let total = Progress::at(0, 0).total;
                let _ = write!(text, "CLICK TO FETCH {} MB", total.div_ceil(MEGABYTE));
            }
            Phase::Fetching(progress) => drop(write!(text, "FETCHING, {}%", progress.percent())),
            Phase::Kept => text.push_str(KEPT),
            Phase::Failed => text.push_str(FAILED),
        }
    }

    /// Takes where the recognizer's files stand; true if what shows changed.
    #[must_use]
    pub fn take_recognizer_report(&mut self, report: &Report) -> bool {
        let Some(phase) = report.phase else { return false };
        self.recognizer = phase;
        self.redeal_lines(&[Use::Recognizer])
    }
}
