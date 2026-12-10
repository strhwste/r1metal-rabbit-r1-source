//! The device's own speech recognizer: a recording's words written down on the device, with no key, no book, and no network past the loopback.
//!
//! The recognizer runs as a separate process bound to the loopback alone (`r1_funcore::asr` holds its server, its
//! model, and its endpoints); this module brings a recording's sound to the rate the recognizer takes, posts it in
//! the clear to the device's own address, and reads the words back. Nothing here is paid for, so nothing is booked.

use crate::log;
use crate::net::web;
use crate::wifi::radio::NetworkDown;
use r1_funcore::asr;
use r1_funcore::codec::form::{self, BOUNDARY_BYTES};
use r1_funcore::codec::http::{POST, Target};
use r1_funcore::net::tls::Purpose;
use r1_funcore::openai::fault::Fault;
use r1_funcore::openai::request::check_length;
use r1_funcore::openai::transcript::parse_answer;
use std::io;
use std::time::{Duration, Instant};

// The most a single wait for the recognizer's answer may take: it writes nothing until it has written down the
// whole recording, which on the device's own CPU can take near as long as the recording is.
const TIMEOUT: Duration = Duration::from_secs(300);

fn boundary() -> io::Result<String> {
    let random = crate::crypto::random::<BOUNDARY_BYTES>();
    Ok(form::to_boundary(&random.ok_or_else(|| io::Error::other("no random bytes to part the form with"))?))
}

/// Writes a recording of what was said down on the device's own recognizer: its sound is brought to the recognition
/// rate, posted in the clear to the loopback, and the words read back. Nothing is paid for, so nothing is booked;
/// `down` ends the stay. Returns the words, empty where nothing was said.
pub fn transcribe(down: &NetworkDown, recording: &[u8]) -> Result<String, Fault> {
    let sound = asr::to_recognition_wav(recording)
        .map_err(|flaw| Fault::Temporary(format!("the recording is no sound the recognizer can read: {flaw}")))?;
    let target = Target::parse(&asr::transcription_url())
        .ok_or_else(|| Fault::Temporary(format!("{} is no address of the device's own recognizer", asr::transcription_url())))?;
    ask(down, &target, &sound)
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
    let (status, answer) = web::ask_once(stream, (POST, target), (&[("Content-Type", kind.as_str())], &body), |answer| {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::served::serve_plain_answers;
    use crate::wifi::radio::tests::up;

    // An answer of the recognizer: its words as JSON.
    fn answer_of(words: &str) -> Vec<u8> {
        let body = format!("{{\"text\":\"{words}\"}}");
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.into_bytes(), body.into_bytes()].concat()
    }

    #[test]
    fn the_words_come_back_from_the_device() {
        let (target, receiver) = serve_plain_answers(asr::TRANSCRIPTIONS, vec![answer_of("hello there")]);
        assert_eq!(ask(&up(), &target, b"a little sound").unwrap(), "hello there");
        let requests = receiver.recv().unwrap();
        let head = &requests[0].1;
        assert!(head.starts_with("POST /v1/audio/transcriptions HTTP/1.1\r\n"), "{head}");
        assert!(head.contains(&format!("\r\nContent-Type: multipart/form-data; boundary=")), "{head}");
        assert!(!head.contains("Authorization"), "no key is sent to the device's own recognizer");
        let body = String::from_utf8_lossy(&requests[0].2);
        assert!(body.contains("name=\"file\"") && body.contains("a little sound"), "the sound goes as a form's file: {body}");
    }

    #[test]
    fn no_recording_no_words() {
        assert!(
            matches!(transcribe(&up(), b"not a recording at all"), Err(Fault::Temporary(_))),
            "what is no sound the recognizer reads fails before the loopback is touched"
        );
    }
}