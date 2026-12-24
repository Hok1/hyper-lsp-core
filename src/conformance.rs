use super::*;
pub struct FakeProvider {
    host: Arc<MemoryHost>,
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
    let host = Arc::new(MemoryHost::new("file:///fixture/", 1024, 7, documents()));
    (
        FakeProvider {
            targets: vec![target],
            host: host.clone(),
        },
        Handle {
            workspace: "W1".into(),
            host,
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
            host: self.host.clone(),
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
