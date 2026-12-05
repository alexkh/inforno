//! The daemon (`vaultorno daemon`): one thread per connection, one vault per
//! connection, four requests (design doc §9). It stores and serves the
//! client's envelopes and checks only their shape: it has no key to them.

use std::collections::HashMap;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use vaultorno_client::protocol::{
    ErrorCode, Frame, FrameError, LockerInfo, MAX_ENVIRONMENT, MAX_FRAME, MAX_LOCKERS_PER_APP,
    MIN_PROTOCOL, PROTOCOL, Request, Response, ShapeError, check_envelope_shape, read_frame,
    write_frame,
};
use vaultorno_client::time::{Clock, format_date};
use zeroize::Zeroize;

use crate::identity::{Identify, Identity, Peer, RefusalKind};
use crate::log;
use crate::store::{Header, Store, VaultLock};

/// Connections one user may hold open (§10).
pub const MAX_CONNECTIONS_PER_USER: usize = 32;
/// Vaults one user may have (§10).
pub const MAX_VAULTS_PER_USER: usize = 64;
/// How long a new connection has to say `Hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Length of the challenge nonce the caller must return (§7).
const CHALLENGE_NONCE_LEN: usize = 32;

/// Why the challenge/confirm step failed (§7). `id` is the confirm frame's
/// id when the caller sent one, so the refusal can be answered on it; `None`
/// when there was nothing well-formed to answer, and the connection closes.
struct ConfirmFail {
    id: Option<u32>,
    reason: String,
}

impl ConfirmFail {
    fn closed(reason: String) -> ConfirmFail {
        ConfirmFail { id: None, reason }
    }
}

/// Decides a confirmation (§7): the credentials the kernel stamped on the
/// confirm message must be the inspected process's pid and uid, and the body
/// must be `Confirm` carrying the challenge nonce. Pure, so every rejection
/// branch is unit-tested without a socket.
///
/// The pid is the crux. The kernel stamps the real sender's pid on the
/// message and a process can't forge another's without `CAP_SETUID`, so a
/// process that connected and then exec'd a genuine binary, while another
/// process shares the socket and speaks, can't return the nonce under the
/// inspected pid: the daemon inspected the connector, but the confirmation
/// carries the speaker's pid.
fn check_confirmation(
    want_pid: i32,
    want_uid: u32,
    nonce: &[u8],
    creds: Option<(i32, u32)>,
    body: &Request,
) -> Result<(), String> {
    let Request::Confirm { nonce: got } = body else {
        return Err("the caller's second message wasn't a confirmation".into());
    };
    match creds {
        None => return Err("the confirmation carried no credentials".into()),
        Some((pid, _)) if pid != want_pid => {
            return Err(format!(
                "the confirmation came from pid {pid}, not the inspected pid {want_pid}: \
                 the process that was checked isn't the one on the socket"
            ));
        }
        Some((_, uid)) if uid != want_uid => {
            return Err(format!(
                "the confirmation came from uid {uid}, not {want_uid}"
            ));
        }
        Some(_) => {}
    }
    // Full compare; the nonce is the daemon's own fresh random.
    if got.len() != nonce.len() || got.iter().zip(nonce).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 {
        return Err("the confirmation nonce doesn't match the challenge".into());
    }
    Ok(())
}

/// Decodes one length-prefixed frame from a buffer already read with its
/// credentials (§7). Unlike [`read_frame`], it doesn't read from the stream:
/// the daemon must take the confirm frame and its `SO_PASSCRED` credentials
/// in one `recvmsg`.
fn parse_frame(buf: &[u8]) -> Result<Frame<Request>, String> {
    if buf.len() < 4 {
        return Err("the confirmation frame is too short".into());
    }
    let len = u32::from_be_bytes(buf[..4].try_into().expect("4 bytes")) as usize;
    if len > MAX_FRAME {
        return Err("the confirmation frame is too large".into());
    }
    if buf.len() < 4 + len {
        return Err("the confirmation frame didn't arrive in one message".into());
    }
    serde_json::from_slice(&buf[4..4 + len])
        .map_err(|e| format!("malformed confirmation frame: {e}"))
}

/// Base delay for progressive refusal back-off in production (§10).
pub const DEFAULT_BACKOFF_BASE: Duration = Duration::from_millis(25);
/// Maximum delay for progressive refusal back-off (§10).
pub const MAX_BACKOFF: Duration = Duration::from_secs(1);
/// A process refused nothing for this long starts its back-off over (§10).
const BACKOFF_FORGET: Duration = Duration::from_secs(10 * 60);
/// At most this many processes are remembered for back-off (§10).
const MAX_BACKOFF_ENTRIES: usize = 4096;

