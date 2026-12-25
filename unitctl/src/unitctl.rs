extern crate clap;

use crate::output_format::OutputFormat;
use clap::error::ErrorKind::ValueValidation;
use clap::{Args, Error as ClapError, Parser, Subcommand};
use std::path::PathBuf;
use unit_client_rs::control_socket_address::ControlSocket;

/// The image "instances new" deploys when none is named: the smallest
/// FreeUnit image, which has unitd and no language module.  The FreeUnit
/// release workflow publishes "latest-<variant>" for every variant, on
/// GHCR and on Docker Hub.  It is not tied to the version of unitctl,
/// which has its own releases.
pub(crate) const DEFAULT_IMAGE: &str = "ghcr.io/freeunitorg/freeunit:latest-minimal";

#[derive(Parser, Debug)]
#[command(author, version, about, long_about)]
pub(crate) struct UnitCtl {
    #[arg(
        required = false,
        short = 's',
        long = "control-socket-address",
        value_parser = parse_control_socket_address,
        value_name = "CONTROL_SOCKET_ADDRESS",
        help = "Path (unix:/var/run/unit/control.sock), tcp address with port (127.0.0.1:80), or URL. This flag can be specified multiple times."
    )]
    pub(crate) control_socket_addresses: Option<Vec<ControlSocket>>,

    #[arg(
        required = false,
        value_parser = parse_u8,
        short = 'w',
        long = "wait-timeout-seconds",
        help = "Number of seconds to wait for control socket to become available"
    )]
    pub(crate) wait_time_seconds: Option<u8>,

    #[arg(
        required = false,
        default_value = "3",
        value_parser = parse_u8,
        short = 't',
        long = "wait-max-tries",
        help = "Number of times to try to access control socket when waiting"
    )]
    pub(crate) wait_max_tries: Option<u8>,

    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    #[command(about = "List all running Unit processes")]
    Instances(InstanceArgs),

    #[command(about = "Open current Unit configuration in editor")]
    Edit {
        #[arg(
            required = false,
            global = true,
            short = 't',
            long = "output-format",
            default_value = "json-pretty",
            help = "Output format of the result"
        )]
        output_format: OutputFormat,
    },

    #[command(about = "Import configuration from a directory")]
    Import {
        #[arg(required = true, help = "Directory to import from")]
        directory: PathBuf,
    },

    #[command(about = "Sends raw JSON payload to Unit")]
    Execute {
        #[arg(
            required = false,
            global = true,
            short = 't',
            long = "output-format",
            default_value = "json-pretty",
            help = "Output format of the result"
        )]
        output_format: OutputFormat,

        #[arg(
            required = false,
            global = true,
            short = 'f',
            long = "file",
            help = "Input file (json, pem) to send to unit when applicable use - for stdin"
        )]
        input_file: Option<String>,

        #[arg(
            required = true,
            short = 'm',
            long = "http-method",
            value_parser = parse_http_method,
            help = "HTTP method to use (GET, POST, PUT, DELETE)",
        )]
        method: String,

        #[arg(required = true, short = 'p', long = "path")]
        path: String,
    },

    #[command(about = "Get the current status of Unit")]
    Status {
        #[arg(
            required = false,
            global = true,
            short = 't',
            long = "output-format",
            default_value = "json-pretty",
            help = "Output format of the result"
        )]
        output_format: OutputFormat,
    },

    #[command(about = "List active listeners")]
    Listeners {
        #[arg(
            required = false,
            global = true,
            short = 't',
            long = "output-format",
            default_value = "json-pretty",
            help = "Output format of the result"
        )]
        output_format: OutputFormat,
    },

    #[command(about = "List all configured Unit applications")]
    Apps(ApplicationArgs),

    #[command(
        about = "Serve a page that draws the status of unitd",
        long_about = "Serve a page that draws the status of unitd, live.\n\n\
            It reads GET /status, from the read-only status socket when unitd has one \
            (unitd --status), else from the control socket, and changes nothing. \
            It listens on 127.0.0.1 unless told otherwise, and answers only to an IP \
            address, localhost and the names given with --allow-host."
    )]
    Web(WebArgs),
    #[command(
        about = "Serve a page for the owner of the server: state, configuration, log",
        long_about = "Serve a page for the owner of the server: the state of unitd, its applications, \
            configuration and log. The address printed at the start holds an access key.\n\n\
            The page only reads, unless --allow names a change. It is served on this machine only; \
            from another one use an ssh tunnel."
    )]
    Panel(PanelArgs),
    #[command(
        about = "Serve the Model Context Protocol on stdio, for agents",
        long_about = "Serve the Model Context Protocol on stdin and stdout, so that an agent can read \
            the state of unitd: the running instances, their status and their configuration.\n\n\
            The tools only read, unless --allow-changes is given. Add it to an MCP client as a \
            stdio server with the command \"unitctl mcp\"."
    )]
    Mcp(McpArgs),
    #[command(about = "Export the current configuration of Unit")]
    Export {
        #[arg(required = true, short = 'f', help = "tarball filename to save configuration to")]
        filename: String,
    },
}

#[derive(Debug, Args)]
pub struct InstanceArgs {
    #[arg(
        required = false,
        global = true,
        short = 't',
        long = "output-format",
        default_value = "json-pretty",
        help = "Output format of the result"
    )]
    pub output_format: OutputFormat,

    #[command(subcommand)]
    pub command: Option<InstanceCommands>,
}

