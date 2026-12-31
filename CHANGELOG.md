# Changelog

All notable changes to `unitctl` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

To be released as 2.0.0, the first release from this repository. The major
version says that the library API of unit-client-rs changed (see Removed) and
that unitctl no longer follows the FreeUnit version. The command line stays
compatible, except where noted below.

### Security
- `export -f FILE` creates the file readable by its owner only (0600), and
  the `config.json` in it too: a configuration can hold secrets, such as an
  application's `environment`. It used to be 0644. A symlink in place of the
  file is refused instead of followed, so the export cannot be steered onto
  another file.

- A unitd in another PID namespace, such as a root process in a container
  run by containerd, CRI-O, Podman or Docker with the cgroupfs driver, is no
  longer taken for the host's unitd. Only Docker with the systemd driver was
  recognised, so such a process could receive `edit` and `execute` traffic.
  unitctl compares the PID namespace and falls back to the cgroup file when
  it cannot read it.

### Changed
- unitctl moved from `tools/unitctl` in freeunitorg/freeunit to its own
  repository, freeunitorg/unitctl, with its history.  Releases are tagged
  `vX.Y.Z` there and no longer follow the FreeUnit version.
- The generated OpenAPI client is gone, and with it the unit-openapi crate and
  the Java and Maven build step. `status`, `listeners` and `apps restart` send a
  plain GET, the way `apps list` already did.
- `status`, `listeners` and `apps restart` print the object the control API
  returned, with its members in the server's order. Before, they printed it
  through generated models: the members came in the model's order, the
  applications in `status` and the listeners came in a random order, and a
  member the model did not name was dropped.
- An application name in `apps restart` is percent-encoded. A name with a space
  or a slash no longer makes the request fail before it is sent.
- unitctl is synchronous. A small HTTP/1.1 client over std sockets
  (`unit-client-rs/src/http1.rs`, with httparse) replaces tokio, futures, hyper,
  hyper-util, hyperlocal, hyper-rustls and http-body-util. The Docker calls use
  the same client on the Docker socket and replace bollard. regex and pbr are
  gone. `https://` control addresses still use rustls, with the system roots or
  the webpki roots.
- `instances new` reports the image pull as one stderr line for each layer
  whose status changes, instead of a progress bar.
- A transport error names its cause, for example "Connection refused (os
  error 111)" or "invalid peer certificate: UnknownIssuer". It said
  "client error (Connect)" before.
- `import` reads the directory and its subdirectories, not deeper, and takes
  the configuration only from the top of the directory. It refuses a
  directory with more than one configuration file before it sends anything.
  It sends certificates and modules before the configuration.
- An `import` with failed files exits non-zero, with "N of M imports
  failed". An empty directory is "Nothing to import".
- An `execute` path that is not a valid URI path, such as one with a space, is
  an "HTTP error" instead of a panic.

### Added
- `status` uses the read-only status socket of a discovered unitd that was
  started with `--status ADDRESS` (FreeUnit 1.38), and waits on it. Without
  one, as on FreeUnit 1.37, it uses the control socket as before. Addresses
  given with `-s` are used as they are.
- `instances` shows the status socket of a unitd that has one, and the control
  socket of a unitd started with `--control none` as "none". A command that
  needs the control API then exits with code 12 and names the status socket,
  instead of trying a build-time default socket that unitd did not open.
- When several unitd run, no `-s` is given and stdin and stderr are a
  terminal, unitctl lists them (pid, version, owner, sockets, container) and
  asks which one to use. Elsewhere it lists them in the error, exit code 11.
- `unitctl web` serves a page that draws the status of one unitd, live, on
  `127.0.0.1:7080`. It reads only `GET /status` (and passes on `GET
  /metrics`), through the status socket when unitd has one, with one request
  per interval however many pages are open. It runs on plain threads, with no
  async runtime, and checks the Host header against DNS rebinding.
- `unitctl mcp` is a Model Context Protocol server on stdio for agents. Its
  tools read by default (`unitd_instances`, `unitd_status`, `unitd_config`);
  with `--allow-changes` it also offers `unitd_config_set`,
  `unitd_config_delete` and `unitd_app_restart`. It speaks MCP 2026-07-28 and
  the `initialize`-based revisions 2025-11-25 and 2025-06-18. See docs/mcp.md.