/// Refusal streaks per process, for the back-off (§10). Bounded: a streak
/// is forgotten after [`BACKOFF_FORGET`] without a refusal, and the table
/// holds at most [`MAX_BACKOFF_ENTRIES`]. A refused process that exits never
/// says `Hello` again, so without these its entry would stay forever, and a
/// stream of refused processes would grow the table without end.
#[derive(Default)]
struct Backoff(HashMap<(u32, Option<i32>), (u32, Instant)>);

impl Backoff {
    /// Records a refusal for `key` at `now` and returns its streak.
    fn refused(&mut self, key: (u32, Option<i32>), now: Instant) -> u32 {
        if self.0.len() >= MAX_BACKOFF_ENTRIES && !self.0.contains_key(&key) {
            self.0
                .retain(|_, (_, at)| now.saturating_duration_since(*at) < BACKOFF_FORGET);
            if self.0.len() >= MAX_BACKOFF_ENTRIES {
                // Still full of recent refusals: start everyone over. The
                // connection limit per user (§10) still holds.
                self.0.clear();
            }
        }
        let (streak, at) = self.0.entry(key).or_insert((0, now));
        if now.saturating_duration_since(*at) >= BACKOFF_FORGET {
            *streak = 0;
        }
        *streak = streak.saturating_add(1);
        *at = now;
        *streak
    }

    fn clear(&mut self, key: (u32, Option<i32>)) {
        self.0.remove(&key);
    }
}

/// The daemon.
pub struct Server {
    store: Store,
    identity: Box<dyn Identify>,
    clock: Arc<dyn Clock>,
    backoff_base: Duration,
    connections: Mutex<HashMap<u32, usize>>,
    refused: Mutex<HashMap<(u32, String), u32>>,
    backoff_streaks: Mutex<Backoff>,
}

fn error(code: ErrorCode, message: impl Into<String>) -> Response {
    Response::Error {
        code,
        message: message.into(),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A connection's place in its user's count, given back on drop.
struct Slot<'a> {
    server: &'a Server,
    uid: u32,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut conns = lock(&self.server.connections);
        if let Some(n) = conns.get_mut(&self.uid) {
            *n -= 1;
            if *n == 0 {
                conns.remove(&self.uid);
            }
        }
    }
}

impl Server {
    pub fn new(store: Store, identity: Box<dyn Identify>, clock: Arc<dyn Clock>) -> Arc<Server> {
        Self::with_backoff(store, identity, clock, Duration::ZERO)
    }

    pub fn with_backoff(
        store: Store,
        identity: Box<dyn Identify>,
        clock: Arc<dyn Clock>,
        backoff_base: Duration,
    ) -> Arc<Server> {
        Arc::new(Server {
            store,
            identity,
            clock,
            backoff_base,
            connections: Mutex::new(HashMap::new()),
            refused: Mutex::new(HashMap::new()),
            backoff_streaks: Mutex::new(Backoff::default()),
        })
    }

    /// Computes and sleeps the progressive back-off for a refused request
    /// from `peer`, returning the delay applied (§10).
    fn apply_backoff(&self, peer: &Peer) -> Duration {
        let streak = lock(&self.backoff_streaks).refused((peer.uid, peer.pid), Instant::now());
        if self.backoff_base.is_zero() {
            return Duration::ZERO;
        }
        let shift = (streak - 1).min(10);
        let delay = self
            .backoff_base
            .saturating_mul(1u32 << shift)
            .min(MAX_BACKOFF);
        thread::sleep(delay);
        delay
    }

    fn clear_backoff(&self, peer: &Peer) {
        lock(&self.backoff_streaks).clear((peer.uid, peer.pid));
    }

    /// Appends one event to `uid`'s log (§11).
    fn record(&self, uid: u32, fields: &[(&str, &str)]) {
        log::record(self.store.root(), uid, self.clock.now(), fields);
    }

    /// Logs how a `Hello` ended: the vault (`-` until it's known), the
    /// binary, and the executable the inspector hashed, if it got that far.
    fn log_hello(
        &self,
        peer: &Peer,
        vault: &str,
        binary: &str,
        result: &str,
        extra: &[(&str, &str)],
    ) {
        let mut fields = vec![
            ("vault", vault),
            ("binary", binary),
            ("exe", exe_of(peer)),
            ("request", "hello"),
            ("result", result),
        ];
        fields.extend_from_slice(extra);
        self.record(peer.uid, &fields);
    }

