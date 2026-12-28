//! Frame compression for recordings.
//!
//! A frame is stored as its difference from a prediction: the previous frame
//! of the same window, or else the row above. Interface frames are mostly
//! flat and mostly equal to the one before, so the difference is mostly zero.
//! It is stored as runs of one repeated pixel and runs of literal pixels.
//! Each run starts with `count << 1 | literal` as a LEB128 number.

use crate::{Result, invalid};

/// Shorter repeats cost more as a run of their own than inside literals.
const MIN_REPEAT: usize = 4;

/// Append `current`, predicted from `previous` when given and from the row above otherwise.
/// `scratch` is reused between calls.
pub(super) fn encode(
    current: &[u8],
    previous: Option<&[u8]>,
    width: usize,
    scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
) {
    scratch.clear();
    match previous {
        Some(previous) => scratch.extend(current.iter().zip(previous).map(|(a, b)| a ^ b)),
        None => {
            let row = width * 4;
            scratch.extend_from_slice(&current[..row]);
            scratch.extend(current[row..].iter().zip(current).map(|(a, b)| a ^ b));
        }
    }
    let pixels = scratch.as_chunks::<4>().0;
    let mut literal = 0;
    let mut at = 0;
    while at < pixels.len() {
        let value = pixels[at];
        let mut end = at + 1;
        while end < pixels.len() && pixels[end] == value {
            end += 1;
        }
        if end - at >= MIN_REPEAT {
            literals(&pixels[literal..at], out);
            number(((end - at) as u64) << 1, out);
            out.extend_from_slice(&value);
            literal = end;
        }
        at = end;
    }
    literals(&pixels[literal..], out);
}

fn literals(pixels: &[[u8; 4]], out: &mut Vec<u8>) {
    if !pixels.is_empty() {
        number((pixels.len() as u64) << 1 | 1, out);
        out.extend_from_slice(pixels.as_flattened());
    }
}

fn number(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Turn the prediction in `pixels` into the frame. For a frame predicted from
/// the row above, pass zeros and call `finish_rows` afterwards.
/// The runs must cover `pixels` exactly.
pub(super) fn apply(mut data: &[u8], pixels: &mut [u8]) -> Result<()> {
    let mut rest = pixels.as_chunks_mut::<4>().0;
    while !data.is_empty() {
        let mut header = 0u64;
        let mut shift = 0;
        loop {
            let (&byte, tail) = data.split_first().ok_or_else(damaged)?;
            data = tail;
            header |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return Err(damaged());
            }
        }
        let count = (header >> 1) as usize;
        if count == 0 || count > rest.len() {
            return Err(damaged());
        }
        let (run, tail) = rest.split_at_mut(count);
        rest = tail;
        if header & 1 == 1 {
            let (bytes, tail) = data.split_at_checked(count * 4).ok_or_else(damaged)?;
            data = tail;
            for (pixel, change) in run.as_flattened_mut().iter_mut().zip(bytes) {
                *pixel ^= change;
            }
        } else {
            let (value, tail) = data.split_first_chunk::<4>().ok_or_else(damaged)?;
            data = tail;
            if *value != [0; 4] {
                for pixel in run {
                    for (byte, change) in pixel.iter_mut().zip(value) {
                        *byte ^= change;
                    }
                }
            }
        }
    }
    if rest.is_empty() {
        Ok(())
    } else {
        Err(damaged())
    }
}

/// Undo the prediction from the row above.
pub(super) fn finish_rows(pixels: &mut [u8], width: usize) {
    let row = width * 4;
    for start in (row..pixels.len()).step_by(row) {
        let (above, below) = pixels.split_at_mut(start);
        for (byte, above) in below[..row].iter_mut().zip(&above[start - row..]) {
            *byte ^= above;
        }
    }
}

/// Not cryptographic: it catches damage, not tampering.
pub(super) fn checksum(parts: &[&[u8]]) -> u32 {
    const MULTIPLIER: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut hash = 0x243f_6a88_85a3_08d3u64;
    let mut mix = |word: u64| {
        hash = (hash ^ word).wrapping_mul(MULTIPLIER);
        hash ^= hash >> 29;
    };
    for part in parts {
        let (words, rest) = part.as_chunks::<8>();
        for word in words {
            mix(u64::from_le_bytes(*word));
        }
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        mix(u64::from_le_bytes(last));
        mix(part.len() as u64);
    }
    (hash ^ (hash >> 32)) as u32
}

fn damaged() -> Box<dyn std::error::Error + Send + Sync> {
    invalid("the recording's frame data is damaged")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(current: &[u8], previous: Option<&[u8]>, width: usize) -> usize {
        let mut data = Vec::new();
        encode(current, previous, width, &mut Vec::new(), &mut data);
        let mut pixels = previous.map_or_else(|| vec![0; current.len()], <[u8]>::to_vec);
        apply(&data, &mut pixels).unwrap();
        if previous.is_none() {
            finish_rows(&mut pixels, width);
        }
        assert_eq!(pixels, current);
        data.len()
    }

    fn noise(len: usize, mut seed: u32) -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn frames_survive_and_flat_ones_are_small() {
        let flat = vec![7; 40 * 30 * 4];
        assert!(round_trip(&flat, None, 40) < 32);
        let random = noise(40 * 30 * 4, 1);
        assert!(round_trip(&random, None, 40) <= random.len() + 8);
        let mut changed = random.clone();
        changed[400..440].fill(9);
        assert!(round_trip(&changed, Some(&random), 40) < 80);
        assert!(round_trip(&random, Some(&random), 40) < 8);
        round_trip(&[1, 2, 3, 4], None, 1);
    }

    #[test]
    fn damaged_data_is_an_error() {
        let mut pixels = vec![0; 16];
        // A run longer than the frame, a zero run, cut literals, an endless
        // number, too few pixels, and bytes left over.
        for data in [
            &[10, 0, 0, 0, 0][..],
            &[0, 0, 0, 0, 0],
            &[9, 1, 2, 3],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            &[4, 0, 0, 0, 0],
            &[8, 0, 0, 0, 0, 1],
            &[8, 0, 0],
        ] {
            assert!(apply(data, &mut pixels).is_err(), "{data:?}");
        }
        for seed in 0..200 {
            let _ = apply(&noise(64, seed), &mut pixels);
        }
    }

    #[test]
    fn checksum_sees_changes_and_lengths() {
        let sum = checksum(&[b"abcdefghij"]);
        assert_ne!(sum, checksum(&[b"abcdefghiJ"]));
        assert_ne!(sum, checksum(&[b"abcdefghij\0"]));
        assert_ne!(checksum(&[b"ab", b"c"]), checksum(&[b"a", b"bc"]));
    }
}
