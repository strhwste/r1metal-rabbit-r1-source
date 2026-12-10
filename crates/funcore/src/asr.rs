//! The device's own speech recognizer: what its server is started with, what it is asked, and the sound it is given.
//!
//! The recognizer runs as a separate process (`nemo-speech serve`) bound to the loopback only; this module holds
//! every decision around it — the arguments, the endpoints, the model that must be downloaded and checked, the
//! request that carries a recording's sound, and the conversion of a recording into the WAVE the server takes.

pub mod fetch;

use crate::base::resample::Resampler;
use crate::codec::{Flaw, aac, form::Form, wav};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

// The host the recognizer's server listens on, and only on: never a network interface.
const HOST: &str = "127.0.0.1";
// The port the recognizer's server listens on.
const PORT: u16 = 8080;
// The worker threads the server runs; enough for the CPU's cores without starving the rest of the device.
const THREADS: u32 = 4;
// The rate the recognizer's sound is given at, samples per second.
const RECOGNITION_RATE: u32 = 16_000;

/// The server's readiness and transcription paths.
pub const READY: &str = "/ready";
pub const TRANSCRIPTIONS: &str = "/v1/audio/transcriptions";

/// The directory the recognizer's files lie in, from the partition's root.
pub const DIRECTORY: &str = ".r1metal/asr";
// The names of the server and of its model in it.
pub(crate) const BINARY_NAME: &str = "nemo-speech";
pub(crate) const MODEL_NAME: &str = "nemotron-3.5-asr-streaming-0.6b.q8_0.gguf";
/// Where the model lives on the device, and where its download comes from.
pub const MODEL_PATH: &str = "/data/.r1metal/asr/nemotron-3.5-asr-streaming-0.6b.q8_0.gguf";
const MODEL_URL: &str = "https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b/resolve/1c8deaecc64b91f034d73e08dd8b64625eb3395d/nemotron-3.5-asr-streaming-0.6b.q8_0.gguf";
// The model's size in bytes, and its SHA-256 in hex, as it must be before the server is started with it.
const MODEL_BYTES: u64 = 741_548_352;
const MODEL_SHA256: &str = "a5c435f294eea8f88ce68dd27b8c3bfea7f777cb2fbba04fcd30eaa555f429ae";
/// Where the recognizer's own binary lives on the device.
pub const BINARY_PATH: &str = "/data/.r1metal/asr/nemo-speech";

/// The arguments that start the recognizer's server: the model at `MODEL_PATH`, on the CPU, on the loopback only.
pub fn serve_args() -> Vec<String> {
    vec![
        "serve".to_string(),
        "--asr-model".to_string(),
        MODEL_PATH.to_string(),
        "--device".to_string(),
        "cpu".to_string(),
        "--host".to_string(),
        HOST.to_string(),
        "--port".to_string(),
        PORT.to_string(),
        "--no-ui".to_string(),
        "--threads".to_string(),
        THREADS.to_string(),
    ]
}

/// The URL of the transcription endpoint, in the clear as only the device's own loopback address takes.
pub fn transcription_url() -> String {
    format!("http://{HOST}:{PORT}{TRANSCRIPTIONS}")
}

/// The URL of the readiness endpoint, in the clear as only the device's own loopback address takes.
pub fn ready_url() -> String {
    format!("http://{HOST}:{PORT}{READY}")
}

// The most the device waits for its own server to come ready with the model, before it gives up on it.
const READY_PATIENCE: Duration = Duration::from_secs(30);
/// The time between asks to a server that is not ready yet.
pub const READY_POLL: Duration = Duration::from_millis(250);
/// The time a server may stand with nothing asked of it before it is stopped, to give its memory back.
pub const IDLE_STANDING: Duration = Duration::from_secs(120);

/// Whether a server asked for at `start_ns` has waited past its patience at `now_ns`.
pub fn is_patience_spent(start_ns: u64, now_ns: u64) -> bool {
    now_ns >= start_ns + READY_PATIENCE.as_nanos() as u64
}

