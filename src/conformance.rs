use super::*;
pub struct FakeProvider {
    host: Arc<Shared>,
    pub targets: Vec<Item>,
}
pub fn fixture_host() -> (FakeProvider, Handle) {
    let target = Item {
        uri: "file:///fixture/Api.java".into(),
        range: Range {
            start: Position {
                line: 0,
                character: 21,
            },
            end: Position {
                line: 0,
                character: 24,
            },
        },
        name: "run".into(),
        kind: "method".into(),
        confidence: Confidence::Exact,
        provider_id: "java".into(),
        detail: None,
        symbol_id: None,
        parent_symbol_id: None,
        reason: None,
    };
    let host = Arc::new(Shared {
        inner: MemoryHost::new("file:///fixture/", 1024, 7, documents()),
        users: std::sync::Mutex::new(0),
    });
    (
        FakeProvider {
            targets: vec![target],
            host: host.clone(),
        },
        Handle {
            workspace: "W1".into(),
            host: host.attach(1024),
        },
    )
}
impl LanguageProvider for FakeProvider {
    fn describe(&self) -> Description {
        Description {
            provider_id: "java".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            languages: vec!["java".into()],
            operations: vec![Operation::Definition],
            config_version: 1,
            index_version: 1,
        }
    }
    fn attach(
        &self,
        workspace: &str,
        config: serde_json::Value,
        lease_bytes: usize,
    ) -> Result<Handle> {
        if workspace != "W1" || !config.is_null() {
            return Err(Error::Denied);
        }
        if lease_bytes == 0 {
            return Err(Error::BudgetExceeded);
        }
        Ok(Handle {
            workspace: workspace.into(),
            host: self.host.attach(lease_bytes),
        })
    }
    fn query(&self, h: &Handle, r: &Request, c: &Cancellation, send: &mut dyn FnMut(Page)) {
        let reject = if c.cancelled() {
            Some(Status::Cancelled)
        } else if r.contract != "H1"
            || r.workspace_id != h.workspace
            || r.session_id.is_empty()
            || r.request_id.is_empty()
            || !(1..=200).contains(&r.limit.unwrap_or(50))
        {
            Some(Status::Error)
        } else if r.revision != h.revision() {
            Some(Status::Stale)
        } else if r.operation != Operation::Definition {
            Some(Status::Unsupported)
        } else if r.document.is_none() || r.position.is_none() {
            Some(Status::Error)
        } else {
            None
        };
        if let Some(status) = reject {
            return send(r.page(status, vec![]));
        }
        let d = r.document.as_ref().unwrap();
        let Ok(snapshot) = h.read(&r.session_id, &d.uri) else {
            return send(r.page(Status::Error, vec![]));
        };
        if snapshot.version != d.version {
            return send(r.page(Status::Stale, vec![]));
        }
        let Ok(_lease) = h.reserve(snapshot.text.len()) else {
            return send(r.page(Status::BudgetExceeded, vec![]));
        };
        let hit = snapshot.text.get(39..42) == Some("run")
            && r.operation == Operation::Definition
            && r.document
                .as_ref()
                .is_some_and(|d| d.uri == "file:///fixture/Caller.java")
            && matches!(
                r.position,
                Some(Position {
                    line: 0,
                    character: 39..=41
                })
            );
        if hit
            && self.targets.iter().any(|item| {
                h.read(&r.session_id, &item.uri)
                    .map_or(true, |s| s.text.get(21..24) != Some("run"))
            })
        {
            let mut page = r.page(Status::Partial, vec![]);
            page.reason = Some("fixture target unavailable or changed".into());
            return send(page);
        }
        send(paginate(r, if hit { self.targets.clone() } else { vec![] }))
    }
}
fn documents() -> std::collections::BTreeMap<String, Arc<str>> {
    let f: serde_json::Value = serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    f["documents"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (format!("file:///fixture/{k}"), v.as_str().unwrap().into()))
        .collect()
}
/// Checks the shared fixture against an attached provider. Use a fresh W1.
pub fn check_definition(p: &dyn LanguageProvider, h: &Handle) -> Result<()> {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    let mut r: Request = serde_json::from_value(fixture["request"].clone()).unwrap();
    let c = Cancellation::default();
    let page = collect(p, h, &r, &c);
    if serde_json::to_value(page).unwrap() != fixture["response"] {
        return Err(Error::Invalid);
    }
    r.request_id = "empty".into();
    r.position = Some(Position {
        line: 0,
        character: 0,
    });
    let empty = collect(p, h, &r, &c);
    if empty.status != Status::Ok || !empty.items.is_empty() {
        return Err(Error::Invalid);
    }
    r.request_id = "old".into();
    r.revision -= 1;
    if collect(p, h, &r, &c).status != Status::Stale {
        return Err(Error::Invalid);
    }
    r.request_id = "cancel".into();
    r.revision += 1;
    c.cancel();
    if collect(p, h, &r, &c).status != Status::Cancelled {
        return Err(Error::Invalid);
    }
    Ok(())
}
struct Shared {
    inner: MemoryHost,
    users: std::sync::Mutex<usize>,
}
struct Attachment {
    shared: Arc<Shared>,
    closed: AtomicBool,
    limit: usize,
}
impl Shared {
    fn attach(self: &Arc<Self>, limit: usize) -> Arc<Attachment> {
        *self.users.lock().unwrap() += 1;
        Arc::new(Attachment {
            shared: self.clone(),
            closed: false.into(),
            limit,
        })
    }
}
impl Attachment {
    fn active(&self) -> Result<&MemoryHost> {
        if self.closed.load(Ordering::Acquire) {
            Err(Error::Denied)
        } else {
            Ok(&self.shared.inner)
        }
    }
}
impl Drop for Attachment {
    fn drop(&mut self) {
        self.release(None)
    }
}
impl HostServices for Attachment {
    fn reserve(&self, bytes: usize) -> Result<Lease> {
        if bytes > self.limit {
            return Err(Error::BudgetExceeded);
        }
        self.active()?.reserve(bytes)
    }
    fn list(&self) -> Vec<String> {
        self.active().map(HostServices::list).unwrap_or_default()
    }
    fn read(&self, s: &str, uri: &str) -> Result<Snapshot> {
        self.active()?.read(s, uri)
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<Applied>> {
        self.active()?.subscribe()
    }
    fn revision(&self) -> u64 {
        self.shared.inner.revision()
    }
    fn apply(&self, changes: &[Change]) -> Result<Applied> {
        self.active()?.apply(changes)
    }
    fn release(&self, session: Option<&str>) {
        let mut users = self.shared.users.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if session.is_some() {
            return self.shared.inner.release(session);
        }
        self.closed.store(true, Ordering::Release);
        *users -= 1;
        if *users == 0 {
            self.shared.inner.release(None)
        }
    }
}
