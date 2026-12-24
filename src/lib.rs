//! Streaming gzip and Zstandard compression with an enforced output limit.
#![forbid(unsafe_code)]

use std::io::{self, BufReader, Read, Write};

use flate2::bufread::MultiGzDecoder;
use flate2::write::GzEncoder;

/// Default cap on decompressed output: 1 GiB.
pub const DEFAULT_MAX_OUTPUT: u64 = 1 << 30;

/// Largest Zstandard window accepted (2^27 = 128 MiB), which bounds decoder
/// memory regardless of what a frame header asks for.
const ZSTD_WINDOW_LOG_MAX: u32 = 27;

const BUFFER_SIZE: usize = 64 * 1024;
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Gzip,
    Zstd,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Gzip => "gz",
            Format::Zstd => "zst",
        }
    }

    /// Identifies a format from the first bytes of a stream.
    pub fn detect(prefix: &[u8]) -> Option<Self> {
        if prefix.starts_with(&GZIP_MAGIC) {
            Some(Format::Gzip)
        } else if prefix.starts_with(&ZSTD_MAGIC) {
            Some(Format::Zstd)
        } else {
            None
        }
    }

    fn check_level(self, level: i32) -> Result<(), Error> {
        let max = match self {
            Format::Gzip => 9,
            Format::Zstd => 19,
        };
        if (1..=max).contains(&level) {
            Ok(())
        } else {
            Err(Error::Level { level, max })
        }
    }

    fn default_level(self) -> i32 {
        match self {
            Format::Gzip => 6,
            Format::Zstd => 3,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("read failed: {0}")]
    Read(#[source] io::Error),
    #[error("write failed: {0}")]
    Write(#[source] io::Error),
    #[error("input is not gzip or Zstandard data")]
    UnknownFormat,
    #[error("compressed data is truncated")]
    Truncated,
    #[error("compressed data is corrupt: {0}")]
    Corrupt(#[source] io::Error),
    #[error("decompressed size exceeds the limit of {limit} bytes")]
    LimitExceeded { limit: u64 },
    #[error("byte count overflowed")]
    SizeOverflow,
    #[error("compression level {level} is out of range 1-{max}")]
    Level { level: i32, max: i32 },
}

/// Compresses `input` into `output`, returning the number of bytes read.
pub fn compress<R: Read, W: Write>(
    mut input: R,
    output: W,
    format: Format,
    level: Option<i32>,
) -> Result<u64, Error> {
    let level = level.unwrap_or(format.default_level());
    format.check_level(level)?;
    let (total, mut output) = match format {
        Format::Gzip => {
            let level = u32::try_from(level).map_err(|_| Error::SizeOverflow)?;
            let mut encoder = GzEncoder::new(output, flate2::Compression::new(level));
            let total = copy(&mut input, &mut encoder, u64::MAX, Error::Read)?;
            (total, encoder.finish().map_err(Error::Write)?)
        }
        Format::Zstd => {
            let mut encoder = zstd::Encoder::new(output, level).map_err(Error::Write)?;
            encoder.include_checksum(true).map_err(Error::Write)?;
            let total = copy(&mut input, &mut encoder, u64::MAX, Error::Read)?;
            (total, encoder.finish().map_err(Error::Write)?)
        }
    };
    output.flush().map_err(Error::Write)?;
    Ok(total)
}

/// Decompresses `input` into `output`, returning the number of bytes written.
///
/// The format is detected from the data. At most `max_output` bytes are ever
/// written; a stream that would produce more fails with `LimitExceeded`.
pub fn decompress<R: Read, W: Write>(
    input: R,
    mut output: W,
    max_output: u64,
) -> Result<u64, Error> {
    let mut input = BufReader::with_capacity(BUFFER_SIZE, input);
    let mut prefix = Vec::with_capacity(ZSTD_MAGIC.len());
    input
        .by_ref()
        .take(ZSTD_MAGIC.len() as u64)
        .read_to_end(&mut prefix)
        .map_err(Error::Read)?;
    let format = match Format::detect(&prefix) {
        Some(format) => format,
        None if is_partial_magic(&prefix) => return Err(Error::Truncated),
        None => return Err(Error::UnknownFormat),
    };
    let stream = io::Cursor::new(prefix).chain(input);

    let total = match format {
        Format::Gzip => decode(MultiGzDecoder::new(stream), &mut output, max_output)?,
        Format::Zstd => {
            let mut decoder = zstd::Decoder::with_buffer(stream).map_err(decode_error)?;
            decoder
                .window_log_max(ZSTD_WINDOW_LOG_MAX)
                .map_err(decode_error)?;
            decode(decoder, &mut output, max_output)?
        }
    };
    output.flush().map_err(Error::Write)?;
    Ok(total)
}

fn decode<R: Read, W: Write>(mut reader: R, output: &mut W, limit: u64) -> Result<u64, Error> {
    copy(&mut reader, output, limit, decode_error)
}

/// A non-empty input that ends inside a magic number.
fn is_partial_magic(prefix: &[u8]) -> bool {
    !prefix.is_empty() && (GZIP_MAGIC.starts_with(prefix) || ZSTD_MAGIC.starts_with(prefix))
}

fn decode_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => Error::Truncated,
        _ => Error::Corrupt(error),
    }
}

/// Copies until end of input, refusing to write more than `limit` bytes.
fn copy<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    limit: u64,
    read_error: fn(io::Error) -> Error,
) -> Result<u64, Error> {
    let mut buffer = vec![0u8; BUFFER_SIZE];
    let mut total = 0u64;
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(read_error(e)),
        };
        let added = u64::try_from(n).map_err(|_| Error::SizeOverflow)?;
        let next = total.checked_add(added).ok_or(Error::SizeOverflow)?;
        if next > limit {
            return Err(Error::LimitExceeded { limit });
        }
        writer.write_all(&buffer[..n]).map_err(Error::Write)?;
        total = next;
    }
}
