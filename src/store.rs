//! Disk: state file, history log, socket path. All under one private directory.

use pom::core::{CorruptState, Entry, Model};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;

pub struct Store {
    dir: PathBuf,
}

#[derive(Debug)]
pub enum StoreError {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    Version(PathBuf, u32),
    Corrupt(PathBuf, CorruptState),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            StoreError::Parse(p, e) => write!(f, "{}: unreadable state ({e}); run `pom reset` to start fresh", p.display()),
            StoreError::Version(p, v) => write!(f, "{}: state version {v} is newer than this pom ({VERSION})", p.display()),
            StoreError::Corrupt(p, e) => write!(f, "{}: {e}; run `pom reset` to start fresh", p.display()),
        }
    }
}

impl std::error::Error for StoreError {}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    model: Model,
}

impl Store {
    /// `$POM_HOME`, else `$XDG_STATE_HOME/pom`, else `~/.local/state/pom`.
    pub fn open() -> Result<Store, StoreError> {
        let dir = if let Some(d) = std::env::var_os("POM_HOME").filter(|d| !d.is_empty()) {
            PathBuf::from(d)
        } else if let Some(d) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
            PathBuf::from(d).join("pom")
        } else {
            let home = std::env::var_os("HOME").ok_or_else(|| {
                StoreError::Io(PathBuf::from("~"), std::io::Error::other("HOME is not set"))
            })?;
            PathBuf::from(home).join(".local/state/pom")
        };
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| StoreError::Io(dir.clone(), e))?;
        Ok(Store { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn socket(&self) -> PathBuf {
        self.dir.join("pom.sock")
    }
    fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }
    fn history(&self) -> PathBuf {
        self.dir.join("history.jsonl")
    }

    pub fn load(&self) -> Result<Option<Model>, StoreError> {
        let path = self.state();
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StoreError::Io(path, e)),
        };
        let saved: Saved = serde_json::from_str(&text).map_err(|e| StoreError::Parse(path.clone(), e.to_string()))?;
        if saved.version != VERSION {
            return Err(StoreError::Version(path, saved.version));
        }
        saved.model.validate().map(Some).map_err(|e| StoreError::Corrupt(path, e))
    }

    /// Write-then-rename so a crash never leaves half a file.
    pub fn save(&self, model: &Model) -> Result<(), StoreError> {
        let path = self.state();
        let tmp = self.dir.join("state.json.tmp");
        let body = serde_json::to_vec_pretty(&Saved { version: VERSION, model: model.clone() })
            .map_err(|e| StoreError::Parse(path.clone(), e.to_string()))?;
        let write = || -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            f.write_all(&body)?;
            f.sync_data()?;
            fs::rename(&tmp, &path)
        };
        write().map_err(|e| StoreError::Io(path.clone(), e))
    }

    pub fn append(&self, entry: &Entry) -> Result<(), StoreError> {
        let path = self.history();
        let mut line = serde_json::to_vec(entry).map_err(|e| StoreError::Parse(path.clone(), e.to_string()))?;
        line.push(b'\n');
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut f| f.write_all(&line))
            .map_err(|e| StoreError::Io(path, e))
    }

    pub fn reset(&self) -> Result<bool, StoreError> {
        let path = self.state();
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(StoreError::Io(path, e)),
        }
    }
}