/// Whether a server last used at `last_used_ns` has stood idle past its time at `now_ns`.
pub fn is_idle(last_used_ns: u64, now_ns: u64) -> bool {
    now_ns >= last_used_ns + IDLE_STANDING.as_nanos() as u64
}

/// The line of a server being started.
pub fn to_starting_line() -> String {
    "asr: the recognizer's server is started".to_string()
}

/// The line of a server that came ready, `millis` after it was asked for.
pub fn to_ready_line(millis: u64) -> String {
    format!("asr: the recognizer's server came ready in {millis} ms")
}

/// The line of a server that ended, by its wait status as `waitpid` left it: a signal, or an exit code.
pub fn to_ended_line(status: i32) -> String {
    let signal = status & 0x7f;
    if signal != 0 {
        format!("asr: the recognizer's server ended on signal {signal}")
    } else {
        format!("asr: the recognizer's server ended with exit code {}", (status >> 8) & 0xff)
    }
}

/// The line of a server stopped after standing idle.
pub fn to_idle_line() -> String {
    "asr: the recognizer's server stood idle and was stopped".to_string()
}

/// The line of a server that never came ready, and was stopped.
pub fn to_unready_line() -> String {
    "asr: the recognizer's server did not come ready in time and was stopped".to_string()
}

/// The line of a stay ended before it began: the recognizer is not on the device yet.
pub fn to_missing_line() -> String {
    "asr: the recognizer is not on the device yet; its server and model must be downloaded first".to_string()
}

/// The sound of a recording as the recognizer takes it: one channel at `RECOGNITION_RATE`, in a WAVE file.
///
/// The recording is r1metal's own — low complexity AAC in an MP4 or ADTS file; its samples are decoded, the
/// decoder's lead is passed over, the sound is brought to the recognition rate, and the file is wrapped in WAVE.
pub fn to_recognition_wav(recording: &[u8]) -> Result<Vec<u8>, Flaw> {
    let track = aac::read_track(recording)?;
    let config = aac::Config::read(&track.sound.configuration)?;
    if track.sound.rate != config.rate() || usize::from(track.sound.channels) != config.channels() {
        return Err(Flaw::Invalid("the index and the configuration say different things"));
    }
    let mut decoder = aac::Decoder::of(config);
    let mut resampler = Resampler::new(config.rate(), RECOGNITION_RATE);
    let mut samples: Vec<i16> = Vec::new();
    let mut frame = [0i16; aac::FRAME];
    let (mut lead, mut left) = (track.sound.lead as usize, aac::track_samples(&track));
    for packet in &track.packets {
        if left == 0 {
            break;
        }
        let Some(bytes) =
            recording.get(packet.at as usize..).map(|tail| tail.get(..packet.bytes as usize).ok_or(Flaw::Short))
        else {
            return Err(Flaw::Short);
        };
        let bytes = bytes?;
        decoder.decode(bytes, &mut frame)?;
        let skip = lead.min(aac::FRAME);
        lead -= skip;
        let heard = (aac::FRAME - skip).min(usize::try_from(left).unwrap_or(usize::MAX));
        left -= heard as u64;
        for &sample in &frame[skip..skip + heard] {
            resampler.push(sample, &mut samples);
        }
    }
    resampler.finish(&mut samples);
    Ok(wav::encode(&samples, RECOGNITION_RATE))
}

/// The transcription request's body: a form with the WAV file, the language where there is one, and the phrase to boost.
pub fn request_form(boundary: &str, sound: &[u8], language: &str, prompt: &str) -> Vec<u8> {
    let form = Form::new(boundary, sound.len() + prompt.len() + language.len() + FORM_SLACK);
    let form = if language.trim().is_empty() { form } else { form.text("language", language.trim()) };
    let form = if prompt.trim().is_empty() { form } else { form.text("prompt", prompt.trim()) };
    form.file("file", FILE_NAME, FILE_KIND, sound).end()
}