    /// Logs a `Get` or `Put` and how it ended.
    fn log_request(
        &self,
        peer: &Peer,
        ident: &Identity,
        request: &str,
        locker: &str,
        result: &str,
    ) {
        let vault = log::vault_label(Some(&ident.app), &ident.vault);
        self.record(
            peer.uid,
            &[
                ("vault", vault.as_str()),
                ("binary", ident.binary.as_str()),
                ("exe", exe_of(peer)),
                ("request", request),
                ("locker", locker),
                ("result", result),
            ],
        );
    }

    /// Logs a locker the daemon deleted because it expired (§6).
    fn log_expired(&self, uid: u32, ident: &Identity, locker: &str) {
        let vault = log::vault_label(Some(&ident.app), &ident.vault);
        self.record(
            uid,
            &[
                ("vault", vault.as_str()),
                ("request", "expire"),
                ("locker", locker),
                ("result", "deleted"),
                ("by", "daemon"),
            ],
        );
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Serves connections on `listener`: the one `vaultorno.socket` passes
    /// (mode `0666`: access is decided per connection), or one a development
    /// daemon bound (`activation.rs`).
    pub fn listen(self: &Arc<Self>, listener: UnixListener) -> io::Result<()> {
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("vaultorno daemon: accept failed: {e}");
                    // E.g. out of file descriptors: don't spin.
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let peer = match peer_of(&stream) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("vaultorno daemon: no peer credentials: {e}");
                    continue;
                }
            };
            let server = Arc::clone(self);
            thread::spawn(move || server.serve(stream, peer));
        }
        Ok(())
    }

    /// Serves one connection from `peer` until it closes. The names of the
    /// caller's environment variables come from its `Hello` (§7.5).
    pub fn serve(&self, stream: UnixStream, peer: Peer) {
        self.serve_inner(stream, peer, true)
    }

    /// As [`Server::serve`], but checks `peer.environment` and ignores what
    /// `Hello` names, so in-process tests choose it.
    pub fn serve_with_environment(&self, stream: UnixStream, peer: Peer) {
        self.serve_inner(stream, peer, false)
    }

    fn serve_inner(&self, stream: UnixStream, peer: Peer, from_hello: bool) {
        let Some(_slot) = self.claim_slot(peer.uid) else {
            refuse_busy(&stream);
            return;
        };
        // Any error, including a malformed or oversized frame, closes the
        // connection (§9).
        let _ = self.session(&stream, peer, from_hello);
    }

    fn claim_slot(&self, uid: u32) -> Option<Slot<'_>> {
        let mut conns = lock(&self.connections);
        let n = conns.entry(uid).or_default();
        if *n >= MAX_CONNECTIONS_PER_USER {
            return None;
        }
        *n += 1;
        Some(Slot { server: self, uid })
    }

    fn session(
        &self,
        stream: &UnixStream,
        mut peer: Peer,
        from_hello: bool,
    ) -> Result<(), FrameError> {
        let mut io = stream;
        stream.set_read_timeout(Some(HELLO_TIMEOUT))?;
        let Some(first) = read_frame::<_, Request>(&mut io)? else {
            return Ok(());
        };
        let id = first.id;
        let reply = |body: Response| write_frame(&mut &*stream, &Frame { id, body });

        let (statement, signature, succession_text, succession_signature) = match first.body {
            Request::Hello {
                protocol,
                statement,
                signature,
                succession,
                succession_signature,
                environment,
            } => {
                if !(MIN_PROTOCOL..=PROTOCOL).contains(&protocol) {
                    return reply(error(
                        ErrorCode::ProtocolMismatch,
                        format!(
                            "this daemon speaks protocol {MIN_PROTOCOL}..={PROTOCOL}, not {protocol}"
                        ),
                    ));
                }
                if environment.len() > MAX_ENVIRONMENT {
                    return reply(error(
                        ErrorCode::ProtocolMismatch,
                        format!("hello names more than {MAX_ENVIRONMENT} variables"),
                    ));
                }
                if from_hello {
                    peer.environment = environment;
                }
                (statement, signature, succession, succession_signature)
            }
            _ => {
                return reply(error(
                    ErrorCode::ProtocolMismatch,
                    "the first request must be hello",
                ));
            }
        };
        // A succession and its signature come together (§8).
        let succession = match (succession_text.as_deref(), succession_signature.as_deref()) {
            (Some(text), Some(sig)) => Some((text, sig)),
            (None, None) => None,
            _ => {
                return reply(error(
                    ErrorCode::ProtocolMismatch,
                    "a succession is sent with its signature, or not at all",
                ));
            }
        };

        // Unreadable state, e.g. a line in `revoked_keys` that isn't a key:
        // refuse everything rather than guess (§9).
        if let Err(message) = self.identity.check_state() {
            eprintln!("vaultorno daemon: refusing every hello: {message}");
            self.log_hello(&peer, "-", "-", "error", &[("check", message.as_str())]);
            return reply(error(ErrorCode::Storage, message));
        }
        let now = self.clock.now();
        let ident =
            match self.identity.identify(
                &peer,
                statement.as_deref(),
                signature.as_deref(),
                succession,
                now,
            ) {
                Ok(i) => {
                    self.clear_backoff(&peer);
                    i
                }
                Err(refusal) => {
                    // To the user's log, not the journal (§11): why, never what.
                    let label = refusal
                        .vault
                        .as_deref()
                        .map_or_else(|| "-".to_owned(), |v| log::vault_label(None, v));
                    let machine = refusal.kind == RefusalKind::Machine;
                    self.log_hello(
                        &peer,
                        &label,
                        "-",
                        if machine { "unavailable" } else { "refused" },
                        &[("check", refusal.message.as_str())],
                    );
                    // Checked only once the caller passed every check about
                    // itself: nothing to count against the vault or slow down.
                    if machine {
                        return reply(error(ErrorCode::Unavailable, refusal.message));
                    }
                    // Anyone can sign with a fresh key, so a fingerprint vault
                    // is counted only once it exists; manifest vaults are
                    // bounded by the manifests root installed.
                    if let Some(vault) = refusal.vault {
                        if !is_key_vault(&vault) || self.store.vault_exists(peer.uid, &vault) {
                            *lock(&self.refused).entry((peer.uid, vault)).or_default() += 1;
                        }
                    }
                    self.apply_backoff(&peer);
                    return reply(error(ErrorCode::NotAllowed, refusal.message));
                }
            };
        let label = log::vault_label(Some(&ident.app), &ident.vault);

        // Prove the process the daemon inspected is the one on the socket
        // (§7): it must return a fresh nonce in a message whose kernel-stamped
        // pid and uid are the inspected ones. A process that connected, exec'd
        // a genuine binary and then let another process speak can't, because
        // that other process's messages carry its own pid. Done before any
        // vault state is created for the caller, and every reply from here on
        // echoes the confirm frame's id.
        let session_id = match self.confirm_caller(stream, id, &peer) {
            Ok(confirm_id) => confirm_id,
            Err(fail) => {
                self.log_hello(
                    &peer,
                    &label,
                    &ident.binary,
                    "refused",
                    &[("check", fail.reason.as_str())],
                );
                if !is_key_vault(&ident.vault) || self.store.vault_exists(peer.uid, &ident.vault) {
                    *lock(&self.refused)
                        .entry((peer.uid, ident.vault.clone()))
                        .or_default() += 1;
                }
                self.apply_backoff(&peer);
                return match fail.id {
                    // The caller sent a confirm frame; answer it on its id.
                    Some(cid) => write_frame(
                        &mut &*stream,
                        &Frame {
                            id: cid,
                            body: error(ErrorCode::NotAllowed, fail.reason),
                        },
                    ),
                    // Nothing well-formed to answer: close the connection.
                    None => Ok(()),
                };
            }
        };
        let reply = |body: Response| write_frame(&mut &*stream, &Frame { id: session_id, body });

        let half = match self.open_vault(&peer, &ident) {
            Ok(Ok(half)) => half,
            Ok(Err(refused)) => {
                if let Response::Error { message, .. } = &refused {
                    self.log_hello(&peer, &label, &ident.binary, "refused", &[("check", message)]);
                }
                return reply(refused);
            }
            Err(e) => {
                let message = e.to_string();
                self.log_hello(
                    &peer,
                    &label,
                    &ident.binary,
                    "error",
                    &[("check", message.as_str())],
                );
                return reply(error(ErrorCode::Storage, message));
            }
        };
        let refused = lock(&self.refused)
            .remove(&(peer.uid, ident.vault.clone()))
            .unwrap_or(0);
        let mut welcome = Frame {
            id: session_id,
            body: Response::Welcome {
                protocol: PROTOCOL,
                app: ident.app.clone(),
                vault: ident.vault.clone(),
                binary: ident.binary.clone(),
                level: ident.level.clone(),
                sealer: self.store.sealer().into(),
                half: half.to_vec(),
                statement_expires: ident.statement_expires,
                refused,
            },
        };
        let sent = write_frame(&mut io, &welcome);
        if let Response::Welcome { half, .. } = &mut welcome.body {
            half.zeroize();
        }
        sent?;
        let expires = match ident.statement_expires {
            0 => "-".to_owned(),
            t => format_date(t),
        };
        self.log_hello(
            &peer,
            &label,
            &ident.binary,
            "ok",
            &[("level", ident.level.as_str()), ("expires", expires.as_str())],
        );

        stream.set_read_timeout(None)?;
        while let Some(frame) = read_frame::<_, Request>(&mut io)? {
            let body = self.handle(&peer, &ident, &half, frame.body);
            write_frame(&mut io, &Frame { id: frame.id, body })?;
        }
        Ok(())
    }

    /// The challenge/confirm step (§7). Sends a fresh nonce, then reads one
    /// message and checks the credentials the kernel stamped on it: the
    /// sender's pid and uid must be the ones the daemon inspected, and the
    /// body must be `Confirm` carrying the same nonce. Returns the confirm
    /// frame's id, which the rest of the session echoes.
    ///
    /// Skipped for a caller with no pinned process (a development daemon's
    /// test fallback, or a Peer built by hand in a unit test): there is
    /// nothing inspected to attest against. The real daemon always inspects
    /// through a pidfd, so it always confirms.
    fn confirm_caller(
        &self,
        stream: &UnixStream,
        challenge_id: u32,
        peer: &Peer,
    ) -> Result<u32, ConfirmFail> {
        let (Some(_), Some(want_pid)) = (&peer.pidfd, peer.pid) else {
            return Ok(challenge_id);
        };
        let mut nonce = [0u8; CHALLENGE_NONCE_LEN];
        getrandom::fill(&mut nonce)
            .map_err(|e| ConfirmFail::closed(format!("no randomness: {e}")))?;
        vaultorno_inspect::set_passcred(stream).map_err(|e| {
            ConfirmFail::closed(format!("can't ask for the caller's credentials: {e}"))
        })?;
        write_frame(
            &mut &*stream,
            &Frame {
                id: challenge_id,
                body: Response::Challenge {
                    nonce: nonce.to_vec(),
                },
            },
        )
        .map_err(|e| ConfirmFail::closed(e.to_string()))?;

        // The confirm frame is a few dozen bytes; one message carries it.
        let mut buf = vec![0u8; 4 + 1024];
        let (n, creds) = vaultorno_inspect::recv_with_peer_creds(stream, &mut buf)
            .map_err(|e| ConfirmFail::closed(format!("reading the confirmation: {e}")))?;
        if n == 0 {
            return Err(ConfirmFail::closed(
                "the caller closed the connection before confirming".into(),
            ));
        }
        let frame = parse_frame(&buf[..n]).map_err(ConfirmFail::closed)?;
        check_confirmation(want_pid, peer.uid, &nonce, creds, &frame.body).map_err(|reason| {
            ConfirmFail {
                id: Some(frame.id),
                reason,
            }
        })?;
        Ok(frame.id)
    }

    /// Creates the vault if needed (within the vault limit) and returns its
    /// daemon half.
    #[allow(clippy::type_complexity)]
    fn open_vault(
        &self,
        peer: &Peer,
        ident: &Identity,
    ) -> io::Result<Result<zeroize::Zeroizing<[u8; 32]>, Response>> {
        if !self.store.vault_exists(peer.uid, &ident.vault)
            && self.store.vault_count(peer.uid)? >= MAX_VAULTS_PER_USER
        {
            return Ok(Err(error(
                ErrorCode::NotAllowed,
                format!("this user already has {MAX_VAULTS_PER_USER} vaults"),
            )));
        }
        let lock = self.store.lock_vault(peer.uid, &ident.vault)?;
        Ok(Ok(self.store.daemon_half(&lock, peer.uid, &ident.vault)?))
    }

    /// `half` is the daemon's half this connection was given in `Welcome`.
    fn handle(&self, peer: &Peer, ident: &Identity, half: &[u8; 32], request: Request) -> Response {
        // Get and Put are logged; List shows nothing Hello didn't grant.
        let logged = match &request {
            Request::Get { locker } => Some(("get", locker.clone())),
            Request::Put { locker, .. } => Some(("put", locker.clone())),
            Request::Hello { .. } | Request::Confirm { .. } | Request::List => None,
        };
        let result = match request {
            Request::Hello { .. } | Request::Confirm { .. } => {
                return error(
                    ErrorCode::ProtocolMismatch,
                    "hello and confirm come once, before anything else",
                );
            }
            Request::List => self.list(peer, ident),
            Request::Get { locker } => self.get(peer, ident, &locker),
            Request::Put {
                locker,
                data,
                expected,
            } => self.put(peer, ident, half, &locker, &data, expected),
        };
        let resp = result.unwrap_or_else(|e| error(ErrorCode::Storage, e.to_string()));
        if let Some((request, locker)) = &logged {
            self.log_request(peer, ident, request, locker, outcome(&resp));
        }
        if matches!(
            resp,
            Response::Error {
                code: ErrorCode::NotAllowed | ErrorCode::UnknownLocker,
                ..
            }
        ) {
            self.apply_backoff(peer);
        }
        resp
    }

    /// Reads a locker, emptying it first if it has expired.
    fn live(
        &self,
        lock: &VaultLock,
        peer: &Peer,
        ident: &Identity,
        locker: &str,
        now: u64,
    ) -> io::Result<Option<(Header, Vec<u8>)>> {
        match self
            .store
            .read_locker(lock, peer.uid, &ident.vault, locker)?
        {
            Some((h, _)) if h.is_expired(now) => {
                self.store
                    .delete_locker(lock, peer.uid, &ident.vault, locker)?;
                self.log_expired(peer.uid, ident, locker);
                Ok(None)
            }
            other => Ok(other),
        }
    }

    fn unknown(ident: &Identity, locker: &str) -> Response {
        error(
            ErrorCode::UnknownLocker,
            format!("{locker} isn't in {}'s statement", ident.binary),
        )
    }

    fn list(&self, peer: &Peer, ident: &Identity) -> io::Result<Response> {
        let lock = self.store.lock_vault(peer.uid, &ident.vault)?;
        let now = self.clock.now();
        let mut lockers = Vec::with_capacity(ident.lockers.len());
        for (name, grant) in &ident.lockers {
            let (revision, size, expires) =
                match self
                    .store
                    .locker_header(&lock, peer.uid, &ident.vault, name)?
                {
                    Some((h, _)) if h.is_expired(now) => {
                        self.store
                            .delete_locker(&lock, peer.uid, &ident.vault, name)?;
                        self.log_expired(peer.uid, ident, name);
                        (0, 0, 0)
                    }
                    Some((h, size)) => (h.revision, size as u32, h.expires),
                    None => (0, 0, 0),
                };
            lockers.push(LockerInfo {
                name: name.clone(),
                revision,
                size,
                expires,
                read: true,
                write: grant.write,
            });
        }
        Ok(Response::Lockers { lockers })
    }

    fn get(&self, peer: &Peer, ident: &Identity, locker: &str) -> io::Result<Response> {
        if !ident.lockers.contains_key(locker) {
            return Ok(Self::unknown(ident, locker));
        }
        let lock = self.store.lock_vault(peer.uid, &ident.vault)?;
        Ok(
            match self.live(&lock, peer, ident, locker, self.clock.now())? {
                None => Response::Locker {
                    data: Vec::new(),
                    revision: 0,
                    expires: 0,
                },
                Some((h, body)) => Response::Locker {
                    data: body,
                    revision: h.revision,
                    expires: h.expires,
                },
            },
        )
    }

    fn put(
        &self,
        peer: &Peer,
        ident: &Identity,
        half: &[u8; 32],
        locker: &str,
        data: &[u8],
        expected: u64,
    ) -> io::Result<Response> {
        let Some(grant) = ident.lockers.get(locker) else {
            return Ok(Self::unknown(ident, locker));
        };
        if !grant.write {
            return Ok(error(
                ErrorCode::NotAllowed,
                format!("{locker} is read-only for {}", ident.binary),
            ));
        }
        if !data.is_empty() {
            match check_envelope_shape(data) {
                Ok(()) => {}
                Err(ShapeError::TooLarge) => {
                    return Ok(error(ErrorCode::TooLarge, "a locker holds at most 256 KiB"));
                }
                Err(ShapeError::NotSealed) => {
                    return Ok(error(
                        ErrorCode::NotSealed,
                        "data isn't a client envelope; use vaultorno_client",
                    ));
                }
            }
        }

        let lock = self.store.lock_vault(peer.uid, &ident.vault)?;
        // The client sealed `data` under a key made with the half this
        // connection was given. If the vault no longer has that half (the
        // sweep deleted it as stale, or `forget` emptied it, while the app
        // stayed connected), the locker would be written under a key no
        // later connection can make, and read as `KeyMismatch` forever.
        // Refuse instead, and don't create a new half here: the app reopens.
        let same_half = self
            .store
            .existing_daemon_half(&lock, peer.uid, &ident.vault)?
            .is_some_and(|current| current.iter().zip(half).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0);
        if !same_half {
            return Ok(error(
                ErrorCode::VaultChanged,
                "this vault was deleted or emptied after this connection opened it; open it again",
            ));
        }
        let now = self.clock.now();
        let current = self.live(&lock, peer, ident, locker, now)?;
        let current_revision = current.as_ref().map_or(0, |(h, _)| h.revision);
        if current_revision != expected {
            return Ok(error(
                ErrorCode::Conflict,
                format!("revision is {current_revision:x}, not {expected:x}"),
            ));
        }
        if data.is_empty() {
            if current.is_some() {
                self.store
                    .delete_locker(&lock, peer.uid, &ident.vault, locker)?;
            }
            return Ok(Response::Stored {
                revision: 0,
                expires: 0,
            });
        }
        let expires = match &current {
            // Rewriting never extends the expiry (§6).
            Some((h, _)) => h.expires,
            None => {
                let mut filled = Vec::new();
                for name in self.store.filled_lockers(&lock, peer.uid, &ident.vault)? {
                    match self
                        .store
                        .locker_header(&lock, peer.uid, &ident.vault, &name)?
                    {
                        Some((h, _)) if h.is_expired(now) => {
                            self.store
                                .delete_locker(&lock, peer.uid, &ident.vault, &name)?;
                            self.log_expired(peer.uid, ident, &name);
                        }
                        Some(_) => filled.push(name),
                        None => {}
                    }
                }
                if filled.len() >= MAX_LOCKERS_PER_APP {
                    return Ok(error(
                        ErrorCode::NotAllowed,
                        format!("this app already uses {MAX_LOCKERS_PER_APP} lockers"),
                    ));
                }
                grant.expiry_from(now)
            }
        };
        let revision = new_revision(current_revision)?;
        self.store.write_locker(
            &lock,
            peer.uid,
            &ident.vault,
            locker,
            &Header { revision, expires },
            data,
        )?;
        Ok(Response::Stored { revision, expires })
    }
}

