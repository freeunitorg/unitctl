//! `unitctl acme`: gets a certificate over ACME (RFC 8555), uploads it to
//! unitd and renews it.
//!
//! One run is one pass: make sure the stored certificate is good, then put it
//! into unitd.  The upload is made on every pass and not only after a
//! renewal.  An ACME client that uploads once per renewal loses the
//! certificate when unitd is down at that moment: nothing is due on the next
//! run, and unitd serves the old one until it expires.  unitd skips a bundle
//! it has already.
//!
//! The protocol is the instant-acme crate.  It is async, but the HTTP client
//! given to it here blocks, so its futures are ready at the first poll and no
//! runtime is needed; see block_on().  The parts of the crate that sleep are
//! not used: this file polls the order itself.

use crate::unitctl::{AcmeArgs, UnitCtl};
use crate::unitctl_error::UnitctlError;
use crate::wait;
use bytes::Bytes;
use http_body_util::BodyExt;
use instant_acme::{
    Account, AuthorizationStatus, BodyWrapper, BytesResponse, CertificateIdentifier, ChallengeType,
    Error as AcmeProtocolError, HttpClient, Identifier, LetsEncrypt, NewAccount, NewOrder, Order, OrderStatus,
};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::CertificateDer;
use std::collections::HashMap;
use std::fs::{self, DirBuilder, File, Permissions};
use std::future::Future;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::{pin, Pin};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unit_client::{encode_path_segment, UnitClient, UnitSerializableMap};
use unit_client_rs::{http1, transport};

/// How long one request to the authority may take.
const ACME_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the authority may take to check the domains, and then to issue.
const ORDER_TIMEOUT: Duration = Duration::from_secs(180);
/// How often the order is asked for.
const ORDER_INTERVAL: Duration = Duration::from_secs(2);
/// How long unitd may take for one request.  A certificate upload applies
/// the configuration again, which waits for one that is in progress.
const UNITD_TIMEOUT: Duration = Duration::from_secs(60);

/// --watch: the time between two passes.  An authority can move a renewal
/// forward, to revoke a certificate, and RFC 9773 has clients ask for that
/// several times a day.
const WATCH_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// --watch: the wait after a pass that could not reach unitd.
const UNITD_RETRY: Duration = Duration::from_secs(60);
/// --watch: the first wait after a pass the authority failed.  It doubles up
/// to WATCH_INTERVAL.  Let's Encrypt allows five failed checks per hour.
const ACME_RETRY: Duration = Duration::from_secs(15 * 60);

const CHALLENGE_PATH: &str = "/.well-known/acme-challenge/";

fn acme_error(message: impl Into<String>) -> UnitctlError {
    UnitctlError::AcmeError {
        message: message.into(),
    }
}

fn io_error(what: &str, path: &Path, error: io::Error) -> UnitctlError {
    acme_error(format!("cannot {} {}: {}", what, path.display(), error))
}

pub fn cmd(cli: &UnitCtl, args: &AcmeArgs) -> Result<(), UnitctlError> {
    let mut retry = ACME_RETRY;
    loop {
        let failure = match pass(cli, args) {
            Ok(()) if !args.watch => return Ok(()),
            Ok(()) => None,
            Err(failure) if !args.watch => return Err(failure.into_inner()),
            Err(failure) => Some(failure),
        };

        let pause = match failure {
            None => {
                retry = ACME_RETRY;
                WATCH_INTERVAL.mul_f64(0.9 + 0.2 * random_fraction())
            }
            Some(Failure::Unitd(error)) => {
                eprintln!("{}", error);
                UNITD_RETRY
            }
            Some(Failure::Authority(error)) => {
                eprintln!("{}", error);
                let pause = retry;
                retry = (retry * 2).min(WATCH_INTERVAL);
                pause
            }
        };
        println!("Next check in {} minutes", pause.as_secs().div_ceil(60));
        thread::sleep(pause);
    }
}

/// Which side a pass failed on.  --watch waits differently for each.
enum Failure {
    Unitd(UnitctlError),
    Authority(UnitctlError),
}

impl Failure {
    fn into_inner(self) -> UnitctlError {
        match self {
            Failure::Unitd(error) | Failure::Authority(error) => error,
        }
    }
}

/// Renews the stored certificate if it is due and puts it into unitd.
fn pass(cli: &UnitCtl, args: &AcmeArgs) -> Result<(), Failure> {
    let name = certificate_name(args);
    let name = name.as_str();
    check_args(args).map_err(Failure::Authority)?;

    // unitd first.  A wrong socket or listener must not cost a request to
    // the authority, which counts them.
    let clients: Vec<UnitClient> = wait::wait_for_sockets(cli)
        .map_err(Failure::Unitd)?
        .into_iter()
        .map(|socket| UnitClient::new(socket).with_timeout(UNITD_TIMEOUT))
        .collect();
    for client in &clients {
        plan_tls(client, args.listener.as_deref(), name).map_err(Failure::Unitd)?;
    }

    let directory_url = match &args.directory_url {
        Some(url) => url.as_str(),
        None if args.staging => LetsEncrypt::Staging.url(),
        None => LetsEncrypt::Production.url(),
    };
    let store = Store::open(&args.state_dir, directory_url, name).map_err(Failure::Authority)?;
    let stored = store.load().map_err(Failure::Authority)?;

    let (certificate, renewal) = match renew(args, directory_url, &store, stored.as_ref()) {
        Ok(Some(new)) => (new, Ok(())),
        // Not due, or the renewal failed: the stored one still goes to unitd.
        Ok(None) => (stored.expect("only a stored certificate is not due"), Ok(())),
        Err(error) => match stored {
            Some(stored) => (stored, Err(Failure::Authority(error))),
            None => return Err(Failure::Authority(error)),
        },
    };

    for client in &clients {
        deploy(client, args.listener.as_deref(), name, &certificate).map_err(Failure::Unitd)?;
    }
    renewal
}

/// The name in unitd and in the store.  A wildcard gets the one lego gives
/// it: "*" is no good in a file name, and without it the certificate would
/// share a name with the one for the domain itself.
fn certificate_name(args: &AcmeArgs) -> String {
    match &args.name {
        Some(name) => name.clone(),
        None => args.domains[0].replacen('*', "_", 1),
    }
}

