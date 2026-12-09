//! Third-party installers a product's payload carries ([`Extras::prerequisites`]): Ghostscript
//! and GSView for an app that prints through gsprint, say.
//!
//! Their files ride under [`DIR`] in the payload. [`crate::install`] unpacks them into a scratch
//! folder of their own ([`Unpacked`], admin-only, as they run elevated), never into the install
//! dir or its record; once the program is in place each one whose marker file is missing runs,
//! with a time limit ([`LIMIT`]), and the scratch folder goes. A prerequisite that fails is
//! reported, not fatal: the program is installed either way.

use std::path::PathBuf;
use std::time::Duration;

use crate::extras::Extras;
use crate::output::Output;
use crate::platform::Platform;
use crate::spec::InstallerSpec;

/// Payload paths under this folder are installers Setup runs, never files it installs.
pub const DIR: &str = "prerequisites/";

/// How long a prerequisite's installer gets: a silent install must never wait for good on one
/// that opened a window of its own.
pub const LIMIT: Duration = Duration::from_secs(300);

/// Whether the payload file `path` belongs to a prerequisite: under [`DIR`], for a product that
/// has any. For one that has none, such a file is installed like any other.
pub fn carries(spec: &InstallerSpec, path: &str) -> bool {
    !spec.extras.prerequisites.is_empty() && path.starts_with(DIR)
}

/// The prerequisites' files unpacked from the payload, in a scratch folder made on the first.
#[derive(Default)]
pub struct Unpacked {
    scratch: Option<PathBuf>,
    /// `(payload path, where it was unpacked)`.
    files: Vec<(String, PathBuf)>,
}

