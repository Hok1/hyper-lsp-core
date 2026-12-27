#![cfg(windows)]
use hyper_lsp_core::{shared::*, *};
use std::{
    fs::{self, File, OpenOptions},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Instant,
};
const ROOT: &str = "file:///w/";
const A: &str = "file:///w/A.java";
#[repr(C)]
#[derive(Default)]
struct Overlapped {
    internal: usize,
    high: usize,
    offset: u64,
    event: usize,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadDirectoryChangesW(
        dir: usize,
        buf: *mut u32,
        len: u32,
        tree: i32,
        filter: u32,
        actual: *mut u32,
        ov: *mut Overlapped,
        callback: usize,
    ) -> i32;
    fn GetOverlappedResult(dir: usize, ov: *mut Overlapped, n: *mut u32, wait: i32) -> i32;
    fn WaitForSingleObject(dir: usize, ms: u32) -> u32;
    fn CancelIoEx(dir: usize, ov: *mut Overlapped) -> i32;
    fn GetFileInformationByHandle(file: usize, data: *mut u32) -> i32;
}
fn identity(p: &Path) -> (u32, u32, u32) {
    let f = File::open(p).unwrap();
    let mut v = [0u32; 13];
    // BY_HANDLE_FILE_INFORMATION has 13 DWORDs including three FILETIMEs.
    assert_ne!(
        unsafe { GetFileInformationByHandle(f.as_raw_handle() as usize, v.as_mut_ptr()) },
        0
    );
    (v[7], v[11], v[12])
}
fn notify(root: &Path, leaf: &str) -> u32 {
    let d = OpenOptions::new()
        .access_mode(1)
        .share_mode(7)
        .custom_flags(0x42000000)
        .open(root)
        .unwrap();
    let h = d.as_raw_handle() as usize;
    let mut buf = [0u32; 16];
    let mut ov = Overlapped::default();
    let mut n = 0;
    // Exactly one outstanding operation, wait on the directory itself. Drain before leaving.
    unsafe {
        assert_ne!(
            ReadDirectoryChangesW(
                h,
                buf.as_mut_ptr(),
                64,
                0,
                1,
                std::ptr::null_mut(),
                &mut ov,
                0
            ),
            0
        );
        let write = fs::write(root.join(leaf), "class Fresh {}");
        let wait = WaitForSingleObject(h, 5000);
        if wait != 0 {
            CancelIoEx(h, &mut ov);
        }
        let status = GetOverlappedResult(h, &mut ov, &mut n, 1);
        write.unwrap();
        assert_eq!(wait, 0);
        assert_ne!(status, 0);
    }
    n
}
struct Files {
    root: PathBuf,
    grant: AtomicUsize,
    reads: AtomicUsize,
}
impl WorkspaceFiles for Files {
    fn current(&self) -> bool {
        self.grant.load(SeqCst) == 1
    }
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        let mut names = vec![];
        for e in fs::read_dir(&self.root).unwrap() {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|s| s == "java") {
                names.push(format!(
                    "{ROOT}{}",
                    path.file_name().unwrap().to_str().unwrap()
                ));
            }
        }
        names.sort();
        for u in names {
            f(&u)?
        }
        Ok(())
    }
    fn read(&self, u: &str) -> Result<Arc<str>> {
        if !self.current() {
            return Err(Error::Denied);
        }
        let leaf = u.strip_prefix(ROOT).ok_or(Error::Denied)?;
        if leaf.contains(['/', '\\', ':']) || !leaf.ends_with(".java") {
            return Err(Error::Denied);
        }
        self.reads.fetch_add(1, SeqCst);
        Ok(fs::read_to_string(self.root.join(leaf))
            .map_err(|_| Error::Missing)?
            .into())
    }
}
fn scan(h: &Handle, id: &Analysis, c: &Cancellation) -> Result<Vec<(String, bool)>> {
    let mut v = Vec::new();
    h.visit_files("s", h.revision(), c, &mut |u| {
        let pair = h.read_with_facts("s", id, u, c)?;
        v.push((u.into(), pair.facts.as_slice() == [1]));
        Ok(())
    })?;
    Ok(v)
}
#[test]
fn actual_notification_loss_and_authorized_reads() {
    let root = std::env::temp_dir().join(format!("core-changes-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let a = root.join("A.java");
    let normal = notify(&root, "A.java");
    assert!(normal > 0);
    fs::write(&a, "class Older {}").unwrap();
    let files = Arc::new(Files {
        root: root.clone(),
        grant: 1.into(),
        reads: 0.into(),
    });
    let budget = Arc::new(Budget::new(100_000_000));
    let rt = Runtime::new("tree/grant", ROOT, budget.clone()).unwrap();
    let id = Analysis {
        provider: "names".into(),
        config: "fixture".into(),
        version: 1,
    };
    let count = Arc::new(AtomicUsize::new(0));
    let extra = count.clone();
    rt.install(id.clone(), 4096, move |_, text, _| {
        extra.fetch_add(1, SeqCst);
        Ok(vec![text.contains("Fresh") as u8])
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let h = s.handle_with_files(files.clone());
    let rev = h.revision();
    let c = Cancellation::default();
    let stale = scan(&h, &id, &c).unwrap();
    assert_eq!(stale, vec![(A.into(), false)]);
    assert_eq!(scan(&h, &id, &c).unwrap(), stale);
    assert_eq!((files.reads.load(SeqCst), count.load(SeqCst)), (2, 1));
    // Negative control: a live directory is *not* immutable. Delivery cannot inspect
    // absent targets, even after a full enumeration immediately before finishing.
    let late = root.join("Late.java");
    let unsafe_page = delivery(&h, &id, &c, rev, true, || {
        fs::write(&late, "class Fresh {}").unwrap()
    });
    assert!(unsafe_page.complete && unsafe_page.items.is_empty());
    fs::remove_file(&late).unwrap();
    let guarded = delivery(&h, &id, &c, rev, false, || {
        fs::write(&late, "class Fresh {}").unwrap()
    });
    assert_eq!(guarded.status, Status::Partial);
    assert!(!guarded.complete && guarded.reason.is_some());
    let retry = delivery(&h, &id, &c, rev, false, || {});
    assert_eq!(retry.items.len(), 1);
    assert!(retry.items[0].uri.ends_with("Late.java"));
    fs::remove_file(&late).unwrap();
    println!(
        "CHANGE unsafe_empty_complete={} live={:?} retry={} ",
        unsafe_page.complete,
        guarded.status,
        retry.items.len()
    );
    let old = fs::metadata(&a).unwrap();
    let original = identity(&a);
    let overflow = notify(&root, &format!("{}.java", "B".repeat(75)));
    assert_eq!(overflow, 0);
    fs::write(&a, "class Fresh {}").unwrap();
    File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(old.modified().unwrap())
        .unwrap();
    let now = fs::metadata(&a).unwrap();
    assert_eq!(
        (old.len(), old.modified().unwrap(), original),
        (now.len(), now.modified().unwrap(), identity(&a))
    );
    assert_eq!(h.revision(), rev);
    let t = Instant::now();
    let current = scan(&h, &id, &c).unwrap();
    println!(
        "CHANGE normal_bytes={normal} overflow_bytes={overflow} prior_matches=0 fresh_matches={} epoch_equal=true identity_equal=true length_equal=true time_equal=true scan_us={}",
        current.iter().filter(|x| x.1).count(),
        t.elapsed().as_micros()
    );
    assert_eq!(current.iter().filter(|x| x.1).count(), 2);
    assert_ne!(current, stale);
    assert_eq!(count.load(SeqCst), 4);
    // Same path, new file identity. Sharing permits rename and save throughout.
    fs::rename(&a, root.join("old.bak")).unwrap();
    fs::write(&a, "class Older {}").unwrap();
    assert_ne!(identity(&a), original);
    assert_eq!(scan(&h, &id, &c).unwrap().iter().filter(|x| x.1).count(), 1);
    let cancel = Cancellation::default();
    let cancelled = delivery(&h, &id, &cancel, rev, false, || cancel.cancel());
    assert_eq!(cancelled.status, Status::Cancelled);
    let edited = delivery(&h, &id, &c, rev, false, || {
        rt.apply(&[Change::Edit {
            session: "s".into(),
            document: Document {
                uri: A.into(),
                version: 2,
            },
            text: "class Fresh {}".into(),
        }])
        .unwrap();
    });
    assert_eq!(edited.status, Status::Stale);
    let live = s.handle_with_files(files.clone());
    let private = delivery(&live, &id, &c, live.revision(), false, || {});
    assert_eq!(private.items.len(), 2);
    let closed = delivery(&live, &id, &c, live.revision(), false, || {
        rt.apply(&[Change::Close {
            session: "s".into(),
            uri: A.into(),
        }])
        .unwrap();
        rt.apply(&[Change::Edit {
            session: "s".into(),
            document: Document {
                uri: A.into(),
                version: 2,
            },
            text: "class Older {}".into(),
        }])
        .unwrap();
    });
    assert_eq!(closed.status, Status::Stale);
    let reopened = s.handle_with_files(files.clone());
    assert_eq!(
        delivery(&reopened, &id, &c, reopened.revision(), false, || {})
            .items
            .len(),
        1
    );
    let switched = delivery(&reopened, &id, &c, reopened.revision(), false, || {
        files.grant.store(2, SeqCst)
    });
    assert_eq!(switched.status, Status::Stale);
    for p in [&edited, &closed, &cancelled, &switched] {
        assert!(p.items.is_empty() && !p.complete && p.next_cursor.is_none())
    }
    let n = files.reads.load(SeqCst);
    assert!(reopened.read_with_facts("s", &id, A, &c).is_err());
    assert_eq!(files.reads.load(SeqCst), n);
    println!(
        "CHANGE edited={:?} reopened={:?} switched={:?} cancelled={:?} refused_before_read=true",
        edited.status, closed.status, switched.status, cancelled.status
    );
    drop((reopened, live));
    drop((h, s, rt));
    assert_eq!(budget.in_use(), 0);
    fs::remove_dir_all(root).unwrap();
}
fn delivery(
    h: &Handle,
    id: &Analysis,
    c: &Cancellation,
    rev: u64,
    immutable: bool,
    after_scan: impl FnOnce(),
) -> Page {
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"tree/grant","revision":rev,"sessionId":"s","operation":"workspaceSymbol","requestId":"s1","query":"Fresh"})).unwrap();
    let gate = Delivery::begin(h, &q, c);
    let matches = scan(h, id, c).unwrap();
    let items=matches.into_iter().filter(|row|row.1).map(|(uri,_)|serde_json::from_value(serde_json::json!({"uri":uri,"name":"Fresh","kind":"class","providerId":"names","confidence":"exact","range":{"start":{"line":0,"character":6},"end":{"line":0,"character":11}}})).unwrap()).collect();
    after_scan();
    let mut page = q.page(Status::Ok, items);
    if !immutable {
        page.status = Status::Partial;
        page.complete = false;
        page.reason = Some("No immutable inventory proof for external changes".into());
    }
    gate.finish(page)
}