/// Over the connection limit: answer the first request with `Busy`, then
/// close.
fn refuse_busy(stream: &UnixStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let id = read_frame::<_, Request>(&mut &*stream)
        .ok()
        .flatten()
        .map_or(0, |f| f.id);
    let _ = write_frame(
        &mut &*stream,
        &Frame {
            id,
            body: error(
                ErrorCode::Busy,
                format!("this user already has {MAX_CONNECTIONS_PER_USER} connections"),
            ),
        },
    );
}

/// A vault named by a key fingerprint (64 hex digits), not `pkg_` or
/// `test_` (§6).
fn is_key_vault(vault: &str) -> bool {
    vault.len() == 64 && vault.bytes().all(|b| b.is_ascii_hexdigit())
}

fn peer_of(stream: &UnixStream) -> io::Result<Peer> {
    let (uid, pid, pidfd) = vaultorno_inspect::peer_pidfd(stream)?;
    // The environment's names come from Hello (§7.5).
    Ok(Peer {
        pidfd: Some(Arc::new(pidfd)),
        ..Peer::without_pidfd(uid, Some(pid))
    })
}

/// The first 8 hex digits of the caller's executable's SHA-256, as the log
/// names it; `-` before the inspector has looked.
fn exe_of(peer: &Peer) -> &str {
    peer.exe_sha256.get().map_or("-", |h| h.get(..8).unwrap_or(h))
}

