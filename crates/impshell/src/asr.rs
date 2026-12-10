//! The device's own speech recognizer: a recording's words written down on the device, with no key, no book, and no network past the loopback.
//!
//! The recognizer runs as a separate process bound to the loopback alone (`r1_funcore::asr` holds its server, its
//! model, and its endpoints); this module brings a recording's sound to the rate the recognizer takes, posts it in
//! the clear to the device's own address, and reads the words back. Nothing here is paid for, so nothing is booked.
//!
//! A watch thread of this module brings that server up with the first recording, keeps wait of its patience and its
//! idle, takes back what ends, and stops what stands idle; the server dies with the device itself.

use crate::log;
use crate::net::web;
use crate::sync;
use crate::sys;
use crate::wifi::radio::NetworkDown;
use r1_funcore::asr;
use r1_funcore::base::time::NANOS_PER_MS;
use r1_funcore::codec::form::{self, BOUNDARY_BYTES};
use r1_funcore::codec::http::{GET, POST, Target};
use r1_funcore::net::tls::Purpose;
use r1_funcore::openai::fault::Fault;
use r1_funcore::openai::request::check_length;
use r1_funcore::openai::transcript::parse_answer;
use std::ffi::CString;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// The most a single wait for the recognizer's answer may take: it writes nothing until it has written down the
// whole recording, which on the device's own CPU can take near as long as the recording is.
const TIMEOUT: Duration = Duration::from_secs(300);
// The most a single ask of the server's readiness may take; the loopback answers at once, or the server is not there.
const POLL_TIMEOUT: Duration = Duration::from_secs(2);
// The null the server's standard streams turn to, so nothing of the device's is held open for it.
const NULL: &[u8] = b"/dev/null\0";
// The most the watch tries to take a stopped server back before it leaves it be.
const TAKING: usize = 500;

// The device's own server as it stands: asked for and waiting to come ready with the stay of its asker, ready and
// last asked, or given up on.
enum Standing {
    Starting { pid: libc::pid_t, started_ns: u64, down: NetworkDown },
    Ready { pid: libc::pid_t, last_used_ns: u64 },
    Failed,
}

// The server's record, one for the whole device; the wake of its changes; the stay of the last one who asked for it; and whether the watch is started.
static SERVER: Mutex<Option<Standing>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();
static ASKED: Mutex<Option<NetworkDown>> = Mutex::new(None);
static WATCHED: AtomicBool = AtomicBool::new(false);

// What the watch does next: start a server for a stay's ask, bring up one starting, or keep wait of one ready; none stands for waiting for a new ask.
enum Next {
    Start(NetworkDown),
    Starting { pid: libc::pid_t, started_ns: u64, down: NetworkDown },
    Ready { pid: libc::pid_t, last_used_ns: u64 },
}

/// Writes a recording of what was said down on the device's own recognizer: its sound is brought to the recognition
/// rate, its server is brought up if it is not up, the sound is posted in the clear to the loopback, and the words
/// are read back. Nothing is paid for, so nothing is booked; `down` ends the stay. Returns the words, empty where
/// nothing was said.
pub fn transcribe(down: &NetworkDown, recording: &[u8]) -> Result<String, Fault> {
    let sound = asr::to_recognition_wav(recording)
        .map_err(|flaw| Fault::Temporary(format!("the recording is no sound the recognizer can read: {flaw}")))?;
    wait_for_server(down)?;
    let target = Target::parse(&asr::transcription_url()).ok_or_else(|| {
        Fault::Temporary(format!("{} is no address of the device's own recognizer", asr::transcription_url()))
    })?;
    let words = ask(down, &target, &sound)?;
    let _ = used();
    Ok(words)
}

// Brings the device's own server up and waits until it is ready to take a recording: one ask of it at most, ended by the stay of `down`.
fn wait_for_server(down: &NetworkDown) -> io::Result<()> {
    watch();
    {
        let mut state = sys::lock(&SERVER);
        if let Some(Standing::Failed) = &*state {
            *state = None;
            CHANGED.notify_one();
        }
    }
    sync::wait_for(&CHANGED, &SERVER, |state| match &*state {
        Some(Standing::Ready { .. }) => Some(Ok(())),
        Some(Standing::Failed) => Some(Err(io::Error::other(asr::to_unready_line()))),
        Some(Standing::Starting { .. }) | None if down.is_raised() => Some(Err(io::Error::other("the stay has ended"))),
        Some(Standing::Starting { .. }) => None,
        None => {
            *sys::lock(&ASKED) = Some(down.clone());
            CHANGED.notify_one();
            None
        }
    })
}

// Marks the server as used now, so the watch leaves it be; an error stands for no server ready to mark.
fn used() -> io::Result<()> {
    let mut state = sys::lock(&SERVER);
    let Some(Standing::Ready { last_used_ns, .. }) = &mut *state else {
        return Err(io::Error::other("no server is ready"));
    };
    *last_used_ns = sys::monotonic_ns();
    Ok(())
}

