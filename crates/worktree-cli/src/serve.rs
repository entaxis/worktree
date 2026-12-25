//! `worktree serve`: the listener for the typed orders of a program (`docs/orders.md`).
//!
//! This is transport alone. What an order may do is decided in [`OrderDesk`].

use crate::notes::{self, note};
use crate::{archive_root, emit_success};
use anyhow::Result;
use b10x_worktree::work::{Author, WorkSettings};
use b10x_worktree::{DeskSettings, OrderDesk, SystemClock, TreeBounds, WorktreeManager};
use b10x_worktree_domain::{
    CLI_PROTOCOL_VERSION, GitRevision, OrderAnswer, OrderMessage, OrderName, OrderRefusal,
    OrderVersion, Refusal,
};
use b10x_worktree_git::{OrderPrograms, ProcessGit, guard};
use b10x_worktree_state::{
    SqliteRegistry, config_path, load_config, registry_path, resolve_policy, state_home,
};
use clap::Args;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::client::verify_server_name;
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{NoServerSessionStorage, ParsedCertificate, WebPkiClientVerifier};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, RootCertStore, ServerConfig,
    ServerConnection, SignatureScheme, StreamOwned,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Error, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use webpki::EndEntityCert;

/// The version of the settings file.
const SETTINGS_VERSION: u32 = 1;
/// How long a caller has to show its certificate.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// How long a connection may bring no whole order while the service waits for one, or not take
/// its answer. The time an order takes counts for neither.
const SILENCE_LIMIT: Duration = Duration::from_secs(600);
/// The most callers connected at once, which have shown their certificate.
const CALLERS: usize = 16;
/// The most handshakes at once.
const HANDSHAKES: usize = 16;
/// The most connections at once, each with a thread: those of callers, those with a handshake, and
/// those that are about to end.
const CONNECTIONS: usize = 64;
/// The errors of a system or a process that has no free descriptor, `ENFILE` and `EMFILE`.
const NO_DESCRIPTOR: [i32; 2] = [23, 24];
/// How long the service waits for a free descriptor before it accepts again.
const DESCRIPTOR_PAUSE: Duration = Duration::from_secs(1);

type Desk = OrderDesk<ProcessGit, SqliteRegistry, SystemClock>;

#[derive(Debug, Args)]
pub(crate) struct ServeArgs {
    /// Settings of the service: address, repository, limits and certificate files.
    #[arg(long)]
    settings: PathBuf,
}

#[derive(Debug, Args)]
pub(crate) struct OrderGitArgs {
    /// Process id of the service.
    service: u32,
    /// The Git command and its arguments.
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<OsString>,
}

/// Run one Git command of the service under its guard, and end with its exit code.
pub(crate) fn order_git(args: &OrderGitArgs) -> Result<()> {
    let code = guard(args.service, &args.command).map_err(anyhow::Error::new)?;
    std::process::exit(code)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u32,
    listen: SocketAddr,
    repository: PathBuf,
    base: String,
    trees: NonZeroUsize,
    filters: BTreeSet<String>,
    merge_drivers: BTreeSet<String>,
    git_seconds: NonZeroU64,
    tree_bytes: NonZeroU64,
    tree_path_bytes: NonZeroU64,
    author_name: String,
    author_email: String,
    keep_files: NonZeroU64,
    keep_bytes: NonZeroU64,
    commits: NonZeroUsize,
    show_file_bytes: NonZeroU64,
    show_bytes: NonZeroU64,
    #[serde(default = "files_bytes")]
    files_bytes: NonZeroU64,
    #[serde(default)]
    land: bool,
    certificate: PathBuf,
    key: PathBuf,
    client_ca: PathBuf,
    client_name: String,
}

/// What `files_bytes` is in a settings file without it.
fn files_bytes() -> NonZeroU64 {
    const { NonZeroU64::new(400_000).unwrap() }
}