/// Refuses what cannot work before the authority hears of it: a webroot that
/// is not there, and a domain that the chosen check is not for.
fn check_args(args: &AcmeArgs) -> Result<(), UnitctlError> {
    if let Some(webroot) = &args.webroot {
        if !webroot.is_dir() {
            return Err(UnitctlError::NotADirectory {
                path: webroot.to_string_lossy().into(),
            });
        }
    }
    let over_dns = args.dns_hook.is_some() || args.dns_manual;
    for domain in &args.domains {
        if domain.starts_with("*.") && !over_dns {
            return Err(acme_error(format!(
                "{} is a wildcard, which is checked over DNS only: use --dns-hook or --dns-manual",
                domain
            )));
        }
        if domain.parse::<IpAddr>().is_ok() && over_dns {
            return Err(acme_error(format!(
                "{} is an address, which is checked over HTTP only: use --webroot or --standalone",
                domain
            )));
        }
    }
    Ok(())
}

// ---- unitd ----

/// What to send to put the certificate on a listener.
#[derive(Debug, PartialEq)]
enum TlsChange {
    Nothing,
    /// The listener has no "tls": set the whole object.
    SetTls,
    /// It has "tls" with other options and no certificate.
    SetCertificate,
}

/// Checks that unitd answers, and that `listener`, if one is given, can take
/// the certificate `name`.
fn plan_tls(client: &UnitClient, listener: Option<&str>, name: &str) -> Result<TlsChange, UnitctlError> {
    let Some(listener) = listener else {
        client
            .status()
            .map_err(|error| UnitctlError::UnitClientError { source: *error })?;
        return Ok(TlsChange::Nothing);
    };
    let listeners = client
        .listeners()
        .map_err(|error| UnitctlError::UnitClientError { source: *error })?;
    plan_listener(&listeners, listener, name).map_err(acme_error)
}

/// A listener that serves another certificate is left alone: replacing that
/// one could take a site down, and adding to it could leave an expired
/// certificate for the same domain in use.
fn plan_listener(listeners: &UnitSerializableMap, listener: &str, name: &str) -> Result<TlsChange, String> {
    let Some(value) = listeners.get(listener) else {
        let known: Vec<&str> = listeners.keys().map(String::as_str).collect();
        return Err(format!(
            "unitd has no listener \"{}\", it has: {}",
            listener,
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        ));
    };
    let Some(tls) = value.get("tls") else {
        return Ok(TlsChange::SetTls);
    };
    let certificate = match tls.get("certificate") {
        None => return Ok(TlsChange::SetCertificate),
        Some(certificate) => certificate,
    };
    let used = match certificate {
        serde_json::Value::Array(names) => names.iter().any(|known| known == name),
        single => single == name,
    };
    if used {
        return Ok(TlsChange::Nothing);
    }
    Err(format!(
        "the listener \"{}\" uses another certificate already: {}. Give that name with --name, \
         or change \"tls\" of the listener yourself and leave out --listener",
        listener, certificate
    ))
}

fn deploy(
    client: &UnitClient,
    listener: Option<&str>,
    name: &str,
    certificate: &Certificate,
) -> Result<(), UnitctlError> {
    let send = |path: &str, content_type: &str, body: &[u8]| {
        client
            .send_request_and_deserialize_response::<serde_json::Value>("PUT", path, Some(content_type), body)
            .map_err(|source| UnitctlError::UnitClientError { source })
    };

    send(
        &format!("/certificates/{}", encode_path_segment(name)),
        "application/x-pem-file",
        &certificate.bundle,
    )?;
    println!(
        "Uploaded \"{}\" to unitd at {}, it expires in {} days",
        name,
        client.control_socket,
        (certificate.not_after - now()).max(0) / 86400
    );

    // Planned again: the configuration may have changed since the first look.
    let (path, value) = match plan_tls(client, listener, name)? {
        TlsChange::Nothing => return Ok(()),
        TlsChange::SetTls => ("tls", serde_json::json!({ "certificate": name })),
        TlsChange::SetCertificate => ("tls/certificate", serde_json::json!(name)),
    };
    let listener = listener.unwrap_or_default();
    send(
        &format!("/config/listeners/{}/{}", encode_path_segment(listener), path),
        "application/json",
        value.to_string().as_bytes(),
    )?;
    println!("The listener \"{}\" serves TLS now", listener);
    Ok(())
}

// ---- The stored certificate ----

/// A certificate with its chain and key, and what a renewal needs from it.
struct Certificate {
    /// The body of PUT /certificates/NAME: the chain, then the key.
    bundle: Vec<u8>,
    leaf: CertificateDer<'static>,
    /// Seconds since the epoch.
    not_before: i64,
    not_after: i64,
    /// Domain names and IP addresses, as parse_domain() writes them.
    names: Vec<String>,
}

