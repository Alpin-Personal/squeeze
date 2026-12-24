use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn squeeze(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_squeeze"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn assert_fails(output: &Output, message: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains(message), "stderr: {stderr}");
}

fn file_count(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

#[test]
fn round_trip_with_default_names() {
    for (format, name) in [("gzip", "a.txt.gz"), ("zstd", "a.txt.zst")] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "some text").unwrap();
        assert!(squeeze(dir.path(), &["compress", "a.txt", "-f", format])
            .status
            .success());
        fs::remove_file(&file).unwrap();
        assert!(squeeze(dir.path(), &["decompress", name]).status.success());
        assert_eq!(fs::read(&file).unwrap(), b"some text");
        assert_eq!(file_count(dir.path()), 2);
    }
}

#[test]
fn existing_output_needs_force() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), "new").unwrap();
    fs::write(dir.path().join("out"), "old").unwrap();
    let args = ["compress", "a", "-o", "out"];
    assert_fails(&squeeze(dir.path(), &args), "already exists");
    assert_eq!(fs::read(dir.path().join("out")).unwrap(), b"old");

    let forced = [&args[..], &["--force"]].concat();
    assert!(squeeze(dir.path(), &forced).status.success());
    assert_ne!(fs::read(dir.path().join("out")).unwrap(), b"old");
}

#[test]
fn failures_leave_no_output_behind() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), vec![0; 10_000]).unwrap();
    assert!(squeeze(dir.path(), &["compress", "a"]).status.success());
    let packed = fs::read(dir.path().join("a.zst")).unwrap();
    fs::write(dir.path().join("cut.zst"), &packed[..packed.len() - 1]).unwrap();
    fs::write(dir.path().join("text.gz"), "not compressed").unwrap();
    fs::write(dir.path().join("keep"), "keep").unwrap();
    let before = file_count(dir.path());

    let run = |args: &[&str]| squeeze(dir.path(), args);
    assert_fails(&run(&["decompress", "cut.zst"]), "truncated");
    assert_fails(&run(&["decompress", "text.gz"]), "not gzip or Zstandard");
    assert_fails(
        &run(&["decompress", "a.zst", "-o", "b", "--max-output", "9999"]),
        "limit of 9999 bytes",
    );
    // Even with --force, a failed run must not touch the existing file.
    assert_fails(
        &run(&["decompress", "cut.zst", "-o", "keep", "--force"]),
        "truncated",
    );
    assert_eq!(fs::read(dir.path().join("keep")).unwrap(), b"keep");
    assert_eq!(file_count(dir.path()), before);
}

#[test]
fn bad_arguments_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), "x").unwrap();
    assert_fails(&squeeze(dir.path(), &["compress", "missing"]), "missing");
    assert_fails(
        &squeeze(dir.path(), &["compress", "a", "-l", "99"]),
        "out of range",
    );
    assert_fails(&squeeze(dir.path(), &["decompress", "a"]), "--output");
}
