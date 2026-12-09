//! The setup log: every line Setup reports ([`crate::output`]), with the time, in
//! `%TEMP%\<name>-<setup|uninstall>-<when>.log` (or `/LOG=<file>`), the name being the product's
//! ([`crate::spec::InstallerSpec::log_name`]: `SampleApp`). A silent install
//! has nothing else to show, and every failure message points the technician here. The unattended
//! update's helper, which runs as SYSTEM, logs into its own admin-only folder instead, to a file
//! it makes new ([`Log::create_new`]).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::output::Output;

/// Something that wants every line as well (the window).
pub type Listener = Box<dyn FnMut(&str) + Send>;

pub struct Log {
    path: PathBuf,
    file: Arc<Mutex<Option<File>>>,
}

impl Log {
    /// `name` is the product's log name, `kind` is `setup` or `uninstall`. A log that can't be
    /// created is not a reason to stop: lines then go to stdout only.
    pub fn open(explicit: Option<PathBuf>, name: &str, kind: &str) -> Self {
        let path = explicit.unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "{name}-{kind}-{}.log",
                chrono::Local::now().format("%Y%m%d-%H%M%S")
            ))
        });
        let file = File::create(&path).and_then(with_bom).ok();
        Self {
            path,
            file: Arc::new(Mutex::new(file)),
        }
    }

    /// A log at `path`, made new: a file (or link) already there is refused, never written
    /// through, and the lines then go to stdout only. For the update helper, which runs as
    /// SYSTEM, in the admin-only folder it makes for each run.
    pub fn create_new(path: PathBuf) -> Self {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(with_bom)
            .ok();
        Self {
            path,
            file: Arc::new(Mutex::new(file)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where Setup's lines go: this log, and `listener` (the window) too.
    pub fn output(&self, listener: Option<Listener>) -> Output {
        let file = Arc::clone(&self.file);
        let mut listener = listener;
        Output::with_sink(move |line| {
            if let Ok(mut file) = file.lock() {
                if let Some(file) = file.as_mut() {
                    // A log line that cannot be written must not stop Setup's work.
                    let _ = write!(
                        file,
                        "{} {line}\r\n",
                        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
                    );
                }
            }
            if let Some(listener) = listener.as_mut() {
                listener(line);
            }
        })
    }
}

/// A BOM first, so Notepad reads the file as UTF-8 whatever the PC's code page.
fn with_bom(mut file: File) -> std::io::Result<File> {
    file.write_all("\u{feff}".as_bytes())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_log_never_writes_through_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update.log");
        let log = Log::create_new(path.clone());
        log.output(None).info("first run");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with('\u{feff}') && text.ends_with(" first run\r\n"));

        let again = Log::create_new(path.clone());
        again.output(None).info("second run");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "left as it was"
        );
    }

    #[test]
    fn lines_are_timestamped_in_the_file_and_passed_on() {
        let dir = tempfile::tempdir().unwrap();
        let log = Log::open(Some(dir.path().join("setup.log")), "SampleApp", "setup");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&seen);
        let mut out = log.output(Some(Box::new(move |line| {
            heard.lock().unwrap().push(line.to_owned())
        })));
        out.info("copying files");
        out.error("could not");
        drop(out);
        let text = std::fs::read_to_string(log.path()).unwrap();
        let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
        assert!(lines[0].ends_with(" copying files"), "{lines:?}");
        assert!(lines[1].ends_with(" ERROR: could not"), "{lines:?}");
        assert_eq!(*seen.lock().unwrap(), ["copying files", "ERROR: could not"]);
    }
}
