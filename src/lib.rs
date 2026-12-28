use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy, Ord, PartialOrd)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    pub line: u32,
    pub character: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy, Ord, PartialOrd)]
#[serde(rename_all = "camelCase")]
pub struct Range {
    pub start: Position,
    pub end: Position,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub uri: String,
    pub version: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub contract: String,
    pub request_id: String,
    pub workspace_id: String,
    pub session_id: String,
    pub revision: u64,
    pub operation: Operation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<Document>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_declaration: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub uri: String,
    pub range: Range,
    pub name: String,
    pub kind: String,
    pub confidence: Confidence,
    pub provider_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_symbol_id: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub contract: String,
    pub request_id: String,
    pub workspace_id: String,
    pub session_id: String,
    pub revision: u64,
    pub status: Status,
    pub complete: bool,
    pub next_cursor: Option<String>,
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy, Ord, PartialOrd)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    Definition,
    Implementation,
    TypeDefinition,
    References,
    Hover,
    DocumentSymbol,
    WorkspaceSymbol,
    Routes,
    #[serde(other)]
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy, Ord, PartialOrd)]
#[serde(rename_all = "camelCase")]
pub enum Confidence {
    Exact,
    Inferred,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy, Ord, PartialOrd)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Ok,
    Partial,
    Cancelled,
    Stale,
    Unsupported,
    BudgetExceeded,
    Error,
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release)
    }
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
mod host;
pub use host::*;
pub struct Description {
    pub provider_id: String,
    pub version: String,
    pub languages: Vec<String>,
    pub operations: Vec<Operation>,
    pub config_version: u32,
    pub index_version: u32,
}
pub trait LanguageProvider: Send + Sync {
    fn describe(&self) -> Description;
    fn attach(
        &self,
        workspace: &str,
        config: serde_json::Value,
        lease_bytes: usize,
    ) -> Result<Handle>;
    fn apply(&self, h: &Handle, changes: &[Change]) -> Result<Applied> {
        h.apply(changes)
    }
    fn release(&self, h: &Handle, session: Option<&str>, _reason: &str) {
        h.release(session)
    }
    fn query(&self, h: &Handle, r: &Request, c: &Cancellation, receiver: &mut dyn FnMut(Page));
}
pub fn collect(p: &dyn LanguageProvider, h: &Handle, r: &Request, c: &Cancellation) -> Page {
    if c.cancelled() {
        return r.page(Status::Cancelled, vec![]);
    }
    let guard = Delivery::begin(h, r, c);
    let mut result = None;
    p.query(h, r, c, &mut |page| {
        result = Some(if result.is_some() {
            r.page(Status::Error, vec![])
        } else {
            page
        })
    });
    guard.finish(result.unwrap_or_else(|| r.page(Status::Error, vec![])))
}
pub struct Delivery<'a> {
    h: &'a Handle,
    r: &'a Request,
    c: &'a Cancellation,
    original: Option<Result<Snapshot>>,
}

// Positions are sorted only for validation. Scan each line once without
// changing result order or retaining a document across target reads.
fn valid_endpoints(text: &str, points: &mut [Position]) -> bool {
    points.sort_unstable();
    let mut lines = text.split('\n');
    let mut next_line = 0;
    for row in points.chunk_by(|a, b| a.line == b.line) {
        let line = row[0].line as usize;
        let Some(text) = lines.nth(line - next_line) else {
            return false;
        };
        next_line = line + 1;
        let mut chars = text.trim_end_matches('\r').chars();
        let mut column = 0;
        for point in row {
            while column < point.character as usize {
                let Some(ch) = chars.next() else { return false };
                column += ch.len_utf16();
            }
            if column != point.character as usize {
                return false;
            }
        }
    }
    true
}

fn checked_dependency(
    h: &Handle,
    revision: u64,
    c: &Cancellation,
    uri: &str,
) -> std::result::Result<Arc<str>, Status> {
    let check = || {
        let current = !c.cancelled() && h.matches_revision(revision);
        if c.cancelled() {
            Err(Status::Cancelled)
        } else if !current {
            Err(Status::Stale)
        } else {
            Ok(())
        }
    };
    check()?;
    let text = h.read_dependency(uri);
    // A failed grant lookup can itself race a session or workspace change.
    // Classify the snapshot before interpreting the individual read result.
    check()?;
    text.map_err(|_| Status::Error)
}