// Starts the watch thread once, with the first ask for the server.
fn watch() {
    if WATCHED.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Err(error) = sys::spawn_background("asr", watch_loop) {
        log!("asr: the watch could not be started ({error})");
    }
}

// The watch's own loop: it takes what has been asked, does what stands, and waits for the next ask where nothing stands.
fn watch_loop() {
    loop {
        let asked = sys::lock(&ASKED).take();
        let next = {
            let standing = sys::lock(&SERVER);
            match &*standing {
                None => asked.map(Next::Start),
                Some(Standing::Starting { pid, started_ns, down }) => Some(Next::Starting {
                    pid: *pid,
                    started_ns: *started_ns,
                    down: asked.unwrap_or_else(|| down.clone()),
                }),
                Some(Standing::Ready { pid, last_used_ns }) => {
                    Some(Next::Ready { pid: *pid, last_used_ns: *last_used_ns })
                }
                Some(Standing::Failed) => None,
            }
        };
        match next {
            Some(Next::Start(down)) => {
                let _ = start(down);
            }
            Some(Next::Starting { pid, started_ns, down }) => bring_up(pid, started_ns, &down),
            Some(Next::Ready { pid, last_used_ns }) => keep_ready(pid, last_used_ns),
            None => {
                drop(sync::wait(&CHANGED, sys::lock(&SERVER)));
            }
        }
    }
}

// Starts the server as the watch's own child: the recognizer must be on the device first; then the server is forked with its death tied to the watch's, its standard streams to the null, and its life to the model's path and the server's arguments.
fn start(down: NetworkDown) -> io::Result<()> {
    if !std::fs::metadata(asr::BINARY_PATH).is_ok() || !std::fs::metadata(asr::MODEL_PATH).is_ok() {
        log!("{}", asr::to_missing_line());
        *sys::lock(&SERVER) = Some(Standing::Failed);
        CHANGED.notify_all();
        return Err(io::Error::other(asr::to_missing_line()));
    }
    let command = to_command()?;
    match unsafe { libc::fork() } {
        0 => {
            unsafe {
                // Tied to the watch's death: orphaned, it stands with its memory and pid1 reaps it silently.
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                let null = libc::open(NULL.as_ptr().cast(), libc::O_RDWR, 0);
                if null >= 0 {
                    libc::dup2(null, 0);
                    libc::dup2(null, 1);
                    libc::dup2(null, 2);
                    if null > 2 {
                        libc::close(null);
                    }
                }
                libc::execv(command.0.as_ptr(), command.1.as_ptr());
                libc::_exit(127)
            }
        }
        -1 => Err(io::Error::last_os_error()),
        pid => {
            log!("{}", asr::to_starting_line());
            *sys::lock(&SERVER) = Some(Standing::Starting { pid, started_ns: sys::monotonic_ns(), down });
            CHANGED.notify_all();
            Ok(())
        }
    }
}

// The server's command as the kernel takes it: its path, and its arguments and their pointers as C holds them.
fn to_command() -> io::Result<(CString, Vec<*const libc::c_char>)> {
    let args: Vec<CString> = std::iter::once(asr::BINARY_PATH)
        .chain(asr::serve_args().iter().map(|arg| arg.as_str()))
        .map(|arg| CString::new(arg).map_err(io::Error::other))
        .collect::<io::Result<Vec<CString>>>()?;
    Ok((args[0].clone(), args.iter().map(|arg| arg.as_ptr()).collect()))
}

// Brings up a starting server: takes it back if it has ended, gives up if its patience is spent, and marks it ready once its /ready answers.
fn bring_up(pid: libc::pid_t, started_ns: u64, down: &NetworkDown) {
    match reap(pid) {
        Some(status) => {
            log!("{}", asr::to_ended_line(status));
            *sys::lock(&SERVER) = Some(Standing::Failed);
            CHANGED.notify_all();
        }
        None => {
            let now = sys::monotonic_ns();
            if asr::is_patience_spent(started_ns, now) {
                stop_and_take(pid);
                log!("{}", asr::to_unready_line());
                *sys::lock(&SERVER) = Some(Standing::Failed);
                CHANGED.notify_all();
            } else {
                let ready = Target::parse(&asr::ready_url()).is_some_and(|target| answer_of_readiness(&target, down));
                if ready {
                    log!("{}", asr::to_ready_line((now - started_ns) / NANOS_PER_MS));
                    *sys::lock(&SERVER) = Some(Standing::Ready { pid, last_used_ns: now });
                    CHANGED.notify_all();
                } else {
                    thread::sleep(asr::READY_POLL);
                }
            }
        }
    }
}

// Asks once whether the server is ready: its /ready answered with success, and none while it answers otherwise or not at all.
fn answer_of_readiness(target: &Target, down: &NetworkDown) -> bool {
    let Ok(mut stream) = web::reach(target, Purpose::Http, down) else { return false };
    stream.set_timeout(POLL_TIMEOUT);
    let Ok(status) = web::ask_once(stream, (GET, target), (&[], &[]), |answer| Ok(answer.head.status)) else {
        return false;
    };
    status == 200
}