#[derive(Serialize)]
struct ListeningPayload {
    listen: SocketAddr,
}

impl Settings {
    fn read(path: &Path) -> Result<Self, Refusal> {
        let source = std::fs::read_to_string(path).map_err(|error| {
            Refusal::new(
                "settings-read-failed",
                format!("{}: {error}", path.display()),
            )
        })?;
        let settings: Self = toml::from_str(&source)
            .map_err(|error| Refusal::new("settings-invalid", error.to_string()))?;
        if settings.version != SETTINGS_VERSION {
            return Err(Refusal::new(
                "settings-version-not-supported",
                format!("settings version {} is not supported", settings.version),
            ));
        }
        if !settings.listen.ip().is_loopback() {
            return Err(Refusal::new(
                "listen-address-not-loopback",
                format!("{} is not a loopback address", settings.listen),
            ));
        }
        for path in [
            &settings.repository,
            &settings.certificate,
            &settings.key,
            &settings.client_ca,
        ] {
            if !path.is_absolute() {
                return Err(Refusal::new(
                    "settings-path-not-absolute",
                    path.display().to_string(),
                ));
            }
        }
        Ok(settings)
    }

    fn of_the_desk(&self) -> Result<DeskSettings, Refusal> {
        Ok(DeskSettings {
            base: GitRevision::new(self.base.clone())?,
            trees: self.trees,
            tree: TreeBounds {
                bytes: self.tree_bytes,
                path_bytes: self.tree_path_bytes,
            },
            work: WorkSettings {
                author: Author::new(self.author_name.clone(), self.author_email.clone())?,
                keep_files: self.keep_files,
                keep_bytes: self.keep_bytes,
                commits: self.commits,
                show_file_bytes: self.show_file_bytes,
                show_bytes: self.show_bytes,
                files_bytes: self.files_bytes,
            },
            land: self.land,
        })
    }

    /// TLS 1.3 with the service's certificate, for callers with the certificate of this right.
    fn tls(&self) -> Result<ServerConfig, Refusal> {
        let invalid = |what: &str, error: &dyn std::fmt::Display| {
            Refusal::new("certificate-settings-invalid", format!("{what}: {error}"))
        };
        let read = |path: &Path| -> Result<Vec<CertificateDer<'static>>, Refusal> {
            let failed = |error| invalid(&path.display().to_string(), &error);
            CertificateDer::pem_file_iter(path)
                .map_err(failed)?
                .collect::<Result<_, _>>()
                .map_err(failed)
        };
        let provider = Arc::new(provider());
        let mut roots = RootCertStore::empty();
        for authority in read(&self.client_ca)? {
            roots
                .add(authority)
                .map_err(|error| invalid("client_ca", &error))?;
        }
        let verifier = RightVerifier::new(roots, &provider, &self.client_name)
            .map_err(|error| invalid("client_ca, client_name", &error))?;
        let key = read_key(&self.key)?;
        let mut tls = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|error| invalid("TLS 1.3", &error))?
            .with_client_cert_verifier(Arc::new(verifier))
            .with_single_cert(read(&self.certificate)?, key)
            .map_err(|error| invalid("certificate, key", &error))?;
        // A resumed session would not show the certificate again.
        tls.session_storage = Arc::new(NoServerSessionStorage {});
        tls.send_tls13_tickets = 0;
        Ok(tls)
    }
}

