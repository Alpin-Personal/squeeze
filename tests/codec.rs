use std::io::{self, Write};

use proptest::prelude::*;
use squeeze::{compress, decompress, Error, Format};

const FORMATS: [Format; 2] = [Format::Gzip, Format::Zstd];
const LIMIT: u64 = 1 << 20;

fn pack(data: &[u8], format: Format) -> Vec<u8> {
    let mut out = Vec::new();
    let read = compress(data, &mut out, format, None).unwrap();
    assert_eq!(read, data.len() as u64);
    out
}

fn unpack(data: &[u8], limit: u64) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let written = decompress(data, &mut out, limit)?;
    assert_eq!(written, out.len() as u64);
    Ok(out)
}

fn sample() -> Vec<u8> {
    (0..5000u32).flat_map(|i| (i % 251).to_le_bytes()).collect()
}

#[test]
fn round_trips_sizes_around_the_buffer() {
    for format in FORMATS {
        for size in [0, 1, 65_535, 65_536, 65_537, 200_000] {
            let data: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
            assert_eq!(unpack(&pack(&data, format), LIMIT).unwrap(), data);
        }
    }
}

#[test]
fn levels_are_validated() {
    for (format, max) in [(Format::Gzip, 9), (Format::Zstd, 19)] {
        for level in [1, max] {
            let mut out = Vec::new();
            compress(&b"data"[..], &mut out, format, Some(level)).unwrap();
            assert_eq!(unpack(&out, LIMIT).unwrap(), b"data");
        }
        for level in [i32::MIN, 0, max + 1, i32::MAX] {
            let result = compress(&b"data"[..], io::sink(), format, Some(level));
            assert!(matches!(result, Err(Error::Level { .. })));
        }
    }
}

#[test]
fn decodes_streams_from_other_tools() {
    // Produced by Python's gzip module with mtime=0.
    let gzip = [
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x0a, 0xcb, 0x48, 0xcd, 0xc9, 0xc9,
        0x07, 0x00, 0x86, 0xa6, 0x10, 0x36, 0x05, 0x00, 0x00, 0x00,
    ];
    assert_eq!(unpack(&gzip, LIMIT).unwrap(), b"hello");
}

#[test]
fn concatenated_streams_are_joined() {
    for format in FORMATS {
        let mut both = pack(b"first ", format);
        both.extend(pack(b"second", format));
        assert_eq!(unpack(&both, LIMIT).unwrap(), b"first second");
    }
}

#[test]
fn every_truncation_is_reported() {
    for format in FORMATS {
        let packed = pack(&sample(), format);
        for len in 1..packed.len() {
            let result = unpack(&packed[..len], LIMIT);
            assert!(
                matches!(result, Err(Error::Truncated)),
                "{format:?} cut to {len}: {result:?}"
            );
        }
    }
}

#[test]
fn unrecognised_input_is_rejected() {
    for data in [&b""[..], b"plain text", b"PK\x03\x04", &[0; 64]] {
        assert!(matches!(unpack(data, LIMIT), Err(Error::UnknownFormat)));
    }
}

#[test]
fn trailing_garbage_is_rejected() {
    for format in FORMATS {
        let mut packed = pack(b"payload", format);
        packed.extend(b"garbage!");
        assert!(unpack(&packed, LIMIT).is_err(), "{format:?}");
    }
}

#[test]
fn corrupt_checksums_are_rejected() {
    for format in FORMATS {
        let mut packed = pack(&sample(), format);
        // gzip ends with CRC then size; zstd ends with its content checksum.
        let index = match format {
            Format::Gzip => packed.len() - 8,
            Format::Zstd => packed.len() - 1,
        };
        packed[index] ^= 0xff;
        assert!(matches!(unpack(&packed, LIMIT), Err(Error::Corrupt(_))));
    }
}

#[test]
fn output_limit_is_exact() {
    for format in FORMATS {
        let data = vec![7u8; 100_000];
        let packed = pack(&data, format);
        assert_eq!(unpack(&packed, 100_000).unwrap(), data);
        assert!(matches!(
            unpack(&packed, 99_999),
            Err(Error::LimitExceeded { limit: 99_999 })
        ));
        assert!(matches!(
            unpack(&packed, 0),
            Err(Error::LimitExceeded { .. })
        ));
        assert_eq!(unpack(&pack(b"", format), 0).unwrap(), b"");
    }
}

#[test]
fn decompression_bomb_stops_at_the_limit() {
    struct Counter(u64);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    for format in FORMATS {
        let bomb = pack(&vec![0; 32 << 20], format);
        assert!(bomb.len() < 64 << 10);
        let mut counter = Counter(0);
        let result = decompress(&bomb[..], &mut counter, LIMIT);
        assert!(matches!(result, Err(Error::LimitExceeded { .. })));
        assert!(counter.0 <= LIMIT);
    }
}

#[test]
fn oversized_zstd_window_is_rejected() {
    // Frame header requesting a 2^31-byte window, then an empty last block.
    let frame = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 21 << 3, 0x01, 0x00, 0x00];
    assert!(matches!(unpack(&frame, LIMIT), Err(Error::Corrupt(_))));
}

#[test]
fn write_errors_are_reported() {
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("disk full"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    for format in FORMATS {
        let result = compress(&sample()[..], Full, format, None);
        assert!(matches!(result, Err(Error::Write(_))));
        let result = decompress(&pack(&sample(), format)[..], Full, LIMIT);
        assert!(matches!(result, Err(Error::Write(_))));
    }
}

fn any_format() -> impl Strategy<Value = Format> {
    prop_oneof![Just(Format::Gzip), Just(Format::Zstd)]
}

proptest! {
    #[test]
    fn prop_round_trip(
        data in prop::collection::vec(any::<u8>(), 0..20_000),
        format in any_format(),
        level in 1..=9i32,
    ) {
        let mut packed = Vec::new();
        compress(&data[..], &mut packed, format, Some(level)).unwrap();
        prop_assert_eq!(unpack(&packed, LIMIT).unwrap(), data);
    }

    #[test]
    fn prop_limit_is_never_exceeded(
        data in prop::collection::vec(0..4u8, 0..5_000),
        format in any_format(),
        limit in 0..5_000u64,
    ) {
        let mut out = Vec::new();
        let result = decompress(&pack(&data, format)[..], &mut out, limit);
        prop_assert!(out.len() as u64 <= limit);
        prop_assert_eq!(result.is_ok(), data.len() as u64 <= limit);
    }

    #[test]
    fn prop_arbitrary_bytes_never_panic(
        magic in prop_oneof![
            Just(vec![]),
            Just(vec![0x1f, 0x8b, 0x08, 0x00]),
            Just(vec![0x28, 0xb5, 0x2f, 0xfd]),
        ],
        tail in prop::collection::vec(any::<u8>(), 0..2_000),
    ) {
        let mut data = magic;
        data.extend(tail);
        let mut out = Vec::new();
        let _ = decompress(&data[..], &mut out, LIMIT);
        prop_assert!(out.len() as u64 <= LIMIT);
    }

    // A flipped byte may land in a field with no effect on the content, such
    // as the gzip timestamp, but it must never yield different content.
    #[test]
    fn prop_corruption_never_changes_content(
        data in prop::collection::vec(any::<u8>(), 1..2_000),
        format in any_format(),
        position in any::<prop::sample::Index>(),
        mask in 1..=255u8,
    ) {
        let mut packed = pack(&data, format);
        let i = position.index(packed.len());
        packed[i] ^= mask;
        if let Ok(out) = unpack(&packed, LIMIT) {
            prop_assert_eq!(out, data);
        }
    }
}
