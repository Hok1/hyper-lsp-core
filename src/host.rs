use super::*;
use std::{collections::BTreeMap, sync::RwLock};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Denied,
    Missing,
    Stale,
    Conflict,
    BudgetExceeded,
    Cancelled,
    Invalid,
    Unavailable,
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub text: Arc<str>,
    pub version: i64,
    pub revision: u64,
}
#[derive(Clone, Debug)]
pub enum Change {
    Deleted {
        uri: String,
    },
    Renamed {
        old: String,
        uri: String,
    },
    Rescan {
        files: BTreeMap<String, Arc<str>>,
    },
    Edit {
        session: String,
        document: Document,
        text: Arc<str>,
    },
    Saved {
        uri: String,
        text: Arc<str>,
    },
    Close {
        session: String,
        uri: String,
    },
}
#[derive(Clone, Debug)]
pub struct Applied {
    pub revision: u64,
    pub pending: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Fact {
    File {
        digest: String,
        complete: bool,
    },
    Symbol {
        item: Item,
        qualified_name: String,
        module: String,
        signature: String,
    },
    Edge {
        source: String,
        target: String,
        relation: String,
        range: Range,
    },
    Route(Route),
    Extension {
        provider: String,
        key: String,
        value: Vec<u8>,
    },
}
pub struct Replacement {
    pub uri: String,
    pub facts: Vec<Fact>,
}
pub struct Budget {
    available: Arc<std::sync::atomic::AtomicUsize>,
}
pub struct Lease {
    budget: Arc<std::sync::atomic::AtomicUsize>,
    bytes: usize,
}
impl Budget {
    pub fn new(bytes: usize) -> Self {
        Self {
            available: Arc::new(bytes.into()),
        }
    }
    pub fn reserve(&self, bytes: usize) -> Result<Lease> {
        let mut left = self.available.load(Ordering::Acquire);
        loop {
            let next = left.checked_sub(bytes).ok_or(Error::BudgetExceeded)?;
            match self.available.compare_exchange_weak(
                left,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => left = actual,
            }
        }
        Ok(Lease {
            budget: self.available.clone(),
            bytes,
        })
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.budget.fetch_add(self.bytes, Ordering::Release);
    }
}
pub trait HostServices: Send + Sync {
    fn reserve(&self, bytes: usize) -> Result<Lease>;
    fn read_dependency(&self, _uri: &str) -> Result<Arc<str>> {
        Err(Error::Denied)
    }
    fn submit(
        &self,
        _revision: u64,
        _changes: &[Replacement],
        _cancel: &Cancellation,
    ) -> Result<u64> {
        Err(Error::Unavailable)
    }
    fn progress(&self, _done: u64, _total: u64) {}
    fn log(&self, _message: &str) {}
    fn list(&self) -> Vec<String>;
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<Applied>>;
    fn read(&self, session: &str, uri: &str) -> Result<Snapshot>;
    fn revision(&self) -> u64;
    fn apply(&self, changes: &[Change]) -> Result<Applied>;
    fn release(&self, session: Option<&str>);
}
pub struct Handle {
    pub workspace: String,
    pub host: Arc<dyn HostServices>,
}
impl std::ops::Deref for Handle {
    type Target = dyn HostServices;
    fn deref(&self) -> &Self::Target {
        self.host.as_ref()
    }
}
#[derive(Default)]
struct State {
    listeners: Vec<std::sync::mpsc::SyncSender<Applied>>,
    revision: u64,
    base: BTreeMap<String, Arc<str>>,
    overlays: BTreeMap<(String, String), (i64, Arc<str>)>,
}
pub struct MemoryHost {
    dependencies: BTreeMap<String, Arc<str>>,
    budget: Budget,
    root: String,
    state: RwLock<State>,
}
impl MemoryHost {
    /// Inject only trusted, explicitly authorized external snapshots.
    pub fn with_dependencies(mut self, mut grants: BTreeMap<String, Arc<str>>) -> Self {
        grants.retain(|key, _| !key.starts_with(&self.root));
        self.dependencies = grants;
        self
    }
    fn check(&self, uri: &str) -> Result<()> {
        let path = uri.strip_prefix(&self.root).ok_or(Error::Denied)?;
        let lower = path.to_ascii_lowercase();
        if !self.root.ends_with('/')
            || path.contains(['\\', '?', '#', ':', ' ', '\0'])
            || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            || ["%2e", "%2f", "%5c", "%00", "%25", "%3a"]
                .iter()
                .any(|x| lower.contains(x))
        {
            Err(Error::Denied)
        } else {
            Ok(())
        }
    }
    pub fn new(root: &str, bytes: usize, revision: u64, base: BTreeMap<String, Arc<str>>) -> Self {
        Self {
            dependencies: Default::default(),
            budget: Budget::new(bytes),
            root: root.into(),
            state: RwLock::new(State {
                revision,
                base,
                ..Default::default()
            }),
        }
    }
}
impl HostServices for MemoryHost {
    fn read_dependency(&self, uri: &str) -> Result<Arc<str>> {
        self.dependencies.get(uri).cloned().ok_or(Error::Denied)
    }
    fn reserve(&self, bytes: usize) -> Result<Lease> {
        self.budget.reserve(bytes)
    }
    fn list(&self) -> Vec<String> {
        self.state
            .read()
            .unwrap()
            .base
            .keys()
            .filter(|u| self.check(u).is_ok())
            .cloned()
            .collect()
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<Applied>> {
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        self.state.write().unwrap().listeners.push(tx);
        Ok(rx)
    }
    fn revision(&self) -> u64 {
        self.state.read().unwrap().revision
    }
    fn read(&self, session: &str, uri: &str) -> Result<Snapshot> {
        self.check(uri)?;
        let s = self.state.read().unwrap();
        let (version, text) = match s.overlays.get(&(session.into(), uri.into())) {
            Some(x) => x.clone(),
            None => (1, s.base.get(uri).ok_or(Error::Missing)?.clone()),
        };
        Ok(Snapshot {
            version,
            text,
            revision: s.revision,
        })
    }
    fn apply(&self, changes: &[Change]) -> Result<Applied> {
        let mut s = self.state.write().unwrap();
        for change in changes {
            match change {
                Change::Renamed { old, uri } => {
                    self.check(old)?;
                    self.check(uri)?
                }
                Change::Rescan { files } => {
                    for uri in files.keys() {
                        self.check(uri)?
                    }
                }
                Change::Edit { document, .. } => self.check(&document.uri)?,
                Change::Saved { uri, .. } | Change::Deleted { uri } | Change::Close { uri, .. } => {
                    self.check(uri)?
                }
            }
        }
        let mut edits = s.overlays.clone();
        for change in changes {
            match change {
                Change::Edit {
                    session,
                    document: d,
                    text,
                } => {
                    let key = (session.clone(), d.uri.clone());
                    if let Some((v, t)) = edits.get(&key) {
                        if *v > d.version {
                            return Err(Error::Stale);
                        }
                        if *v == d.version && t != text {
                            return Err(Error::Conflict);
                        }
                    }
                    edits.insert(key, (d.version, text.clone()));
                }
                Change::Close { session, uri } => {
                    edits.remove(&(session.clone(), uri.clone()));
                }
                _ => {}
            }
        }
        let mut dirty = false;
        for change in changes {
            match change {
                Change::Deleted { uri } => dirty |= s.base.remove(uri).is_some(),
                Change::Renamed { old, uri } if old != uri => {
                    if let Some(text) = s.base.remove(old) {
                        s.base.insert(uri.clone(), text);
                        dirty = true;
                    }
                }
                Change::Rescan { files } if files != &s.base => {
                    s.base = files.clone();
                    dirty = true;
                }
                Change::Saved { uri, text } if s.base.get(uri) != Some(text) => {
                    s.base.insert(uri.clone(), text.clone());
                    dirty = true;
                }
                _ => {}
            }
        }
        s.revision += u64::from(dirty);
        s.overlays = edits;
        let event = Applied {
            revision: s.revision,
            pending: dirty,
        };
        if dirty {
            s.listeners.retain(|tx| tx.try_send(event.clone()).is_ok())
        }
        Ok(event)
    }
    fn release(&self, session: Option<&str>) {
        self.state
            .write()
            .unwrap()
            .overlays
            .retain(|(id, _), _| session.is_some_and(|s| s != id))
    }
}