- `unitctl acme` gets a certificate from Let's Encrypt or another ACME
  authority (HTTP-01, through a directory unitd serves or a listener of its
  own; or DNS-01, for wildcards too, by a program or by hand), uploads it to
  unitd, can turn on TLS on a listener, and renews it: run it again, or with
  `--watch`. Every run uploads the stored certificate, so one renewed while
  unitd was down is not lost. Cargo feature `acme`, on by default; the musl
  binaries do not have it.

### Removed
- From the unit-client-rs API, as nothing used them: the `UnitStatus*`
  structs, `ControlSocketScheme`, `ControlSocket::socket_scheme()` and
  `create_uri_with_path()`, the conversions of a `ControlSocket` to and from
  `http::Uri` and to `String` (use `to_string()`), `find_executable_path()`,
  `UnitClientError::JsonError`, `UnitdProcess::environ` (never filled),
  `RuntimeFlags::user()` and `group()`, and the configure-option helpers
  `has_flag()`, `prefix_path()`, `debug_enabled()`, `openssl_enabled()`,
  `default_user()` and `default_group()`.
- The `unix://<hex>:0` form of a control address, a leftover of hyperlocal.
  `unix://PATH` and `unix://@NAME` now name a path and an abstract socket.
- The `hex`, `which` and `KnownSize` code and crates: unitctl sends every
  body from memory.

### Fixed
- `import` no longer sends every `.json` file below the directory to
  `/config`, recursively. An application tree under the directory, such as a
  `node_modules/*/package.json`, replaced the whole configuration, and
  `import` reported it as imported.
- `import` and `execute` check a certificate bundle before the stored bundle
  of the same name is deleted. A bad file used to leave the server without
  that bundle.
- `import` counted skipped and failed files as imported, and exited 0.
- A control address with a port that is not a number from 1 to 65535, such as
  `127.0.0.1:99999`, is refused. It used to connect to port 80. An address
  with a path, a query or a user name is refused too: unitctl dropped them
  without a word.
- `-s ./control.sock` and `-s ../control.sock` are Unix sockets. They used to
  become `http://.:80/`.
- `--wait-timeout-seconds` bounds each try as a whole. A server that sent one
  byte every half second held a try for as long as it liked, because the
  timeout applied to each read.
- A response body is read up to 64 MiB, and at most 16 interim (1xx)
  responses are taken. An endless body took all the memory of the machine.
- An error answer that a server sends before it has read the request body,
  such as a 413, is shown with its status. It was "Connection reset by
  peer".
- `instances` shows the pids of the child processes. It showed the pid of
  the main process once for each child, and none at all for a unitd started
  by root, whose controller and router run as another user.
- A unitd that ended and was not reaped yet is not an instance.
- The executable of `/opt/unitd-1.38/sbin/unitd` is that path, not
  `/opt/unitd`.
- `instances` names the control socket "API control socket"; it said "unix
  socket" for a TCP address too.
- `edit` runs `$VISUAL`, then `$EDITOR`, through the shell, as git does: an
  editor with arguments such as `code --wait` works, and BusyBox `vi` on
  Alpine is no longer run as `busybox FILE` ("applet not found"). `$EDITOR`
  used to come before `$VISUAL`, and the `which` crate is gone.
- Every JSON document unitctl prints ends with a newline, so the answers of
  two `-s` servers are two lines, not `}{`.
- `-t text` prints one `path: value` line for each value, such as
  `requests.total: 7`. It printed the Rust debug form of the document,
  `Object {...}`.
- An error writing the output is reported; a reader that closes the pipe
  early, such as `head`, ends the output quietly.
- `execute -m GET -f FILE` ignores the file as its message says. The file
  used to be sent anyway.
- `execute -p config` means `/config`. It failed with "HTTP error" and no
  reason; "HTTP error" and "IO error" now name their cause.
- `execute` shows a control character of a JS module as `?` when stdout is
  a terminal, so a module cannot move the cursor or retitle the window.
- `instances new` with an image named without a tag pulls its `latest` tag,
  as `docker pull` does. It asked Docker for every tag of the repository.
- `instances new` with an application path that is missing or not a
  directory says so. It said "All imports failed". It names `/var/run` as
  the mount of the socket directory; it said `/var/www`.
- The build-time defaults of a unitd started without `--control`, `--pid`
  and the other paths are read from `unitd --help`, which prints what
  configure computed. unitctl used to guess `$prefix/control.unit.sock`,
  which no FreeUnit build uses, and nothing without `--prefix`; it also took
  `--logdir=` for `--log=` and `--statedir=` for `--state=`.
- `--modulesdir`, `--statedir` and `--tmpdir` in the process title are read,
  as well as their old names `--modules`, `--state` and `--tmp`.
