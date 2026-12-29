//! Free-space admission for the Windows shared SQLite writer.
use super::*;
use std::{os::windows::ffi::OsStrExt, sync::Mutex};

const SLACK: u64 = 4 << 20;
// Conservative across volumes. Never hold this lock across SQL or a callback.
static CLAIMED: Mutex<u64> = Mutex::new(0);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
}

#[cfg(test)]
thread_local! {
    static PRETEND: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn available(dir: &Path) -> Result<u64> {
    #[cfg(test)]
    if let Some(n) = PRETEND.get() {
        return Ok(n);
    }
    let name: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0;
    // SAFETY: NUL-terminated path, synchronous call, two optional outputs omitted.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(bytes).ok_or(Error::Unavailable)
}

pub(super) struct Claim(u64);
impl Drop for Claim {
    fn drop(&mut self) {
        *CLAIMED.lock().unwrap() -= self.0;
    }
}
pub(super) struct Volume {
    dir: std::path::PathBuf,
    floor: u64,
}
impl Volume {
    pub(super) fn new(dir: &Path, floor: u64) -> Self {
        Self {
            dir: dir.into(),
            floor,
        }
    }

    fn room(&self, pages: u64, page: u64, used: u64) -> Result<u64> {
        let journal = pages.saturating_mul(page + 8 + 2 * 4096);
        Ok(available(&self.dir)?
            .saturating_sub(self.floor)
            .saturating_sub(used)
            .saturating_sub(journal)
            .saturating_sub(SLACK))
    }

    pub(super) fn capacity(&self, pages: u64, page: u64) -> Result<u64> {
        let used = *CLAIMED.lock().unwrap();
        let extra = self.room(pages, page, used)? / page;
        Ok(pages.saturating_add(extra).min(u32::MAX as u64 - 1) * page)
    }

    // DELETE + FULL, no savepoints. Allow every original page to be
    // journaled with a checksum, spill header and sector alignment. The
    // bundled Windows VFS uses 4096-byte sectors, including on legacy 4K DBs.
    fn claim(&self, pages: u64, page: u64, growth: u64) -> Result<Claim> {
        let journal = pages.saturating_mul(page + 8 + 2 * 4096);
        let required = journal.saturating_add(growth).saturating_add(SLACK);
        let mut used = CLAIMED.lock().unwrap();
        if available(&self.dir)?
            .saturating_sub(self.floor)
            .saturating_sub(*used)
            < required
        {
            return Err(Error::BudgetExceeded);
        }
        *used += required;
        Ok(Claim(required))
    }
    pub(super) fn opening(&self) -> Result<Claim> {
        self.claim(0, 8192, SLACK)
    }
}

impl Store {
    pub(super) fn admit(&mut self, growth: u64) -> Result<Option<Claim>> {
        let Some(volume) = &self.managed else {
            return Ok(None);
        };
        let db = &self.index.0;
        let page: u64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let pages: u64 = db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let claim = volume.claim(pages, page, growth)?;
        self.index
            .limit_bytes((pages * page).saturating_add(growth))?;
        Ok(Some(claim))
    }
}

#[test]
fn low_space_refuses_the_whole_batch_and_keeps_live_answers() {
    use crate::{Change, shared::Runtime};
    use std::sync::Arc;
    let dir = std::env::temp_dir().join(format!("core-low-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let floor = 3 << 30;
    let budget = Arc::new(Budget::new(2_000_000));
    let open = || Runtime::open_managed("grant", "file:///w/", budget.clone(), &dir, floor);
    let p = Analysis {
        provider: "p".into(),
        config: "cfg".into(),
        version: 1,
    };
    let uri = ["file:///w/a", "file:///w/b"];
    let saved = uri.map(|u| Change::Saved {
        uri: u.into(),
        text: "one".into(),
    });
    let c = Cancellation::default();
    PRETEND.set(Some(floor + (1 << 30)));
    {
        let rt = open().unwrap();
        rt.install(p.clone(), 4096, |_, _, _| Ok(vec![9])).unwrap();
        rt.apply(&saved).unwrap();
        let session = rt.session("a").unwrap();
        let views = uri.map(|u| session.view(&p, u).unwrap());
        session.facts_batch(&views[..1], &c).unwrap();
        let before = rt.cache_stats().unwrap();
        PRETEND.set(Some(floor + 1));
        assert!(matches!(
            session.facts_batch_diagnosed(&views, &c, 1),
            Err(crate::shared::BatchFailure {
                stage: crate::shared::BatchStage::DiskAdmission,
                error: Error::BudgetExceeded
            })
        ));
        assert!(matches!(
            session.facts_batch(&views, &c),
            Err(Error::BudgetExceeded)
        ));
        assert_eq!(rt.cache_stats().unwrap().writes, before.writes);
        assert_eq!(
            rt.cache_stats().unwrap().last_error,
            Some(Error::BudgetExceeded)
        );
        assert_eq!(session.facts(&views[1], &c).unwrap().as_slice(), &[9]);
    }
    assert!(matches!(open(), Err(Error::BudgetExceeded)));
    PRETEND.set(None);
    {
        let rt = open().unwrap();
        rt.install(p.clone(), 4096, |_, _, _| Ok(vec![9])).unwrap();
        rt.apply(&saved).unwrap();
        let s = rt.session("a").unwrap();
        s.facts_batch(&uri.map(|u| s.view(&p, u).unwrap()), &c)
            .unwrap();
        let stats = rt.cache_stats().unwrap();
        assert_eq!((stats.hits, stats.writes), (1, 1));
        PRETEND.set(Some(floor));
        assert_eq!(rt.try_revoke(), Err(Error::BudgetExceeded));
        PRETEND.set(None);
    }
    assert!(matches!(open(), Err(Error::Denied)));
    assert_eq!(budget.in_use(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}
