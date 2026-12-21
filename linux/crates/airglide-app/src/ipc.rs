//! Single-instance control socket: one newline-delimited JSON command per connection, one
//! JSON reply line back. Only the user who owns the running instance may connect.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcCommand {
    Toggle,
    ToggleCommand,
    Stop,
    Quit,
    Submit(String),
    Demo,
    Ping,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcResponse {
    Ok,
    Err(String),
}

/// Longest accepted command line (a submitted prompt included).
const MAX_LINE: u64 = 64 * 1024;

/// `$XDG_RUNTIME_DIR/airglide.sock`, else `/tmp/airglide-<uid>.sock`.
pub fn socket_path() -> PathBuf {
    socket_path_in(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        current_uid(),
    )
}

fn socket_path_in(runtime_dir: Option<PathBuf>, uid: u32) -> PathBuf {
    match runtime_dir
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("airglide.sock"))
        .filter(|path| path.as_os_str().len() <= 100)
    {
        Some(path) => path,
        None => PathBuf::from(format!("/tmp/airglide-{uid}.sock")),
    }
}

/// The real uid of this process (`/proc/self` is owned by it).
fn current_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX)
}

#[derive(Debug)]
pub enum BindError {
    AlreadyRunning,
    Io(std::io::Error),
}

impl From<std::io::Error> for BindError {
    fn from(error: std::io::Error) -> Self {
        BindError::Io(error)
    }
}

/// Binds the socket (inside a Tokio runtime). A dead instance's socket is replaced, but only
/// when it really is our own socket file.
pub fn bind(path: &Path) -> Result<UnixListener, BindError> {
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => return Err(BindError::AlreadyRunning),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            let meta = std::fs::symlink_metadata(path)?;
            if !meta.file_type().is_socket() || meta.uid() != current_uid() {
                return Err(BindError::Io(std::io::Error::other(format!(
                    "{} exists and is not our socket",
                    path.display()
                ))));
            }
            std::fs::remove_file(path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Removes the socket file when the server shuts down.
pub struct SocketFile(pub PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Answers commands until the listener fails. `handle` runs on the Tokio runtime.
pub async fn serve(
    listener: UnixListener,
    handle: impl Fn(IpcCommand) -> IpcResponse + Send + Sync + 'static,
) {
    let handle = Arc::new(handle);
    let owner = current_uid();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "control socket accept failed");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        if stream.peer_cred().map(|peer| peer.uid()).ok() != Some(owner) {
            continue;
        }
        let handle = handle.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            let response = match tokio::io::BufReader::new(read.take(MAX_LINE))
                .read_line(&mut line)
                .await
            {
                Ok(_) => match serde_json::from_str::<IpcCommand>(line.trim()) {
                    Ok(command) => handle(command),
                    Err(error) => IpcResponse::Err(format!("unknown command: {error}")),
                },
                Err(error) => IpcResponse::Err(error.to_string()),
            };
            let reply = serde_json::to_string(&response).unwrap_or_default() + "\n";
            let _ = write.write_all(reply.as_bytes()).await;
        });
    }
}

/// Sends one command and waits for the reply; `Ok(None)` when no instance is running.
pub fn send(path: &Path, command: &IpcCommand) -> std::io::Result<Option<IpcResponse>> {
    let mut stream = match std::os::unix::net::UnixStream::connect(path) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all((serde_json::to_string(command)? + "\n").as_bytes())?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(Some(serde_json::from_str(reply.trim())?))
}