- `export` no longer panics when the file cannot be created, or when the
  reader of `export -f -` closes the pipe early (that one is not an error).
- A file name with a space or a slash in `import` is percent-encoded in the
  certificate or module name.
- `--wait-timeout-seconds` no longer reports a timeout when the last try
  succeeds.
- Without `-s`, `--wait-timeout-seconds` also waits for a unitd to start.
  It used to give up at once with "No running unit instances found".
- `--wait` no longer waits forever for a controller that accepts the
  connection and does not answer. An attempt gives up when the controller
  stays silent for the `--wait-timeout-seconds` value, at least 1 second.
- `instances new` without an image deploys
  `ghcr.io/freeunitorg/freeunit:latest-minimal`. The default was the version
  of unitctl, such as `1.37.3`, which names no image.
- `execute` prints a reply that is not an object, such as the array of
  `/config/routes` or the number of `/config/applications/NAME/processes`. It
  failed with "expected a map".
- `listeners` and `apps list` print `{}` when the configuration has none. They
  failed with "Value doesn't exist".
- `edit` keeps the edited file when unitd refuses it, and names it. The work
  done in the editor was lost.
- A container that runs unitd without `docker-entrypoint.sh` shows its flags
  and its control socket, and a container without a version label shows its
  version as unknown, not as empty.
- A failed image pull in `instances new` says so, and that a local image is
  used if there is one. It printed "error" for a run that went on.
- `instances new` with a socket path that is not a directory says what is
  wanted. It asked for "a directory of UNIX socket directory".
- `export` writes the archive to a new file that only its owner reads, and
  puts it in place when it is complete. A file that was there kept its mode,
  and was emptied before the archive was written.
- `import` deletes a stored certificate or module only when unitd refuses to
  replace it, and puts a module back when the new one is refused. It used to
  delete them first.
- `import` refuses two files that would be stored under one name, and stops on
  a file or a directory it cannot read. One replaced the other, or was left
  out without a word.
- `edit` compares the file and not its time, and keeps an edited file when the
  editor fails.
- `execute -f -` with several `-s` sends standard input to each of them.
- A unitd in an LXC container, or in a container that shares the PID namespace
  of the host, is not listed as a unitd of the host.
- Waiting stops at once when the socket may not be opened.
- The timeout of a request covers all the addresses of a host name, and an
  endless trailer of a chunked answer is refused.
- `-t text` quotes a key that holds a control character.

## [1.37.4] - 2026-12-29

### Fixed
- A control socket in the abstract namespace (`unix:@name`) is reached.
  unitctl used to look for a file named `@name` and reported that the socket
  was not found.

### Changed
- Version bump to track the FreeUnit 1.37.4 release.

## [1.37.3] - 2026-11-27

### Security
- rustix 1.1.4 → 1.1.6 (RUSTSEC-2026-0486).
- url 2.5.8 → 2.5.9 (RUSTSEC-2026-0592).

### Changed
- Version bump to track the FreeUnit 1.37.3 release.

## [1.37.2] - 2026-11-09

### Security
- `unitctl` discovered a running unitd by its process title alone and trusted
  whatever matched. A local user could run a process titled `unit: main` and
  have `unitctl` act on their decoy; it now trusts only a unitd owned by the
  superuser or by the user running it.

### Changed
- Version bump to track the FreeUnit 1.37.2 release.
- sysinfo 0.39.6 → 0.40.1, with its default features off: only "system" and "user" are
  built, so the musl and aarch64 builds no longer need `statx()`. When the process list
  or the user list cannot be read, unitctl now prints "Failed to list processes" or
  "Failed to list users" and reports no processes or no user names.
- tokio 1.53.3 → 1.54.1, cc 1.10.0 → 1.11.1.

## [1.37.1] - 2026-10-28

### Security
- rustls-webpki 0.103.15 → 0.103.16 (RUSTSEC-2026-0382) and webpki-roots 1.0.8 → 1.0.10
  (RUSTSEC-2026-0381).

### Changed
- Version bump to track the FreeUnit 1.37.1 release.

## [1.37.0] - 2026-10-04

### Removed
- JSON5 input. A `.json5` configuration file is refused by name, as hjson and YAML already
  were, and the message names a converter. `edit` reads its temporary file as JSON, so a
  comment written in the editor is now a syntax error.

### Fixed
- `execute -m PUT -p /js_modules/<name>.js -f <file>.js` sends the module
  (`Content-Type: application/javascript`, body verbatim) instead of panicking with
  "Unknown input file type". A file whose type cannot be placed is refused with an error in
  both `execute` and `import` rather than aborting.
