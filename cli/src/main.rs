use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{ArgAction, Parser};
use serde::Serialize;

const INVALID: u8 = 2;

#[derive(Parser)]
#[command(disable_help_flag = true)]
struct Cli {
    #[arg(long, help = "print the answer as JSON in place of the view")]
    json: bool,
    #[arg(long, action = ArgAction::Help, help = "print the usage")]
    help: Option<bool>,
}

#[derive(Serialize)]
struct Problem {
    failure: &'static str,
    reason: String,
}

fn main() -> ExitCode {
    virtax_program::logs();
    let json = std::env::args().any(|argument| argument == "--json");
    match Cli::try_parse() {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) if matches!(error.kind(), ErrorKind::DisplayHelp) => {
            print!("{}", error.render());
            ExitCode::SUCCESS
        }
        Err(error) => {
            let rendered = error.render().to_string();
            let reason = rendered
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("error: "))
                .unwrap_or("the command line cannot be read")
                .to_owned();
            if json {
                let problem = Problem {
                    failure: "invalid",
                    reason,
                };
                match serde_json::to_string(&problem) {
                    Ok(text) => eprintln!("{text}"),
                    Err(_) => eprintln!("error: {}", problem.reason),
                }
            } else {
                eprintln!("error: {reason}");
            }
            ExitCode::from(INVALID)
        }
    }
}
