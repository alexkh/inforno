//! The `Daemon` backend: one connection to vaultorno, one vault.

use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use secrecy::SecretBox;
use zeroize::Zeroizing;

use crate::Error;
use crate::names::{is_valid_name, is_valid_vault_name};
use crate::protocol::{
    Frame, FrameError, HALF_LEN, LockerInfo, PROTOCOL, Request, Response, read_frame, write_frame,
};
use crate::seal::AppKey;
use crate::startup::started_environment;
use crate::user_half;
use crate::vault::{Locker, StatementFiles, Stored, SuccessionFiles};

/// How long the daemon gets to answer one request. Its slowest answer is to
/// `Hello`: hashing the executable, and up to a second of backoff (§10).
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

struct Conn {
    stream: UnixStream,
    next_id: u32,
}

impl Conn {
    fn request(&mut self, body: Request) -> Result<Response, Error> {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        let body = match self.exchange(id, body) {
            Ok(body) => body,
            Err(e) => {
                // An answer that arrives after this would be read as the
                // answer to the next request: the connection is over.
                let _ = self.stream.shutdown(Shutdown::Both);
                return Err(e);
            }
        };
        match body {
            Response::Error { code, message } => Err(Error::from_daemon(code, message)),
            other => Ok(other),
        }
    }

    /// Sends one request and reads its answer, within the stream's timeouts.
    fn exchange(&mut self, id: u32, body: Request) -> Result<Response, Error> {
        let timed = |e: FrameError| match e {
            FrameError::Io(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Error::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "vaultorno didn't answer in time",
                ))
            }
            other => other.into(),
        };
        write_frame(&mut self.stream, &Frame { id, body }).map_err(timed)?;
        let frame: Frame<Response> = read_frame(&mut self.stream)
            .map_err(timed)?
            .ok_or_else(|| Error::Protocol("the daemon closed the connection".into()))?;
        if frame.id != id {
            return Err(Error::Protocol(format!(
                "reply {} to request {id}",
                frame.id
            )));
        }
        Ok(frame.body)
    }

    fn list(&mut self) -> Result<Vec<LockerInfo>, Error> {
        match self.request(Request::List)? {
            Response::Lockers { lockers } => Ok(lockers),
            other => unexpected(other),
        }
    }
}

fn unexpected<T>(reply: Response) -> Result<T, Error> {
    Err(Error::Protocol(format!("unexpected reply {reply:?}")))
}

/// What the daemon said in `Welcome`, minus its half.
#[derive(Debug, Clone)]
pub(crate) struct Welcome {
    pub vault: String,
    pub binary: String,
    pub level: String,
    pub sealer: String,
    /// Unix seconds; 0 for none (a package manifest).
    pub statement_expires: u64,
    pub refused: u32,
}

pub(crate) struct DaemonConn {
    conn: Mutex<Conn>,
    key: AppKey,
    pub(crate) welcome: Welcome,
}

