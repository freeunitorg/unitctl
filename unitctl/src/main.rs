// The error enums carry the server's answer and its context.  They are
// built on the error path of a command-line tool, where their size does not
// matter, and boxing them would touch every constructor.
#![allow(clippy::result_large_err)]

extern crate clap;
extern crate colored_json;
extern crate custom_error;
extern crate serde;
extern crate unit_client_rs;

use clap::Parser;
use std::process::ExitCode;

use crate::cmd::{
    applications, edit, execute as execute_cmd, external, import, instances, listeners, mcp, save, status, town, web,
};
use crate::output_format::OutputFormat;
use crate::unitctl::{Commands, UnitCtl};
use crate::unitctl_error::{eprint_error, UnitctlError};
use unit_client_rs::unit_client::{UnitClient, UnitSerializableMap};

mod cmd;
#[cfg(test)]
mod fake_unitd;
mod inputfile;
mod output_format;
mod pick;
mod requests;
mod unitctl;
mod unitctl_error;
mod wait;

fn main() -> ExitCode {
    let cli = UnitCtl::parse();

    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprint_error(&error);
            ExitCode::from(error.exit_code())
        }
    }
}

fn run(cli: &UnitCtl) -> Result<(), UnitctlError> {
    match &cli.command {
        Commands::Instances(args) => instances::cmd(args),

        Commands::Apps(args) => applications::cmd(cli, args),

        Commands::Edit { output_format } => edit::cmd(cli, *output_format),

        Commands::Import { directory } => import::cmd(cli, directory),

        Commands::Execute {
            output_format,
            input_file,
            method,
            path,
        } => execute_cmd::cmd(cli, output_format, input_file, method, path),

        Commands::Status { output_format } => status::cmd(cli, *output_format),

        Commands::Listeners { output_format } => listeners::cmd(cli, *output_format),

        Commands::Export { filename } => save::cmd(cli, filename),

        Commands::Web(args) => web::cmd(cli, args),

        Commands::Mcp(args) => mcp::cmd(cli, args),

        Commands::Town { words } => town::cmd(cli, words),

        Commands::External(words) => external::cmd(cli, words),
    }
}
