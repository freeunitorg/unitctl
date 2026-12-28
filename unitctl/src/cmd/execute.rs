use crate::inputfile::InputFile;
use crate::requests::{
    send_body_deserialize_response, send_config_deserialize_response, send_empty_body_deserialize_response,
    send_pem_deserialize_response, validate_pem,
};
use crate::unitctl::UnitCtl;
use crate::wait;
use crate::{OutputFormat, UnitctlError};
use std::io::IsTerminal;
use unit_client_rs::unit_client::UnitClient;

pub(crate) fn cmd(
    cli: &UnitCtl,
    output_format: &OutputFormat,
    input_file: &Option<String>,
    method: &str,
    path: &str,
) -> Result<(), UnitctlError> {
    let clients: Vec<_> = wait::wait_for_sockets(cli)?.into_iter().map(UnitClient::new).collect();

    // The control API paths start with "/"; "config" means "/config".
    let path_trimmed = path.trim();
    let path_absolute = if path_trimmed.starts_with('/') {
        path_trimmed.to_string()
    } else {
        format!("/{}", path_trimmed)
    };
    let method_upper = method.to_uppercase();
    let mut input_file_arg = input_file.as_ref().map(|file| InputFile::new(file, &path_absolute));

    if method_upper.eq("GET") && input_file_arg.is_some() {
        eprintln!("Cannot use GET method with input file - ignoring input file");
        input_file_arg = None;
    }

    // Standard input can be read only once, so it is read now for all of
    // several servers.
    if let Some(input @ InputFile::Stdin(_)) = &input_file_arg {
        if clients.len() > 1 {
            let format = input.format();
            input_file_arg = Some(InputFile::Read(input.try_into()?, format));
        }
    }

    for client in clients {
        send_and_deserialize(
            client,
            method_upper.clone(),
            input_file_arg.clone(),
            &path_absolute,
            output_format,
        )?;
    }

    Ok(())
}

fn send_and_deserialize(
    client: UnitClient,
    method: String,
    input_file: Option<InputFile>,
    path: &str,
    output_format: &OutputFormat,
) -> Result<(), UnitctlError> {
    let is_js_modules_dir = path.starts_with("/js_modules/");

    // If we are sending a GET request to a JS modules directory, we want to print the contents of the JS file
    // instead of the JSON response
    if method.eq("GET") && is_js_modules_dir && path.ends_with(".js") {
        let script = send_body_deserialize_response::<String>(&client, method.as_str(), path, input_file.as_ref())?;
        // To a file or a pipe the module goes as it is.  On a terminal, a
        // control character other than a line break or a tab could move
        // the cursor or retitle the window, so it is shown as "?".
        let script = if std::io::stdout().is_terminal() {
            script
                .chars()
                .map(|c| {
                    if c.is_control() && !matches!(c, '\n' | '\t' | '\r') {
                        '?'
                    } else {
                        c
                    }
                })
                .collect()
        } else {
            script
        };
        println!("{}", script);
        return Ok(());
    }

    // Otherwise, we want to print the JSON response (a map) as represented by the output format
    match input_file {
        Some(input_file) => {
            if input_file.is_config() {
                send_config_deserialize_response(&client, method.as_str(), path, &input_file)
                // TLS certificate data
            } else if input_file.is_pem_bundle() {
                let bytes: Vec<u8> = (&input_file).try_into()?;
                validate_pem(&bytes)?;
                send_pem_deserialize_response(&client, method.as_str(), path, bytes)
                // A JS module: the bytes go up as they are, the way "import" sends them
            } else if input_file.is_javascript() {
                send_body_deserialize_response(&client, method.as_str(), path, Some(&input_file))
                // A file this command cannot send anywhere
            } else {
                Err(UnitctlError::UnknownInputFileType {
                    path: input_file
                        .to_path()
                        .map_or_else(|_| "-".to_string(), |path| path.to_string_lossy().into_owned()),
                })
            }
        }
        // A none value for an input file can be considered a request to send an empty body
        None => send_empty_body_deserialize_response(&client, method.as_str(), path),
    }
    .and_then(|status| output_format.write_to_stdout(&status))
}
