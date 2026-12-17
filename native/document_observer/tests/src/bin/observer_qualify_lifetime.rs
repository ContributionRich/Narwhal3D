//! CLI for isolated Linux document-observer master-lifetime qualification.

use compact_observer_check::{
    lifetime::{parse_lifetime_args, run_lifetime},
    qualify_cmd::ParseOutcome,
};
use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let raw: Vec<String> = env::args().skip(1).collect();
    match parse_lifetime_args(&raw) {
        Ok(ParseOutcome::Help(text)) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Ok(ParseOutcome::Parsed(args)) => match run_lifetime(&args) {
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