/// `--toggle`, `--toggle-command`, `--stop`, `--quit`: talk to the running instance and exit.
pub fn run_client(command: &IpcCommand) -> ExitCode {
    let path = socket_path();
    match send(&path, command) {
        Ok(Some(IpcResponse::Ok)) => ExitCode::SUCCESS,
        Ok(Some(IpcResponse::Err(message))) => {
            eprintln!("airglide: {message}");
            ExitCode::FAILURE
        }
        Ok(None) => {
            eprintln!("Airglide isn't running. Start it with `airglide`.");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("airglide: could not reach {}: {error}", path.display());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A fresh directory for one test's socket, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let base = std::env::temp_dir();
            let root = if base.as_os_str().len() > 60 {
                PathBuf::from("/tmp")
            } else {
                base
            };
            let short_id = &uuid::Uuid::new_v4().simple().to_string()[..12];
            let dir = root.join(format!("ag-ipc-{short_id}"));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("s.sock")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn ask(path: &Path, command: IpcCommand) -> Option<IpcResponse> {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || send(&path, &command))
            .await
            .unwrap()
            .unwrap()
    }

    #[test]
    fn socket_path_prefers_the_runtime_dir() {
        assert_eq!(
            socket_path_in(Some("/run/user/1000".into()), 1000),
            PathBuf::from("/run/user/1000/airglide.sock")
        );
        assert_eq!(
            socket_path_in(None, 1000),
            PathBuf::from("/tmp/airglide-1000.sock")
        );
        assert_eq!(
            socket_path_in(Some("relative".into()), 7),
            PathBuf::from("/tmp/airglide-7.sock")
        );
    }

    #[test]
    fn wire_format_is_plain_json() {
        assert_eq!(
            serde_json::to_string(&IpcCommand::ToggleCommand).unwrap(),
            r#""ToggleCommand""#
        );
        assert_eq!(
            serde_json::to_string(&IpcCommand::Submit("open files".into())).unwrap(),
            r#"{"Submit":"open files"}"#
        );
        assert_eq!(
            serde_json::from_str::<IpcResponse>(r#"{"Err":"no"}"#).unwrap(),
            IpcResponse::Err("no".into())
        );
    }

    #[tokio::test]
    async fn server_and_client_round_trip() {
        let dir = TempDir::new();
        let path = dir.socket();
        assert_eq!(
            ask(&path, IpcCommand::Ping).await,
            None,
            "nothing running yet"
        );

        let listener = bind(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let seen = Arc::new(Mutex::new(vec![]));
        let record = seen.clone();
        tokio::spawn(serve(listener, move |command| {
            record.lock().unwrap().push(command.clone());
            match command {
                IpcCommand::Submit(text) if text.is_empty() => IpcResponse::Err("empty".into()),
                _ => IpcResponse::Ok,
            }
        }));

        for command in [
            IpcCommand::Ping,
            IpcCommand::ToggleCommand,
            IpcCommand::Stop,
            IpcCommand::Quit,
        ] {
            assert_eq!(ask(&path, command).await, Some(IpcResponse::Ok));
        }
        assert_eq!(
            ask(&path, IpcCommand::Submit(String::new())).await,
            Some(IpcResponse::Err("empty".into()))
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [
                IpcCommand::Ping,
                IpcCommand::ToggleCommand,
                IpcCommand::Stop,
                IpcCommand::Quit,
                IpcCommand::Submit(String::new())
            ]
        );
        assert!(matches!(bind(&path), Err(BindError::AlreadyRunning)));
    }

    #[tokio::test]
    async fn stale_sockets_are_replaced_and_other_files_kept() {
        let (dir, other) = (TempDir::new(), TempDir::new());
        let path = dir.socket();
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists(), "a crashed instance leaves its socket behind");
        let listener = bind(&path).expect("stale socket replaced");
        tokio::spawn(serve(listener, |_| IpcResponse::Ok));
        assert_eq!(ask(&path, IpcCommand::Ping).await, Some(IpcResponse::Ok));

        let file = other.socket();
        std::fs::write(&file, b"not a socket").unwrap();
        assert!(matches!(bind(&file), Err(BindError::Io(_))));
        assert_eq!(std::fs::read(&file).unwrap(), b"not a socket");

        {
            let _guard = SocketFile(file.clone());
        }
        assert!(!file.exists(), "the guard removes the socket file");
    }
}
