use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use crate::config::Dev;

use super::{Endpoint, Server};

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

    pub(super) fn new(runtime: &Path, display: &Path, dev: Dev) -> io::Result<Self> {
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
            io_timeout: self.dev.ipc_io_timeout(),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}