/// The service's key, from a regular file that others may neither read nor write. The file is not
/// read otherwise. Its owner is not checked.
fn read_key(path: &Path) -> Result<PrivateKeyDer<'static>, Refusal> {
    let invalid = |error: &dyn std::fmt::Display| {
        Refusal::new(
            "certificate-settings-invalid",
            format!("key: {}: {error}", path.display()),
        )
    };
    let closed = |file: &Metadata| {
        if !file.is_file() {
            return Err(invalid(&"is no regular file"));
        }
        #[cfg(unix)]
        {
            let mode = std::os::unix::fs::PermissionsExt::mode(&file.permissions()) & 0o7777;
            if mode & 0o006 != 0 {
                return Err(Refusal::new(
                    "key-exposed",
                    format!(
                        "key: {} has mode {mode:04o}; others must not be able to read or write it",
                        path.display()
                    ),
                ));
            }
        }
        Ok(())
    };
    // The first look keeps the open from waiting at a pipe, the second is of what was opened.
    closed(&std::fs::metadata(path).map_err(|error| invalid(&error))?)?;
    let mut file = File::open(path).map_err(|error| invalid(&error))?;
    closed(&file.metadata().map_err(|error| invalid(&error))?)?;
    PrivateKeyDer::from_pem_reader(&mut file).map_err(|error| invalid(&error))
}

/// The cryptography of `ring`. It offers no post-quantum key exchange, which a connection that
/// never leaves the machine does not need.
#[expect(
    deprecated,
    reason = "the other provider brings a larger native library"
)]
fn provider() -> CryptoProvider {
    ring::default_provider()
}

/// Accepts a certificate the authorities signed for client authentication that carries exactly the
/// name of the right, and no connection without one.
#[derive(Debug)]
struct RightVerifier {
    authorities: Arc<dyn ClientCertVerifier>,
    name: ServerName<'static>,
}

impl RightVerifier {
    fn new(
        roots: RootCertStore,
        provider: &Arc<CryptoProvider>,
        name: &str,
    ) -> Result<Self, String> {
        let name = ServerName::try_from(name.to_owned()).map_err(|error| error.to_string())?;
        if !matches!(name, ServerName::DnsName(_)) {
            return Err("client_name is not a DNS name".into());
        }
        let authorities =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(provider))
                .build()
                .map_err(|error| error.to_string())?;
        Ok(Self { authorities, name })
    }
}

impl ClientCertVerifier for RightVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.authorities.root_hint_subjects()
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        let verified = self
            .authorities
            .verify_client_cert(end_entity, intermediates, now)?;
        verify_server_name(&ParsedCertificate::try_from(end_entity)?, &self.name)?;
        // That takes a wildcard for the name too, which would be one certificate for many rights.
        let certificate =
            EndEntityCert::try_from(end_entity).map_err(|_| CertificateError::BadEncoding)?;
        let right = self.name.to_str();
        if certificate
            .valid_dns_names()
            .any(|name| name.eq_ignore_ascii_case(&right))
        {
            Ok(verified)
        } else {
            Err(CertificateError::NotValidForName.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.authorities
            .verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.authorities
            .verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.authorities.supported_verify_schemes()
    }
}

/// Listen until the process ends, or until the listener fails for good. The adapter for orders
/// refuses a system it is not made for.
pub(crate) fn serve(args: &ServeArgs, json: bool) -> Result<()> {
    let settings = Settings::read(&args.settings).map_err(anyhow::Error::new)?;
    let tls = Arc::new(settings.tls().map_err(anyhow::Error::new)?);
    let state = state_home().map_err(anyhow::Error::new)?.join("worktree");
    // Held until the process has ended: orders go on while it writes its last lines.
    std::mem::forget(only_service(&state).map_err(anyhow::Error::new)?);
    let desk = desk(&settings, &state)?;
    notes::begin()?;
    let listener = TcpListener::bind(settings.listen)?;
    let listen = listener.local_addr()?;
    emit_success(
        json,
        CLI_PROTOCOL_VERSION,
        ListeningPayload { listen },
        || format!("listening on {listen}"),
    )?;
    let callers = Arc::new(AtomicUsize::new(0));
    accept(&listener, move |handshake| {
        converse(handshake, Arc::clone(&tls), &callers, &desk)
    })
}

