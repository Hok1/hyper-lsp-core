//! Isolated authority evidence. Only touches newly generated files.
use hyper_lsp_core::{
    shared::{
        Analysis, Runtime, WorkspaceFiles,
        probe::{AFTER_INSERT, Authority, Pinned},
    },
    *,
};
use std::{
    fs::{self, File, OpenOptions},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Instant,
};
const ROOT: &str = "file:///boundary/";
const PAIR: [&str; 2] = ["file:///boundary/a", "file:///boundary/b"];
fn setup(i: usize) -> (PathBuf, Arc<Budget>, Runtime, Analysis) {
    let dir = std::env::temp_dir().join(format!("guard-test-{}-{i}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    for path in ["a", "b"] {
        fs::write(dir.join("src").join(path), "old").unwrap();
    }
    let budget = Arc::new(Budget::new(1_000_000));
    let rt = Runtime::open_cached("W", ROOT, budget.clone(), &dir.join("db"), 100_000_000).unwrap();
    let id = Analysis {
        provider: "synthetic".into(),
        version: 1,
        config: "fixed".into(),
    };
    rt.install(id.clone(), 256, |_, s, _| Ok(s.as_bytes().to_vec()))
        .unwrap();
    (dir, budget, rt, id)
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(h: *mut std::ffi::c_void, info: *mut u32) -> i32;
}
fn identity(f: &File) -> [u32; 3] {
    let mut info = [0u32; 13];
    // SAFETY: 52-byte BY_HANDLE_FILE_INFORMATION on Windows, file remains live.
    assert_ne!(
        unsafe { GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) },
        0
    );
    [info[7], info[11], info[12]]
}
struct Host {
    dir: PathBuf,
    active: AtomicUsize,
    gate: RwLock<()>,
    ids: [[u32; 3]; 2],
    opt_in: bool,
}
impl Host {
    fn new(home: &Path, opt_in: bool) -> Self {
        let dir = home.join("src");
        let ids = ["a", "b"].map(|name| identity(&File::open(dir.join(name)).unwrap()));
        Self {
            dir,
            ids,
            opt_in,
            active: AtomicUsize::new(0),
            gate: RwLock::new(()),
        }
    }
    fn check(&self) -> Result<()> {
        match self.active.load(SeqCst) {
            0 => Ok(()),
            1 => Err(Error::Denied),
            _ => Err(Error::Stale),
        }
    }
    fn index(&self, uri: &str) -> Result<usize> {
        PAIR.iter().position(|s| *s == uri).ok_or(Error::Denied)
    }
}
impl WorkspaceFiles for Host {
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for u in PAIR {
            self.check()?;
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            f(u)?;
        }
        Ok(())
    }
    fn current(&self) -> bool {
        self.check().is_ok()
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        self.check()?;
        let name = ["a", "b"][self.index(uri)?];
        let text = fs::read_to_string(self.dir.join(name)).map_err(|_| Error::Missing)?;
        self.check()?;
        Ok(text.into())
    }
    fn authority(&self) -> Option<&dyn Authority> {
        if self.opt_in { Some(self) } else { None }
    }
}
impl Authority for Host {
    fn pin(&self, uris: &[&str]) -> Result<Box<dyn Pinned + '_>> {
        let grant = self.gate.try_read().map_err(|_| Error::Conflict)?;
        self.check()?;
        // The fixture parent is fixed. Pin the only mutable directory against rename.
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(0x02000000)
            .share_mode(3)
            .open(&self.dir)
            .map_err(|_| Error::Conflict)?;
        let mut locks = Vec::with_capacity(uris.len());
        for uri in uris {
            let i = self.index(uri)?;
            let file = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(self.dir.join(["a", "b"][i]))
                .map_err(|_| Error::Conflict)?;
            if identity(&file) != self.ids[i] {
                return Err(Error::Stale);
            }
            locks.push(file);
        }
        Ok(Box::new((grant, directory, locks)))
    }
}

