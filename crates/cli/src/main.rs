use std::process::ExitCode;

use clap::Parser;
use openretouch_engine::{Error, ErrorCode};

mod commands;
mod discovery;
mod protocol;
mod receipts;
mod skill;

use protocol::Response;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--portrait-landmarks")) {
        let paths = args.map(std::path::PathBuf::from).collect::<Vec<_>>();
        let [runtime, models, frames] = paths.as_slice() else {
            return ExitCode::FAILURE;
        };
        if let Err(e) = openretouch_engine::run_portrait_detector(runtime, models, frames) {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    let json = std::env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| arg == "--json");
    let result = match commands::Cli::try_parse() {
        Ok(cli) => commands::run(cli),
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            Ok(Response::Help(error.to_string()))
        }
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayVersion => {
            Ok(Response::Version(error.to_string()))
        }
        Err(error) => Err(Error::new(
            ErrorCode::InvalidArgument,
            error.to_string().trim().to_owned(),
        )),
    };
    protocol::write_result(json, result)
}
