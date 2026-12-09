//! Owns exactly one file: the preamp line that Equalizer APO includes.

use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::fsutil;

/// Equalizer APO holds the file briefly each time it reloads. Four quick
/// attempts cover that without stalling the poll loop (~36 ms worst case,
/// inside the 50 ms poll interval).
const MAX_ATTEMPTS: u32 = 4;
const RETRY_DELAY: Duration = Duration::from_millis(12);

pub struct PreampWriter {
    path: PathBuf,
    tmp: PathBuf,
    last_written: Option<String>,
}

impl PreampWriter {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let tmp = fsutil::with_suffix(&path, ".tmp");
        PreampWriter { path, tmp, last_written: None }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the line if it differs from the last one written. Returns true if
    /// the file was touched. Fails if every attempt fails; the cached value is
    /// left alone so the caller can simply try again.
    pub fn write(&mut self, preamp_line: &str) -> io::Result<bool> {
        if self.last_written.as_deref() == Some(preamp_line) {
            return Ok(false);
        }

        // UTF-8 without BOM (a BOM would be read as part of the "Preamp" key),
        // CRLF like the C# build.
        let content = format!("{preamp_line}\r\n");

        let mut attempt = 1;
        loop {
            // Equalizer APO watches the config directory and reloads on change.
            // Writing in place would let it observe a half-written file during a
            // fast slider drag, which is audible.
            let result = std::fs::write(&self.tmp, &content).and_then(|()| fsutil::move_replace(&self.tmp, &self.path));

            match result {
                Ok(()) => {
                    self.last_written = Some(preamp_line.to_owned());
                    return Ok(true);
                }
                Err(e) => {
                    // The temp file has to go either way: it sits in the directory
                    // Equalizer APO watches, so leaving it there makes APO reload,
                    // which re-locks the destination, which fails the next attempt.
                    fsutil::try_delete(&self.tmp);

                    if attempt >= MAX_ATTEMPTS {
                        return Err(e);
                    }

                    attempt += 1;
                    thread::sleep(RETRY_DELAY);
                }
            }
        }
    }

    /// Forgets the cached value so the next write always hits the disk.
    pub fn invalidate(&mut self) {
        self.last_written = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;

    fn setup() -> (TempDir, PathBuf) {
        let dir = TempDir::new("writer");
        let path = dir.join("volume.txt");
        (dir, path)
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap().trim().to_string()
    }

    /// Holds the file open with no sharing, the way a reloading APO can.
    fn lock(path: &Path) -> fs::File {
        OpenOptions::new().read(true).write(true).share_mode(0).open(path).unwrap()
    }

    #[test]
    fn first_write_creates_the_file() {
        let (_dir, path) = setup();
        let mut w = PreampWriter::new(&path);

        assert!(w.write("Preamp: -10.0 dB").unwrap());
        assert_eq!(read(&path), "Preamp: -10.0 dB");
    }

    #[test]
    fn repeated_value_is_not_rewritten() {
        let (_dir, path) = setup();
        let mut w = PreampWriter::new(&path);
        w.write("Preamp: -10.0 dB").unwrap();

        assert!(!w.write("Preamp: -10.0 dB").unwrap());
    }

    #[test]
    fn changed_value_is_written() {
        let (_dir, path) = setup();
        let mut w = PreampWriter::new(&path);
        w.write("Preamp: -10.0 dB").unwrap();

        assert!(w.write("Preamp: -20.0 dB").unwrap());
        assert_eq!(read(&path), "Preamp: -20.0 dB");
    }

    #[test]
    fn no_temp_file_is_left_behind() {
        let (dir, path) = setup();
        PreampWriter::new(&path).write("Preamp: -10.0 dB").unwrap();

        assert_eq!(dir.file_names(), vec!["volume.txt"]);
    }

    #[test]
    fn overwrites_an_existing_file() {
        let (_dir, path) = setup();
        fs::write(&path, "Preamp: -50.0 dB\n").unwrap();

        assert!(PreampWriter::new(&path).write("Preamp: -5.0 dB").unwrap());
        assert_eq!(read(&path), "Preamp: -5.0 dB");
    }

    #[test]
    fn invalidate_forces_the_next_write_through() {
        let (_dir, path) = setup();
        let mut w = PreampWriter::new(&path);
        w.write("Preamp: -10.0 dB").unwrap();
        fs::write(&path, "Preamp: 0.0 dB\n").unwrap();

        w.invalidate();

        assert!(w.write("Preamp: -10.0 dB").unwrap());
        assert_eq!(read(&path), "Preamp: -10.0 dB");
    }

    #[test]
    fn locked_file_fails_rather_than_retrying_forever() {
        let (_dir, path) = setup();
        let mut w = PreampWriter::new(&path);
        w.write("Preamp: -10.0 dB").unwrap();

        let _hold = lock(&path);

        assert!(w.write("Preamp: -20.0 dB").is_err());
    }

    #[test]
    fn failed_write_is_retried_on_the_next_call() {
        let (_dir, path) = setup();
        let mut w = PreampWriter::new(&path);
        w.write("Preamp: -10.0 dB").unwrap();

        {
            let _hold = lock(&path);
            assert!(w.write("Preamp: -20.0 dB").is_err());
        }

        assert!(w.write("Preamp: -20.0 dB").unwrap());
        assert_eq!(read(&path), "Preamp: -20.0 dB");
    }

    #[test]
    fn file_is_utf8_without_bom_and_ends_with_crlf() {
        let (_dir, path) = setup();
        PreampWriter::new(&path).write("Preamp: -10.0 dB").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"Preamp: -10.0 dB\r\n");
    }

    #[test]
    fn missing_directory_fails_after_retrying_and_keeps_nothing_cached() {
        let (dir, _) = setup();
        let missing = dir.join("gone").join("volume.txt");
        let mut w = PreampWriter::new(&missing);

        assert!(w.write("Preamp: -10.0 dB").is_err());

        fs::create_dir_all(missing.parent().unwrap()).unwrap();
        assert!(w.write("Preamp: -10.0 dB").unwrap());
    }
}