/// Give each connection of `listener` a thread that does `conversation`, until the listener fails for
/// good.
fn accept<C>(listener: &TcpListener, conversation: C) -> Result<()>
where
    C: Fn(Handshake) -> std::io::Result<()> + Send + Sync + 'static,
{
    let conversation = Arc::new(conversation);
    let connections = Arc::new(AtomicUsize::new(0));
    let handshakes = Arc::new(Handshakes::default());
    let mut waiting = false;
    for socket in listener.incoming() {
        let socket = match socket {
            Ok(socket) => socket,
            // The callers stay in the system's queue until an order or a connection has ended.
            Err(error)
                if error
                    .raw_os_error()
                    .is_some_and(|code| NO_DESCRIPTOR.contains(&code)) =>
            {
                if !waiting {
                    note(format_args!("no connection can be accepted now: {error}"));
                }
                waiting = true;
                std::thread::sleep(DESCRIPTOR_PAUSE);
                continue;
            }
            // These two are of the one connection. Any other error would come again at once.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        waiting = false;
        // One connection more is closed here.
        let Some(connection) = Place::take(&connections, CONNECTIONS) else {
            continue;
        };
        let handshake = Handshake::begin(&handshakes, socket);
        let conversation = Arc::clone(&conversation);
        let thread = std::thread::Builder::new().spawn(move || {
            let _connection = connection;
            if let Err(error) = conversation(handshake) {
                note(format_args!("connection ended: {error}"));
            }
        });
        if let Err(error) = thread {
            note(format_args!("connection ended: no thread for it: {error}"));
        }
    }
    Ok(())
}

/// The lock that keeps a second service away from the registry, held while the file is open.
fn only_service(state: &Path) -> Result<File, Refusal> {
    let failed = |error: Error| Refusal::new("orders-lock-failed", error.to_string());
    std::fs::create_dir_all(state).map_err(failed)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("orders.lock"))
        .map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Refusal::new(
            "orders-already-served",
            "another `worktree serve` runs for this registry",
        )),
        Err(std::fs::TryLockError::Error(error)) => Err(failed(error)),
    }
}

fn desk(settings: &Settings, state: &Path) -> Result<Desk> {
    let registry = SqliteRegistry::open(&registry_path().map_err(anyhow::Error::new)?)
        .map_err(anyhow::Error::new)?;
    registry.prepare_orders().map_err(anyhow::Error::new)?;
    let config =
        load_config(&config_path().map_err(anyhow::Error::new)?).map_err(anyhow::Error::new)?;
    let policy = resolve_policy(&config, &settings.repository).map_err(anyhow::Error::new)?;
    let limit = Duration::from_secs(settings.git_seconds.get());
    let programs = OrderPrograms {
        filters: settings.filters.clone(),
        merge_drivers: settings.merge_drivers.clone(),
    };
    let locks = state.join("orders");
    let allowed = settings.of_the_desk().map_err(anyhow::Error::new)?;
    let git =
        ProcessGit::for_orders(locks, programs, limit, allowed.tree).map_err(anyhow::Error::new)?;
    let manager =
        WorktreeManager::new(git, registry, SystemClock).with_archive_root(archive_root()?);
    OrderDesk::new(
        manager,
        policy.clone(),
        &settings.repository,
        allowed,
        report,
    )
    .map_err(anyhow::Error::new)
}

/// Name the reason of a refusal to the operator; the caller gets the refusal's name alone.
fn report(id: &OrderName, refusal: OrderRefusal, reason: &Refusal) {
    note(format_args!(
        "{id}: {refusal:?}: {}: {}",
        reason.code, reason.message
    ));
}

/// The sockets of the handshakes that are not done, oldest first.
#[derive(Default)]
struct Handshakes(Mutex<VecDeque<Arc<TcpStream>>>);