- A JSON configuration file is sent as it was written. It was parsed into a map and
  re-serialized, which silently merged duplicate member names and re-spelled numbers; the
  server now sees the file and reports a duplicate member with its line and column.
- `save` no longer tells the operator to restore a configuration that holds non-UTF-8 bytes
  with curl; the control API refuses such a configuration whichever client sends it, so the
  message now names the value that has to be corrected.

### Security
- rustls 0.23.42 → 0.23.45 (RUSTSEC-2026-0285, GHSA-2mjx-qc3c-rqvc), with aws-lc-rs 1.18.1,
  aws-lc-sys 0.45.0 and rustls-webpki 0.103.15.

### Changed
- Version bump to track the FreeUnit 1.37.0 release.

## [1.36.1] - 2026-08-28

### Fixed
- Control API error responses that carry a `location` object (byte offset, line and column for
  parse errors; the JSON Pointer `path` for validation errors) no longer fail to deserialise;
  `unitctl` now prints the server's `detail`, `suggestion` and location instead of a generic JSON
  decoding error.

### Changed
- Version bump to track the FreeUnit 1.36.1 release.
- The `/status` counters in the OpenAPI spec are declared `format: int64`, so the generated
  client models them as 64-bit instead of `i32`.

## [1.36.0] - 2026-07-16

### Added
- `KnownSize::into_full_body()` fallible API for materializing request bodies with proper error handling and actual Content-Length derivation.
- Unit tests for `KnownSize` body conversion, including error handling and short-read scenarios.
- Comprehensive test coverage for binary name lookup optimization.

### Changed
- **Dependencies updated to latest compatible versions:**
  - `base64`: 0.21 → 0.22
  - `bollard`: 0.17 → 0.21 (significant API refactoring)
  - `nu-json`: 0.112 → 0.113
  - `rand`: 0.8 → 0.9 (dev-dependency in unit-client-rs)
  - `sysinfo`: 0.30 → 0.39 (significant API changes)
  - `which`: 5.0 → 8.0
  - `tokio`: added `rt-multi-thread` feature

- **Request body handling**: `streaming_upload_deserialize_response` now uses `KnownSize::into_full_body()` to compute Content-Length from the materialized body, ensuring accuracy when declared sizes differ from actual bytes produced. I/O errors during body materialization are now surfaced instead of silently ignored.

- **Process filtering**: Optimized `UNITD_BINARY_NAMES` lookup in `find_unitd_processes()` by precomputing `OsString` wrappers once before the hot filter loop, reducing per-process allocations.

- **bollard v0.21 migration**:
  - Updated imports from `bollard::container::*` and `bollard::image::*` to `bollard::models::*` and `bollard::query_parameters::*`
  - Migrated `bollard::container::Config` → `bollard::models::ContainerCreateBody`
  - Converted to builder pattern for container/image options (`ListContainersOptionsBuilder`, `CreateImageOptionsBuilder`, etc.)
  - Updated enum types: `MountTypeEnum::BIND` → `MountType::BIND`

- **sysinfo v0.39 migration**:
  - `ProcessRefreshKind::new()` → `ProcessRefreshKind::nothing()`
  - Fixed process name handling (`process.name()` now returns `&OsStr`)
  - Fixed environment and command handling (`process.environ()` and `process.cmd()` return `&[OsString]`)

- **rand v0.9 migration**:
  - Updated imports: `rand::distributions` → `rand::distr`, `DistString` → `SampleString`
  - Replaced deprecated `rand::thread_rng()` with `rand::rng()`

### Fixed
- Non-exhaustive pattern match for `bollard::Error::LegacyClient` variant in error handling.
- Missing `bytes::Buf` trait import for the `.reader()` method in `unit_client.rs`.
- Silent truncation of request bodies on I/O errors in `KnownSize::Read` (now using `expect()` and fallible API).
- Incorrect Content-Length header when request body size differs from declared estimate.
- Compilation errors from major dependency version updates.

## [1.35.5] - 2026

### Previous releases
See earlier versions for additional change history.

[Unreleased]: https://github.com/freeunitorg/unitctl/compare/v1.37.3...HEAD
[1.37.4]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.37.4
[1.37.3]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.37.3
[1.37.2]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.37.2
[1.37.1]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.37.1
[1.37.0]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.37.0
[1.36.1]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.36.1
[1.36.0]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.36.0
[1.35.5]: https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.35.5