#[derive(Debug, Subcommand)]
#[command(args_conflicts_with_subcommands = true)]
pub enum InstanceCommands {
    #[command(about = "deploy a new docker instance of Unit")]
    New {
        #[arg(required = true, help = "Path to mount control socket to host")]
        socket: String,

        #[arg(required = true, help = "Path to mount application into container")]
        application: String,

        #[arg(help = "Mount application directory as read only", short = 'r', long = "read-only")]
        application_read_only: bool,

        #[arg(help = "Unitd image to deploy", default_value = DEFAULT_IMAGE)]
        image: String,
    },
}

#[derive(Debug, Args)]
pub struct WebArgs {
    #[arg(
        short = 'l',
        long = "listen",
        value_name = "ADDRESS:PORT",
        default_value = "127.0.0.1:7080",
        value_parser = crate::cmd::web::parse_listen_address,
        help = "Where the page is served; port 0 picks a free one"
    )]
    pub listen: std::net::SocketAddr,
    #[arg(
        short = 'i',
        long = "interval",
        value_name = "SECONDS",
        default_value = "2",
        value_parser = clap::value_parser!(u8).range(1..=60),
        help = "How often unitd is asked while a page is open"
    )]
    pub interval_seconds: u8,
    #[arg(
        long = "allow-host",
        value_name = "NAME",
        value_parser = crate::cmd::web::parse_host_name,
        help = "Another host name the page may be opened by, such as the name of a proxy in front of it. Can be given more than once"
    )]
    pub allow_hosts: Vec<String>,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[arg(
        long = "allow-changes",
        help = "Also offer the tools that change unitd: set or delete a part of the configuration, restart an application"
    )]
    pub allow_changes: bool,
}

#[derive(Debug, Args)]
pub struct ApplicationArgs {
    #[arg(
        required = false,
        global = true,
        short = 't',
        long = "output-format",
        default_value = "json-pretty",
        help = "Output format of the result"
    )]
    pub output_format: OutputFormat,

    #[command(subcommand)]
    pub command: ApplicationCommands,
}

#[derive(Debug, Subcommand)]
#[command(args_conflicts_with_subcommands = true)]
pub enum ApplicationCommands {
    #[command(about = "restart a running application")]
    Restart {
        #[arg(required = true, help = "name of application")]
        name: String,
    },

    #[command(about = "list running applications")]
    List {},
}

fn parse_control_socket_address(s: &str) -> Result<ControlSocket, ClapError> {
    ControlSocket::try_from(s).map_err(|e| ClapError::raw(ValueValidation, e.to_string()))
}

fn parse_http_method(s: &str) -> Result<String, ClapError> {
    let method = s.to_uppercase();
    match method.as_str() {
        "GET" | "POST" | "PUT" | "DELETE" => Ok(method),
        _ => Err(ClapError::raw(ValueValidation, format!("Invalid HTTP method: {}", s))),
    }
}

fn parse_u8(s: &str) -> Result<u8, ClapError> {
    s.parse::<u8>()
        .map_err(|e| ClapError::raw(ValueValidation, format!("Invalid number: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default was the version of unitctl, "1.37.3", which names no
    /// image: Docker read it as the repository "1.37.3" on Docker Hub.
    #[test]
    fn instances_new_deploys_the_minimal_freeunit_image_by_default() {
        let cli = UnitCtl::try_parse_from(["unitctl", "instances", "new", "/tmp/unit", "/srv/app"]).unwrap();
        match cli.command {
            Commands::Instances(InstanceArgs {
                command: Some(InstanceCommands::New { image, .. }),
                ..
            }) => assert_eq!(image, "ghcr.io/freeunitorg/freeunit:latest-minimal"),
            other => panic!("parsed as {:?}", other),
        }
    }

    #[test]
    fn instances_new_takes_the_image_given() {
        let cli =
            UnitCtl::try_parse_from(["unitctl", "instances", "new", "/tmp/unit", "/srv/app", "my/unit:wasm"]).unwrap();
        match cli.command {
            Commands::Instances(InstanceArgs {
                command: Some(InstanceCommands::New { image, .. }),
                ..
            }) => assert_eq!(image, "my/unit:wasm"),
            other => panic!("parsed as {:?}", other),
        }
    }
}

#[derive(Debug, Args)]
pub struct PanelArgs {
    #[command(flatten)]
    pub web: WebArgs,
    #[arg(
        long = "log",
        value_name = "FILE",
        help = "The log file of unitd, when unitctl cannot find it"
    )]
    pub log: Option<PathBuf>,
    #[arg(
        long = "allow",
        value_name = "CHANGE",
        value_delimiter = ',',
        help = "A change the page may make. Can be given more than once"
    )]
    pub allow: Vec<Change>,
    #[arg(
        long = "project",
        value_name = "FOLDER|URL",
        help = "The page of the project to link to: a folder, served on the next port, or an https address"
    )]
    pub project: Option<String>,
}

/// What the page of `unitctl panel` can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Change {
    /// Restart an application
    Restart,
    /// Set the number of processes of an application
    Processes,
}

impl Change {
    pub fn name(&self) -> &'static str {
        match self {
            Change::Restart => "restart",
            Change::Processes => "processes",
        }
    }
}