/// How a `Get` or `Put` ended, as the log names it.
fn outcome(resp: &Response) -> &'static str {
    match resp {
        Response::Locker { revision: 0, .. } => "empty",
        Response::Stored { revision: 0, .. } => "emptied",
        Response::Error { code, .. } => log::code_name(*code),
        _ => "ok",
    }
}

fn new_revision(previous: u64) -> io::Result<u64> {
    loop {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).map_err(|e| io::Error::other(format!("no randomness: {e}")))?;
        let r = u64::from_be_bytes(b);
        if r != 0 && r != previous {
            return Ok(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BACKOFF_FORGET, Backoff, CHALLENGE_NONCE_LEN, MAX_BACKOFF_ENTRIES, check_confirmation,
    };
    use std::time::{Duration, Instant};
    use vaultorno_client::protocol::Request;

    /// Streaks grow per process, start over after a quiet spell or a
    /// success, and the table never outgrows its cap (§10).
    #[test]
    fn backoff_streaks_are_bounded() {
        let t0 = Instant::now();
        let mut b = Backoff::default();
        assert_eq!(b.refused((1000, Some(7)), t0), 1);
        assert_eq!(b.refused((1000, Some(7)), t0), 2);
        // Another process has its own streak.
        assert_eq!(b.refused((1000, Some(8)), t0), 1);
        // Quiet for long enough: it starts over.
        let later = t0 + BACKOFF_FORGET;
        assert_eq!(b.refused((1000, Some(7)), later), 1);
        // A success clears it.
        b.clear((1000, Some(7)));
        assert_eq!(b.refused((1000, Some(7)), later), 1);

        // Many short-lived refused processes: old ones are dropped first...
        let mut b = Backoff::default();
        for pid in 0..MAX_BACKOFF_ENTRIES as i32 {
            b.refused((1000, Some(pid)), t0);
        }
        assert_eq!(b.0.len(), MAX_BACKOFF_ENTRIES);
        b.refused((1000, Some(-1)), later);
        assert_eq!(b.0.len(), 1, "the stale entries went");
        // ...and a table full of recent ones starts over rather than grow.
        let mut b = Backoff::default();
        for pid in 0..(3 * MAX_BACKOFF_ENTRIES) as i32 {
            b.refused((1000, Some(pid)), t0 + Duration::from_millis(1));
            assert!(b.0.len() <= MAX_BACKOFF_ENTRIES);
        }
    }

    const PID: i32 = 4321;
    const UID: u32 = 1000;

    fn confirm(nonce: &[u8]) -> Request {
        Request::Confirm {
            nonce: nonce.to_vec(),
        }
    }

    /// The whole point (§7): a confirmation accepted only when its kernel-
    /// stamped pid is the one the daemon inspected. The connect-then-exec
    /// bypass is exactly `creds.pid != want_pid` here: the daemon inspected
    /// the connector, but a message from any other process carries that
    /// process's pid.
    #[test]
    fn only_the_inspected_pid_may_confirm() {
        let nonce = [7u8; CHALLENGE_NONCE_LEN];
        // The inspected process itself, with the right nonce: accepted.
        assert!(
            check_confirmation(PID, UID, &nonce, Some((PID, UID)), &confirm(&nonce)).is_ok()
        );
        // Another process sharing the socket (the attack): its own pid is
        // stamped on the message, so it is refused however right the nonce.
        let err =
            check_confirmation(PID, UID, &nonce, Some((PID + 1, UID)), &confirm(&nonce)).unwrap_err();
        assert!(err.contains("not the inspected pid"), "{err}");
    }

    #[test]
    fn a_wrong_uid_nonce_or_body_is_refused() {
        let nonce = [7u8; CHALLENGE_NONCE_LEN];
        // Right pid, wrong user.
        assert!(
            check_confirmation(PID, UID, &nonce, Some((PID, UID + 1)), &confirm(&nonce))
                .unwrap_err()
                .contains("not 1000")
        );
        // Right pid and user, wrong nonce.
        assert!(
            check_confirmation(PID, UID, &nonce, Some((PID, UID)), &confirm(&[0u8; CHALLENGE_NONCE_LEN]))
                .unwrap_err()
                .contains("nonce doesn't match")
        );
        // A truncated nonce can't pass by being a prefix.
        assert!(
            check_confirmation(PID, UID, &nonce, Some((PID, UID)), &confirm(&nonce[..16]))
                .unwrap_err()
                .contains("nonce doesn't match")
        );
        // No credentials at all (SO_PASSCRED somehow absent): refused.
        assert!(
            check_confirmation(PID, UID, &nonce, None, &confirm(&nonce))
                .unwrap_err()
                .contains("no credentials")
        );
        // The second message wasn't a confirmation.
        assert!(
            check_confirmation(PID, UID, &nonce, Some((PID, UID)), &Request::List)
                .unwrap_err()
                .contains("wasn't a confirmation")
        );
    }
}
