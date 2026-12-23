// The error enums carry the server's answer and its context.  They are
// built on the error path of a command-line tool, where their size does not
// matter, and boxing them would touch every constructor.
#![allow(clippy::result_large_err)]

extern crate custom_error;
extern crate serde;
extern crate serde_json;
pub mod control_socket_address;
pub mod http1;
pub mod json_body;
mod runtime_flags;
pub mod transport;
pub mod unit_client;
mod unitd_cmd;
pub mod unitd_configure_options;
pub mod unitd_docker;
pub mod unitd_instance;
pub mod unitd_process;
mod unitd_process_user;
