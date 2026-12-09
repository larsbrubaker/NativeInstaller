//! Where Setup reports what it did: stdout, a listener (the log file and the wizard's window,
//! see [`crate::log`]) and, for a product's own tools, a transcript file. A line starting
//! `ERROR: ` is something the operator has to see: the wizard shows it on its last page (a silent
//! install only logs it).

use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const ERROR_PREFIX: &str = "ERROR: ";

/// A listener for every line, as it is reported.
type Sink = Box<dyn FnMut(&str) + Send>;

pub struct Output {
    file: Option<File>,
    sink: Option<Sink>,
}

impl Output {
    /// stdout only.
    pub fn stdout() -> Self {
        Self {
            file: None,
            sink: None,
        }
    }

    /// stdout and `sink`, which gets each line (an error's with its `ERROR: ` prefix).
    pub fn with_sink(sink: impl FnMut(&str) + Send + 'static) -> Self {
        Self {
            file: None,
            sink: Some(Box::new(sink)),
        }
    }

    /// stdout and `path`, created afresh as UTF-8 with a BOM (so Notepad reads it as UTF-8
    /// whatever the PC's code page), one line per line: a product tool's transcript.
    pub fn with_file(path: &Path) -> anyhow::Result<Self> {
        let mut file = File::create(path)
            .map_err(|err| anyhow::anyhow!("cannot create {}: {err}", path.display()))?;
        file.write_all("\u{feff}".as_bytes())?;
        Ok(Self {
            file: Some(file),
            sink: None,
        })
    }

    pub fn info(&mut self, line: impl AsRef<str>) {
        self.line(line.as_ref());
    }

    /// Something the operator has to know about: shown by the wizard, every line of it (a blank
    /// line separates paragraphs).
    pub fn error(&mut self, text: impl AsRef<str>) {
        for line in text.as_ref().lines() {
            self.line(&format!("{ERROR_PREFIX}{line}"));
        }
    }

    fn line(&mut self, line: &str) {
        // One line per line, whatever the text holds.
        for line in line.lines() {
            println!("{line}");
            if let Some(file) = &mut self.file {
                // A transcript that cannot be written must not stop the work.
                let _ = write!(file, "{line}\r\n");
            }
            if let Some(sink) = &mut self.sink {
                sink(line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_gets_every_line_and_errors_are_marked() {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&lines);
        let mut out = Output::with_sink(move |line| seen.lock().unwrap().push(line.to_owned()));
        out.info("one\ntwo");
        out.error("bad\n\nworse");
        assert_eq!(
            *lines.lock().unwrap(),
            ["one", "two", "ERROR: bad", "ERROR: ", "ERROR: worse"]
        );
    }

    #[test]
    fn a_transcript_gets_every_line_after_a_bom() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.log");
        let mut out = Output::with_file(&path).unwrap();
        out.info("standby-timeout-ac = 0");
        out.error("first\n\nsecond");
        drop(out);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\u{feff}standby-timeout-ac = 0\r\nERROR: first\r\nERROR: \r\nERROR: second\r\n"
        );
    }
}
