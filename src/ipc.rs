use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{Dev, millis};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    Show = 1,
    Daemon,
    Hide,
    Quit,
    Toggle,
}

impl Command {
    fn decode(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Show),
            2 => Some(Self::Daemon),
            3 => Some(Self::Hide),
            4 => Some(Self::Quit),
            5 => Some(Self::Toggle),
            _ => None,
        }
    }
}

pub struct Endpoint {
    socket: PathBuf,
    lock: PathBuf,
    dev: Dev,
}

impl Endpoint {
    pub fn from_environment(dev: Dev) -> io::Result<Self> {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR must be an absolute path"))?;
        let display = env::var_os("WAYLAND_DISPLAY")
            .filter(|name| !name.is_empty())
            .ok_or_else(|| io::Error::other("WAYLAND_DISPLAY is not set"))?;
        Self::new(&runtime, &runtime.join(display), dev)
    }

    fn new(runtime: &Path, display: &Path, dev: Dev) -> io::Result<Self> {
        let directory = runtime.join("clipboard-manager");
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }

        let canonical_display = display.canonicalize();
        let display = canonical_display.as_deref().unwrap_or(display);
        let hash = BuildHasherDefault::<DefaultHasher>::new().hash_one(display);
        let name = format!("{hash:016x}");
        Ok(Self {
            socket: directory.join(format!("{name}.sock")),
            lock: directory.join(format!("{name}.lock")),
            dev,
        })
    }

    pub fn try_lock(&self) -> io::Result<Option<File>> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&self.lock)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    pub fn route(&self, command: Command) -> io::Result<Option<File>> {
        wait_until_ready(self.dev, || {
            if let Some(lock) = self.try_lock()? {
                return Ok(Some(Some(lock)));
            }
            Ok(self.send(command)?.then_some(None))
        })
    }

    pub fn wait_for_daemon(
        &self,
        mut check_child: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        wait_until_ready(self.dev, || {
            check_child()?;
            Ok(self.send(Command::Daemon)?.then_some(()))
        })
    }

    fn send(&self, command: Command) -> io::Result<bool> {
        let stream = match UnixStream::connect(&self.socket) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        match Self::exchange(stream, command, millis(self.dev.ipc_io_timeout_ms)) {
            Ok(()) => Ok(true),
            // A second toggle could undo the first when only the reply was lost.
            Err(error) if command == Command::Toggle => Err(io::Error::other(format!(
                "The toggle command could not be confirmed: {error}"
            ))),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn exchange(mut stream: UnixStream, command: Command, timeout: Duration) -> io::Result<()> {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(&[command as u8])?;
        if read_byte(&stream)? == 1 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "Failed to execute the {command:?} command"
            )))
        }
    }

    pub fn listen(self, lock: File) -> io::Result<Server> {
        // The lock outlives the socket, including across graceful shutdown.
        match fs::remove_file(&self.socket) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&self.socket)?;
        Ok(Server {
            listener,
            socket: self.socket,
            _lock: lock,
            io_timeout: millis(self.dev.ipc_io_timeout_ms),
        })
    }
}

fn read_byte(mut stream: &UnixStream) -> io::Result<u8> {
    let mut byte = [0];
    stream.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn wait_until_ready<T>(
    dev: Dev,
    mut check: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<T> {
    let deadline = Instant::now() + millis(dev.ipc_startup_timeout_ms);
    loop {
        if let Some(result) = check()? {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "The clipboard manager did not respond",
            ));
        }
        thread::sleep(
            millis(dev.ipc_retry_delay_ms).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

pub struct Server {
    listener: UnixListener,
    socket: PathBuf,
    _lock: File,
    io_timeout: Duration,
}

impl Server {
    pub fn start(
        &self,
        mut dispatch: impl FnMut(Command, Reply) + Send + 'static,
    ) -> io::Result<()> {
        let listener = self.listener.try_clone()?;
        let timeout = self.io_timeout;
        thread::Builder::new()
            .name("clipboard-ipc".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let stream = match stream {
                        Ok(stream) => stream,
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        Err(error) => {
                            eprintln!("clipboard-manager: Local socket error: {error}");
                            break;
                        }
                    };
                    if stream.set_read_timeout(Some(timeout)).is_ok()
                        && let Ok(byte) = read_byte(&stream)
                        && let Some(command) = Command::decode(byte)
                    {
                        dispatch(command, Reply(stream));
                    }
                }
            })?;
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}

pub struct Reply(UnixStream);

impl Reply {
    pub fn send(mut self, success: bool) {
        let _ = self.0.write_all(&[u8::from(success)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_encoding_accepts_only_supported_commands() {
        for command in [
            Command::Show,
            Command::Daemon,
            Command::Hide,
            Command::Quit,
            Command::Toggle,
        ] {
            assert_eq!(Command::decode(command as u8), Some(command));
        }
        assert_eq!(Command::decode(0), None);
        assert_eq!(Command::decode(6), None);
    }

    #[test]
    fn lock_excludes_other_starters_and_recovers_stale_socket() {
        let runtime = env::temp_dir().join(format!("clipboard-ipc-test-{}", std::process::id()));
        fs::create_dir(&runtime).unwrap();
        let display = runtime.join("wayland-0");
        let endpoint = Endpoint::new(&runtime, &display, Dev::default()).unwrap();
        let second = Endpoint::new(&runtime, &display, Dev::default()).unwrap();
        let lock = endpoint.try_lock().unwrap().unwrap();
        assert!(second.try_lock().unwrap().is_none());
        drop(UnixListener::bind(&endpoint.socket).unwrap());

        let server = endpoint.listen(lock).unwrap();
        let client = thread::spawn(move || second.route(Command::Show).unwrap());
        let (stream, _) = server.listener.accept().unwrap();
        assert_eq!(
            Command::decode(read_byte(&stream).unwrap()),
            Some(Command::Show)
        );
        Reply(stream).send(true);
        assert!(client.join().unwrap().is_none());

        let second = Endpoint::new(&runtime, &display, Dev::default()).unwrap();
        let client = thread::spawn(move || second.route(Command::Toggle).unwrap_err());
        let (stream, _) = server.listener.accept().unwrap();
        assert_eq!(
            Command::decode(read_byte(&stream).unwrap()),
            Some(Command::Toggle)
        );
        drop(stream);
        assert!(
            client
                .join()
                .unwrap()
                .to_string()
                .contains("toggle command could not be confirmed")
        );

        let socket = server.socket.clone();
        drop(server);
        assert!(!socket.exists());
        assert!(
            Endpoint::new(&runtime, &display, Dev::default())
                .unwrap()
                .try_lock()
                .unwrap()
                .is_some()
        );
        fs::remove_dir_all(runtime).unwrap();
    }
}
