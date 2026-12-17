//! CLI for document-observer build and mutation qualification.

use compact_observer_check::qualify_cmd::{ParseOutcome, parse_qualify_args, run_qualify};
use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let raw: Vec<String> = env::args().skip(1).collect();
    match parse_qualify_args(&raw, cfg!(windows)) {
        Ok(ParseOutcome::Help(text)) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Ok(ParseOutcome::Parsed(args)) => match run_qualify(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}
