//! The recognizer's files brought onto the device at the owner's word: where each comes from, what it must be, and
//! what an answer to its download says.
//!
//! Each file is fetched into a part beside its place, which a later download takes up where it stopped; only a part
//! of the file's whole size and SHA-256 takes the file's place.

use super::{BINARY_NAME, MODEL_BYTES, MODEL_NAME, MODEL_SHA256, MODEL_URL};
use crate::codec::http::{Head, Target};
use crate::storage::paths::new_name;
use alloc::format;
use alloc::string::String;
use core::fmt;

// Where the recognizer's server is published: a release of the fork, at its pinned tag.
const BINARY_URL: &str =
    "https://github.com/strhwste/r1metal-rabbit-r1-source/releases/download/asr-nemo-speech-abb0523/nemo-speech";
// The server's size in bytes, and its SHA-256 in hex, as `scripts/build-asr.sh` builds it from the pinned commit.
const BINARY_BYTES: u64 = 9_109_424;
const BINARY_SHA256: &str = "87efb378c18e69e27be14b219a55cb25901089ba5cdc3e8c163da39193e58e03";

// The redirects followed: a release and the model each send the asker on to their storage once.
const MAX_HOPS: usize = 4;
/// One file the recognizer needs on the device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct File {
    /// Its name in `super::DIRECTORY`.
    pub name: &'static str,
    /// Where it is fetched from.
    pub url: &'static str,
    /// Its whole size in bytes.
    pub bytes: u64,
    // Its SHA-256 in lower case hex.
    sha256: &'static str,
    /// True where it is run, and so kept executable.
    pub is_program: bool,
}

/// The server, and the model it is started with, in the order they are fetched: the small one first.
pub const FILES: [File; 2] = [
    File { name: BINARY_NAME, url: BINARY_URL, bytes: BINARY_BYTES, sha256: BINARY_SHA256, is_program: true },
    File { name: MODEL_NAME, url: MODEL_URL, bytes: MODEL_BYTES, sha256: MODEL_SHA256, is_program: false },
];

impl File {
    /// The name its download is kept under until it is whole and checked: a file half written.
    pub fn part_name(&self) -> String {
        new_name(self.name)
    }

    /// The header that asks for the rest of the file from `from` on; none from its start.
    pub fn range(&self, from: u64) -> Option<String> {
        (from > 0).then(|| format!("bytes={from}-"))
    }

    /// Where a part of `kept` bytes is taken up: at its end where it is shorter than the file, else anew.
    pub fn resume_at(&self, kept: u64) -> u64 {
        if kept < self.bytes { kept } else { 0 }
    }

    /// What the answer to the ask for the file from `from` on at `target` says.
    pub fn check_answer(&self, head: &Head, target: &Target, from: u64) -> Result<Answer, Fault> {
        if let Some(location) = head.redirect_location() {
            let next = target.resolve(location).ok_or(Fault::BadRedirect)?;
            return if next.plain { Err(Fault::BadRedirect) } else { Ok(Answer::Redirect(next)) };
        }
        match head.status {
            OK => self.check_length(head, self.bytes).map(|()| Answer::Body { from: 0, is_anew: true }),
            PARTIAL => {
                let range = head.header(CONTENT_RANGE).ok_or(Fault::Range)?;
                if parse_range(range) != Some((from, self.bytes - 1, self.bytes)) {
                    return Err(Fault::Range);
                }
                self.check_length(head, self.bytes - from).map(|()| Answer::Body { from, is_anew: is_anew(from) })
            }
            status => Err(Fault::Status(status)),
        }
    }

    fn check_length(&self, head: &Head, bytes: u64) -> Result<(), Fault> {
        match head.header(CONTENT_LENGTH).map(|length| length.parse::<u64>()) {
            None => Ok(()),
            Some(Ok(length)) if length == bytes => Ok(()),
            Some(_) => Err(Fault::Size),
        }
    }

    /// Refuses a part grown past the file's size.
    pub fn check_written(&self, written: u64) -> Result<(), Fault> {
        if written > self.bytes { Err(Fault::Size) } else { Ok(()) }
    }

    /// Whether a part of `written` bytes whose SHA-256 is `sum`, in hex, is the file whole.
    pub fn check_whole(&self, written: u64, sum: &str) -> Result<(), Fault> {
        if written != self.bytes {
            return Err(Fault::Size);
        }
        if !sum.eq_ignore_ascii_case(self.sha256) {
            return Err(Fault::Sum);
        }
        Ok(())
    }

    /// The line of a file brought whole onto the device.
    pub fn to_kept_line(&self, millis: u64) -> String {
        format!("asr: {} bytes of {} fetched and checked in {millis} ms", self.bytes, self.name)
    }
}

const OK: u16 = 200;
const PARTIAL: u16 = 206;
const CONTENT_RANGE: &str = "content-range";
const CONTENT_LENGTH: &str = "content-length";

// The first byte, the last and the whole size a `Content-Range` of bytes names.
fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (span, whole) = rest.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    Some((first.trim().parse().ok()?, last.trim().parse().ok()?, whole.trim().parse().ok()?))
}

/// What an answer to a file's download says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Answer {
    /// Ask again there.
    Redirect(Target),
    /// The body is the file from `from` on: from its start where the server sent it whole, and then `is_anew`.
    Body { from: u64, is_anew: bool },
}

/// Why a file came not whole onto the device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// Sent on to no address, or to one in the clear.
    BadRedirect,
    /// Sent on more often than is followed.
    TooManyHops,
    /// Answered with a status that carries no file.
    Status(u16),
    /// The rest sent is not the rest asked for.
    Range,
    /// The file is not of its size.
    Size,
    /// The file is of its size, but not the file.
    Sum,
}

