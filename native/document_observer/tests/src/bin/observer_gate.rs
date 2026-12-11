//! CLI for the Linux document-observer source gate.

use compact_observer_check::{
    gate::{parse_gate_args, run_gate},
    qualify_cmd::ParseOutcome,
};
use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let raw: Vec<String> = env::args().skip(1).collect();
    match parse_gate_args(&raw) {
        Ok(ParseOutcome::Help(text)) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Ok(ParseOutcome::Parsed(args)) => match run_gate(&args) {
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