// Keeps wait of a ready server: takes it back if it has ended, and stops it once it has stood idle past its time, giving its memory back.
fn keep_ready(pid: libc::pid_t, last_used_ns: u64) {
    let now = sys::monotonic_ns();
    match reap(pid) {
        Some(status) => {
            log!("{}", asr::to_ended_line(status));
            *sys::lock(&SERVER) = None;
            CHANGED.notify_all();
        }
        None => {
            if asr::is_idle(last_used_ns, now) {
                stop_and_take(pid);
                log!("{}", asr::to_idle_line());
                *sys::lock(&SERVER) = None;
                CHANGED.notify_all();
            } else {
                let waiting = last_used_ns.saturating_add(asr::IDLE_STANDING.as_nanos() as u64).saturating_sub(now);
                thread::sleep(Duration::from_nanos(waiting));
            }
        }
    }
}

// Stops a server and takes it back, so nothing of it is left standing nor lingering.
fn stop_and_take(pid: libc::pid_t) {
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let mut taking = 0;
    while taking < TAKING && reap(pid).is_none() {
        thread::sleep(Duration::from_millis(10));
        taking += 1;
    }
}

// Takes back a child that has ended, its wait status as `waitpid` left it; none while it lives or is already taken.
fn reap(pid: libc::pid_t) -> Option<i32> {
    let mut status = 0;
    let ended = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    (ended == pid).then_some(status)
}

// Posts a WAVE of a recording's sound to the recognizer at `target` and reads its words back, whole on one
// connection of its own: the recognizer is the device's own, reached in the clear, with no key and no book.
fn ask(down: &NetworkDown, target: &Target, sound: &[u8]) -> Result<String, Fault> {
    let start = Instant::now();
    let boundary = boundary()?;
    let kind = form::content_type(&boundary);
    let body = asr::request_form(&boundary, sound, "", "");
    let mut stream = web::reach(target, Purpose::Http, down)?;
    stream.set_timeout(TIMEOUT);
    let (status, answer) =
        web::ask_once(stream, (POST, target), (&[("Content-Type", kind.as_str())], &body), |answer| {
            let body = answer.read_checked(|bytes| check_length(bytes).map_err(io::Error::other))?;
            Ok((answer.head.status, body))
        })?;
    let transcript = parse_answer(&answer).map_err(|error| error.to_fault(status))?;
    log!(
        "asr: {} bytes of sound written down as {} characters in {} ms, on the device",
        sound.len(),
        transcript.words.chars().count(),
        start.elapsed().as_millis()
    );
    Ok(transcript.words)
}

fn boundary() -> io::Result<String> {
    let random = crate::crypto::random::<BOUNDARY_BYTES>();
    Ok(form::to_boundary(&random.ok_or_else(|| io::Error::other("no random bytes to part the form with"))?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::served::serve_plain_answers;
    use crate::wifi::radio::tests::up;

    // An answer of the recognizer: its words as JSON.
    fn answer_of(words: &str) -> Vec<u8> {
        let body = format!("{{\"text\":\"{words}\"}}");
        let head =
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.into_bytes(), body.into_bytes()].concat()
    }

    // An answer of the recognizer's readiness: its status and reason, as the server answers it while the model loads or once it has.
    fn readiness_of(status: u16, reason: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\n\r\n").into_bytes()
    }

    #[test]
    fn the_words_come_back_from_the_device() {
        let (target, receiver) = serve_plain_answers(asr::TRANSCRIPTIONS, vec![answer_of("hello there")]);
        assert_eq!(ask(&up(), &target, b"a little sound").unwrap(), "hello there");
        let requests = receiver.recv().unwrap();
        let head = &requests[0].1;
        assert!(head.starts_with("POST /v1/audio/transcriptions HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("\r\nContent-Type: multipart/form-data; boundary="), "{head}");
        assert!(!head.contains("Authorization"), "no key is sent to the device's own recognizer");
        let body = String::from_utf8_lossy(&requests[0].2);
        assert!(
            body.contains("name=\"file\"") && body.contains("a little sound"),
            "the sound goes as a form's file: {body}"
        );
    }

    #[test]
    fn the_readiness_is_asked_until_the_server_answers() {
        let (target, receiver) =
            serve_plain_answers(asr::READY, vec![readiness_of(503, "Service Unavailable"), readiness_of(200, "OK")]);
        assert!(!answer_of_readiness(&target, &up()), "a server that is not ready answers so");
        assert!(answer_of_readiness(&target, &up()), "a server that is ready answers ready");
        let requests = receiver.recv().unwrap();
        let head = &requests[0].1;
        assert!(head.starts_with("GET /ready HTTP/1.1\r\n"), "{head}");
        assert!(!head.contains("Authorization"), "no key is asked of the device's own recognizer");
    }

    #[test]
    fn no_recording_no_words() {
        assert!(
            matches!(transcribe(&up(), b"not a recording at all"), Err(Fault::Temporary(_))),
            "what is no sound the recognizer reads fails before the loopback is touched"
        );
    }
}