const FILE_NAME: &str = "note.wav";
const FILE_KIND: &str = "audio/wav";
const FORM_SLACK: usize = 256;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::aac::{CONFIGURATION, DELAY, FRAME};
    use crate::codec::mp4::{Content, Sound};

    // Samples of hum, as a voice sounds to the decoder: alternating at a hundred samples.
    fn hum(samples: usize) -> Vec<i16> {
        (0..samples).map(|at| if at / 100 % 2 == 0 { 3000 } else { -3000 }).collect()
    }

    // A recording of `samples`, as r1metal's own recorder makes it: 48 kHz mono AAC in an MP4 file.
    fn record(samples: &[i16]) -> Vec<u8> {
        let mut encoder = aac::Encoder::new(96_000);
        let mut packets = Vec::new();
        for block in samples.chunks(aac::FRAME) {
            let mut frame = [0i16; FRAME];
            frame[..block.len()].copy_from_slice(block);
            let mut packet = Vec::new();
            encoder.encode(&frame, &mut packet);
            packets.push(packet);
        }
        let sound = Sound {
            rate: aac::RATE,
            frame: FRAME as u32,
            channels: 1,
            configuration: CONFIGURATION.to_vec(),
            lead: DELAY as u32,
        };
        let (mut writer, mut file) = Content::Sound(sound, 0).begin();
        for packet in &packets {
            writer.add_packet(packet.len() as u32);
            file.extend_from_slice(packet);
        }
        assert!(writer.finish().append_to(&mut file));
        file
    }

    // The samples of a WAVE file, past its header.
    fn samples_of(file: &[u8]) -> (u32, Vec<i16>) {
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(&file[8..12], b"WAVE");
        assert_eq!(&file[12..16], b"fmt ");
        let rate = u32::from_le_bytes(file[24..28].try_into().unwrap());
        let channels = u16::from_le_bytes(file[22..24].try_into().unwrap());
        let bits = u16::from_le_bytes(file[34..36].try_into().unwrap());
        assert_eq!((channels, bits), (1, 16), "one channel of 16 bit samples");
        let Some(at) = file[12..].windows(4).position(|window| window == b"data").map(|at| at + 12) else {
            panic!("no data chunk");
        };
        let size = u32::from_le_bytes(file[at + 4..at + 8].try_into().unwrap()) as usize;
        let samples: Vec<i16> =
            file[at + 8..at + 8 + size].as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
        assert_eq!(size, samples.len() * 2);
        (rate, samples)
    }

    #[test]
    fn serve_arguments() {
        let args = serve_args();
        assert_eq!(
            args,
            [
                "serve",
                "--asr-model",
                MODEL_PATH,
                "--device",
                "cpu",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
                "--no-ui",
                "--threads",
                "4",
            ]
        );
        assert!(
            args.windows(2).any(|pair| pair[0] == "--host" && pair[1] == HOST),
            "the loopback, and only the loopback"
        );
        assert!(BINARY_PATH.starts_with("/data/.r1metal/asr/"), "the binary lives beside the model");
        assert_eq!(
            transcription_url(),
            "http://127.0.0.1:8080/v1/audio/transcriptions",
            "the endpoint the local path posts to, in the clear as only the loopback takes"
        );
        assert_eq!(
            ready_url(),
            "http://127.0.0.1:8080/ready",
            "the endpoint the watch asks until the server comes ready"
        );
    }

    #[test]
    fn hum_brought_to_the_recognition_rate() {
        let file = record(&hum(10 * FRAME));
        let (rate, samples) = samples_of(&to_recognition_wav(&file).unwrap());
        assert_eq!(rate, RECOGNITION_RATE);
        // 10 packets less the lead are 9 * 1024 samples at 48 kHz, a third of them at 16 kHz.
        let expected = (10 * FRAME - DELAY) / 3;
        assert!(
            (samples.len() as i64 - expected as i64).unsigned_abs() <= 1,
            "{} samples, about {expected}",
            samples.len()
        );
        assert!(samples.iter().any(|&sample| sample.unsigned_abs() > 500), "and the hum is in them");
        let silent = record(&[0i16; FRAME]);
        let (rate, none) = samples_of(&to_recognition_wav(&silent).unwrap());
        assert_eq!(
            (rate, none.len()),
            (RECOGNITION_RATE, 0),
            "a recording of nothing but its lead is a header of 16 kHz sound"
        );
    }

    #[test]
    fn what_is_no_recording() {
        assert!(to_recognition_wav(b"not a file at all").is_err(), "what is no file");
        assert!(to_recognition_wav(&record(&hum(FRAME))[..40]).is_err(), "a file cut off before its index");
    }

    #[test]
    fn request_form_parts() {
        let body = request_form("XYZ", &[0, 0, 0, 28, b'R', b'I', b'F', b'F'], "de-DE", "");
        assert!(
            body.starts_with(b"--XYZ\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nde-DE\r\n--XYZ\r\n")
        );
        assert!(
            body.ends_with(b"name=\"file\"; filename=\"note.wav\"\r\nContent-Type: audio/wav\r\n\r\n\x00\x00\x00\x1CRIFF\r\n--XYZ--\r\n"),
            "{:?}",
            String::from_utf8_lossy(&body)
        );
        let text = String::from_utf8_lossy(&request_form("XYZ", b"wav", " Pikachu ", "  ")).into_owned();
        assert!(
            text.contains("name=\"language\"\r\n\r\nPikachu\r\n") && !text.contains("prompt"),
            "what the server is told of the language, without the words to boost: {text}"
        );
        let quiet = String::from_utf8_lossy(&request_form("XYZ", b"wav", "  ", " Anna ")).into_owned();
        assert!(quiet.contains("name=\"prompt\"\r\n\r\nAnna\r\n") && !quiet.contains("language"), "{quiet}");
        let plain = String::from_utf8_lossy(&request_form("XYZ", b"wav", "", "")).into_owned();
        assert_eq!(
            plain,
            "--XYZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"note.wav\"\r\nContent-Type: audio/wav\r\n\r\nwav\r\n--XYZ--\r\n"
        );
    }

    #[test]
    fn patience_and_idle_times() {
        let second = 1_000_000_000;
        assert!(!is_patience_spent(0, 0), "the asking itself is not past its patience");
        assert!(!is_patience_spent(0, READY_PATIENCE.as_nanos() as u64 - 1), "one nanosecond short");
        assert!(is_patience_spent(0, READY_PATIENCE.as_nanos() as u64), "at the patience, spent");
        assert!(!is_patience_spent(5 * second, 6 * second), "a second after the asking is not spent");
        assert!(is_patience_spent(0, 31 * second), "and a minute later, it is");
        assert!(!is_idle(0, IDLE_STANDING.as_nanos() as u64 - 1), "one nanosecond of standing left");
        assert!(is_idle(0, IDLE_STANDING.as_nanos() as u64), "at the idle time, idle");
        assert!(!is_idle(10 * second, 129 * second), "a use at 10 s is not idle at 129 s");
        assert!(is_idle(10 * second, 131 * second), "and at 131 s, it is");
    }

    #[test]
    fn the_server_lines() {
        assert_eq!(to_starting_line(), "asr: the recognizer's server is started");
        assert_eq!(to_ready_line(8123), "asr: the recognizer's server came ready in 8123 ms");
        assert_eq!(
            to_ended_line(0x7f00),
            "asr: the recognizer's server ended with exit code 127",
            "an exit status carries the code in its high byte"
        );
        assert_eq!(to_ended_line(11), "asr: the recognizer's server ended on signal 11", "a signal in its low byte");
        assert_eq!(to_idle_line(), "asr: the recognizer's server stood idle and was stopped");
        assert_eq!(to_unready_line(), "asr: the recognizer's server did not come ready in time and was stopped");
        assert_eq!(
            to_missing_line(),
            "asr: the recognizer is not on the device yet; its server and model must be downloaded first"
        );
    }
}
