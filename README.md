# unitctl: FreeUnit control API client (ex NGINX Unit)

This project provides a Rust SDK interface to the
[FreeUnit](https://github.com/freeunitorg/freeunit)
control API
and a CLI (`unitctl`) that exposes the functionality provided by the SDK.

Released binaries for Linux and macOS are on the
[releases page](https://github.com/freeunitorg/unitctl/releases), from 2.0.0
on. 2.0.0 is not released yet: the binaries of 1.37.3 are in the
[FreeUnit release unitctl/1.37.3](https://github.com/freeunitorg/freeunit/releases/tag/unitctl/1.37.3).

## History

unitctl lived in `tools/unitctl` of
[freeunitorg/freeunit](https://github.com/freeunitorg/freeunit) until FreeUnit
1.38.  This repository carries that history: `git log` starts with
"tools: Add unitctl CLI" (April 2024), and every commit taken from FreeUnit
names its original in a `FreeUnit-commit:` trailer.  Releases up to 1.37.3
were published in the FreeUnit repository with `unitctl/X.Y.Z` tags; here
they are tagged `vX.Y.Z`.

## Installation and Use
In order to build and use `unitctl` one needs a working installation of
Cargo. It is recommended to procure Cargo with Rustup. Rustup is packaged
for use in many systems, but you can also find it at its
[Official Site](https://rustup.rs/). Additionally, Macintosh users will
need to install GNU core utilities using brew (see the following command)

```
$ brew install make gnu-sed grep gawk
```

After installing a modern distribution of Make, Macintosh users can invoke
the makefile commands using `gmake`. For example: `gmake clean` or `gmake all`.

With a working installation of Cargo it is advised to build unitctl with the
provided makefile. The `list-targets` target will inform the user of what
platforms are available to be built. One or more of these can then be run as
their own makefile targets. Alternatively, all available binary targets can be
built with `make all`. See the below example for illustration:

```
$ make list-targets
x86_64-unknown-linux-gnu

$ make x86_64-unknown-linux-gnu
▶ building unitctl with flags [--quiet --release --bin unitctl --target x86_64-unknown-linux-gnu]

$ file ./target/x86_64-unknown-linux-gnu/release/unitctl
./target/x86_64-unknown-linux-gnu/release/unitctl: ELF 64-bit LSB pie executable,
x86-64, version 1 (SYSV), dynamically linked, interpreter /lib64/ld-linux-x86-64.so.2,
BuildID[sha1]=ef4b094ffd549b39a8cb27a7ba2cc0dbad87a3bc, for GNU/Linux 4.4.0,
with debug_info, not stripped
```

As demonstrated in the example above, compiled binaries may be found in the
targets folder, under the subdirectory corresponding to the build target
desired.


## Features (Current)

```
CLI interface to the FreeUnit Control API

Usage: unitctl [OPTIONS] <COMMAND>

Commands:
  instances  List all running Unit processes
  edit       Open current Unit configuration in editor
  import     Import configuration from a directory
  execute    Sends raw JSON payload to Unit
  status     Get the current status of Unit
  listeners  List active listeners
  apps       List all configured Unit applications
  web        Serve a page that draws the status of unitd
  mcp        Serve the Model Context Protocol on stdio, for agents
  acme       Get a certificate from Let's Encrypt and keep it in unitd
  export     Export the current configuration of Unit
  help       Print this message or the help of the given subcommand(s)

Options:
  -s, --control-socket-address <CONTROL_SOCKET_ADDRESS>
          Path (unix:/var/run/unit/control.sock), tcp address with port (127.0.0.1:80), or URL. This flag can be specified multiple times.
  -w, --wait-timeout-seconds <WAIT_TIME_SECONDS>
          Number of seconds to wait for control socket to become available
  -t, --wait-max-tries <WAIT_MAX_TRIES>
          Number of times to try to access control socket when waiting [default: 3]
  -h, --help
          Print help
  -V, --version
          Print version
```

`-t` before the command is `--wait-max-tries`; after a command that prints a
document, such as `unitctl status -t json`, it is `--output-format`: `json`,
`json-pretty` (the default, highlighted on a terminal) or `text`.

- Can convert output to multiple different formats (plain JSON, highlighted JSON, text)
- Syntactic highlighting of JSON output
- Interpretation of Unit errors with (arguably more) useful error messages

### Lists all running Unit processes and provides details about each process.
Unitctl will detect and connect to running process of Unit on the host.
It will pull information about the running Unit configuration
(including how to access its control API) from the process information of
each detected Unit process.

The default output is JSON; `-t text` prints it for reading:

```
$ unitctl instances -t text
unitd instance [pid: 79489, version: 1.38.0]:
  Executable: /opt/unit/sbin/unitd
  Process working directory: /
  Process ownership: name: root, uid: 0, gid: 0
  Process effective ownership: name: root, uid: 0, gid: 0
  API control socket: unix:/opt/unit/var/run/unit/control.unit.sock
  API status socket (read-only): 127.0.0.1:9090
  Child processes ids: 79491, 79492
  Runtime flags: --no-daemon --status 127.0.0.1:9090
  Configure options: --prefix=/opt/unit --openssl
```

Without `--control` in the flags, the control socket is the build default
that `unitd --help` prints.

### Start a new Unit process via docker
Unitctl can launch new containers of FreeUnit.
These can be the FreeUnit images (`ghcr.io/freeunitorg/freeunit`, also on
Docker Hub as `freeunitorg/freeunit`) or custom images.
Any container that calls `unitd` in a CMD declaration will suffice.

The new containers will then be shown in a call to
`unitctl instances`

```
$ unitctl instances new /tmp/2 $(pwd) 'ghcr.io/freeunitorg/freeunit:latest-wasm'
> Pulling and starting a container from ghcr.io/freeunitorg/freeunit:latest-wasm
> Will mount /home/user/src/app to /www for application access
> Container will be on host network
> Will mount /tmp/2 to /var/run for the control socket
```

The subcommand `unitctl instances new` takes two arguments and an optional
image:
1. **A means of showing the control API:**
   There are two possibilities for this argument.
   A filepath on which to open a unix socket,
   or a TCP address.
   - If a directory is specified the Unit container
     will mount this to `/var/run` internally.
     Thus, the control socket and pid file will be
     accessible from the host. For example: `/tmp/2`.
   - If a TCP endpoint is specified Unit will be configured
     to offer its control API on the given port and address.
     For example: `127.0.0.1:7171`.
2. **A path to an application:**
   In the example, `$(pwd)` is provided. The Unit container will mount
   this to `/www/`. This will allow the user to configure their
   Unit container to expose an application stored on the host.
3. **An image tag:**
   In the example, `ghcr.io/freeunitorg/freeunit:latest-wasm` is used. This
   will be the image that unitctl will deploy. Custom repos and images can
   be deployed in this manner. Without this argument unitctl deploys
   `ghcr.io/freeunitorg/freeunit:latest-minimal`, which has unitd and no
   language module.

In addition to the above arguments, the user may add the `-r` flag. This flag will
set the Docker volume mount for the application directory to be read only. Do note
that this flag will break compatibility with WordPress, and other applications
which store state on the file system.

After deployment the user will have one Unit container running on the host network.

### Lists active applications and provides means to restart them
Unitctl can list running applications by accessing the specified control API.
Unitctl can also request from the API that an application be restarted.

Listing applications:
```
$ unitctl apps list
{
  "wasm": {
    "type": "wasm-wasi-component",
    "component": "/www/wasmapp-proxy-component.wasm"
  }
}
```

Restarting an application:
```
$ unitctl apps restart wasm
{
  "success": "Ok"
}
```

*Note:* Both of the above commands support operating on multiple instances
of Unit at once. To do this, pass multiple values for the `-s` flag as
shown below:

```
$ unitctl -s '127.0.0.1:8001' -s /var/run/control.unit.sock apps list
```

### Lists active listeners from running Unit processes
Unitctl can query a given control API to fetch all configured
listeners.

```
$ unitctl listeners
{
  "127.0.0.1:8080": {
    "pass": "routes"
  }
}
```

*Note:* This command supports operating on multiple instances of Unit at once.
To do this, pass multiple values for the `-s` flag as shown below:

```
$ unitctl -s '127.0.0.1:8001' -s /var/run/control.unit.sock listeners
```

### Get the current status of FreeUnit processes
Unitctl can query the control API to provide the status of the running
Unit daemon.

When unitd was started with a read-only status socket (`unitd --status
ADDRESS`, FreeUnit 1.38), a discovered instance is asked through that socket,
which serves only `GET /status` and `GET /metrics`. This also works for a unitd
started with `--control none`. Without a status socket the control socket is
used, as with FreeUnit 1.37.

```
$ unitctl status -t json
{"connections":{"accepted":0,"active":0,"idle":0,"closed":0},"requests":{"total":0},"applications":{}}
```

*Note:* This command supports operating on multiple instances of Unit at once.
To do this, pass multiple values for the `-s` flag as shown below:

```
$ unitctl -s '127.0.0.1:8001' -s /var/run/control.unit.sock status
```

### Watch the status in a browser
`unitctl web` serves a page that draws the status of one unitd, live: each
application is a house, each of its processes a window that is lit while the
process is busy, and the requests that wait for a process stand at the door.
Charts below show the requests per second and the processes of each
application over the last 300 samples, ten minutes at the default interval.
The page is in English, or in Russian
when the browser asks for it.

```
$ unitctl web
Serving http://127.0.0.1:7080/ for unitd at unix:/run/unit/status.sock
```

It is part of the unitctl binary: no Docker, no Node, no files to install.

- It reads `GET /status` from the status socket when unitd has one and from
  the control socket otherwise, and passes it to the page as server-sent
  events on `/events`. One request per interval (`-i`, 2 seconds by default)
  serves every open page, and none is made while no page is open.
- It answers `GET` and `HEAD` for its page, `/about`, `/events`, and two
  documents it asks unitd for on each request, `/status` and `/metrics` (the
  latter from the status socket of FreeUnit 1.38), and nothing else. No path
  of the control API that could change the configuration can be reached
  through it.
- It listens on `127.0.0.1:7080` (`-l` to change it) and answers only to an IP
  address, `localhost` and the names given with `--allow-host`, so a web page
  of another site cannot reach it by DNS rebinding.

### Get a certificate from Let's Encrypt
`unitctl acme` gets a TLS certificate over ACME, uploads it to unitd and renews
it. It needs no lego and no certbot. It is new and has been tried against
test authorities only (Pebble, and the staging environment of Let's Encrypt):
begin with `--staging`.

The authority checks each domain over HTTP on port 80, in one of two ways, or
over DNS (see below):

- `--webroot DIRECTORY`: unitd listens on port 80 and serves the answer. Give
  it this route, before any broader one, and a directory that the user of the
  router process can read:

  ```json
  {
    "match": { "uri": "/.well-known/acme-challenge/*" },
    "action": { "share": "/var/lib/unit-acme$uri" }
  }
  ```

- `--standalone`: nothing listens on port 80, and unitctl does so for the
  length of the check.

```
# unitctl acme --agree-tos --staging -d example.org -d www.example.org \
      --webroot /var/lib/unit-acme --listener '*:443'
Created an account at https://acme-staging-v02.api.letsencrypt.org/directory
Getting a certificate for example.org, www.example.org
Uploaded "example.org" to unitd at unix:/var/run/control.freeunit.sock, it expires in 89 days
The listener "*:443" serves TLS now
```

- `--listener` turns TLS on for a listener that exists and has no certificate
  yet. A listener with another certificate is left alone, with an error.
- To renew, run the same command again, from a timer once a day, or keep it
  running with `--watch`. It asks for a new certificate only when the authority
  says it is time (RFC 9773). If the authority does not say, it goes by age: a
  third of the lifetime left, or half for a certificate that lives less than ten
  days.
- Every run uploads the stored certificate, so a unitd that was down during a
  renewal gets it on the next run. unitd skips one it has already. This needs
  FreeUnit 1.37.0 or later, which replaces a certificate in place.
- The account key and the certificates with their keys are in
  `/var/lib/unitctl/acme` (`--state-dir`), readable by their owner only.
- `--directory-url` names another authority, `--profile shortlived` another
  kind of certificate. An IP address works as a domain where the authority
  issues for one.

A wildcard such as `*.example.org` is checked over DNS only. The authority looks
for a TXT record at `_acme-challenge.example.org`. It works for other domains
too, and needs no open port:

- `--dns-manual` prints the records and waits until you have made them and
  press Enter. After Ctrl-C the same command asks for the same records, so there
  is time for them to spread. unitctl needs no access to the DNS, but it cannot
  renew: somebody has to run it again before the certificate expires.
- `--dns-hook PROGRAM` runs `PROGRAM present NAME VALUE` for each record, and
  `PROGRAM cleanup NAME VALUE` when the check is over. A script for the `exec`
  provider of lego works here. It must add the record next to others of the same
  name, and return only when the name servers of the domain answer with it. This
  way renews by itself.

```
# unitctl acme --agree-tos --staging -d '*.example.org' -d example.org \
      --dns-manual --listener '*:443'
Getting a certificate for *.example.org, example.org

Add to the DNS, and keep all of them when a name comes twice:

  _acme-challenge.example.org. TXT "GopwP8PM2abvnJxUvJSA5cyOSpCuJEFNmnYXBUMutWA"
  _acme-challenge.example.org. TXT "RT-XOEi2DZnHsK7Qwyx9cfqULU29vRsAqw5dc3g36vY"
...
```

A certificate for `*.example.org` does not cover `example.org` itself, so name
both. unitd knows this one as `_.example.org`, unless `--name` says otherwise.

It does not do external account binding or HTTP proxies. The musl binaries have no TLS and so no
`acme` command.

### Give agents access through MCP
`unitctl mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server on stdin and stdout. An MCP client, such as an AI coding agent, starts
it and can then read the state of unitd:

| Tool | What it does |
|---|---|
| `unitd_instances` | the running unitd: pid, version, owner, sockets, flags |
| `unitd_status` | `GET /status`, from the status socket when unitd has one |
| `unitd_config` | the configuration, or the part at `path` |

With `--allow-changes`, and only then, three more tools are offered:
`unitd_config_set` (PUT a value at `path`), `unitd_config_delete` and
`unitd_app_restart`. unitd checks every change and refuses one that leaves the
configuration invalid. Each change is logged on stderr.

```
$ claude mcp add unitctl -- unitctl mcp
```

or, in the JSON configuration of other clients:

```json
{ "mcpServers": { "unitctl": { "command": "unitctl", "args": ["mcp"] } } }
```

Each call finds unitd anew; when several run, the tools take the `pid` of one,
and `-s` before `mcp` pins one socket. It speaks MCP 2026-07-28, where every
request names its protocol version, and 2025-11-25 and 2025-06-18, which open
with `initialize`. [docs/mcp.md](docs/mcp.md) explains the choices.

### Send arbitrary configuration payloads to Unit
Unitctl can accept custom request payloads and query given API endpoints with them.
A request with a body takes it from the `-f` flag, either a filename or `-` for
stdin, as in the example below. A request without one, such as
`unitctl execute -m GET -p /config`, needs no `-f`.

```
$ echo '{
    "listeners": {
        "127.0.0.1:8080": {
            "pass": "routes"
        }
    },

    "routes": [
        {
            "action": {
                "share": "/www/data$uri"
            }
        }
    ]
}' | unitctl execute --http-method PUT --path /config -f -
{
  "success": "Reconfiguration done."
}
```

*Note:* This command supports operating on multiple instances of Unit at once.
To do this, pass multiple values for the `-s` flag as shown below:

```
$ unitctl -s '127.0.0.1:8001' -s /var/run/control.unit.sock execute ...
```

### Edit current configuration in your favorite editor
Unitctl can fetch the configuration from a running instance of Unit and
load it in any number of preconfigured editors on your command line.

Unitctl runs the editor named by `VISUAL`, or else by `EDITOR`, through the
shell, so a value with arguments such as `code --wait` works. Without either
it takes the first of `sensible-editor`, `editor`, `vim`, `nano`, `nvim`,
`vi`, `pico` and `emacs` found in `PATH`.

When unitd refuses what was saved, the edited file is kept and its path is
printed, so the work is not lost. It can be sent again with
`unitctl execute -m PUT -p /config -f FILE` once corrected.

```
$ unitctl edit
[[EDITOR LOADS SHOWING CURRENT CONFIGURATION - USER EDITS AND SAVES]]

{
  "success": "Reconfiguration done."
}
```

*Note:* This command does not support operating on multiple instances of Unit at once.

### Import configuration, certificates, and NJS modules from directory
Unitctl sends the certificates (`.pem`), NJS modules (`.js`) and the
configuration (`.json`) stored in a directory to a running unitd: the
certificates and modules first, then the configuration that names them.

It reads the files of the directory and of its subdirectories, not deeper,
so an application tree with `node_modules` below it is left alone. The
configuration is read only from the top of the directory, and only one: each
configuration file would replace the whole configuration, so a directory with
two is refused before anything is sent, and so are two certificates or modules
of one name, or a file that cannot be read. A certificate bundle is checked for
a certificate and a private key before it is sent. The stored one of the same
name is deleted only when unitd refuses to replace it.

```
$ unitctl import /opt/unit/config
Imported /opt/unit/config/hello.js -> /js_modules/hello.js
Imported /opt/unit/config/certificates/snake.pem -> /certificates/snake.pem
Imported /opt/unit/config/put.json -> /config
Imported 3 files
```

When some files fail, unitctl names each one and exits with code 99.

### Export configuration from a running Unit instance
Unitctl will query a control API to fetch the running configuration of a
Unit process and write it as `config.json` in a tar archive. The archive
holds neither the stored certificate bundles nor the NJS modules.
The output is saved as a tarball at the filename given with the `-f`
argument. Standard out may be used with `-f -` as shown in the
following examples. The file is written anew, readable by its owner only,
because a configuration can hold secrets.

```
$ unitctl export -f config.tar
$ unitctl export -f -
$ unitctl export -f - | tar xf - config.json
$ unitctl export -f - > config.tar
```

*Note:* The exported configuration omits certificates.

*Note:* This command does not support operating on multiple instances of Unit at once.

### Wait for socket to become available
The commands that talk to a running unitd can wait for it: with
`--wait-timeout-seconds`, unitctl tries up to `--wait-max-tries` times, that
many seconds apart, until the socket answers `GET /status`. Without `-s` it
also waits for a unitd to be started. `unitctl instances` does not wait, it
lists what runs at that moment, and `unitctl mcp` does not either: it looks for
unitd anew on each call.

```
$ unitctl --wait-timeout-seconds=3 --wait-max-tries=4 import /opt/unit/config
No running unit instances found
Waiting 3s for unitd, try 2/4...
No running unit instances found
Waiting 3s for unitd, try 3/4...
No running unit instances found
Waiting 3s for unitd, try 4/4...
No running unit instances found
Timeout waiting for unit to start has been exceeded
```

### Several running instances
Without `-s`, unitctl uses the one unitd it finds. When several run and
unitctl is started at a terminal, it lists them and asks which one to use:

```
$ unitctl status
Several unitd instances are running:
  1) pid 1203, unitd 1.38.0, user root, control none, status 127.0.0.1:9090
  2) pid 1311, unitd 1.37.3, user root, control unix:/var/run/control.unit.sock
Use which one? [1-2, empty to cancel]: 1
```

In a script, a pipe or CI, where stdin or stderr is not a terminal, it does
not ask: it lists them and exits with code 11.
