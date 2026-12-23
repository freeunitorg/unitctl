# unitctl mcp: design notes

`unitctl mcp` lets an agent read the state of a FreeUnit server, and change it
when the person allows that. This page says what it does and why it is built
this way. The code is `unitctl/src/cmd/mcp.rs`.

## What an agent gets

Three tools that only read, always there:

- `unitd_instances`: the running unitd processes and containers, the same
  document as `unitctl instances`. The pid from here is what the other tools
  take when several unitd run.
- `unitd_status`: `GET /status`. From the read-only status socket when unitd
  was started with `--status ADDRESS` (FreeUnit 1.38), else from the control
  socket, the same choice `unitctl status` makes.
- `unitd_config`: `GET /config`, or the part at `path`, such as
  `applications/blog/processes`. The description warns that a configuration
  can hold secrets, such as the environment of an application.

Three tools that change unitd, offered only with `--allow-changes`:

- `unitd_config_set`: `PUT /config/<path>` with any JSON value.
- `unitd_config_delete`: `DELETE /config/<path>`.
- `unitd_app_restart`: `GET /control/applications/<name>/restart`.

Both configuration tools need a path that is not empty, so no single call
replaces or deletes the whole configuration; an agent changes one listener,
route or application at a time.

Each result carries the answer of unitd twice: as text (pretty JSON) for any
client, and as `structuredContent` when it is an object. An error of unitd,
such as `Invalid configuration` with its detail, comes back as a tool result
with `isError: true`, so the model can read it and correct the call.

## Read-only unless the person says otherwise

The switch is a command-line flag, `--allow-changes`, because the person who
adds the server to a client writes that command line, and the agent does not.
Nothing the client sends can turn the changing tools on. Without the flag
they are not listed, and a call to one fails with a protocol error that names
the flag. The annotations say which tools read (`readOnlyHint`) and which
change (`destructiveHint`), so a client can ask the person before a change.
Each change is written to stderr, which clients keep in their MCP log.

A path is a path inside the configuration document: it is split at `/`,
each segment is percent-encoded, and `.` and `..` are refused, as they are as
the name of an application to restart. A name such as
`127.0.0.1:8080` works as it is; unitd decodes the segment (checked against a
FreeUnit build).

## Which unitd

Every call discovers unitd again, as the other commands do, so a unitd that
restarted, or one that started after the client, is found. When several run,
the tool fails with the list of them and asks for a `pid`. The interactive
picker of the other commands is never used here: stdin is the protocol.
`unitctl -s ADDRESS mcp` pins one socket instead.

## Protocol versions

The current revision of MCP, 2026-07-28, has no handshake: every request
names its protocol version in `_meta` (`io.modelcontextprotocol/protocolVersion`),
and a client may ask `server/discover` first. Clients built on 2025-11-25 and
earlier open with `initialize`. `unitctl mcp` serves both, which that revision
calls dual-era:

- a request whose `_meta` names 2026-07-28 is served statelessly, and its
  result carries `resultType` and `serverInfo` in `_meta`. It must also carry
  `io.modelcontextprotocol/clientCapabilities`, as that revision requires,
  else it gets -32602. `initialize` and `ping`, which that revision removed,
  get -32601 under its version;
- a request that names another version gets error -32022 with the versions it
  supports;
- `initialize` without a version in `_meta` selects the legacy behavior: the
  answer names the version the client asked for when it is 2025-11-25 or
  2025-06-18, else 2025-11-25;
- a request with neither a version nor an earlier `initialize` gets -32602
  with a message that says what to send.

2025-03-26 and older are not offered: they require JSON-RPC batches, which
this server refuses. Notifications, cancellation included,
get no answer: a request is done in milliseconds, or within the five-second
bound on each request to unitd.

Tested with the MCP Inspector command line (`npx @modelcontextprotocol/inspector
--cli unitctl mcp`), which uses the TypeScript SDK and `initialize`, and with a
script that speaks 2026-07-28, both against a FreeUnit build with two Python
applications.

## Light on purpose

stdio, one message per line, answered one at a time, with serde_json, which
unitctl already has. No async runtime and no MCP library: the part of the
protocol a tool server needs is a few hundred lines, and an SDK would bring
more dependencies than the rest of unitctl. The code shared with `unitctl web`
and the other commands is the discovery of unitd and the choice between its
status socket and its control socket (`wait::choose_socket`).

## Not done, and why

- **Streamable HTTP.** A network transport would need authentication, and the
  changing tools must never be reachable from a browser. `unitctl web` could
  serve the read-only tools on `/mcp` later, behind the same Host checks.
- **Resources and subscriptions.** `/status` could be a resource with change
  notifications through `subscriptions/listen`. Agents call tools far more
  than they read resources today, so tools came first.
- **Waiting for a change to settle.** After `unitd_config_set`, the model
  calls `unitd_status` itself to see the new processes come up.
