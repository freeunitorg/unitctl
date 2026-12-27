use crate::unitctl::{InstanceArgs, InstanceCommands};
use crate::unitctl_error::ControlSocketErrorKind;
use crate::{OutputFormat, UnitctlError};

use std::path::PathBuf;
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unitd_docker::deploy_new_container;
use unit_client_rs::unitd_instance::UnitdInstance;

pub(crate) fn cmd(args: &InstanceArgs) -> Result<(), UnitctlError> {
    if let Some(InstanceCommands::New {
        socket,
        application,
        application_read_only,
        image,
    }) = &args.command
    {
        deploy(socket, application, *application_read_only, image)
    } else {
        let instances = UnitdInstance::running_unitd_instances();
        if instances.is_empty() {
            Err(UnitctlError::NoUnitInstancesError)
        } else if args.output_format.eq(&OutputFormat::Text) {
            instances.iter().for_each(|instance| {
                println!("{}", instance);
            });
            Ok(())
        } else {
            args.output_format.write_to_stdout(&instances)
        }
    }
}

/// "instances new": checks the arguments, says what will happen and starts
/// the container.
fn deploy(socket: &str, application: &str, application_read_only: bool, image: &str) -> Result<(), UnitctlError> {
    let application_path = PathBuf::from(application);
    if !application_path.exists() {
        return Err(UnitctlError::PathNotFound {
            path: application.to_string(),
        });
    }
    if !application_path.is_dir() {
        return Err(UnitctlError::NotADirectory {
            path: application.to_string(),
        });
    }

    let refuse = |message: &str| UnitctlError::ControlSocketError {
        kind: ControlSocketErrorKind::General,
        message: message.to_string(),
    };
    let addr = ControlSocket::parse_address(socket).map_err(|e| UnitctlError::UnitClientError { source: e })?;
    // How the control API is shown to the host, for the message below.
    let control_api = match &addr {
        ControlSocket::UnixLocalAbstractSocket(_) => {
            return Err(refuse("cannot pass abstract socket to docker container"))
        }
        ControlSocket::UnixLocalSocket(_) if cfg!(target_os = "macos") => {
            return Err(refuse(
                "Docker on macOS will break unix domain sockets mounted in containers, see the following \
                 link for more information https://github.com/docker/for-mac/issues/483",
            ))
        }
        ControlSocket::UnixLocalSocket(sock_path) if !sock_path.is_dir() => {
            return Err(refuse(
                "the control socket of a new container is given as an existing directory, \
                 which is mounted at /var/run",
            ))
        }
        ControlSocket::UnixLocalSocket(sock_path) => format!(
            "> Will mount {} to /var/run for the control socket",
            sock_path.to_string_lossy()
        ),
        ControlSocket::TcpSocket(uri) => {
            if uri.host() != Some("127.0.0.1") {
                return Err(refuse("TCP URI must point to 127.0.0.1"));
            }
            // The parser gives every TCP address a port.
            let port = uri.port_u16().unwrap_or(80);
            if port < 1025 {
                eprintln!(
                    "warning! you are asking docker to forward a privileged port. \
                     please make sure docker has access to it"
                );
            }
            format!("> Will forward port {} for control API", port)
        }
    };

    // reflect changes to user
    // print this to STDERR to avoid polluting deserialized data output
    eprintln!("> Pulling and starting a container from {}", image);
    eprintln!("> Will mount {} to /www for application access", application);
    if application_read_only {
        eprintln!("> Application mount will be read only");
    }
    eprintln!("> Container will be on host network");
    eprintln!("{}", control_api);
    if cfg!(target_os = "macos") {
        eprintln!("> mac users: enable host networking in docker desktop");
    }

    let warnings = deploy_new_container(
        addr,
        &application.to_string(),
        application_read_only,
        &image.to_string(),
    )
    .map_err(|e| UnitctlError::UnitClientError { source: e })?;
    for warning in warnings {
        eprintln!("warning! from docker: {}", warning);
    }
    Ok(())
}
