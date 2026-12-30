//! The encoders, kept per thread and reset between responses.
//!
//! Setting up a deflate stream allocates and clears a few hundred KB of
//! window and hash table. For a JSON body of a few KB that setup cost more
//! than the compression itself, and with the system allocator each one was
//! an mmap and munmap of its own. A reset clears the same state in place.

use std::cell::RefCell;

use flate2::{Compress, Compression, Crc, FlushCompress, Status};

use super::Encoding;

type Kept = Option<(u32, Compress)>;

thread_local! {
    static GZIP: RefCell<Kept> = const { RefCell::new(None) };
    static DEFLATE: RefCell<Kept> = const { RefCell::new(None) };
}

// no name, no mtime, unknown OS: what GzEncoder writes too
const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];

pub(super) fn encode(bytes: &[u8], encoding: Encoding, level: u32) -> std::io::Result<Vec<u8>> {
    // raw deflate under both, as DeflateEncoder wrote before
    let zlib_header = false;
    let slot = match encoding {
        Encoding::Gzip => &GZIP,
        Encoding::Deflate => &DEFLATE,
    };
    slot.with(|kept| {
        // a nested call on this thread (a compressor inside a compressor)
        // gets a fresh one rather than a panic
        let Ok(mut kept) = kept.try_borrow_mut() else {
            let mut fresh = Compress::new(Compression::new(level), zlib_header);
            return run(&mut fresh, bytes, encoding);
        };
        let compress = match &mut *kept {
            Some((at, compress)) if *at == level => {
                compress.reset();
                compress
            }
            other => {
                *other = Some((level, Compress::new(Compression::new(level), zlib_header)));
                &mut other.as_mut().expect("just set").1
            }
        };
        let out = run(compress, bytes, encoding);
        if out.is_err() {
            // whatever state it was left in, don't keep it
            *kept = None;
        }
        out
    })
}

fn run(compress: &mut Compress, bytes: &[u8], encoding: Encoding) -> std::io::Result<Vec<u8>> {
    let gzip = encoding == Encoding::Gzip;
    let mut out = Vec::with_capacity(bytes.len() / 3 + 64);
    if gzip {
        out.extend_from_slice(&GZIP_HEADER);
    }
    loop {
        let read = compress.total_in() as usize;
        let status = compress
            .compress_vec(&bytes[read..], &mut out, FlushCompress::Finish)
            .map_err(std::io::Error::other)?;
        if status == Status::StreamEnd {
            break;
        }
        // out of room
        out.reserve(out.capacity().max(256));
    }
    if gzip {
        let mut crc = Crc::new();
        crc.update(bytes);
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn gunzip(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(data).read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn a_reused_encoder_starts_clean() {
        let a = b"{\"a\":[1,2,3,4,5,6,7,8,9]}".repeat(100);
        let b = b"<p>something else entirely</p>".repeat(80);
        for _ in 0..3 {
            assert_eq!(gunzip(&encode(&a, Encoding::Gzip, 4).unwrap()), a);
            assert_eq!(gunzip(&encode(&b, Encoding::Gzip, 4).unwrap()), b);
        }
        // and the same bytes come out each time
        assert_eq!(encode(&a, Encoding::Gzip, 4).unwrap(), encode(&a, Encoding::Gzip, 4).unwrap());
    }

    #[test]
    fn a_new_level_gets_a_new_encoder() {
        let a = b"abcabcabd".repeat(500);
        let fast = encode(&a, Encoding::Gzip, 1).unwrap();
        let best = encode(&a, Encoding::Gzip, 9).unwrap();
        assert_eq!(gunzip(&fast), a);
        assert_eq!(gunzip(&best), a);
    }

    #[test]
    fn output_that_outgrows_its_guess_still_finishes() {
        // random bytes don't shrink, so the first buffer is too small
        let mut x: u32 = 1;
        let noise: Vec<u8> = (0..50_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        assert_eq!(gunzip(&encode(&noise, Encoding::Gzip, 6).unwrap()), noise);
    }

    #[test]
    fn empty_input() {
        assert_eq!(gunzip(&encode(b"", Encoding::Gzip, 4).unwrap()), b"");
    }
}