impl Certificate {
    fn parse(bundle: Vec<u8>) -> Result<Self, String> {
        use x509_parser::extensions::GeneralName;

        let leaf = CertificateDer::from_pem_slice(&bundle).map_err(|error| error.to_string())?;
        let (_, parsed) = x509_parser::parse_x509_certificate(&leaf).map_err(|error| error.to_string())?;
        let names = parsed
            .subject_alternative_name()
            .map_err(|error| error.to_string())?
            .map(|extension| {
                extension
                    .value
                    .general_names
                    .iter()
                    .filter_map(|name| match name {
                        GeneralName::DNSName(name) => Some(name.to_ascii_lowercase()),
                        GeneralName::IPAddress(bytes) => <[u8; 4]>::try_from(*bytes)
                            .map(IpAddr::from)
                            .or_else(|_| <[u8; 16]>::try_from(*bytes).map(IpAddr::from))
                            .ok()
                            .map(|address| address.to_string()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (not_before, not_after) = (
            parsed.validity().not_before.timestamp(),
            parsed.validity().not_after.timestamp(),
        );

        Ok(Certificate {
            leaf: leaf.clone(),
            bundle,
            not_before,
            not_after,
            names,
        })
    }

    /// Whether it is for exactly these domains, in any order.
    fn is_for(&self, domains: &[String]) -> bool {
        domains.iter().all(|domain| self.names.contains(domain)) && self.names.iter().all(|name| domains.contains(name))
    }
}

/// The directory of one authority under --state-dir.  Each authority has its
/// own, so a certificate from the staging environment is never taken for a
/// real one.
struct Store {
    account: PathBuf,
    certificate: PathBuf,
    /// The order that waits for --dns-manual.
    order: PathBuf,
    /// Held while the store is in use: two runs at once would both renew.
    _lock: File,
}

impl Store {
    fn open(state_dir: &Path, directory_url: &str, name: &str) -> Result<Self, UnitctlError> {
        let authority: String = directory_url
            .trim_start_matches("https://")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let directory = state_dir.join(authority);
        let certificates = directory.join("certificates");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&certificates)
            .map_err(|error| io_error("create", &certificates, error))?;

        let lock_path = directory.join("lock");
        let lock = File::create(&lock_path)
            .and_then(|file| file.lock().map(|()| file))
            .map_err(|error| io_error("lock", &lock_path, error))?;

        Ok(Store {
            account: directory.join("account.json"),
            certificate: certificates.join(format!("{}.pem", name)),
            order: certificates.join(format!("{}.order", name)),
            _lock: lock,
        })
    }

    /// The stored certificate, or None when there is none.
    fn load(&self) -> Result<Option<Certificate>, UnitctlError> {
        let bundle = match fs::read(&self.certificate) {
            Ok(bundle) => bundle,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("read", &self.certificate, error)),
        };
        Certificate::parse(bundle).map(Some).map_err(|error| {
            acme_error(format!(
                "{} is not a certificate: {}",
                self.certificate.display(),
                error
            ))
        })
    }

    /// Replaces a file, readable by its owner only.  A crash leaves the old
    /// file or the new one.
    fn save(&self, path: &Path, content: &[u8]) -> Result<(), UnitctlError> {
        let write = || {
            let directory = path.parent().unwrap_or(Path::new("."));
            // Mode 0600, from tempfile.
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            file.write_all(content)?;
            file.as_file().sync_all()?;
            file.persist(path)?;
            File::open(directory)?.sync_all()
        };
        write().map_err(|error| io_error("write", path, error))
    }
}

// ---- When to renew ----

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A number from 0 to 1.  It spreads renewals, it protects nothing.
fn random_fraction() -> f64 {
    RandomState::new().build_hasher().finish() as f64 / u64::MAX as f64
}

/// Whether a certificate is due, by its age alone: with a third of its life
/// left, or half when it lives less than ten days.
fn is_due_by_age(now: i64, not_before: i64, not_after: i64) -> bool {
    let lifetime = not_after - not_before;
    let reserve = if lifetime < 10 * 86400 {
        lifetime / 2
    } else {
        lifetime / 3
    };
    now >= not_after - reserve
}

/// Whether it is due by the window the authority suggests (RFC 9773): a
/// random moment in the window has passed.
fn is_due_by_window(now: i64, start: i64, end: i64, fraction: f64) -> bool {
    let moment = start + ((end - start).max(0) as f64 * fraction) as i64;
    now >= moment
}

/// Asks the authority when to renew, and goes by age when it does not say.
fn is_due(account: &Account, certificate: &Certificate) -> bool {
    let window = CertificateIdentifier::try_from(&certificate.leaf)
        .map_err(|error| error.to_string())
        .and_then(|id| block_on(account.renewal_info(&id)).map_err(|error| error.to_string()));
    match window {
        Ok((info, _)) => is_due_by_window(
            now(),
            info.suggested_window.start.unix_timestamp(),
            info.suggested_window.end.unix_timestamp(),
            random_fraction(),
        ),
        Err(error) => {
            eprintln!("No renewal time from the authority, going by age: {}", error);
            is_due_by_age(now(), certificate.not_before, certificate.not_after)
        }
    }
}

// ---- ACME ----

/// Gets a new certificate and stores it, or returns None if the stored one
/// is good.
fn renew(
    args: &AcmeArgs,
    directory_url: &str,
    store: &Store,
    stored: Option<&Certificate>,
) -> Result<Option<Certificate>, UnitctlError> {
    let account = open_account(args, directory_url, store)?;

    // One for other domains is no longer wanted, whatever its age.
    let stored = stored.filter(|stored| stored.is_for(&args.domains));
    if let Some(stored) = stored {
        if !args.force_renewal && !is_due(&account, stored) {
            println!("The certificate for {} is not due for renewal", args.domains.join(", "));
            return Ok(None);
        }
    }

    println!("Getting a certificate for {}", args.domains.join(", "));
    let bundle = issue(args, &account, store, stored)?;
    let certificate = Certificate::parse(bundle)
        .map_err(|error| acme_error(format!("the authority sent no usable certificate: {}", error)))?;
    // Stored before anything else is done with it, so it cannot get lost.
    store.save(&store.certificate, &certificate.bundle)?;
    Ok(Some(certificate))
}

fn open_account(args: &AcmeArgs, directory_url: &str, store: &Store) -> Result<Account, UnitctlError> {
    let fail = |error: AcmeProtocolError| acme_error(format!("ACME account at {}: {}", directory_url, error));
    let builder = Account::builder_with_http(Box::new(BlockingClient));

    match fs::read(&store.account) {
        Ok(json) => {
            let credentials = serde_json::from_slice(&json)
                .map_err(|error| acme_error(format!("cannot read {}: {}", store.account.display(), error)))?;
            block_on(builder.from_credentials(credentials)).map_err(fail)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let contact = args.email.as_ref().map(|email| format!("mailto:{}", email));
            let contact: Vec<&str> = contact.as_deref().into_iter().collect();
            let (account, credentials) = block_on(builder.create(
                &NewAccount {
                    contact: &contact,
                    terms_of_service_agreed: args.agree_tos,
                    only_return_existing: false,
                },
                directory_url.to_string(),
                None,
            ))
            .map_err(fail)?;
            let json = serde_json::to_vec(&credentials).map_err(|error| UnitctlError::SerializationError {
                message: error.to_string(),
            })?;
            store.save(&store.account, &json)?;
            println!("Created an account at {}", directory_url);
            Ok(account)
        }
        Err(error) => Err(io_error("read", &store.account, error)),
    }
}

/// Orders a certificate, answers the challenges and returns the chain with
/// the new key after it.
fn issue(
    args: &AcmeArgs,
    account: &Account,
    store: &Store,
    replaces: Option<&Certificate>,
) -> Result<Vec<u8>, UnitctlError> {
    let fail = |error: AcmeProtocolError| acme_error(format!("the authority refused the order: {}", error));
    // First, so that a busy port or a missing directory costs no order.
    let mut responder = Responder::new(args)?;
    let identifiers: Vec<Identifier> = args
        .domains
        .iter()
        .map(|domain| match domain.parse() {
            Ok(address) => Identifier::Ip(address),
            Err(_) => Identifier::Dns(domain.clone()),
        })
        .collect();
    let new_order = || {
        let order = NewOrder::new(&identifiers);
        match &args.profile {
            Some(profile) => order.profile(profile),
            None => order,
        }
    };

    // "replaces" lifts the rate limits of a renewal.  The order must not
    // depend on it: an authority without RFC 9773 does not take it, and one
    // refuses it for a certificate that was replaced already.
    let replaced = replaces.and_then(|stored| CertificateIdentifier::try_from(&stored.leaf).ok());
    let new = || match replaced.map(|id| block_on(account.new_order(&new_order().replaces(id)))) {
        Some(Ok(order)) => Ok(order),
        Some(Err(_)) | None => block_on(account.new_order(&new_order())).map_err(fail),
    };
    let mut order = if args.dns_manual {
        // Kept, so that a run that was interrupted while the records spread
        // is taken up with the same records.
        match load_order(args, account, store) {
            Some(order) => order,
            None => {
                let order = new()?;
                store.save(&store.order, describe_order(args, order.url()).to_string().as_bytes())?;
                order
            }
        }
    } else {
        new()?
    };

    answer_challenges(&mut order, &mut responder)?;
    // Past this point the order is used up, whatever comes of it.
    let _ = fs::remove_file(&store.order);
    let checked = wait_for(&mut order, |status| {
        !matches!(status, OrderStatus::Pending | OrderStatus::Processing)
    });
    drop(responder);
    if checked? == OrderStatus::Invalid {
        return Err(acme_error(explain_failure(&mut order, args)));
    }

    let key = block_on(order.finalize()).map_err(fail)?;
    wait_for(&mut order, |status| status != OrderStatus::Processing)?;
    let chain = block_on(order.certificate())
        .map_err(fail)?
        .ok_or_else(|| acme_error("the authority did not send the certificate"))?;
    Ok(format!("{}\n{}", chain.trim_end(), key).into_bytes())
}

/// What a stored order has to match to be taken up again.
fn describe_order(args: &AcmeArgs, url: &str) -> serde_json::Value {
    serde_json::json!({ "url": url, "domains": args.domains, "profile": args.profile })
}

/// The order of an interrupted run, if it is for the same certificate and
/// still open.
fn load_order(args: &AcmeArgs, account: &Account, store: &Store) -> Option<Order> {
    let stored: serde_json::Value = serde_json::from_slice(&fs::read(&store.order).ok()?).ok()?;
    let url = stored.get("url")?.as_str()?;
    if stored != describe_order(args, url) {
        return None;
    }
    let mut order = block_on(account.order(url.to_string())).ok()?;
    matches!(order.state().status, OrderStatus::Pending | OrderStatus::Ready).then_some(order)
}

/// Publishes the answers to the challenges of all domains, then tells the
/// authority to look.  All come first: a domain and its wildcard have two
/// answers under one DNS name, and --dns-manual asks for them in one go.
fn answer_challenges(order: &mut Order, responder: &mut Responder) -> Result<(), UnitctlError> {
    let fail = |error: AcmeProtocolError| acme_error(format!("cannot answer the authority: {}", error));
    let (kind, medium) = match responder.is_dns() {
        true => (ChallengeType::Dns01, "DNS"),
        false => (ChallengeType::Http01, "HTTP"),
    };

    let mut published = false;
    let mut authorizations = order.authorizations();
    while let Some(authorization) = block_on(authorizations.next()) {
        let mut authorization = authorization.map_err(fail)?;
        // The authority remembers a domain it has checked for some days.
        if authorization.status == AuthorizationStatus::Valid {
            continue;
        }
        let domain = authorization.identifier().identifier.authorized(false).to_string();
        let Some(challenge) = authorization.challenge(kind.clone()) else {
            return Err(acme_error(format!(
                "the authority offers no check over {} for {}",
                medium, domain
            )));
        };
        let answer = challenge.key_authorization();
        if responder.is_dns() {
            // It goes to a program and to the terminal.
            let domain = parse_domain(&domain)
                .map_err(|_| acme_error("the authority asks for a domain with an invalid name"))?;
            responder.publish(&format!("_acme-challenge.{}.", domain), &answer.dns_value())?;
        } else {
            responder.publish(&challenge.token, answer.as_str())?;
        }
        published = true;
    }
    if !published {
        return Ok(());
    }
    responder.wait_until_visible()?;

    let mut authorizations = order.authorizations();
    while let Some(authorization) = block_on(authorizations.next()) {
        let mut authorization = authorization.map_err(fail)?;
        if authorization.status == AuthorizationStatus::Valid {
            continue;
        }
        if let Some(mut challenge) = authorization.challenge(kind.clone()) {
            block_on(challenge.set_ready()).map_err(fail)?;
        }
    }
    Ok(())
}

/// Asks for the order until its status is one that `done` takes.
fn wait_for(order: &mut Order, done: impl Fn(OrderStatus) -> bool) -> Result<OrderStatus, UnitctlError> {
    let deadline = Instant::now() + ORDER_TIMEOUT;
    // The first look comes soon: a check takes a second or two.
    let mut pause = Duration::from_millis(500);
    loop {
        let status = block_on(order.refresh())
            .map_err(|error| acme_error(format!("cannot read the order: {}", error)))?
            .status;
        if done(status) {
            return Ok(status);
        }
        if Instant::now() + pause > deadline {
            return Err(acme_error(format!(
                "the authority did not finish the order within {} seconds",
                ORDER_TIMEOUT.as_secs()
            )));
        }
        thread::sleep(pause);
        pause = ORDER_INTERVAL;
    }
}

/// Says which domain failed its check and why, in the authority's words.
fn explain_failure(order: &mut Order, args: &AcmeArgs) -> String {
    let mut message = "the authority could not check the domains:".to_string();
    let mut authorizations = order.authorizations();
    while let Some(Ok(mut authorization)) = block_on(authorizations.next()) {
        if block_on(authorization.refresh()).is_err() {
            continue;
        }
        for challenge in &authorization.challenges {
            if let Some(error) = &challenge.error {
                message.push_str(&format!("\n  {}: {}", authorization.identifier(), error));
            }
        }
    }
    message.push_str(&match &args.webroot {
        _ if args.dns_manual => "\nThe name servers of the domain must answer with the TXT records before you \
                                 press Enter. The next run asks for new ones"
            .to_string(),
        _ if args.dns_hook.is_some() => "\nThe program of --dns-hook must return only when the name servers of \
                                         the domain answer with the TXT record"
            .to_string(),
        Some(webroot) => format!(
            "\nunitd must serve this directory on port 80, for example with the first route:\n  \
             {{\"match\": {{\"uri\": \"{}*\"}}, \"action\": {{\"share\": \"{}$uri\"}}}}\n\
             The user of the router process must be able to read it",
            CHALLENGE_PATH,
            // unitd takes a relative path from its own directory.
            webroot.canonicalize().unwrap_or_else(|_| webroot.clone()).display()
        ),
        None => "\nPort 80 of each domain must lead to this machine".to_string(),
    });
    message
}

/// Runs a future that never waits, as those of instant-acme with
/// BlockingClient.
fn block_on<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => unreachable!("the HTTP client blocks, so nothing is left to wait for"),
    }
}

/// The HTTP client instant-acme sends its requests with: the one that talks
/// to the control API, on a new connection each time.
struct BlockingClient;

impl HttpClient for BlockingClient {
    fn request(
        &self,
        request: http::Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, AcmeProtocolError>> + Send>> {
        Box::pin(async move {
            let (parts, body) = request.into_parts();
            let Ok(body) = body.collect().await.map(|body| body.to_bytes());
            let host = parts.uri.host().unwrap_or_default().to_string();
            send(&parts, &body).map_err(|error| {
                AcmeProtocolError::Other(Box::new(io::Error::new(error.kind(), format!("{}: {}", host, error))))
            })
        })
    }
}

fn send(request: &http::request::Parts, body: &[u8]) -> io::Result<BytesResponse> {
    let invalid = |error: String| io::Error::new(io::ErrorKind::InvalidData, error);
    let uri = &request.uri;
    // The URLs come from the authority.  They must not lead to a plain
    // connection.
    if uri.scheme_str() != Some("https") {
        return Err(invalid(format!("{} is not an https URL", uri)));
    }
    let authority = uri.authority().ok_or_else(|| invalid(format!("{} has no host", uri)))?;
    // transport::connect() takes port 80 when a control address has none.
    let address = http::Uri::builder()
        .scheme("https")
        .authority(format!("{}:{}", authority.host(), authority.port_u16().unwrap_or(443)))
        .path_and_query("/")
        .build()
        .map_err(|error| invalid(error.to_string()))?;

    let method = request.method.as_str();
    let headers: Vec<(&str, &str)> = request
        .headers
        .iter()
        .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
        .collect();
    let mut connection = transport::connect(&ControlSocket::TcpSocket(address), Some(ACME_TIMEOUT))?;
    http1::write_request(
        &mut connection,
        &http1::Request {
            method,
            target: uri.path_and_query().map_or("/", |target| target.as_str()),
            host: authority.as_str(),
            headers: &headers,
            body,
        },
    )?;
    let answer = http1::read_response(connection, method)?;

    let mut response = http::Response::builder().status(answer.status);
    for (name, value) in &answer.headers {
        response = response.header(name, value);
    }
    let (parts, ()) = response
        .body(())
        .map_err(|error| invalid(error.to_string()))?
        .into_parts();
    let length = answer.content_length().unwrap_or_default();
    let body = answer.into_body_bytes(usize::try_from(length).unwrap_or_default())?;
    Ok(BytesResponse {
        parts,
        body: Box::new(Bytes::from(body)),
    })
}

// ---- The answers to the challenges ----

/// Publishes the answers, and takes them back when dropped.
enum Responder {
    Webroot {
        directory: PathBuf,
        files: Vec<PathBuf>,
    },
    Standalone(Standalone),
    /// Runs a program for each TXT record, a name and a value.
    DnsHook {
        program: PathBuf,
        records: Vec<(String, String)>,
    },
    /// Has the person at the terminal make the TXT records.
    DnsManual {
        records: Vec<(String, String)>,
    },
}

impl Responder {
    fn new(args: &AcmeArgs) -> Result<Self, UnitctlError> {
        if let Some(program) = &args.dns_hook {
            return Ok(Responder::DnsHook {
                program: program.clone(),
                records: vec![],
            });
        }
        if args.dns_manual {
            if !io::stdin().is_terminal() {
                return Err(acme_error(
                    "--dns-manual needs a terminal: a person has to make the DNS records. \
                     Use --dns-hook to renew without one",
                ));
            }
            return Ok(Responder::DnsManual { records: vec![] });
        }
        if let Some(address) = args.standalone {
            return Standalone::start(address).map(Responder::Standalone);
        }
        let webroot = args.webroot.as_deref().unwrap_or(Path::new("."));

        // The router reads the files as another user, whatever the umask of
        // this one.  Only directories made here get their mode set.
        let mut directory = webroot.to_path_buf();
        for part in CHALLENGE_PATH.split('/').filter(|part| !part.is_empty()) {
            directory.push(part);
            match fs::create_dir(&directory) {
                Ok(()) => fs::set_permissions(&directory, Permissions::from_mode(0o755)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                Err(error) => Err(error),
            }
            .map_err(|error| io_error("create", &directory, error))?;
        }
        Ok(Responder::Webroot {
            directory,
            files: vec![],
        })
    }

    fn is_dns(&self) -> bool {
        matches!(self, Responder::DnsHook { .. } | Responder::DnsManual { .. })
    }

    /// `name` is the token of an HTTP challenge, or the DNS name of a TXT
    /// record.
    fn publish(&mut self, name: &str, answer: &str) -> Result<(), UnitctlError> {
        // The token names a file, and it comes from the other side.
        if !self.is_dns() && !is_token(name) {
            return Err(acme_error("the authority sent an invalid token"));
        }
        match self {
            Responder::Webroot { directory, files } => {
                let path = directory.join(name);
                fs::write(&path, answer)
                    .and_then(|()| fs::set_permissions(&path, Permissions::from_mode(0o644)))
                    .map_err(|error| io_error("write", &path, error))?;
                files.push(path);
            }
            Responder::Standalone(server) => {
                lock(&server.shared.answers).insert(name.to_string(), answer.to_string());
            }
            Responder::DnsHook { program, records } => {
                // Noted first: a program that fails half way is asked to
                // clean up as well.
                records.push((name.to_string(), answer.to_string()));
                run_dns_hook(program, "present", name, answer)?;
            }
            Responder::DnsManual { records } => records.push((name.to_string(), answer.to_string())),
        }
        Ok(())
    }

    /// Returns when the authority can look.  Only a person takes time here:
    /// the other ways are done when publish() returns.
    fn wait_until_visible(&self) -> Result<(), UnitctlError> {
        let Responder::DnsManual { records } = self else {
            return Ok(());
        };
        println!("\nAdd to the DNS, and keep all of them when a name comes twice:\n");
        for (name, value) in records {
            println!("  {} TXT \"{}\"", name, value);
        }
        println!("\nTo see whether they are there:\n");
        let mut names: Vec<&str> = records.iter().map(|(name, _)| name.as_str()).collect();
        names.dedup();
        for name in names {
            println!("  dig +short TXT {}", name);
        }
        print!(
            "\nPress Enter when they are, or Ctrl-C to go on later: the same command then \
             asks for the same records. "
        );
        let _ = io::stdout().flush();
        match io::stdin().lock().read_line(&mut String::new()) {
            Ok(0) => Err(acme_error("the input ended before Enter")),
            Ok(_) => Ok(()),
            Err(error) => Err(acme_error(format!("cannot read the terminal: {}", error))),
        }
    }
}

/// Runs PROGRAM present|cleanup NAME VALUE, the way the "exec" provider of
/// lego does, so that a script for it works here.
fn run_dns_hook(program: &Path, action: &str, name: &str, value: &str) -> Result<(), UnitctlError> {
    let status = Command::new(program)
        .args([action, name, value])
        .stdin(Stdio::null())
        .status()
        .map_err(|error| io_error("run", program, error))?;
    if !status.success() {
        return Err(acme_error(format!(
            "{} {} {} failed: {}",
            program.display(),
            action,
            name,
            status
        )));
    }
    Ok(())
}

impl Drop for Responder {
    fn drop(&mut self) {
        match self {
            Responder::Webroot { files, .. } => {
                for file in files {
                    let _ = fs::remove_file(file);
                }
            }
            Responder::DnsHook { program, records } => {
                for (name, value) in records {
                    if let Err(error) = run_dns_hook(program, "cleanup", name, value) {
                        eprintln!("{}", error);
                    }
                }
            }
            // The server stops by itself, and a person removes the records.
            Responder::Standalone(_) | Responder::DnsManual { .. } => {}
        }
    }
}

/// RFC 8555, section 8.3: a token has only base64url characters.
fn is_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 200
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An HTTP server that knows the answers and nothing else.
struct Standalone {
    shared: Arc<Shared>,
    thread: Option<thread::JoinHandle<()>>,
    #[cfg(test)]
    address: SocketAddr,
}

#[derive(Default)]
struct Shared {
    answers: Mutex<HashMap<String, String>>,
    stop: AtomicBool,
    connections: AtomicUsize,
}

impl Standalone {
    /// Connections served at once.
    const MAX_CONNECTIONS: usize = 32;
    const TIMEOUT: Duration = Duration::from_secs(5);
    const MAX_HEAD: usize = 8 * 1024;

