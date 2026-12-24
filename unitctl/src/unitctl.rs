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
        about = "Serve the Model Context Protocol on stdio, for agents",
        long_about = "Serve the Model Context Protocol on stdin and stdout, so that an agent can read \
            the state of unitd: the running instances, their status and their configuration.\n\n\
            The tools only read, unless --allow-changes is given. Add it to an MCP client as a \
            stdio server with the command \"unitctl mcp\"."
    )]
    Mcp(McpArgs),
    #[cfg(feature = "acme")]
    #[command(
        about = "Get a certificate from Let's Encrypt and keep it in unitd",
        long_about = "Get a TLS certificate from Let's Encrypt, or another authority that speaks ACME, \
            and upload it to unitd.\n\n\
            Run it again to renew: a run asks for a new certificate only when the stored one is due, \
            and uploads the stored one every time, so a unitd that was down gets it on the next run. \
            Run it from a timer once a day, or with --watch.\n\n\
            The authority checks each domain over HTTP on port 80. With --webroot, unitd serves the \
            answer from a directory; with --standalone, unitctl listens on the port itself.\n\n\
            A wildcard is checked over DNS instead. With --dns-hook, a program of yours makes the TXT \
            records; with --dns-manual, you make them by hand, at every renewal."
    )]
    Acme(AcmeArgs),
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

#[cfg(feature = "acme")]
#[derive(Debug, Args)]
#[command(group = clap::ArgGroup::new("challenge").required(true).args(["webroot", "standalone", "dns_hook", "dns_manual"]))]
#[command(group = clap::ArgGroup::new("authority").args(["staging", "directory_url"]))]
pub struct AcmeArgs {
    #[arg(
        short = 'd',
        long = "domain",
        value_name = "NAME",
        required = true,
        value_parser = crate::cmd::acme::parse_domain,
        help = "Domain name, wildcard such as '*.example.org' or IP address of the certificate. Can be given more than once"
    )]
    pub domains: Vec<String>,

    #[arg(
        long = "agree-tos",
        required = true,
        help = "Agree to the terms of service of the certificate authority"
    )]
    pub agree_tos: bool,

    #[arg(
        long = "email",
        value_name = "ADDRESS",
        help = "Contact address for a new account at the authority"
    )]
    pub email: Option<String>,

    #[arg(
        long = "webroot",
        value_name = "DIRECTORY",
        help = "Write the answers to DIRECTORY/.well-known/acme-challenge/, which unitd serves on port 80"
    )]
    pub webroot: Option<PathBuf>,

    #[arg(
        long = "standalone",
        value_name = "ADDRESS:PORT",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "[::]:80",
        help = "Answer the authority from unitctl itself, for a server where nothing listens on port 80"
    )]
    pub standalone: Option<std::net::SocketAddr>,

    #[arg(
        long = "dns-hook",
        value_name = "PROGRAM",
        help = "Answer over DNS, which a wildcard needs: run PROGRAM present|cleanup NAME VALUE for each TXT record"
    )]
    pub dns_hook: Option<PathBuf>,

    #[arg(
        long = "dns-manual",
        conflicts_with = "watch",
        help = "Answer over DNS by hand: print the TXT records and wait for Enter. Cannot renew by itself"
    )]
    pub dns_manual: bool,

    #[arg(
        long = "name",
        value_name = "NAME",
        value_parser = crate::cmd::acme::parse_certificate_name,
        help = "Name of the certificate in unitd [default: the first domain, with _ for the * of a wildcard]"
    )]
    pub name: Option<String>,

    #[arg(
        long = "listener",
        value_name = "LISTENER",
        help = "Turn on TLS with this certificate on a listener, such as '*:443', that has none yet"
    )]
    pub listener: Option<String>,

    #[arg(
        long = "staging",
        help = "Use the staging environment of Let's Encrypt: for trials, browsers do not trust its certificates"
    )]
    pub staging: bool,

    #[arg(
        long = "directory-url",
        value_name = "URL",
        value_parser = crate::cmd::acme::parse_directory_url,
        help = "ACME directory of another certificate authority"
    )]
    pub directory_url: Option<String>,

    #[arg(
        long = "profile",
        value_name = "PROFILE",
        help = "Certificate profile of the authority, such as shortlived"
    )]
    pub profile: Option<String>,

    #[arg(
        long = "state-dir",
        value_name = "DIRECTORY",
        default_value = "/var/lib/unitctl/acme",
        help = "Where the account key, the certificates and their keys are kept"
    )]
    pub state_dir: PathBuf,

    #[arg(
        long = "force-renewal",
        conflicts_with = "watch",
        help = "Get a new certificate even if the stored one is not due"
    )]
    pub force_renewal: bool,

    #[arg(
        long = "watch",
        help = "Stay in the foreground and renew the certificate when it is due"
    )]
    pub watch: bool,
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