impl Handshakes {
    fn sockets(&self) -> MutexGuard<'_, VecDeque<Arc<TcpStream>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take `socket` out, and say whether it was still there.
    fn remove(&self, socket: &Arc<TcpStream>) -> bool {
        let mut sockets = self.sockets();
        let place = sockets.iter().position(|other| Arc::ptr_eq(other, socket));
        place.and_then(|place| sockets.remove(place)).is_some()
    }
}

/// One of the places for a handshake, until it is dropped.
struct Handshake {
    among: Arc<Handshakes>,
    socket: Arc<TcpStream>,
}

impl Handshake {
    /// Give `socket` a place. When none is free, the oldest handshake that is not done gives way.
    fn begin(among: &Arc<Handshakes>, socket: TcpStream) -> Self {
        let socket = Arc::new(socket);
        let mut sockets = among.sockets();
        if sockets.len() >= HANDSHAKES
            && let Some(oldest) = sockets.pop_front()
        {
            // It fails when the caller has left already.
            let _ = oldest.shutdown(Shutdown::Both);
        }
        sockets.push_back(Arc::clone(&socket));
        drop(sockets);
        Self {
            among: Arc::clone(among),
            socket,
        }
    }

    /// End a handshake that is done, unless it gave way before.
    fn done(self) -> std::io::Result<()> {
        if self.among.remove(&self.socket) {
            Ok(())
        } else {
            Err(Error::other("the handshake gave way to a later one"))
        }
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        self.among.remove(&self.socket);
    }
}

/// One of a number of places, until it is dropped.
struct Place(Arc<AtomicUsize>);

