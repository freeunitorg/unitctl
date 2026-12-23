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
- `unitd_config_delete`: `DELETE /config/<path>`; an empty path is refused,
  so the whole configuration cannot be deleted by one call.
- `unitd_app_restart`: `GET /control/applications/<name>/restart`.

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
each segment is percent-encoded, and `.` and `..` are refused. A name such as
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
  result carries `resultType` and `serverInfo` in `_meta`;
- a request that names another version gets error -32022 with the versions it
  supports;
- `initialize` selects the legacy behavior: the answer names the version the
  client asked for when it is one of 2025-11-25, 2025-06-18, 2025-03-26 and
  2024-11-05, else 2025-11-25;
- a request with neither a version nor an earlier `initialize` is refused
  with a message that says what to send.

Batches (2025-03-26 only) are refused. Notifications, cancellation included,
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