    fn start(address: SocketAddr) -> Result<Self, UnitctlError> {
        let listener = TcpListener::bind(address)
            .or_else(|error| match error.kind() {
                // "[::]", the default, on a machine without IPv6.
                io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied => Err(error),
                _ if address.ip().is_unspecified() => TcpListener::bind((Ipv4Addr::UNSPECIFIED, address.port())),
                _ => Err(error),
            })
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .map_err(|error| {
                let hint = match error.kind() {
                    io::ErrorKind::AddrInUse => ". If unitd listens there, use --webroot",
                    _ => "",
                };
                acme_error(format!("cannot listen on {}: {}{}", address, error, hint))
            })?;

        #[cfg(test)]
        let address = listener.local_addr().expect("address");
        let shared = Arc::new(Shared::default());
        let server = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            while !server.stop.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    // No connection yet.
                    thread::sleep(Duration::from_millis(50));
                    continue;
                };
                if server.connections.fetch_add(1, Ordering::Relaxed) >= Self::MAX_CONNECTIONS {
                    server.connections.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let server = Arc::clone(&server);
                thread::spawn(move || {
                    let _ = Self::serve(stream, &server);
                    server.connections.fetch_sub(1, Ordering::Relaxed);
                });
            }
        });
        Ok(Standalone {
            shared,
            thread: Some(thread),
            #[cfg(test)]
            address,
        })
    }