impl Place {
    /// Take one of `most` places, of which `taken` are taken.
    fn take(taken: &Arc<AtomicUsize>, most: usize) -> Option<Self> {
        let place = Self(Arc::clone(taken));
        (taken.fetch_add(1, Ordering::SeqCst) < most).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A socket whose reads and writes end at a moment, however slowly octets come.
struct Timed {
    socket: Arc<TcpStream>,
    until: Instant,
}

impl Timed {
    fn left(&self) -> std::io::Result<Option<Duration>> {
        match self.until.checked_duration_since(Instant::now()) {
            Some(left) if !left.is_zero() => Ok(Some(left)),
            _ => Err(Error::new(ErrorKind::TimedOut, "no whole order in time")),
        }
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.socket.set_read_timeout(self.left()?)?;
        (&*self.socket).read(buffer)
    }
}

impl Write for Timed {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.socket.set_write_timeout(self.left()?)?;
        (&*self.socket).write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        (&*self.socket).flush()
    }
}

/// Answer the orders of one connection. Nothing is read as an order before the caller's
/// certificate was accepted.
fn converse(
    handshake: Handshake,
    tls: Arc<ServerConfig>,
    callers: &Arc<AtomicUsize>,
    desk: &Desk,
) -> std::io::Result<()> {
    let mut timed = Timed {
        socket: Arc::clone(&handshake.socket),
        until: Instant::now() + HANDSHAKE_LIMIT,
    };
    let mut session = ServerConnection::new(tls).map_err(Error::other)?;
    while session.is_handshaking() {
        session.complete_io(&mut timed)?;
    }
    handshake.done()?;
    let _place = Place::take(callers, CALLERS)
        .ok_or_else(|| Error::other("as many callers are connected as may be"))?;
    let mut stream = StreamOwned::new(session, timed);
    let mut received = Received::default();
    loop {
        stream.sock.until = Instant::now() + SILENCE_LIMIT;
        let (answer, last) = match next_line(&mut stream, &mut received)? {
            Line::Whole(line) => (answer(&line, desk), false),
            Line::TooLong => {
                let version = OrderVersion::of_line(&received.octets);
                (not_readable().in_version(version), true)
            }
            Line::End => return Ok(()),
        };
        stream.sock.until = Instant::now() + SILENCE_LIMIT;
        let mut line = serde_json::to_vec(&answer).map_err(Error::other)?;
        line.push(b'\n');
        stream.write_all(&line)?;
        stream.flush()?;
        if last {
            stream.conn.send_close_notify();
            return stream.flush();
        }
    }
}

/// What the caller sent next.
enum Line {
    /// One line without its line feed.
    Whole(Vec<u8>),
    /// More octets than a line may have.
    TooLong,
    /// The caller is done; a line it did not end is no order.
    End,
}

/// What the caller sent and was not answered to yet.
#[derive(Default)]
struct Received {
    octets: Vec<u8>,
    /// How many of them were searched for the end of the line, and do not hold it.
    searched: usize,
}

impl Received {
    /// Where the first line ends, once its end was received.
    fn end_of_line(&mut self) -> Option<usize> {
        let new = &self.octets[self.searched..];
        let end = new.iter().position(|octet| *octet == b'\n');
        let end = end.map(|end| self.searched + end);
        self.searched = end.unwrap_or(self.octets.len());
        end
    }
}

fn next_line(stream: &mut impl Read, received: &mut Received) -> std::io::Result<Line> {
    loop {
        let limit = OrderVersion::of_line(&received.octets).line_limit();
        if let Some(end) = received.end_of_line() {
            if end >= limit {
                return Ok(Line::TooLong);
            }
            let mut line: Vec<u8> = received.octets.drain(..=end).collect();
            received.searched = 0;
            line.pop();
            return Ok(Line::Whole(line));
        }
        if received.octets.len() >= limit {
            return Ok(Line::TooLong);
        }
        let mut octets = [0; 1024];
        match stream.read(&mut octets) {
            Ok(0) => return Ok(Line::End),
            Ok(read) => received.octets.extend_from_slice(&octets[..read]),
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(Line::End),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn not_readable() -> OrderAnswer {
    OrderAnswer::refused(None, None, OrderRefusal::OrderNotReadable)
}

fn answer(line: &[u8], desk: &Desk) -> OrderAnswer {
    let (version, order) = match serde_json::from_slice::<OrderMessage>(line) {
        Ok(message) => message.check(),
        Err(_) => OrderMessage::unreadable(serde_json::from_slice(line).ok()),
    };
    order
        .map_or_else(|refused| *refused, |order| desk.answer(order))
        .in_version(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn lines(input: &[u8]) -> Vec<String> {
        let mut input = input;
        let mut received = Received::default();
        let mut seen = Vec::new();
        loop {
            match next_line(&mut input, &mut received).unwrap() {
                Line::Whole(line) => seen.push(String::from_utf8(line).unwrap()),
                Line::TooLong => {
                    seen.push("too long".into());
                    return seen;
                }
                Line::End => return seen,
            }
        }
    }

    #[test]
    fn a_line_ends_with_a_line_feed_and_an_unfinished_one_is_no_order() {
        assert_eq!(lines(b"one\n\ntwo\nthr"), ["one", "", "two"]);
        let longest = "x".repeat(OrderVersion::One.line_limit() - 1);
        assert_eq!(lines(format!("{longest}\n").as_bytes()), [longest.as_str()]);
        assert_eq!(lines(format!("{longest}x\n").as_bytes()), ["too long"]);
        assert_eq!(lines("y".repeat(9000).as_bytes()), ["too long"]);
        let start = r#"{"version":2,"#;
        let longest = "x".repeat(OrderVersion::Two.line_limit() - 1 - start.len());
        let two = format!("{start}{longest}");
        assert_eq!(lines(format!("{two}\n").as_bytes()), [two.as_str()]);
        assert_eq!(lines(format!("{two}x\n").as_bytes()), ["too long"]);
        // Each line has the length of its own version.
        let mixed = format!("{two}\n{}\n", &two[1..]);
        assert_eq!(lines(mixed.as_bytes()), [two.as_str(), "too long"]);
    }

    /// What was searched for the end of a line is not looked at again, however slowly it comes.
    #[test]
    fn the_end_of_a_line_is_searched_in_what_is_new() {
        let mut received = Received::default();
        received.octets.extend(b"one");
        assert_eq!(received.end_of_line(), None);
        // A line feed that comes nowhere but in a place that was searched shows a second look.
        received.octets[1] = b'\n';
        assert_eq!(received.end_of_line(), None);
        received.octets.extend(b"two\nthree\n");
        assert_eq!(received.end_of_line(), Some(6));
        // The next line is searched from its start.
        let mut rest: &[u8] = b"";
        for line in [&b"o\netwo"[..], b"three"] {
            let read = next_line(&mut rest, &mut received).unwrap();
            assert!(matches!(read, Line::Whole(whole) if whole == line));
        }
    }

    /// Each conversation here holds its place until the test lets it end.
    #[test]
    fn sixty_four_connections_are_open_at_once() {
        const PATIENCE: Duration = Duration::from_secs(60);
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (begun, conversations) = channel();
        std::thread::spawn(move || {
            accept(&listener, move |_handshake| {
                let (end, ended) = channel::<()>();
                begun.send(end).map_err(Error::other)?;
                ended.recv().map_err(Error::other)
            })
        });
        let connect = || {
            let socket = TcpStream::connect(address).unwrap();
            socket.set_read_timeout(Some(PATIENCE)).unwrap();
            socket
        };
        let (mut open, mut ends) = (Vec::new(), Vec::new());
        for _ in 0..CONNECTIONS {
            open.push(connect());
            ends.push(conversations.recv_timeout(PATIENCE).unwrap());
        }
        for _ in 0..3 {
            assert_eq!(connect().read(&mut [0; 1]).unwrap(), 0, "one more");
        }
        assert!(conversations.try_recv().is_err());

        // The last one was not displaced: its end is seen when its conversation has ended.
        ends.pop().unwrap().send(()).unwrap();
        let mut last = open.pop().unwrap();
        assert_eq!(last.read(&mut [0; 1]).unwrap(), 0);
        let until = Instant::now() + PATIENCE;
        loop {
            let next = connect();
            if let Ok(end) = conversations.recv_timeout(Duration::from_millis(100)) {
                drop((next, end));
                return;
            }
            assert!(Instant::now() < until, "its place is not free");
        }
    }
}

/// How a process that serves ends, seen from the one that started it.
#[cfg(all(test, target_os = "linux"))]
mod ends {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command};

    /// Names the way in which a child of the next test ends.
    const END: &str = "WORKTREE_TEST_END";
    /// Names the seconds it has for its last lines, when they are not those of the service.
    const SECONDS: &str = "WORKTREE_TEST_END_SECONDS";
    /// The line it writes on its standard output directly before what makes it end.
    const ENDING: &str = "ending";
    /// More lines than wait to be written.
    const NOTED: usize = 300;
    /// Longer than any child here waits for its reader.
    const PATIENCE: Duration = Duration::from_secs(120);

    /// End this process in the way `end` as the service does, with lines that are not written yet.
    fn end_as(end: &str) -> ! {
        let begun = if let Ok(seconds) = std::env::var(SECONDS) {
            notes::begin_with(Duration::from_secs(seconds.parse().unwrap()))
        } else {
            notes::begin()
        };
        begun.unwrap();
        for line in 0..NOTED {
            note(format_args!("{line}"));
        }
        // A listener whose socket was shut down accepts nothing any more.
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let socket = TcpStream::from(OwnedFd::from(listener.try_clone().unwrap()));
        socket.shutdown(Shutdown::Both).unwrap();
        // The harness may have begun a line.
        println!("\n{ENDING}");
        match end {
            "ordinary" => {
                notes::end(None);
                std::process::exit(0)
            }
            "panic" => panic!("of the accepting thread"),
            _ => {}
        }
        let error = accept(&listener, |_| Ok(())).unwrap_err();
        crate::exit_with(&error, end == "json", CLI_PROTOCOL_VERSION)
    }

    /// A socket that takes no octet until somebody reads from the other one.
    fn full_socket() -> (UnixStream, UnixStream) {
        let (mut full, reader) = UnixStream::pair().unwrap();
        full.set_nonblocking(true).unwrap();
        for size in [4096, 1] {
            while let Ok(written) = full.write(&vec![b'.'; size]) {
                assert!(written > 0);
            }
        }
        full.set_nonblocking(false).unwrap();
        (full, reader)
    }

    /// Whether the child that writes to the other end of `output` says that it ends now.
    fn says_it_ends(output: &UnixStream) -> bool {
        output.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut output = BufReader::new(output);
        let mut line = String::new();
        while output.read_line(&mut line).is_ok_and(|length| length > 0) {
            if line.trim_end() == ENDING {
                return true;
            }
            line.clear();
        }
        false
    }

    /// The code `child` ends with, when it does within `limit`.
    fn code_within(child: &mut Child, limit: Duration) -> Option<i32> {
        let until = Instant::now() + limit;
        while Instant::now() < until {
            if let Some(status) = child.try_wait().unwrap() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    /// Whoever reads finds each line or its count, and the reason last. When nobody reads, the
    /// process ends all the same.
    #[test]
    fn every_end_waits_for_the_last_lines_but_not_for_long() {
        if let Ok(end) = std::env::var(END) {
            end_as(&end);
        }
        let this = "serve::ends::every_end_waits_for_the_last_lines_but_not_for_long";
        let mut wrong = Vec::new();
        for (end, code, last) in [
            ("fatal", 1, "error: Invalid argument (os error 22)"),
            (
                "json",
                1,
                r#"{"code":"operation-failed","message":"Invalid argument (os error 22)","ok":false,"version":4}"#,
            ),
            ("panic", 101, "of the accepting thread"),
            ("ordinary", 0, ""),
        ] {
            for is_read in [false, true] {
                let (errors, mut operator) = full_socket();
                let (theirs, output) = UnixStream::pair().unwrap();
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args([this, "--exact", "--nocapture"])
                    .env(END, end)
                    .stdout(OwnedFd::from(theirs))
                    .stderr(OwnedFd::from(errors));
                if is_read {
                    // Time enough for a reader whose thread gets no turn for a while.
                    command.env(SECONDS, "60");
                }
                let mut child = command.spawn().unwrap();
                drop(command);
                // However long its start takes, no time counts before this.
                if !says_it_ends(&output) {
                    wrong.push(format!("{end}, read {is_read}: it did not come to its end"));
                    let _ = child.kill();
                    child.wait().unwrap();
                    continue;
                }
                let mut text = String::new();
                if is_read {
                    // It waits for its reader, who comes late.
                    let early = code_within(&mut child, Duration::from_secs(3));
                    operator.set_read_timeout(Some(PATIENCE)).unwrap();
                    operator.read_to_string(&mut text).unwrap();
                    if early.is_some() {
                        wrong.push(format!("{end}: it did not wait"));
                    }
                }
                let ended = code_within(&mut child, PATIENCE);
                if ended != Some(code) {
                    wrong.push(format!("{end}, read {is_read}: code {ended:?}"));
                }
                let _ = child.kill();
                child.wait().unwrap();
                if !is_read {
                    continue;
                }
                let found: usize = text
                    .trim_start_matches('.')
                    .lines()
                    .filter_map(|line| line.strip_prefix("worktree serve: "))
                    .filter_map(|line| match line.strip_prefix("lines dropped: ") {
                        Some(dropped) => dropped.parse().ok(),
                        None => line.parse::<usize>().ok().map(|_| 1),
                    })
                    .sum();
                if found != NOTED || !text.ends_with(&format!("{last}\n")) {
                    let tail = text.lines().last();
                    wrong.push(format!("{end}: {found} lines, the last is {tail:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
