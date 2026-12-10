// ni-pack's binary: parses the command line (`ni_pack::USAGE`) and packs the setup exe, or writes
// out a setup exe's uninstaller. Exit codes: 0 done, 1 it failed, 2 the command line was wrong.

use std::process::ExitCode;

fn main() -> ExitCode {
    let options = match ni_pack::parse_command(std::env::args().skip(1)) {
        Ok(ni_pack::Command::Pack(options)) => options,
        Ok(ni_pack::Command::Uninstaller { setup, out, magic }) => {
            return match ni_pack::write_uninstaller(&setup, &magic, &out) {
                Ok(()) => {
                    println!(
                        "wrote {}'s uninstaller to {}",
                        setup.display(),
                        out.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("ni-pack: {err:#}");
                    ExitCode::from(1)
                }
            };
        }
        Err(problem) => {
            eprintln!("{problem}");
            return ExitCode::from(2);
        }
    };
    match ni_pack::pack(&options) {
        Ok(paths) => {
            println!(
                "packed {} files, version {}, into {}:",
                paths.len(),
                options.version,
                options.out.display()
            );
            for path in paths {
                println!("  {path}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("ni-pack: {err:#}");
            ExitCode::from(1)
        }
    }
}