    fn serve(mut stream: TcpStream, shared: &Shared) -> io::Result<()> {
        // macOS hands the mode of the listener on to its connections.
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Self::TIMEOUT))?;
        stream.set_write_timeout(Some(Self::TIMEOUT))?;

        let started = Instant::now();
        let mut head = Vec::new();
        let mut chunk = [0u8; 1024];
        while !head.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut chunk)?;
            if read == 0 || head.len() + read > Self::MAX_HEAD || started.elapsed() > Self::TIMEOUT {
                return Ok(());
            }
            head.extend_from_slice(&chunk[..read]);
        }

        let answer = std::str::from_utf8(&head)
            .ok()
            .and_then(|head| head.split(' ').nth(1))
            .and_then(|target| target.strip_prefix(CHALLENGE_PATH))
            .and_then(|token| lock(&shared.answers).get(token).cloned());
        let (status, body) = match &answer {
            Some(answer) => ("200 OK", answer.as_str()),
            None => ("404 Not Found", ""),
        };
        write!(
            stream,
            "HTTP/1.1 {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            status,
            body.len(),
            body
        )
    }
}

impl Drop for Standalone {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// ---- Arguments ----

/// A domain name in lower case, with "*." in front for a wildcard, or an IP address in its usual form.
pub(crate) fn parse_domain(value: &str) -> Result<String, String> {
    if let Ok(address) = value.parse::<IpAddr>() {
        return Ok(address.to_string());
    }
    let base = value.strip_prefix("*.").unwrap_or(value);
    let is_label = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    };
    if value.len() > 253 || !base.split('.').all(is_label) {
        return Err("not a domain name; write an international one in its xn-- form".to_string());
    }
    Ok(value.to_ascii_lowercase())
}

