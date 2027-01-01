# unit-client-rs

A Rust client for the control API of
[FreeUnit](https://github.com/freeunitorg/freeunit) (ex NGINX Unit), the
library under [unitctl](https://github.com/freeunitorg/unitctl).

- Finds the running unitd processes and containers, and reads their control
  socket, read-only status socket and build options from the process title
  and `unitd --help`.
- Talks to the control API over a Unix socket, an abstract socket (Linux),
  TCP, or `https://` with rustls (the default feature `tls`).
- Synchronous: a small HTTP/1.1 client over std sockets, no async runtime.
  Each request can be bounded as a whole with `UnitClient::with_timeout`.

```rust
use std::time::Duration;
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unit_client::UnitClient;
use unit_client_rs::unitd_instance::UnitdInstance;

for instance in UnitdInstance::running_unitd_instances() {
    println!("{}", instance.summary());
}

let socket = ControlSocket::try_from("unix:/run/unit/control.unit.sock").unwrap();
let client = UnitClient::new(socket).with_timeout(Duration::from_secs(5));
let status = client.status().unwrap();
println!("{}", serde_json::Value::Object(status));
```

Apache-2.0. Changes are in the
[CHANGELOG](https://github.com/freeunitorg/unitctl/blob/main/CHANGELOG.md) of
unitctl.
