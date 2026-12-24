# squeeze

A command-line tool that compresses and decompresses files with gzip or
Zstandard. The codecs come from the established `flate2` and `zstd` crates; this
project adds streaming, output limits and safe file handling around them.

## Usage

```sh
squeeze compress notes.txt                   # writes notes.txt.zst
squeeze compress notes.txt -f gzip -l 9      # writes notes.txt.gz
squeeze decompress notes.txt.zst             # writes notes.txt
squeeze decompress data.gz -o out.bin --max-output 50000000
```

The input file is always kept. Existing output is replaced only with `--force`.
Decompression detects the format from the file contents, not its name. The exit
status is 0 on success, 1 on failure and 2 for invalid arguments.

## Build and test

Requires Rust 1.88 or later and a C compiler, which builds the bundled
Zstandard library.

```sh
cargo build --release    # target/release/squeeze
cargo test
cargo clippy --all-targets -- -D warnings
```

## Safety

- **Output is limited.** Decompression stops before writing more than
  `--max-output` bytes (1 GiB by default), so a small decompression bomb cannot
  fill the disk. Sizes declared in headers are never trusted; bytes are counted
  as they are produced.
- **Memory is bounded.** Data is streamed through fixed-size buffers, and
  Zstandard frames that ask for a window over 128 MiB are rejected.
- **Size arithmetic is checked.** Byte counts use checked conversion and
  addition, and an overflow is an error.
- **Failures leave no partial output.** Data goes to a temporary file in the
  destination directory, which is renamed into place only on success. A failed
  run with `--force` leaves the existing file untouched.
- **Truncation and corruption are errors.** gzip CRCs and Zstandard checksums
  are verified, and `compress` always writes a checksum. A Zstandard file made
  elsewhere without a checksum can only be checked structurally.
- **No unsafe code in this crate.** The `zstd` crate wraps the C library.

Checksums detect accidental damage, not deliberate tampering. File permissions
and timestamps are not copied to the output.

## Tests

- `tests/codec.rs`: valid, truncated, corrupt and oversized streams, plus
  property-based tests for round trips, the output limit, arbitrary input and
  single-byte corruption
- `tests/cli.rs`: file naming, overwriting and cleanup after failures