impl DaemonConn {
    /// Says `Hello`, then combines the daemon's half from `Welcome` with the
    /// user's half from `home` into the app key (§6).
    pub(crate) fn open(
        stream: UnixStream,
        app: &str,
        statement: Option<StatementFiles>,
        succession: Option<SuccessionFiles>,
        home: &Path,
        uid: u32,
    ) -> Result<DaemonConn, Error> {
        // A daemon that stops answering fails the request, rather than hang
        // an app that opens its vault before it shows a window.
        stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
        let mut conn = Conn { stream, next_id: 1 };
        let (st_text, signature) = match statement {
            Some(s) => (Some(s.statement), s.signature),
            None => (None, None),
        };
        let (succession, succession_signature) = match succession {
            Some(s) => (Some(s.succession), Some(s.signature)),
            None => (None, None),
        };
        let reply = conn.request(Request::Hello {
            protocol: PROTOCOL,
            statement: st_text,
            signature,
            succession,
            succession_signature,
            environment: started_environment()?,
        })?;
        // The daemon challenges us to prove this process is the one it
        // inspected (§7): we return the nonce, and the kernel stamps this
        // process's pid on the message. A process that merely shared the
        // socket couldn't send it under our pid.
        let reply = match reply {
            Response::Challenge { nonce } => conn.request(Request::Confirm { nonce })?,
            other => other,
        };
        let Response::Welcome {
            protocol,
            app: got_app,
            vault,
            binary,
            level,
            sealer,
            half,
            statement_expires,
            refused,
        } = reply
        else {
            return unexpected(reply);
        };
        let half = Zeroizing::new(half);
        if protocol != PROTOCOL {
            return Err(Error::ProtocolMismatch(format!(
                "the daemon speaks protocol {protocol}, not {PROTOCOL}"
            )));
        }
        if got_app != app {
            return Err(Error::Protocol(format!(
                "the daemon opened app {got_app:?}, not {app:?}"
            )));
        }
        if !is_valid_vault_name(&vault) || !is_valid_name(&binary) {
            return Err(Error::Protocol(format!(
                "bad vault {vault:?} or binary {binary:?} in Welcome"
            )));
        }
        let daemon_half: Zeroizing<[u8; HALF_LEN]> = Zeroizing::new(
            half.as_slice()
                .try_into()
                .map_err(|_| Error::Protocol("the daemon's half isn't 32 bytes".into()))?,
        );

        let user_half = match user_half::load(home, app, &vault, false)? {
            Some(h) => h,
            None => {
                // A missing half with lockers still filled means they're lost;
                // never paper over that with a new half (§6).
                if conn.list()?.iter().any(|l| l.revision != 0) {
                    return Err(Error::KeyUnavailable);
                }
                user_half::load(home, app, &vault, true)?.ok_or(Error::KeyUnavailable)?
            }
        };
        let key = AppKey::derive(&daemon_half, &user_half, uid, &vault);
        Ok(DaemonConn {
            conn: Mutex::new(conn),
            key,
            welcome: Welcome {
                vault,
                binary,
                level,
                sealer,
                statement_expires,
                refused,
            },
        })
    }

    fn with_conn<T>(&self, f: impl FnOnce(&mut Conn) -> Result<T, Error>) -> Result<T, Error> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| Error::Protocol("connection lock poisoned".into()))?;
        f(&mut conn)
    }

    pub(crate) fn get(&self, locker: &str) -> Result<Locker, Error> {
        match self.with_conn(|c| {
            c.request(Request::Get {
                locker: locker.to_owned(),
            })
        })? {
            Response::Locker {
                data,
                revision,
                expires,
            } => {
                if data.is_empty() {
                    return Ok(Locker::empty());
                }
                let plain = self.key.open(locker, &data)?;
                Ok(Locker {
                    data: SecretBox::new(plain.to_vec().into_boxed_slice()),
                    revision,
                    expires,
                })
            }
            other => unexpected(other),
        }
    }

    pub(crate) fn put(&self, locker: &str, data: &[u8], expected: u64) -> Result<Stored, Error> {
        let envelope = if data.is_empty() {
            Vec::new()
        } else {
            self.key.seal(locker, data)?
        };
        match self.with_conn(|c| {
            c.request(Request::Put {
                locker: locker.to_owned(),
                data: envelope,
                expected,
            })
        })? {
            Response::Stored { revision, expires } => Ok(Stored { revision, expires }),
            other => unexpected(other),
        }
    }

    pub(crate) fn list(&self) -> Result<Vec<LockerInfo>, Error> {
        self.with_conn(|c| c.list())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_daemon_times_out_and_ends_the_connection() {
        let (stream, daemon) = UnixStream::pair().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let mut conn = Conn { stream, next_id: 1 };
        match conn.request(Request::List) {
            Err(Error::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
            other => panic!("{other:?}"),
        }
        // A late answer must not be taken for the next request's.
        let late = Frame {
            id: 1,
            body: Response::Lockers { lockers: vec![] },
        };
        let _ = write_frame(&mut &daemon, &late);
        assert!(matches!(conn.request(Request::List), Err(Error::Io(_))));
    }
}