impl Unpacked {
    /// Where the payload file `entry` of `spec`'s product is unpacked to.
    pub fn add(
        &mut self,
        spec: &InstallerSpec,
        entry: &ni_payload::Entry,
        platform: &mut dyn Platform,
    ) -> anyhow::Result<PathBuf> {
        let scratch = match &self.scratch {
            Some(scratch) => scratch.clone(),
            None => {
                let scratch = platform.scratch_dir(&spec.prerequisites_prefix())?;
                self.scratch = Some(scratch.clone());
                scratch
            }
        };
        let path = entry.target(&scratch)?;
        self.files.push((entry.path.clone(), path.clone()));
        Ok(path)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Run, in the product's order, each prerequisite whose installer was unpacked and whose
    /// marker file is missing. Every outcome is reported on `out`.
    pub fn run(&self, extras: &Extras, platform: &mut dyn Platform, out: &mut Output) {
        for prerequisite in extras.prerequisites {
            let Some((_, exe)) = self
                .files
                .iter()
                .find(|(path, _)| path == prerequisite.payload_path)
            else {
                continue;
            };
            let name = prerequisite.name;
            if platform.exists(std::path::Path::new(prerequisite.installed)) {
                out.info(format!("{name} is installed"));
                continue;
            }
            out.info(format!("installing {name}"));
            match platform.run(exe, prerequisite.args, LIMIT) {
                Ok(Some(0)) => out.info(format!("installed {name}")),
                Ok(Some(code)) => {
                    out.error(format!("The {name} installer ended with exit code {code}."))
                }
                Ok(None) => out.error(format!(
                    "The {name} installer had not finished after {} minutes (it may have been \
                     waiting on a window of its own), so Setup stopped it and carried on without \
                     it.",
                    LIMIT.as_secs() / 60
                )),
                Err(err) => out.error(format!("Could not run the {name} installer: {err:#}")),
            }
        }
    }

    /// Delete the scratch folder and everything unpacked into it.
    pub fn discard(self) {
        if let Some(scratch) = self.scratch {
            let _ = std::fs::remove_dir_all(scratch);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::extras::Prerequisite;
    use crate::install::tests::{bench, job, run};
    use crate::install::Record;

    const SAMPLE_PREREQUISITES: [Prerequisite; 2] = [
        Prerequisite {
            payload_path: "prerequisites/sample-runtime.exe",
            name: "Sample Runtime 1.0",
            installed: r"C:\Program Files\Sample Runtime\runtime.dll",
            args: &["/S"],
        },
        Prerequisite {
            payload_path: "prerequisites/sample-tools/setup.exe",
            name: "Sample Tools",
            installed: r"C:\Program Files\Sample Tools\tool.exe",
            args: &[r"C:\Program Files\Sample Tools"],
        },
    ];

    /// The runtime's installer, and the tools' unpacked: a setup.exe beside the files it
    /// installs.
    const FILES: [(&str, &[u8]); 4] = [
        ("sample-app.exe", b"app"),
        ("prerequisites/sample-runtime.exe", b"runtime installer"),
        ("prerequisites/sample-tools/setup.exe", b"tools setup"),
        ("prerequisites/sample-tools/tools/tool.exe", b"tool"),
    ];

    fn with_prerequisites() -> crate::install::tests::Bench {
        let mut bench = bench(&FILES);
        bench.spec.extras.prerequisites = &SAMPLE_PREREQUISITES;
        bench
    }

    #[test]
    fn prerequisites_run_only_when_missing_and_never_land_in_the_app() {
        let mut bench = with_prerequisites();
        bench.fake.installed = vec![PathBuf::from(SAMPLE_PREREQUISITES[1].installed)];
        let job = job(&bench);
        let (result, lines) = run(&mut bench, &job);
        assert!(!result.unwrap().needs_attention);
        assert_eq!(bench.fake.ran.len(), 1, "{:?}", bench.fake.ran);
        assert!(bench.fake.ran[0].0.ends_with("sample-runtime.exe"));
        assert_eq!(bench.fake.ran[0].1, ["/S"]);
        assert!(lines.contains(&"Sample Tools is installed".to_owned()));
        assert!(lines.contains(&"installed Sample Runtime 1.0".to_owned()));
        assert!(!job.dir.join("prerequisites").exists());
        let record = Record::read(&job.dir).unwrap();
        assert!(
            !record.files.iter().any(|f| f.starts_with(DIR)),
            "{record:?}"
        );
        assert!(job.dir.join("sample-app.exe").exists());
        let scratch: Vec<_> = std::fs::read_dir(&bench.fake.scratch).unwrap().collect();
        assert!(scratch.is_empty(), "the scratch folder is gone");
    }

    /// An unpacked installer runs from its own folder, its files beside it, with its arguments.
    #[test]
    fn an_unpacked_installer_runs_with_its_files_beside_it() {
        let mut bench = with_prerequisites();
        bench.fake.installed = vec![PathBuf::from(SAMPLE_PREREQUISITES[0].installed)];
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        assert_eq!(bench.fake.ran.len(), 1, "{:?}", bench.fake.ran);
        let (exe, args) = &bench.fake.ran[0];
        assert!(
            exe.ends_with(
                Path::new("prerequisites")
                    .join("sample-tools")
                    .join("setup.exe")
            ),
            "{}",
            exe.display()
        );
        assert_eq!(args, &[r"C:\Program Files\Sample Tools"]);
    }

    /// A prerequisite that fails or hangs is reported to the operator; the install goes on.
    #[test]
    fn a_failing_or_hung_prerequisite_is_reported_not_fatal() {
        let mut bench = with_prerequisites();
        bench.fake.run_exit_code = 3;
        let job = job(&bench);
        let (result, lines) = run(&mut bench, &job);
        result.unwrap();
        assert!(lines.contains(
            &"ERROR: The Sample Runtime 1.0 installer ended with exit code 3.".to_owned()
        ));

        let mut bench = with_prerequisites();
        bench.fake.run_times_out = true;
        let (result, lines) = run(&mut bench, &job);
        result.unwrap();
        assert!(
            lines.iter().any(|l| l.starts_with(
                "ERROR: The Sample Tools installer had not \
                                                 finished after 5 minutes"
            )),
            "{lines:?}"
        );
        assert!(job.dir.join("sample-app.exe").exists());
    }

    /// Without prerequisites in its spec, a product's `prerequisites/` files are files like any
    /// other: the capability is off.
    #[test]
    fn a_product_without_prerequisites_installs_that_folder_as_it_is() {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        assert!(bench.fake.ran.is_empty());
        assert!(job
            .dir
            .join("prerequisites")
            .join("sample-runtime.exe")
            .exists());
    }

    /// The real installer runner: an exit code is reported, and one that runs past its limit is
    /// stopped.
    #[cfg(windows)]
    #[test]
    fn a_real_installer_is_waited_for_and_stopped_at_its_limit() {
        let system = crate::layout::system_dir();
        let cmd = system.join("cmd.exe");
        let code = crate::system::run_limited(&cmd, &["/c", "exit", "3"], LIMIT).unwrap();
        assert_eq!(code, Some(3));
        let started = std::time::Instant::now();
        let ping = system.join("PING.EXE");
        let code = crate::system::run_limited(
            &ping,
            &["-n", "60", "127.0.0.1"],
            Duration::from_millis(300),
        )
        .unwrap();
        assert_eq!(code, None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
