//! Optional in-process views. No changes to the H1 wire protocol.
use crate::{Cancellation, Document, Handle, Range, Status};
use std::sync::Arc;

fn encloses(outer: Range, inner: Range) -> bool {
    outer.start <= inner.start && inner.start < inner.end && inner.end <= outer.end
}
fn validate_ranges(
    text: &str,
    ranges: impl IntoIterator<Item = Range>,
) -> std::result::Result<(), Status> {
    let mut points = Vec::new();
    for r in ranges {
        if r.start >= r.end {
            return Err(Status::Error);
        }
        points.extend([r.start, r.end]);
    }
    points.sort_unstable();
    points.dedup();
    let mut lines = text.split('\n');
    let mut line_number = 0;
    let mut line = lines.next().unwrap();
    for point in points {
        if point.line > line_number {
            line = lines
                .nth((point.line - line_number - 1) as usize)
                .ok_or(Status::Error)?;
            line_number = point.line;
        }
        crate::byte_offset(line, crate::Position { line: 0, ..point })
            .map_err(|_| Status::Error)?;
    }
    Ok(())
}
/// Keep this view alive across pages. The generation must advance on every
/// relevant change, including edits to other files, close, rebind and revocation.
pub struct Hosted<'a> {
    h: &'a Handle,
    session: &'a str,
    generation: &'a (dyn Fn() -> u64 + Sync),
    provider: Option<&'a dyn HostedProvider>,
    binding: Arc<()>,
}
#[derive(Clone, Debug)]
pub struct Scope {
    pub workspace_id: String,
    pub session_id: String,
    pub revision: u64,
    pub generation: u64,
    pub document: Document,
    pub visible: Option<Range>,
    pub limit: usize,
}
#[derive(Clone, Debug)]
pub struct HostedQuery {
    pub request_id: String,
    continuation: Option<Kind>,
    cursor: Option<String>,
    prior_gap: Option<String>,
    scope: Scope,
    binding: Arc<()>,
}
impl HostedQuery {
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
}
#[derive(Clone, Debug)]
pub struct Declaration {
    pub symbol_id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub kind: String,
    /// Full declaration including the body, in the requested document.
    pub range: Range,
    pub selection: Range,
    pub signature: Option<String>,
    /// None: unavailable. Some([]): known nullary. Inner None: unknown type.
    pub parameter_types: Option<Vec<Option<String>>>,
    pub return_type: Option<String>,
}
impl Declaration {
    pub fn contains(&self, p: crate::Position) -> bool {
        self.range.start <= p && p < self.range.end
    }
}
/// Provider-side page. A non-blank partial_reason signals incomplete analysis,
/// independently of next_cursor. Tokens are private to the provider.
#[derive(Debug)]
pub struct Batch<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
    pub partial_reason: Option<String>,
}
impl<T> Batch<T> {
    pub fn complete(items: Vec<T>) -> Self {
        Self {
            items,
            next_cursor: None,
            partial_reason: None,
        }
    }
}
pub type HostedResult<T> = std::result::Result<Batch<T>, Status>;
#[derive(Debug)]
pub struct HostedPage<T> {
    kind: Kind,
    query: HostedQuery,
    pub reason: Option<String>,
    next: Option<String>,
    pub status: Status,
    pub complete: bool,
    pub items: Vec<T>,
}
impl<T> HostedPage<T> {
    pub fn query(&self) -> &HostedQuery {
        &self.query
    }
    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }
    pub fn next_query(&self, id: impl Into<String>) -> Option<HostedQuery> {
        let mut q = self.query.clone();
        q.request_id = id.into();
        q.cursor = Some(self.next.clone()?);
        q.continuation = Some(self.kind);
        q.prior_gap = self.reason.clone();
        Some(q)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Structure,
    Relations,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationKind {
    Implements,
    ImplementedBy,
    Override,
    OverriddenBy,
}
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub document: Document,
    pub selection: Range,
    pub symbol_id: String,
}
#[derive(Clone, Debug)]
pub struct Relation {
    pub source: Endpoint,
    pub target: Endpoint,
    pub kind: RelationKind,
    pub confidence: crate::Confidence,
}
pub type RelationPage = HostedPage<Relation>;
pub type StructurePage = HostedPage<Declaration>;
/// Implement only supported methods. Produce at most scope.limit rows per
/// callback and perform one bounded relation lookup for the requested window.
pub trait HostedProvider: Send + Sync {
    fn relations(&self, _: &Handle, _: &HostedQuery, _: &Cancellation) -> HostedResult<Relation> {
        Err(Status::Unsupported)
    }
    fn structure(
        &self,
        _: &Handle,
        _: &HostedQuery,
        _: &Cancellation,
    ) -> HostedResult<Declaration> {
        Err(Status::Unsupported)
    }
}
impl<'a> Hosted<'a> {
    pub fn new(
        h: &'a Handle,
        session: &'a str,
        generation: &'a (dyn Fn() -> u64 + Sync),
        provider: Option<&'a dyn HostedProvider>,
    ) -> Self {
        Self {
            h,
            session,
            generation,
            provider,
            binding: Arc::new(()),
        }
    }
    pub fn query(
        &self,
        id: impl Into<String>,
        document: Document,
        visible: Option<Range>,
        limit: usize,
    ) -> HostedQuery {
        HostedQuery {
            request_id: id.into(),
            continuation: None,
            cursor: None,
            prior_gap: None,
            binding: self.binding.clone(),
            scope: Scope {
                workspace_id: self.h.workspace.clone(),
                session_id: self.session.into(),
                revision: self.h.revision(),
                generation: (self.generation)(),
                document,
                visible,
                limit,
            },
        }
    }
    pub fn structure(&self, q: &HostedQuery, c: &Cancellation) -> StructurePage {
        self.run(
            q,
            c,
            Kind::Structure,
            |p| p.structure(self.h, q, c),
            |items, text| {
                let mut ids = std::collections::HashMap::new();
                for d in items {
                    if d.symbol_id.trim().is_empty()
                        || d.name.trim().is_empty()
                        || d.kind.trim().is_empty()
                        || ids.insert(&d.symbol_id, d.range).is_some()
                        || !encloses(d.range, d.selection)
                        || q.scope
                            .visible
                            .is_some_and(|v| d.range.start >= v.end || d.range.end <= v.start)
                    {
                        return Err(Status::Error);
                    }
                }
                for d in items {
                    if let Some(id) = &d.parent_id
                        && (id.trim().is_empty()
                            || id == &d.symbol_id
                            || ids
                                .get(id)
                                .is_some_and(|r| *r == d.range || !encloses(*r, d.range)))
                    {
                        return Err(Status::Error);
                    }
                }
                validate_ranges(text, items.iter().flat_map(|d| [d.range, d.selection]))
            },
        )
    }
    pub fn relations(&self, q: &HostedQuery, c: &Cancellation) -> RelationPage {
        self.run(
            q,
            c,
            Kind::Relations,
            |p| p.relations(self.h, q, c),
            |items, text| {
                let mut targets = std::collections::BTreeMap::<&str, Vec<&Endpoint>>::new();
                for edge in items {
                    let src = &edge.source;
                    if src.document.uri != q.scope.document.uri
                        || src.symbol_id.trim().is_empty()
                        || edge.target.symbol_id.trim().is_empty()
                        || src.symbol_id == edge.target.symbol_id
                        || q.scope.visible.is_some_and(|v| {
                            src.selection.start >= v.end || src.selection.end <= v.start
                        })
                    {
                        return Err(Status::Error);
                    }
                    if src.document.version != q.scope.document.version {
                        return Err(Status::Stale);
                    }
                    targets
                        .entry(&edge.target.document.uri)
                        .or_default()
                        .push(&edge.target);
                }
                validate_ranges(text, items.iter().map(|e| e.source.selection))?;
                for (uri, group) in targets {
                    if c.cancelled() {
                        return Err(Status::Cancelled);
                    }
                    let snapshot = self.h.read(self.session, uri).map_err(|_| Status::Error)?;
                    if snapshot.revision != q.scope.revision
                        || group.iter().any(|t| snapshot.version != t.document.version)
                    {
                        return Err(Status::Stale);
                    }
                    validate_ranges(&snapshot.text, group.iter().map(|t| t.selection))?;
                }
                Ok(())
            },
        )
    }
    /// Recheck in the host's serialized UI commit step. This is a check, not a lock.
    pub fn is_current(&self, q: &HostedQuery, c: &Cancellation) -> bool {
        self.checked_source(q, c).is_ok()
    }
    fn checked_source(
        &self,
        q: &HostedQuery,
        c: &Cancellation,
    ) -> std::result::Result<crate::Snapshot, Status> {
        let s = &q.scope;
        let guard = || {
            if c.cancelled() {
                return Err(Status::Cancelled);
            }
            if !Arc::ptr_eq(&self.binding, &q.binding)
                || s.generation != (self.generation)()
                || s.revision != self.h.revision()
            {
                return Err(Status::Stale);
            }
            Ok(())
        };
        guard()?;
        if !(1..=200).contains(&s.limit)
            || q.request_id.trim().is_empty()
            || self.session.is_empty()
            || s.workspace_id.is_empty()
        {
            return Err(Status::Error);
        }
        let source = self
            .h
            .read(self.session, &s.document.uri)
            .map_err(|_| Status::Error)?;
        guard()?;
        if source.version != s.document.version || source.revision != s.revision {
            return Err(Status::Stale);
        }
        Ok(source)
    }
    fn run<T>(
        &self,
        q: &HostedQuery,
        c: &Cancellation,
        kind: Kind,
        fetch: impl FnOnce(&dyn HostedProvider) -> HostedResult<T>,
        validate: impl FnOnce(&[T], &str) -> std::result::Result<(), Status>,
    ) -> HostedPage<T> {
        let check = || self.checked_source(q, c);
        let result = (|| {
            if q.continuation.is_some_and(|k| k != kind) {
                return Err(Status::Stale);
            }
            let source = check()?;
            if let Some(visible) = q.scope.visible {
                validate_ranges(&source.text, [visible])?
            }
            let response = fetch(self.provider.ok_or(Status::Unsupported)?);
            if check()?.text != source.text {
                return Err(Status::Stale);
            }
            let batch = response?;
            if batch
                .partial_reason
                .as_deref()
                .is_some_and(|s| s.trim().is_empty())
                || batch
                    .next_cursor
                    .as_deref()
                    .is_some_and(|s| s.is_empty() || Some(s) == q.cursor())
                || batch.items.len() > q.scope.limit
            {
                return Err(Status::Error);
            }
            validate(&batch.items, &source.text)?;
            if check()?.text != source.text {
                return Err(Status::Stale);
            }
            Ok(batch)
        })();
        match result {
            Ok(batch) => {
                let reason = batch.partial_reason.or_else(|| q.prior_gap.clone());
                let complete = reason.is_none();
                HostedPage {
                    kind,
                    query: q.clone(),
                    reason,
                    next: batch.next_cursor,
                    status: if complete {
                        Status::Ok
                    } else {
                        Status::Partial
                    },
                    complete,
                    items: batch.items,
                }
            }
            Err(status) => HostedPage {
                kind,
                query: q.clone(),
                reason: None,
                next: None,
                status: match status {
                    Status::Ok | Status::Partial => Status::Error,
                    s => s,
                },
                complete: false,
                items: vec![],
            },
        }
    }
}
