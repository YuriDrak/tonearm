//! Local control of a running daemon, for the person who self-hosts it:
//! `tonearmd pair`, `tonearmd devices`, `tonearmd forget ID`, `tonearmd status`.
//!
//! The daemon listens on a Unix socket in its data directory
//! (`control.sock`, mode 0600: only its user, or root, can use it). Each
//! connection sends one line and reads the answer until EOF. The socket never
//! leaves the machine; pairing codes are not printed to the log.

use std::path::{Path, PathBuf};

pub const SOCKET: &str = "control.sock";

/// A request from the socket, answered by the daemon's main loop.
#[derive(Debug)]
pub enum Request {
    Pair { minutes: u64 },
    Devices,
    Forget { id: String },
    Status,
}

impl Request {
    pub fn parse(line: &str) -> Result<Request, String> {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("pair") => {
                let minutes = match words.next() {
                    Some(m) => m
                        .parse()
                        .map_err(|_| format!("not a number of minutes: {m}"))?,
                    None => 10,
                };
                if !(1..=60).contains(&minutes) {
                    return Err("the pairing window lasts 1 to 60 minutes".into());
                }
                Ok(Request::Pair { minutes })
            }
            Some("devices") => Ok(Request::Devices),
            Some("forget") => words
                .next()
                .map(|id| Request::Forget { id: id.to_owned() })
                .ok_or_else(|| "forget needs a device id (see `tonearmd devices`)".into()),
            Some("status") => Ok(Request::Status),
            Some(other) => Err(format!("unknown command {other}")),
            None => Err("empty command".into()),
        }
    }
}

#[cfg(unix)]
pub mod server {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::sync::{mpsc, oneshot};

    pub type Incoming = (Request, oneshot::Sender<String>);

    /// Listens on `<dir>/control.sock`; requests go to `tx`.
    pub fn listen(dir: &Path, tx: mpsc::Sender<Incoming>) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(SOCKET);
        // A socket left by a crashed daemon.
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let (r, mut w) = stream.into_split();
                    let mut line = String::new();
                    if BufReader::new(r).read_line(&mut line).await.is_err() {
                        return;
                    }
                    let answer = match Request::parse(&line) {
                        Ok(req) => {
                            let (otx, orx) = oneshot::channel();
                            if tx.send((req, otx)).await.is_err() {
                                "error: the daemon is shutting down\n".to_owned()
                            } else {
                                orx.await.unwrap_or_default()
                            }
                        }
                        Err(e) => format!("error: {e}\n"),
                    };
                    let _ = w.write_all(answer.as_bytes()).await;
                });
            }
        });
        Ok(())
    }
}

/// Where a running daemon's socket may be: `--data-dir` first, then the
/// usual places (user install, system service).
pub fn candidates(explicit: Option<&Path>, default: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(d) = explicit {
        v.push(d.join(SOCKET));
    }
    v.push(default.join(SOCKET));
    v.push(PathBuf::from("/var/lib/tonearmd").join(SOCKET));
    v.dedup();
    v
}

/// Sends `line` to a running daemon and returns its answer.
#[cfg(unix)]
pub fn send(sockets: &[PathBuf], line: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    let mut last = String::new();
    for path in sockets {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(mut s) => {
                s.write_all(format!("{line}\n").as_bytes())
                    .map_err(|e| e.to_string())?;
                let mut out = String::new();
                s.read_to_string(&mut out).map_err(|e| e.to_string())?;
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(format!(
                    "{}: permission denied (run as the hub's user, or with sudo)",
                    path.display()
                ));
            }
            Err(e) => last = format!("{}: {e}", path.display()),
        }
    }
    Err(format!(
        "no running hub found ({last}). Is tonearmd running? Pass --data-dir if it uses another directory"
    ))
}

#[cfg(not(unix))]
pub fn send(_: &[PathBuf], _: &str) -> Result<String, String> {
    Err("the control commands need a Unix system".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert!(matches!(
            Request::parse("pair\n"),
            Ok(Request::Pair { minutes: 10 })
        ));
        assert!(matches!(
            Request::parse("pair 30"),
            Ok(Request::Pair { minutes: 30 })
        ));
        assert!(Request::parse("pair 0").is_err());
        assert!(Request::parse("pair soon").is_err());
        assert!(matches!(
            Request::parse("forget abc"),
            Ok(Request::Forget { .. })
        ));
        assert!(Request::parse("forget").is_err());
        assert!(matches!(Request::parse("devices"), Ok(Request::Devices)));
        assert!(Request::parse("reboot").is_err());
    }
}
