// ni-pack's binary: parses the command line (`ni_pack::USAGE`) and packs the setup exe. Exit
// codes: 0 packed, 1 packing failed, 2 the command line was wrong.

use std::process::ExitCode;

fn main() -> ExitCode {
    let options = match ni_pack::parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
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