#[test]
fn guard_order_and_windows_conflicts() {
    for mode in 0..10 {
        let (dir, budget, rt, id) = setup(mode);
        let files = Arc::new(Host::new(&dir, true));
        let h = rt.session("S").unwrap().handle_with_files(files.clone());
        let c = Cancellation::default();
        let mut batch = h.probe(&id, "S", h.revision(), &c, 32).unwrap();
        for uri in PAIR {
            let snap = h.read("S", uri).unwrap();
            assert_eq!(batch.read(uri, &snap).unwrap().as_slice(), b"old");
        }
        let path = files.dir.join("a");
        let mut existing = None;
        let injection = Arc::new(std::sync::OnceLock::<Instant>::new());
        match mode {
            1 | 2 => {
                let _exclusive = files.gate.write().unwrap();
                files.active.store(mode, SeqCst);
            }
            3 => fs::write(&path, "new").unwrap(),
            4 => {
                fs::rename(&path, files.dir.join("saved")).unwrap();
                fs::write(&path, "old").unwrap();
            }
            5 => existing = Some(OpenOptions::new().write(true).open(&path).unwrap()),
            6..=9 => {
                let other = files.clone();
                let stop = c.clone();
                let stamp = injection.clone();
                AFTER_INSERT.set(Some(Box::new(move||{
                    std::thread::spawn(move||{
                        let t=Instant::now();
                        assert!(other.gate.try_write().is_err());
                        let ui=t.elapsed().as_micros();
                        assert!(OpenOptions::new().write(true).open(other.dir.join("a")).is_err());
                        assert!(fs::rename(other.dir.join("a"),other.dir.join("moved")).is_err());
                        assert!(fs::rename(&other.dir,other.dir.with_extension("moved")).is_err());
                        stamp.set(Instant::now()).unwrap(); if mode==9 {stop.cancel();}
                        println!("GUARD injected={mode} try_write_us={ui} write_blocked=true rename_blocked=true");
                    }).join().unwrap();
                })));
            }
            _ => {}
        }
        let outcome = batch.finish();
        if let Some(at) = injection.get() {
            let elapsed = at.elapsed().as_micros();
            assert!(files.gate.try_write().is_ok());
            println!("GUARD injected={mode} to_finish_us={elapsed}");
        }
        drop(existing);
        let writes = rt.cache_stats().unwrap().writes;
        println!("GUARD mode={mode} finish={outcome:?} writes={writes}");
        match mode {
            0 | 6..=8 => {
                assert_eq!(outcome, Ok(()));
                assert_eq!(writes, 2);
            }
            9 => {
                assert_eq!(outcome, Err(Error::Cancelled));
                assert_eq!(writes, 0);
            }
            _ => {
                assert!(outcome.is_err());
                assert_eq!(writes, 0);
            }
        }
        assert!(AFTER_INSERT.take().is_none());
        if matches!(mode, 6..=8) {
            let _write = files.gate.try_write().unwrap();
            if mode == 8 {
                fs::write(path, "new").unwrap();
            } else {
                files.active.store(mode - 5, SeqCst);
            }
        }
        if matches!(mode, 6 | 7) {
            assert!(h.file_facts("S", &id, PAIR[0], &c).is_err());
        }
        if mode == 8 {
            assert_eq!(
                h.file_facts("S", &id, PAIR[0], &c).unwrap().as_slice(),
                b"new"
            );
        }
        drop((h, files, rt));
        assert_eq!(budget.in_use(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn legacy_digest_does_not_guard_commit() {
    for mode in 1..=3 {
        let (dir, budget, rt, id) = setup(100 + mode);
        let files = Arc::new(Host::new(&dir, false));
        let h = rt.session("S").unwrap().handle_with_files(files.clone());
        let c = Cancellation::default();
        assert!(matches!(
            h.probe(&id, "S", h.revision(), &c, 32),
            Err(Error::Unavailable)
        ));
        assert_eq!(rt.cache_stats().unwrap().writes, 0);
        let writer = files.clone();
        AFTER_INSERT.set(Some(Box::new(move || {
            std::thread::spawn(move || {
                if mode == 3 {
                    fs::write(writer.dir.join("a"), "new").unwrap();
                } else {
                    writer.active.store(mode, SeqCst);
                }
            })
            .join()
            .unwrap();
        })));
        let result = h.file_facts("S", &id, PAIR[0], &c);
        assert_eq!(rt.cache_stats().unwrap().writes, 1);
        let second = h.file_facts("S", &id, PAIR[0], &c);
        println!(
            "GUARD ordinary mode={mode} delivered={} later_read={} hits={} writes={}",
            result.is_ok(),
            second.is_ok(),
            rt.cache_stats().unwrap().hits,
            rt.cache_stats().unwrap().writes
        );
        if mode == 3 {
            assert_eq!(result.unwrap().as_slice(), b"old");
            assert_eq!(second.unwrap().as_slice(), b"new");
            assert_eq!(rt.cache_stats().unwrap().hits, 0);
        } else {
            assert!(result.is_err() && second.is_err());
        }
        drop((h, files, rt));
        assert_eq!(budget.in_use(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