/// A name that unitd takes for a certificate and that is safe as a file name.
pub(crate) fn parse_certificate_name(value: &str) -> Result<String, String> {
    if value.is_empty() || value.len() > 200 || value.starts_with('.') {
        return Err("a certificate name has 1 to 200 bytes and does not start with a dot".to_string());
    }
    if value.contains('/') || value.chars().any(char::is_control) {
        return Err("a certificate name has no slash and no control character".to_string());
    }
    Ok(value.to_string())
}

pub(crate) fn parse_directory_url(value: &str) -> Result<String, String> {
    let uri: http::Uri = value
        .parse()
        .map_err(|error: http::uri::InvalidUri| error.to_string())?;
    if uri.scheme_str() != Some("https") || uri.host().is_none() {
        return Err("an ACME directory is an https URL".to_string());
    }
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unitctl::Commands;
    use clap::Parser;

    const DAY: i64 = 86400;

    fn args(more: &[&str]) -> Result<AcmeArgs, clap::Error> {
        let cli = UnitCtl::try_parse_from(["unitctl", "acme"].iter().chain(more))?;
        match cli.command {
            Commands::Acme(args) => Ok(args),
            other => panic!("parsed as {:?}", other),
        }
    }

    fn bundle(names: &[&str]) -> Vec<u8> {
        let key = rcgen::KeyPair::generate().unwrap();
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let mut params = rcgen::CertificateParams::new(names).unwrap();
        params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        params.not_after = rcgen::date_time_ymd(2026, 4, 1);
        let certificate = params.self_signed(&key).unwrap();
        format!("{}{}", certificate.pem(), key.serialize_pem()).into_bytes()
    }

    #[test]
    fn the_command_line_needs_the_terms_and_one_way_to_answer() {
        assert!(args(&["-d", "example.org", "--agree-tos", "--webroot", "/srv"]).is_ok());
        assert!(args(&["-d", "example.org", "--webroot", "/srv"]).is_err());
        assert!(args(&["-d", "example.org", "--agree-tos"]).is_err());
        assert!(args(&["-d", "example.org", "--agree-tos", "--webroot", "/srv", "--standalone"]).is_err());
        assert!(args(&["--agree-tos", "--standalone"]).is_err());

        let standalone = |flag: &str| args(&["-d", "a.org", "--agree-tos", flag]).unwrap().standalone;
        assert_eq!(standalone("--standalone").unwrap().to_string(), "[::]:80");
        assert_eq!(
            standalone("--standalone=127.0.0.1:5002").unwrap().to_string(),
            "127.0.0.1:5002"
        );
    }

    #[test]
    fn a_domain_is_checked_before_it_becomes_a_file_name() {
        assert_eq!(parse_domain("Example.ORG").unwrap(), "example.org");
        assert_eq!(parse_domain("2001:DB8:0:0::1").unwrap(), "2001:db8::1");
        for bad in [
            "",
            "*",
            "*.",
            "*.*.org",
            "a.*.org",
            "*.192.0.2.1/",
            "../etc",
            "a..b",
            "-a.org",
            ".org",
            "a b.org",
            "é.org",
        ] {
            assert!(parse_domain(bad).is_err(), "{:?}", bad);
        }
        for bad in ["", ".hidden", "a/b", "a\nb"] {
            assert!(parse_certificate_name(bad).is_err(), "{:?}", bad);
        }
        assert!(parse_directory_url("http://example.org/dir").is_err());
        assert!(parse_directory_url("https://example.org/dir").is_ok());
    }

    #[test]
    fn a_wildcard_needs_dns_and_an_address_needs_http() {
        let parse = |domain: &str, way: &str| args(&["-d", domain, "--agree-tos", way]).unwrap();
        assert!(check_args(&parse("*.example.org", "--standalone")).is_err());
        assert!(check_args(&parse("*.example.org", "--dns-manual")).is_ok());
        assert!(check_args(&parse("*.example.org", "--dns-hook=/bin/true")).is_ok());
        assert!(check_args(&parse("192.0.2.1", "--dns-manual")).is_err());
        assert!(check_args(&parse("192.0.2.1", "--standalone")).is_ok());

        assert!(check_args(&parse("a.org", "--webroot=/no/such/directory")).is_err());

        // Not the name of the certificate for example.org itself.
        let name = certificate_name(&parse("*.Example.org", "--dns-manual"));
        assert_eq!(name, "_.example.org");
        assert!(parse_certificate_name(&name).is_ok());

        // Nobody is there to make the records.
        assert!(args(&["-d", "a.org", "--agree-tos", "--dns-manual", "--watch"]).is_err());
        assert!(args(&["-d", "a.org", "--agree-tos", "--dns-manual", "--standalone"]).is_err());
    }

    #[test]
    fn the_dns_hook_gets_the_arguments_of_lego_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let hook = dir.path().join("hook");
        // Fails on the second record.
        let script = "#!/bin/sh\necho \"$@\" >> \"$0.log\"\n[ \"$1 $3\" != \"present two\" ]\n";
        fs::write(&hook, script).unwrap();
        fs::set_permissions(&hook, Permissions::from_mode(0o755)).unwrap();
        let flag = format!("--dns-hook={}", hook.display());
        let args = args(&["-d", "a.org", "--agree-tos", &flag]).unwrap();

        let mut responder = Responder::new(&args).unwrap();
        responder.publish("_acme-challenge.a.org.", "one").unwrap();
        let error = responder.publish("_acme-challenge.a.org.", "two").unwrap_err();
        assert!(error.to_string().contains("exit status: 1"), "{}", error);
        drop(responder);
        assert_eq!(
            fs::read_to_string(dir.path().join("hook.log")).unwrap(),
            "present _acme-challenge.a.org. one\npresent _acme-challenge.a.org. two\n\
             cleanup _acme-challenge.a.org. one\ncleanup _acme-challenge.a.org. two\n"
        );
    }

    #[test]
    fn a_certificate_is_due_with_a_third_of_its_life_left() {
        assert!(!is_due_by_age(59 * DAY, 0, 90 * DAY));
        assert!(is_due_by_age(60 * DAY, 0, 90 * DAY));
        // A short-lived one at half.
        assert!(!is_due_by_age(2 * DAY, 0, 6 * DAY));
        assert!(is_due_by_age(3 * DAY, 0, 6 * DAY));
        assert!(is_due_by_age(100 * DAY, 0, 90 * DAY));
    }

    #[test]
    fn the_window_of_the_authority_is_spread_over() {
        assert!(!is_due_by_window(99, 100, 200, 0.0));
        assert!(is_due_by_window(100, 100, 200, 0.0));
        assert!(!is_due_by_window(149, 100, 200, 0.5));
        assert!(is_due_by_window(150, 100, 200, 0.5));
        // A window in the past asks for a renewal now.
        assert!(is_due_by_window(300, 100, 200, 1.0));
        assert!(is_due_by_window(200, 200, 100, 1.0));
    }

    #[test]
    fn a_stored_certificate_is_for_exactly_its_domains() {
        let stored = Certificate::parse(bundle(&["a.org", "b.org", "192.0.2.1"])).unwrap();
        let is_for = |names: &[&str]| stored.is_for(&names.iter().map(|name| name.to_string()).collect::<Vec<_>>());
        assert!(is_for(&["192.0.2.1", "b.org", "a.org"]));
        assert!(!is_for(&["a.org", "b.org"]));
        assert!(!is_for(&["a.org", "b.org", "192.0.2.1", "c.org"]));
        assert_eq!(stored.not_after - stored.not_before, 90 * DAY);
        assert!(Certificate::parse(b"no certificate".to_vec()).is_err());
    }

    #[test]
    fn the_store_keeps_authorities_apart_and_keys_private() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let store = Store::open(&state, "https://ca.example/dir", "a.org").unwrap();
        assert!(store.load().unwrap().is_none());
        store.save(&store.certificate, &bundle(&["a.org"])).unwrap();
        assert_eq!(store.load().unwrap().unwrap().names, ["a.org"]);

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.certificate), 0o600);
        assert_eq!(mode(&state), 0o700);

        let other = Store::open(&state, "https://staging.example/dir", "a.org").unwrap();
        assert!(other.load().unwrap().is_none());
    }

    #[test]
    fn a_listener_with_another_certificate_is_left_alone() {
        let listeners = serde_json::json!({
            "*:80": {"pass": "routes"},
            "*:443": {"pass": "routes", "tls": {"certificate": "a.org"}},
            "*:444": {"pass": "routes", "tls": {"certificate": ["x", "a.org"]}},
            "*:445": {"pass": "routes", "tls": {"session": {}}},
        });
        let plan = |listener: &str, name: &str| plan_listener(listeners.as_object().unwrap(), listener, name);
        assert_eq!(plan("*:80", "a.org"), Ok(TlsChange::SetTls));
        assert_eq!(plan("*:443", "a.org"), Ok(TlsChange::Nothing));
        assert_eq!(plan("*:444", "a.org"), Ok(TlsChange::Nothing));
        assert_eq!(plan("*:445", "a.org"), Ok(TlsChange::SetCertificate));
        assert!(plan("*:443", "b.org").unwrap_err().contains("another certificate"));
        assert!(plan("*:8443", "a.org").unwrap_err().contains("*:80, *:443"));
    }

    #[test]
    fn the_webroot_gets_the_answer_and_loses_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let webroot = dir.path().to_str().unwrap();
        let args = args(&["-d", "a.org", "--agree-tos", "--webroot", webroot]).unwrap();
        let mut responder = Responder::new(&args).unwrap();
        for bad in ["", "../../x", "a/b", "a.b"] {
            assert!(responder.publish(bad, "x").is_err(), "{:?}", bad);
        }
        responder.publish("tok-en_1", "tok-en_1.thumb").unwrap();
        let file = dir.path().join(".well-known/acme-challenge/tok-en_1");
        assert_eq!(fs::read_to_string(&file).unwrap(), "tok-en_1.thumb");
        drop(responder);
        assert!(!file.exists());
    }

    #[test]
    fn standalone_answers_only_the_challenge() {
        let args = args(&["-d", "a.org", "--agree-tos", "--standalone=127.0.0.1:0"]).unwrap();
        let mut responder = Responder::new(&args).unwrap();
        responder.publish("token", "token.thumb").unwrap();
        let Responder::Standalone(server) = &responder else {
            panic!("not standalone")
        };
        let address = server.address;
        let get = |path: &str| {
            let mut stream = TcpStream::connect(address).unwrap();
            write!(stream, "GET {} HTTP/1.1\r\nHost: a.org\r\n\r\n", path).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        };
        let answer = get("/.well-known/acme-challenge/token");
        assert!(answer.starts_with("HTTP/1.1 200 "), "{}", answer);
        assert!(answer.ends_with("\r\n\r\ntoken.thumb"), "{}", answer);
        assert!(get("/.well-known/acme-challenge/other").starts_with("HTTP/1.1 404 "));
        assert!(get("/").starts_with("HTTP/1.1 404 "));
        drop(responder);
        assert!(TcpStream::connect(address).is_err());
    }
}
