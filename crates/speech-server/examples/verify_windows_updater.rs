use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (Some(installer), None) = (args.next(), args.next()) else {
        eprintln!("usage: verify_windows_updater <NSIS installer>");
        return ExitCode::from(2);
    };
    match speech_server::verify_windows_updater(Path::new(&installer)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Windows updater: {error}");
            ExitCode::FAILURE
        }
    }
}
