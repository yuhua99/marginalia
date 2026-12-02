use std::fs::{self, File, TryLockError};
use std::hash::{BuildHasher, RandomState};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::repo::Repo;
use crate::session::Session;

pub struct Store {
    dir: PathBuf,
}

pub struct Watch {
    _watcher: RecommendedWatcher,
    rx: Receiver<()>,
}

pub struct Open {
    _file: File,
}

pub fn xdg_dir(var: &str, fallback: &str) -> Result<PathBuf> {
    let base = match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => PathBuf::from(std::env::var_os("HOME").context("HOME not set")?).join(fallback),
    };
    Ok(base.join("marginalia"))
}

impl Store {
    pub fn open(git_dir: &Path) -> Result<Store> {
        let dir = git_dir.join("marginalia");
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Store { dir })
    }

    pub fn new_id(&self) -> String {
        loop {
            let id = format!(
                "{:04x}",
                RandomState::new().hash_one(SystemTime::now()) & 0xffff
            );
            if !self.path(&id).exists() {
                return id;
            }
        }
    }

    pub fn load(&self, id: &str) -> Result<Session> {
        valid(id)?;
        let text = fs::read_to_string(self.path(id)).with_context(|| format!("no session {id}"))?;
        let mut session: Session = serde_json::from_str(&text)
            .with_context(|| format!("parse session {id} (one of an older mrg?)"))?;
        session.id = id.to_string();
        Ok(session)
    }

    pub fn save(&self, session: &Session) -> Result<()> {
        let path = self.path(&session.id);
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(session)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn update<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Session) -> Result<T>,
    ) -> Result<(Session, T)> {
        valid(id)?;
        if !self.exists(id) {
            bail!("no session {id}");
        }
        let lock = File::create(self.dir.join(format!("{id}.lock")))?;
        lock.lock()?;
        let mut session = self.load(id)?;
        let before = serde_json::to_string_pretty(&session)?;
        let out = f(&mut session)?;
        if serde_json::to_string_pretty(&session)? != before {
            self.save(&session)?;
        }
        Ok((session, out))
    }

    pub fn watch(&self, id: &str) -> Result<Watch> {
        let name = format!("{id}.json");
        let (tx, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            if let Ok(e) = e
                && !e.kind.is_access()
                && e.paths
                    .iter()
                    .any(|p| p.file_name().is_some_and(|n| *n == *name))
            {
                let _ = tx.send(());
            }
        })?;
        watcher.watch(&self.dir, RecursiveMode::NonRecursive)?;
        Ok(Watch {
            _watcher: watcher,
            rx,
        })
    }

    pub fn exists(&self, id: &str) -> bool {
        self.path(id).exists()
    }

    pub fn hold_open(&self, id: &str) -> Result<Option<Open>> {
        if !self.exists(id) {
            return Ok(None);
        }
        let file = File::create(self.dir.join(format!("{id}.open")))?;
        file.lock_shared()?;
        Ok(Some(Open { _file: file }))
    }

    pub fn is_open(&self, id: &str) -> Result<bool> {
        let file = match File::open(self.dir.join(format!("{id}.open"))) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            file => file?,
        };
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub fn list(&self) -> Result<Vec<(Session, u64)>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some(stem) = path.file_stem() else {
                continue;
            };
            let id = stem.to_string_lossy();
            let updated = fs::metadata(&path)?
                .modified()?
                .duration_since(UNIX_EPOCH)?
                .as_secs();
            let Ok(session) = self.load(&id) else {
                continue;
            };
            out.push((session, updated));
        }
        out.sort_by_key(|s| std::cmp::Reverse(s.1));
        Ok(out)
    }

    pub fn delete(&self, repo: &Repo, id: &str) -> Result<()> {
        repo.forget(id)?;
        for ext in ["lock", "open"] {
            let _ = fs::remove_file(self.dir.join(format!("{id}.{ext}")));
        }
        fs::remove_file(self.path(id)).with_context(|| format!("delete session {id}"))
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

impl Watch {
    pub fn changed(&self) -> bool {
        self.rx.try_iter().count() > 0
    }

    pub fn wait(&self, timeout: Duration) {
        if self.rx.recv_timeout(timeout).is_ok() {
            self.changed();
        }
    }
}

fn valid(id: &str) -> Result<()> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid session id {id:?}");
    }
    Ok(())
}
