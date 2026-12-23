use crate::requests::send_empty_body_deserialize_response;
use crate::unitctl::{ApplicationArgs, ApplicationCommands, UnitCtl};
use crate::{wait, UnitctlError};
use unit_client_rs::unit_client::UnitClient;

pub(crate) fn cmd(cli: &UnitCtl, args: &ApplicationArgs) -> Result<(), UnitctlError> {
    let clients: Vec<UnitClient> = wait::wait_for_sockets(cli)?
        .into_iter()
        .map(|sock| UnitClient::new(sock))
        .collect();

    for client in clients {
        match &args.command {
            ApplicationCommands::Restart { ref name } => {
                let response = client
                    .restart_application(name)
                    .map_err(|e| UnitctlError::UnitClientError { source: *e })?;
                args.output_format.write_to_stdout(&response)?;
            }
            ApplicationCommands::List {} => {
                let response = send_empty_body_deserialize_response(&client, "GET", "/config/applications")?;
                args.output_format.write_to_stdout(&response)?;
            }
        }
    }

    Ok(())
}
