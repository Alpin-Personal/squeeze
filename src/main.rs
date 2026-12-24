#![forbid(unsafe_code)]

use std::error::Error;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use squeeze::{Format, DEFAULT_MAX_OUTPUT};
use tempfile::NamedTempFile;

/// Compress and decompress files with gzip or Zstandard.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Compress a file
    Compress {
        input: PathBuf,
        /// Output path [default: INPUT with .gz or .zst appended]
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(short, long, value_enum, default_value = "zstd")]
        format: Format,
        /// Compression level: 1-9 for gzip, 1-19 for zstd
        #[arg(short, long)]
        level: Option<i32>,
        /// Replace the output file if it exists
        #[arg(long)]
        force: bool,
    },
    /// Decompress a file, detecting the format from its contents
    Decompress {
        input: PathBuf,
        /// Output path [default: INPUT without its .gz or .zst extension]
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Fail if the output would be larger than this many bytes
        #[arg(long, value_name = "BYTES", default_value_t = DEFAULT_MAX_OUTPUT)]
        max_output: u64,
        /// Replace the output file if it exists
        #[arg(long)]
        force: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("squeeze: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    match cli.command {
        Command::Compress {
            input,
            output,
            format,
            level,
            force,
        } => {
            let output = output.unwrap_or_else(|| appended(&input, format));
            write_output(&input, &output, force, |src, dst| {
                squeeze::compress(src, dst, format, level)
            })
        }
        Command::Decompress {
            input,
            output,
            max_output,
            force,
        } => {
            let output = match output {
                Some(path) => path,
                None => stripped(&input)
                    .ok_or("cannot derive an output name; use --output to set one")?,
            };
            write_output(&input, &output, force, |src, dst| {
                squeeze::decompress(src, dst, max_output)
            })
        }
    }
}

/// Runs `transform` into a temporary file beside `output` and renames it into
/// place only on success, so a failure never leaves a partial output file.
fn write_output<F>(
    input: &Path,
    output: &Path,
    force: bool,
    transform: F,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(File, &mut File) -> Result<u64, squeeze::Error>,
{
    let source = File::open(input).map_err(|e| format!("{}: {e}", input.display()))?;
    if !force && output.try_exists()? {
        return Err(already_exists(output).into());
    }
    let parent = match output.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut temp =
        NamedTempFile::new_in(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    transform(source, temp.as_file_mut()).map_err(|e| format!("{}: {e}", input.display()))?;

    // persist_noclobber closes the gap between the check above and the rename.
    let result = if force {
        temp.persist(output)
    } else {
        temp.persist_noclobber(output)
    };
    result.map_err(|e| match e.error.kind() {
        io::ErrorKind::AlreadyExists => already_exists(output),
        _ => format!("{}: {}", output.display(), e.error),
    })?;
    Ok(())
}

fn already_exists(output: &Path) -> String {
    format!(
        "{}: already exists; use --force to replace it",
        output.display()
    )
}

fn appended(input: &Path, format: Format) -> PathBuf {
    let mut name = OsString::from(input);
    name.push(".");
    name.push(format.extension());
    PathBuf::from(name)
}

fn stripped(input: &Path) -> Option<PathBuf> {
    let extension = input.extension()?;
    (extension == "gz" || extension == "zst").then(|| input.with_extension(""))
}
