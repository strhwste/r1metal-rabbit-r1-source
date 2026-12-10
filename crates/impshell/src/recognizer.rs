//! The download of the device's own recognizer, at the owner's click: its server and its model fetched into parts
//! beside their places, taken up where they stopped, checked against their pinned SHA-256 and only then put in place.

use crate::crypto::Sum;
use crate::log;
use crate::net::web;
use crate::storage::Data;
use crate::sync::Board;
use crate::sys;
use crate::wifi::radio::{NetworkDown, Online};
use r1_funcore::asr::DIRECTORY;
use r1_funcore::asr::fetch::{self, Answer, FILES, File, Progress};
use r1_funcore::codec::http::{GET, READ_BYTES, Target};
use r1_funcore::domain::recognizer::{Phase, Report, State};
use r1_funcore::net::tls::Purpose;
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

// The most a read of the download may wait for its next bytes before the connection counts as lost.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

struct Shared {
    board: Board<State>,
    data: Data,
    online: Online,
}

impl Shared {
    fn note(&self, phase: Phase) {
        let is_told = self.board.lock().note(phase);
        if is_told {
            self.board.raise();
        }
    }

    // Whether every file lies in its place: only a file checked whole is ever given it.
    fn are_kept(&self) -> io::Result<bool> {
        for file in &FILES {
            if self.data.size(DIRECTORY, file.name)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn fetch_all(&self) -> io::Result<()> {
        let hold = self.online.hold().map_err(|fault| io::Error::other(fault.to_string()))?;
        for (index, file) in FILES.iter().enumerate() {
            if self.data.size(DIRECTORY, file.name)?.is_none() {
                let start = Instant::now();
                self.fetch(index, file, hold.down())?;
                log!("{}", file.to_kept_line(start.elapsed().as_millis() as u64));
            }
        }
        Ok(())
    }

    // Fetches one file into its part, from where an earlier download stopped, and gives it its place once it is whole.
    fn fetch(&self, index: usize, file: &File, down: &NetworkDown) -> io::Result<()> {
        let part = file.part_name();
        let kept = self.data.size(DIRECTORY, &part)?.unwrap_or(0);
        let mut from = file.resume_at(kept);
        let mut sum = Sum::new();
        if !fetch::is_anew(from) {
            self.sum_part(&part, &mut sum)?;
        }
        let mut target = Target::parse(file.url).ok_or_else(|| sys::invalid(fetch::Fault::BadRedirect.to_string()))?;
        let mut hops = 0;
        let written = loop {
            fetch::check_hops(hops).map_err(io::Error::other)?;
            let mut stream = web::reach(&target, Purpose::Http, down)?;
            stream.set_timeout(READ_TIMEOUT);
            let range = file.range(from);
            let headers: Vec<(&str, &str)> = range.iter().map(|range| ("Range", range.as_str())).collect();
            let answer = web::ask_once(stream, (GET, &target), (&headers, &[]), |answer| {
                match file.check_answer(&answer.head, &target, from).map_err(io::Error::other)? {
                    Answer::Redirect(next) => Ok(Err(next)),
                    Answer::Body { from: at, is_anew } => {
                        if is_anew {
                            sum = Sum::new();
                        }
                        from = at;
                        self.write_part(index, file, answer, (from, is_anew), &mut sum).map(Ok)
                    }
                }
            })?;
            match answer {
                Ok(written) => break written,
                Err(next) => {
                    target = next;
                    hops += 1;
                }
            }
        };
        let checked = file.check_whole(written, &sum.hex());
        if let Err(fault) = checked {
            if fault.drops_part() {
                self.data.remove(DIRECTORY, &part)?;
            }
            return Err(io::Error::other(fault));
        }
        self.data.settle(DIRECTORY, &part, file.name, file.is_program)
    }

    // Adds what the part already holds to the sum, as the download goes on after it.
    fn sum_part(&self, part: &str, sum: &mut Sum) -> io::Result<()> {
        let mut reader = self.data.open(DIRECTORY, part)?;
        let mut piece = vec![0u8; READ_BYTES];
        loop {
            match reader.read(&mut piece)? {
                0 => return Ok(()),
                count => sum.add(&piece[..count]),
            }
        }
    }

    // Writes the body onto the part from `from` on, emptying it where the body begins the file anew; returns the part's size.
    fn write_part(
        &self,
        index: usize,
        file: &File,
        body: &mut impl Read,
        (from, is_anew): (u64, bool),
        sum: &mut Sum,
    ) -> io::Result<u64> {
        let mut part = self.data.extend(DIRECTORY, &file.part_name(), is_anew)?;
        let (mut piece, mut written) = (vec![0u8; READ_BYTES], from);
        loop {
            let count = body.read(&mut piece)?;
            if count == 0 {
                part.sync_data()?;
                return Ok(written);
            }
            part.write_all(&piece[..count])?;
            sum.add(&piece[..count]);
            written += count as u64;
            file.check_written(written).map_err(io::Error::other)?;
            self.note(Phase::Fetching(Progress::at(index, written)));
        }
    }
}

fn work(shared: &Shared) -> ! {
    let found = if shared.data.wait_settled() { shared.are_kept() } else { Ok(false) };
    match found {
        Ok(true) => shared.note(Phase::Kept),
        Ok(false) => shared.note(Phase::Absent),
        Err(e) => {
            log!("asr: looking for the recognizer's files: {e}");
            shared.note(Phase::Absent);
        }
    }
    loop {
        shared.board.wait(State::take_job);
        shared.note(Phase::Fetching(Progress::at(0, 0)));
        match shared.fetch_all() {
            Ok(()) => shared.note(Phase::Kept),
            Err(e) => {
                log!("asr: the recognizer's download came to nothing: {e}");
                shared.note(Phase::Failed);
            }
        }
    }
}

/// The main loop's handle of the recognizer's download.
pub struct Recognizer {
    shared: Arc<Shared>,
}

impl Recognizer {
    /// Starts the thread, which looks for the files once the partition is settled and fetches them when asked.
    pub fn start(data: Data, online: Online) -> io::Result<Recognizer> {
        let shared = Arc::new(Shared { board: Board::new(State::default())?, data, online });
        let worker = Arc::clone(&shared);
        sys::spawn_background("recognizer", move || work(&worker))?;
        Ok(Recognizer { shared })
    }

    /// Readable when where the files stand has changed.
    pub fn fd(&self) -> RawFd {
        self.shared.board.fd()
    }

    /// Takes the count of the owner's asks for a download.
    pub fn want(&self, asks: u32) {
        if self.shared.board.lock().want(asks) {
            self.shared.board.notify();
        }
    }

    /// Takes the report for the screen.
    pub fn latest(&self) -> Report {
        self.shared.board.take(State::take_report)
    }

    /// True while nothing is fetched.
    pub fn is_off(&self) -> bool {
        self.shared.board.lock().is_off()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::Epoll;
    use crate::wifi::radio::tests::without_networks;

    #[test]
    fn no_partition_finds_nothing() {
        let radio = without_networks();
        let recognizer = Recognizer::start(Data::unusable(), radio.online()).unwrap();
        let mut epoll = Epoll::with_fd(recognizer.fd());
        assert!(
            !epoll.wait(Some(Duration::from_secs(5))).unwrap().is_empty(),
            "the thread tells where the files stand"
        );
        assert_eq!(recognizer.latest().phase, Some(Phase::Absent), "a partition that never settles holds none");
        assert!(recognizer.is_off());
    }
}