fn check_manifest_targets(
    h: &Handle,
    r: &Request,
    c: &Cancellation,
    items: &[Item],
) -> std::result::Result<(), Status> {
    let mut targets = std::collections::BTreeMap::new();
    for item in items {
        targets
            .entry(item.uri.as_str())
            .or_insert_with(Vec::new)
            .extend([item.range.start, item.range.end]);
    }
    for item in items {
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        let uri = item.uri.as_str();
        let Some(points) = targets.get_mut(uri) else {
            continue;
        };
        let read = h.read(&r.session_id, uri);
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        match read {
            Ok(target) => {
                if target.revision != r.revision {
                    return Err(Status::Stale);
                }
                if !valid_endpoints(&target.text, points) {
                    return Err(Status::Error);
                }
                targets.remove(uri);
            }
            Err(Error::Denied | Error::Missing) if r.operation == Operation::Implementation => {
                // External grants do not share the manifest's lifetime. Leave
                // this URI pending so each occurrence must reauthorize.
                let text = checked_dependency(h, r.revision, c, uri)?;
                if !valid_endpoints(&text, &mut [item.range.start, item.range.end]) {
                    return Err(Status::Error);
                }
            }
            Err(_) if !h.matches_revision(r.revision) => return Err(Status::Stale),
            Err(_) => return Err(Status::Error),
        }
    }
    Ok(())
}
impl<'a> Delivery<'a> {
    pub fn begin(h: &'a Handle, r: &'a Request, c: &'a Cancellation) -> Self {
        Self {
            h,
            r,
            c,
            original: r
                .document
                .as_ref()
                .filter(|_| !c.cancelled())
                .map(|d| h.read(&r.session_id, &d.uri)),
        }
    }
    pub fn finish(self, page: Page) -> Page {
        let Self { h, r, c, original } = self;
        let reject = |status| r.page(status, vec![]);
        if c.cancelled() {
            return reject(Status::Cancelled);
        }
        if r.contract != "H1"
            || r.workspace_id != h.workspace
            || page.contract != r.contract
            || page.workspace_id != r.workspace_id
            || page.session_id != r.session_id
            || page.request_id != r.request_id
            || page.items.len() > r.limit.unwrap_or(50).min(200)
        {
            return reject(Status::Error);
        }
        if page.revision != r.revision || !h.matches_revision(r.revision) {
            return reject(Status::Stale);
        }
        if !matches!(page.status, Status::Ok | Status::Partial) {
            return reject(page.status);
        }
        if page.status == Status::Partial
            && (page.complete || page.reason.as_deref().is_none_or(str::is_empty))
        {
            return reject(Status::Error);
        }
        if page
            .items
            .iter()
            .any(|item| item.range.start > item.range.end)
        {
            return reject(Status::Error);
        }
        if matches!(
            r.operation,
            Operation::References | Operation::Implementation
        ) && h.has_manifest()
        {
            if let Err(status) = check_manifest_targets(h, r, c, &page.items) {
                return reject(status);
            }
        } else {
            let allow_dependency = matches!(
                r.operation,
                Operation::Definition | Operation::Implementation | Operation::TypeDefinition
            );
            for item in &page.items {
                if c.cancelled() {
                    return reject(Status::Cancelled);
                }
                let text = match h.read(&r.session_id, &item.uri) {
                    Ok(target) if target.revision != r.revision => return reject(Status::Stale),
                    Ok(target) => target.text,
                    Err(Error::Denied | Error::Missing) if allow_dependency => {
                        match checked_dependency(h, r.revision, c, &item.uri) {
                            Ok(text) => text,
                            Err(status) => return reject(status),
                        }
                    }
                    Err(_) => return reject(Status::Error),
                };
                if (allow_dependency || r.operation == Operation::References)
                    && !valid_endpoints(&text, &mut [item.range.start, item.range.end])
                {
                    return reject(Status::Error);
                }
            }
        }
        if c.cancelled() {
            return reject(Status::Cancelled);
        }
        if !h.matches_revision(r.revision) {
            return reject(Status::Stale);
        }
        if let (Some(d), Some(before)) = (&r.document, original) {
            let Ok(before) = before else {
                return reject(Status::Error);
            };
            let Ok(now) = h.read(&r.session_id, &d.uri) else {
                return reject(Status::Stale);
            };
            if before.version != d.version
                || now.version != d.version
                || now.revision != r.revision
                || before.text != now.text
            {
                return reject(Status::Stale);
            }
            if c.cancelled() {
                return reject(Status::Cancelled);
            }
            if !h.matches_revision(r.revision) {
                return reject(Status::Stale);
            }
        }
        page
    }
}
impl Request {
    pub fn page(&self, status: Status, items: Vec<Item>) -> Page {
        Page {
            contract: "H1".into(),
            request_id: self.request_id.clone(),
            workspace_id: self.workspace_id.clone(),
            session_id: self.session_id.clone(),
            revision: self.revision,
            status,
            complete: status == Status::Ok,
            next_cursor: None,
            items,
            reason: None,
        }
    }
}
pub mod conformance;

