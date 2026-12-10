// Sound as a RIFF/WAVE file of one channel of 16 bit samples, the form a speech recognizer's HTTP upload takes.

use alloc::vec::Vec;

// The format tag of uncompressed integer PCM in a WAVE file (IBM PC, 1).
const FORMAT_PCM: u16 = 1;
// The bytes of the `fmt ` chunk of a PCM file: its size and the seven fields that follow it.
const FORMAT_CHUNK: u32 = 16;
// The samples' width in bytes, 16 bit.
const BITS: u16 = 16;
// The `RIFF`, `WAVE`, `fmt ` and `data` marks, each four bytes as the RIFF spec writes them.
const RIFF: &[u8; 4] = b"RIFF";
const WAVE: &[u8; 4] = b"WAVE";
const FMT: &[u8; 4] = b"fmt ";
const DATA: &[u8; 4] = b"data";

fn put_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn put_mark(bytes: &mut Vec<u8>, mark: &[u8; 4]) {
    bytes.extend_from_slice(mark);
}

// A file of `samples` at `rate` in one channel of 16 bit little endian sound, as a WAVE upload takes it.
pub(crate) fn encode(samples: &[i16], rate: u32) -> Vec<u8> {
    let data_bytes = samples.len() * 2;
    let mut bytes = Vec::with_capacity(44 + data_bytes);
    // The RIFF header: the mark, the size of what follows it, and the form type.
    put_mark(&mut bytes, RIFF);
    put_u32(&mut bytes, 36 + data_bytes as u32);
    put_mark(&mut bytes, WAVE);
    // The `fmt ` chunk: PCM, one channel, the rate, and the byte rate and block align the rate and width fix.
    put_mark(&mut bytes, FMT);
    put_u32(&mut bytes, FORMAT_CHUNK);
    put_u16(&mut bytes, FORMAT_PCM);
    put_u16(&mut bytes, 1);
    put_u32(&mut bytes, rate);
    put_u32(&mut bytes, rate * 2);
    put_u16(&mut bytes, 2);
    put_u16(&mut bytes, BITS);
    // The `data` chunk: its size, then the samples.
    put_mark(&mut bytes, DATA);
    put_u32(&mut bytes, data_bytes as u32);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::bytes::{le16, le32};

    #[test]
    fn header_and_samples() {
        let bytes = encode(&[0x0102_i16, -1, 0x7FFF], 16_000);
        assert_eq!(&bytes[..4], RIFF, "the RIFF mark leads");
        assert_eq!(&bytes[8..12], WAVE, "the WAVE form follows its size");
        assert_eq!(le32(&bytes, 4), Some(36 + 6), "the size of what follows the RIFF mark");
        assert_eq!(&bytes[12..16], FMT);
        assert_eq!(le32(&bytes, 16), Some(FORMAT_CHUNK), "the `fmt ` chunk is sixteen bytes");
        assert_eq!(le16(&bytes, 20), Some(FORMAT_PCM), "PCM, not float");
        assert_eq!(le16(&bytes, 22), Some(1), "one channel");
        assert_eq!(le32(&bytes, 24), Some(16_000), "the rate");
        assert_eq!(le32(&bytes, 28), Some(32_000), "the byte rate is the rate times two");
        assert_eq!(le16(&bytes, 32), Some(2), "the block align of one 16 bit channel");
        assert_eq!(le16(&bytes, 34), Some(BITS));
        assert_eq!(&bytes[36..40], DATA);
        assert_eq!(le32(&bytes, 40), Some(6), "the data chunk holds three samples, two bytes each");
        assert_eq!(le16(&bytes, 44), Some(0x0102), "the first sample, little endian");
        assert_eq!(le16(&bytes, 46), Some(0xFFFF), "then minus one");
        assert_eq!(le16(&bytes, 48), Some(0x7FFF), "and the most a 16 bit sample holds");
        assert_eq!(bytes.len(), 50, "44 bytes of header and six of sound");
    }

    #[test]
    fn empty_is_a_header_alone() {
        let bytes = encode(&[], 16_000);
        assert_eq!(bytes.len(), 44, "a file of no sound is its header");
        assert_eq!(le32(&bytes, 40), Some(0), "and its data chunk is empty");
    }
}
