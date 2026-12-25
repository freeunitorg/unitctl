# unitctl panel

A page for the person who runs a FreeUnit server: is it well, what does it run,
how is it configured, what does its log say. A prototype.

```sh
unitctl panel                                   # reads only
unitctl panel --allow restart,processes         # with these two changes
unitctl panel --project ../freeunit-acc/public  # with the project page beside it
```

It prints an address with an access key. From another machine:
`ssh -L 7080:127.0.0.1:7080 server`, and `-L 7081:127.0.0.1:7081` too when
`--project` names a folder.

## The page

The first screen has one sentence and at most three signals: busy processes,
errors in the last hour of the log, days until the first certificate ends. An
application, the configuration and the log open on a press. The colours and the
signals are those of the control center (andypost/freeunit-acc, `public/`).

The log has three levels: groups of like lines with counts, new ones marked; the
newest examples of a group; the lines 5 minutes around it. unitctl reads the
last 2 MiB of the file.

## Advice

Three fixed rules look at the configuration: a `share` that gives out the source
of a PHP file, an application with one process, a `share` without
`response_headers`. The first one also shows in the sentence of the first screen.
They know only these; an empty list does not mean that all is well.
`unitctl/web/advice/` is a copy of the files in freeunit-model
(`frontend/router-modules/`); change them there.

## Who may do what

The control socket is full control: who can write any configuration can start any
program as the user that unitd gives it, which can be root. So the panel never
passes a request on. It builds each request to unitd itself, from a short list.

| Who | Sees | Changes |
|---|---|---|
| Any program on the machine that reaches the port | the load (`/status`) | nothing |
| A browser with the key | also the configuration and the log | what `--allow` names |
| Who can start `unitctl` with the control socket | everything | everything, with `unitctl edit` |

- The right to change is given in the terminal, by a person who has the control
  socket anyway. The page cannot extend it.
- `restart` restarts one application. `processes` sets its three numbers, only if
  the old value still is the one shown, and the page offers to put it back.
  Each change is a line on stderr.
- The key is new at each start and lives in one browser tab. It is after `#` in
  the address, so it is in no request line and no log, but the terminal shows it.
- The panel listens on the loopback address only and refuses any other.
- Values under `environment`, `cookies`, `headers`, `arguments` and `query`, and
  members named like a password, are hidden before they leave unitctl. In the
  log, known shapes of addresses, keys and query strings are cut out. Neither is a
  proof: an application can print a secret in any shape.

## With the project page

`--project` takes a folder or an `https` address and adds a link. A folder is
served on the next port. Another port is another origin: its scripts cannot read
the key or the server's data. Never serve both on one port.

## Not there yet

- One panel shows one unitd.
- A key that lasts, for a service that starts by itself, and keys for several
  people. Today everybody with the key has the same rights.
- Languages other than English and Russian.