impl Page {
    pub fn direct(&self, r: &Request) -> Option<&Item> {
        match self.items.as_slice() {
            [item]
                if self.status == Status::Ok
                    && self.complete
                    && self.next_cursor.is_none()
                    && r.cursor.is_none()
                    && self.request_id == r.request_id
                    && self.workspace_id == r.workspace_id
                    && self.session_id == r.session_id
                    && self.revision == r.revision
                    && item.confidence == Confidence::Exact =>
            {
                Some(item)
            }
            _ => None,
        }
    }
}
pub fn paginate(r: &Request, mut items: Vec<Item>) -> Page {
    items.sort_by(|a, b| {
        (
            a.confidence,
            &a.uri,
            a.range,
            &a.symbol_id,
            &a.provider_id,
            &a.kind,
            &a.name,
            &a.detail,
            &a.reason,
            &a.parent_symbol_id,
        )
            .cmp(&(
                b.confidence,
                &b.uri,
                b.range,
                &b.symbol_id,
                &b.provider_id,
                &b.kind,
                &b.name,
                &b.detail,
                &b.reason,
                &b.parent_symbol_id,
            ))
    });
    items.dedup();
    let (mut page, window) = page_window(r, items.len());
    page.items = items.drain(window).collect();
    page
}
fn page_window(r: &Request, count: usize) -> (Page, std::ops::Range<usize>) {
    let mut key = r.clone();
    key.request_id.clear();
    key.cursor = None;
    let scope = serde_json::to_string(&key).unwrap();
    let limit = r.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return (r.page(Status::Error, vec![]), 0..0);
    }
    let start = match &r.cursor {
        None => 0,
        Some(token) => match token
            .split_once(':')
            .and_then(|(n, k)| (k == scope).then(|| n.parse::<usize>().ok()).flatten())
        {
            Some(n) if n > 0 && n < count && n % limit == 0 => n,
            _ => return (r.page(Status::Stale, vec![]), 0..0),
        },
    };
    let end = start.saturating_add(limit).min(count);
    let mut page = r.page(Status::Ok, vec![]);
    if count > end {
        page.next_cursor = Some(format!("{end}:{scope}"))
    }
    (page, start..end)
}
pub fn byte_offset(text: &str, p: Position) -> Result<usize> {
    let mut start = 0;
    for line in text.split('\n').take(p.line as usize) {
        start += line.len() + 1
    }
    let tail = text.get(start..).ok_or(Error::Invalid)?;
    let line = tail.split('\n').next().unwrap().trim_end_matches('\r');
    let mut col = 0;
    for (i, c) in line.char_indices() {
        if col == p.character {
            return Ok(start + i);
        }
        col += c.len_utf16() as u32;
    }
    if col == p.character {
        Ok(start + line.len())
    } else {
        Err(Error::Invalid)
    }
}
pub fn position(text: &str, offset: usize) -> Result<Position> {
    let prefix = text.get(..offset).ok_or(Error::Invalid)?;
    if prefix.ends_with('\r') && text[offset..].starts_with('\n') {
        return Err(Error::Invalid);
    }
    Ok(Position {
        line: prefix.matches('\n').count() as u32,
        character: prefix.rsplit('\n').next().unwrap().encode_utf16().count() as u32,
    })
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Definition,
    Call,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub workspace_id: String,
    pub revision: u64,
    pub method: String,
    pub confidence: Confidence,
    pub direction: Direction,
    pub path: String,
    pub uri: String,
    pub range: Range,
}
impl Route {
    /// Compatibility only. The host ranks and disambiguates candidates.
    pub fn compatible(&self, b: &Self) -> bool {
        if self.direction == b.direction
            || self.workspace_id != b.workspace_id
            || self.revision != b.revision
            || !(self.method == b.method || self.method == "ANY" || b.method == "ANY")
        {
            return false;
        }
        fn segments(path: &str) -> impl Iterator<Item = &str> {
            path.split(['?', '#']).next().unwrap().split('/')
        }
        fn param(s: &str) -> bool {
            s.starts_with('{') && s.ends_with('}') && s.len() > 2
        }
        let mut other = segments(&b.path);
        segments(&self.path).all(|s| {
            other
                .next()
                .is_some_and(|t| s == t || !s.is_empty() && !t.is_empty() && (param(s) || param(t)))
        }) && other.next().is_none()
    }
}
#[cfg(feature = "cli")]
pub mod cli;
#[cfg(windows)]
mod digest;
pub mod editor;
pub mod hosted;
#[cfg(feature = "sqlite")]
pub mod index;
#[cfg(feature = "parser")]
pub mod parser;
#[cfg(feature = "cli")]
pub mod protocol;
pub mod scheduler;
pub mod shared;