impl Fault {
    /// True where the part is no start of the file and must go: the next download begins anew.
    pub fn drops_part(self) -> bool {
        matches!(self, Fault::Size | Fault::Sum)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::BadRedirect => f.write_str("sent on to what is no secure address"),
            Fault::TooManyHops => f.write_str("sent on too often"),
            Fault::Status(status) => write!(f, "status {status}"),
            Fault::Range => f.write_str("the rest sent is not the rest asked for"),
            Fault::Size => f.write_str("a file of another size than it must be"),
            Fault::Sum => f.write_str("a file whose SHA-256 is not the one it must have"),
        }
    }
}

impl core::error::Error for Fault {}

/// True where a download from `from` on begins the file anew, with an empty part and a sum of nothing.
pub fn is_anew(from: u64) -> bool {
    from == 0
}

/// Whether `hops` redirects followed so far allow one more.
pub fn check_hops(hops: usize) -> Result<(), Fault> {
    if hops >= MAX_HOPS { Err(Fault::TooManyHops) } else { Ok(()) }
}

/// How far the download of every file has come.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Progress {
    /// The bytes of all files on the device or fetched so far.
    pub done: u64,
    // The bytes of all files together.
    pub(crate) total: u64,
}

impl Progress {
    /// The progress with `kept` bytes of the file at `index` fetched, every earlier file whole and every later one not begun.
    pub fn at(index: usize, kept: u64) -> Progress {
        let before: u64 = FILES[..index.min(FILES.len())].iter().map(|file| file.bytes).sum();
        Progress { done: before + kept, total: FILES.iter().map(|file| file.bytes).sum() }
    }

    // How far it has come, in percent, rounded down.
    pub(crate) fn percent(self) -> u8 {
        (self.done.min(self.total) * 100).checked_div(self.total).unwrap_or(0) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn head(text: &str) -> Head {
        Head::parse(format!("HTTP/1.1 {text}\r\n\r\n").as_bytes()).unwrap().unwrap().0
    }

    const TOY: File = File { name: "x", url: "https://example.org/x", bytes: 10, sha256: "", is_program: false };

    #[test]
    fn answers_read() {
        let target = Target::parse("https://example.org/x").unwrap();
        assert_eq!(
            TOY.check_answer(&head("302 Found\r\nLocation: https://cdn.example.org/y"), &target, 0),
            Ok(Answer::Redirect(Target::parse("https://cdn.example.org/y").unwrap())),
            "a redirect to a secure address is followed"
        );
        assert_eq!(
            TOY.check_answer(&head("302 Found\r\nLocation: http://127.0.0.1/y"), &target, 0),
            Err(Fault::BadRedirect),
            "a redirect into the clear is refused"
        );
        assert_eq!(
            TOY.check_answer(&head("200 OK\r\nContent-Length: 10"), &target, 4),
            Ok(Answer::Body { from: 0, is_anew: true }),
            "a server that sends it whole is taken from the start"
        );
        assert_eq!(
            TOY.check_answer(&head("206 Partial\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6"), &target, 4),
            Ok(Answer::Body { from: 4, is_anew: false })
        );
        assert_eq!(
            [
                TOY.check_answer(&head("206 Partial\r\nContent-Range: bytes 3-9/10"), &target, 4),
                TOY.check_answer(&head("206 Partial"), &target, 4),
                TOY.check_answer(&head("200 OK\r\nContent-Length: 11"), &target, 0),
                TOY.check_answer(&head("404 Not Found"), &target, 0),
            ],
            [Err(Fault::Range), Err(Fault::Range), Err(Fault::Size), Err(Fault::Status(404))]
        );
    }

    #[test]
    fn resume_and_range() {
        assert_eq!(
            (TOY.resume_at(4), TOY.resume_at(10), TOY.resume_at(12)),
            (4, 0, 0),
            "a part as long as the file begins anew"
        );
        assert_eq!((TOY.range(0), TOY.range(4)), (None, Some("bytes=4-".to_string())));
        assert_eq!(TOY.part_name(), "x.new");
        assert_eq!((TOY.check_written(10), TOY.check_written(11)), (Ok(()), Err(Fault::Size)));
    }

    #[test]
    fn whole_checked() {
        let sum = "ab".repeat(32);
        let file = File { sha256: "abababababababababababababababababababababababababababababababab", ..TOY };
        assert_eq!(file.check_whole(10, &sum), Ok(()));
        assert_eq!(file.check_whole(9, &sum), Err(Fault::Size));
        assert_eq!(file.check_whole(10, &"00".repeat(32)), Err(Fault::Sum));
        assert!(
            Fault::Sum.drops_part() && !Fault::Status(500).drops_part(),
            "only a part that is no start of the file goes"
        );
    }

    #[test]
    fn hops_and_progress() {
        assert_eq!((check_hops(MAX_HOPS - 1), check_hops(MAX_HOPS)), (Ok(()), Err(Fault::TooManyHops)));
        let total = FILES.iter().map(|file| file.bytes).sum();
        assert_eq!(Progress::at(0, 0), Progress { done: 0, total });
        assert_eq!(Progress::at(2, 0), Progress { done: total, total }, "past the last file all is done");
        assert_eq!(Progress { done: 1, total: 4 }.percent(), 25);
        assert_eq!(Progress::default().percent(), 0);
    }

    #[test]
    fn files_pinned() {
        assert!(
            FILES.iter().all(|file| Target::parse(file.url).is_some_and(|target| !target.plain)),
            "fetched under TLS"
        );
        assert!(FILES[0].is_program && !FILES[1].is_program, "the server runs, the model is read");
        assert!(
            FILES.iter().all(|file| file.bytes > 0 && file.sha256.len() == 64),
            "each pinned by its size and SHA-256"
        );
    }
}
