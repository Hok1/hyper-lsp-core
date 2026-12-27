//! Optional typed in-process editor.v1. No H1 wire changes.
use crate::{Cancellation, Document, Handle, Position, Range, Status, byte_offset};
use std::sync::Arc;
pub const PROTOCOL: &str = "editor.v1";
pub type Outcome<T> = Result<T, Status>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Completion,
    SignatureHelp,
    Hover,
    Diagnostics,
    CodeActions,
    Format,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub provider: String,
    pub language: String,
    pub major: u32,
    pub config: String,
    pub index_version: u64,
    pub operations: Vec<Kind>,
    pub max_page: usize,
}
#[derive(Clone, Debug)]
pub enum Scope {
    File,
    Affected(Vec<Document>),
    Project,
}
#[derive(Clone, Debug)]
pub enum Action {
    Completion {
        position: Position,
        trigger: Option<char>,
    },
    SignatureHelp(Position),
    Hover(Position),
    Diagnostics(Scope),
    CodeActions {
        diagnostic_id: String,
        range: Range,
    },
    Format {
        selection: Option<Range>,
        newline: String,
        style: String,
    },
}
impl Action {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Completion { .. } => Kind::Completion,
            Self::SignatureHelp(_) => Kind::SignatureHelp,
            Self::Hover(_) => Kind::Hover,
            Self::Diagnostics(_) => Kind::Diagnostics,
            Self::CodeActions { .. } => Kind::CodeActions,
            Self::Format { .. } => Kind::Format,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Edit {
    pub range: Range,
    pub expected: String,
    pub insert: String,
}
#[derive(Clone, Debug)]
pub struct Location {
    pub document: Document,
    pub range: Range,
}
#[derive(Clone, Debug)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}
#[derive(Clone, Debug)]
pub enum Entry {
    Completion {
        id: String,
        label: String,
        qualified_name: String,
        kind: String,
        type_name: Option<String>,
        sort_key: String,
        replace: Edit,
        imports: Vec<Edit>,
    },
    SignatureHelp {
        signatures: Vec<String>,
        active_signature: usize,
        active_parameter: Option<usize>,
    },
    Hover {
        declaration: Range,
        signature: String,
        summary: String,
        source: Location,
    },
    Diagnostic {
        id: String,
        location: Location,
        severity: Severity,
        rule: String,
        message: String,
        related: Vec<Location>,
        fix_ids: Vec<String>,
    },
    CodeAction {
        id: String,
        title: String,
        edits: Vec<Edit>,
    },
    Format {
        id: String,
        edits: Vec<Edit>,
    },
}
#[derive(Clone, Debug)]
pub struct Query {
    pub request_id: String,
    pub workspace_id: String,
    pub session_id: String,
    pub revision: u64,
    pub generation: u64,
    pub document: Option<Document>,
    pub action: Action,
    pub limit: usize,
    pub cursor: Option<String>,
}
#[derive(Default)]
pub struct Batch {
    pub items: Vec<Entry>,
    pub next_cursor: Option<String>,
    pub partial_reason: Option<String>,
}
pub trait EditorProvider: Sync {
    fn capabilities(&self) -> Capabilities;
    fn query(&self, h: &Handle, q: &Query, c: &Cancellation) -> Outcome<Batch>;
}
pub struct Ticket {
    q: Query,
    binding: Arc<()>,
    caps: Option<Capabilities>,
    gap: Option<String>,
}
impl Ticket {
    pub fn request(&self) -> &Query {
        &self.q
    }
}
pub struct Page {
    pub request: Arc<Query>,
    pub items: Vec<Entry>,
    pub status: Status,
    pub complete: bool,
    pub reason: Option<String>,
    pub next: Option<Ticket>,
    binding: Arc<()>,
    caps: Option<Capabilities>,
}
pub struct Editor<'a> {
    h: &'a Handle,
    session: &'a str,
    generation: &'a (dyn Fn() -> u64 + Sync),
    provider: Option<&'a dyn EditorProvider>,
    binding: Arc<()>,
}
fn offsets(text: &str, r: Range) -> Outcome<std::ops::Range<usize>> {
    if r.start > r.end {
        return Err(Status::Error);
    }
    Ok(byte_offset(text, r.start).map_err(|_| Status::Error)?
        ..byte_offset(text, r.end).map_err(|_| Status::Error)?)
}
fn checked<'a>(
    text: &str,
    edits: impl IntoIterator<Item = &'a Edit>,
) -> Outcome<Vec<(std::ops::Range<usize>, &'a str)>> {
    let mut spans = Vec::new();
    for e in edits {
        let r = offsets(text, e.range)?;
        if text[r.clone()] != e.expected {
            return Err(Status::Stale);
        }
        spans.push((r, e.insert.as_str()));
    }
    spans.sort_by_key(|s| s.0.start);
    if spans
        .windows(2)
        .any(|p| p[0].0.end > p[1].0.start || p[0].0.start == p[1].0.start)
    {
        return Err(Status::Error);
    }
    Ok(spans)
}
pub fn apply_edits(text: &str, edits: &[Edit]) -> Outcome<String> {
    let spans = checked(text, edits)?;
    let mut result = String::new();
    let mut prev = 0;
    for (r, s) in spans {
        result.push_str(&text[prev..r.start]);
        result.push_str(s);
        prev = r.end;
    }
    result.push_str(&text[prev..]);
    Ok(result)
}

impl<'a> Editor<'a> {
    pub fn new(
        h: &'a Handle,
        session: &'a str,
        generation: &'a (dyn Fn() -> u64 + Sync),
        provider: Option<&'a dyn EditorProvider>,
    ) -> Self {
        Self {
            h,
            session,
            generation,
            provider,
            binding: Arc::new(()),
        }
    }
    pub fn capabilities(&self) -> Option<Capabilities> {
        self.provider.map(|p| p.capabilities())
    }
    pub fn query(
        &self,
        id: &str,
        document: Option<Document>,
        action: Action,
        limit: usize,
    ) -> Ticket {
        Ticket {
            q: Query {
                request_id: id.into(),
                workspace_id: self.h.workspace.clone(),
                session_id: self.session.into(),
                revision: self.h.revision(),
                generation: (self.generation)(),
                document,
                action,
                limit,
                cursor: None,
            },
            binding: self.binding.clone(),
            caps: self.capabilities(),
            gap: None,
        }
    }
    fn current(
        &self,
        q: &Query,
        binding: &Arc<()>,
        caps: &Option<Capabilities>,
        c: &Cancellation,
    ) -> Outcome<()> {
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        if !Arc::ptr_eq(binding, &self.binding)
            || !self.h.matches_revision(q.revision)
            || q.generation != (self.generation)()
            || *caps != self.capabilities()
        {
            return Err(Status::Stale);
        }
        // Provider callbacks may outlive the authorized session, even if a
        // replacement opens the same URI at the same document version.
        if q.generation != (self.generation)() || !self.h.matches_revision(q.revision) {
            return Err(Status::Stale);
        }
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        Ok(())
    }
    pub fn revalidate(&self, page: &Page, c: &Cancellation) -> Outcome<()> {
        self.current(&page.request, &page.binding, &page.caps, c)?;
        if !matches!(page.status, Status::Ok | Status::Partial) {
            return Err(page.status);
        }
        Ok(())
    }
    fn text(&self, d: &Document, revision: u64) -> Outcome<Arc<str>> {
        let snap = self
            .h
            .read(self.session, &d.uri)
            .map_err(|_| Status::Stale)?;
        if snap.version != d.version || snap.revision != revision {
            return Err(Status::Stale);
        }
        Ok(snap.text)
    }
    fn location(&self, l: &Location, revision: u64) -> Outcome<()> {
        offsets(&self.text(&l.document, revision)?, l.range)?;
        Ok(())
    }
    fn execute(&self, t: &Ticket, c: &Cancellation) -> Outcome<Batch> {
        let q = &t.q;
        let caps = t.caps.as_ref().ok_or(Status::Unsupported)?;
        if caps.major != 1 || !caps.operations.contains(&q.action.kind()) {
            return Err(Status::Unsupported);
        }
        if q.request_id.trim().is_empty() || q.limit == 0 || q.limit > caps.max_page {
            return Err(Status::Error);
        }
        let project = matches!(
            q.action,
            Action::Diagnostics(Scope::Project | Scope::Affected(_))
        );
        if project == q.document.is_some() {
            return Err(Status::Error);
        }
        let text = q
            .document
            .as_ref()
            .map(|d| self.text(d, q.revision))
            .transpose()?
            .unwrap_or_default();
        match &q.action {
            Action::Completion { position: p, .. }
            | Action::SignatureHelp(p)
            | Action::Hover(p) => {
                byte_offset(&text, *p).map_err(|_| Status::Error)?;
            }
            Action::CodeActions { range, .. }
            | Action::Format {
                selection: Some(range),
                ..
            } => {
                offsets(&text, *range)?;
            }
            Action::Diagnostics(Scope::Affected(docs)) => {
                let mut seen = std::collections::BTreeSet::new();
                for d in docs {
                    if !seen.insert(&d.uri) {
                        return Err(Status::Error);
                    }
                    self.text(d, q.revision)?;
                }
            }
            _ => {}
        }
        let b = self
            .provider
            .ok_or(Status::Unsupported)?
            .query(self.h, q, c)?;
        if b.items.len() > q.limit
            || b.next_cursor
                .as_ref()
                .is_some_and(|v| v.trim().is_empty() || Some(v) == q.cursor.as_ref())
            || b.partial_reason
                .as_ref()
                .is_some_and(|v| v.trim().is_empty())
        {
            return Err(Status::Error);
        }
        for item in &b.items {
            if c.cancelled() {
                return Err(Status::Cancelled);
            }
            match (&q.action, item) {
                (
                    Action::Completion { .. },
                    Entry::Completion {
                        id,
                        replace,
                        imports,
                        ..
                    },
                ) if !id.is_empty() => {
                    checked(&text, std::iter::once(replace).chain(imports))?;
                }
                (
                    Action::SignatureHelp(_),
                    Entry::SignatureHelp {
                        signatures,
                        active_signature,
                        ..
                    },
                ) if *active_signature < signatures.len() => {}
                (
                    Action::Hover(_),
                    Entry::Hover {
                        declaration,
                        source,
                        ..
                    },
                ) => {
                    offsets(&text, *declaration)?;
                    self.location(source, q.revision)?;
                }
                (
                    Action::Diagnostics(scope),
                    Entry::Diagnostic {
                        location, related, ..
                    },
                ) => {
                    if q.document.as_ref().is_some_and(|d| d != &location.document)
                        || matches!(scope,Scope::Affected(ds) if !ds.contains(&location.document))
                    {
                        return Err(Status::Error);
                    }
                    self.location(location, q.revision)?;
                    for l in related {
                        self.location(l, q.revision)?;
                    }
                }
                (Action::CodeActions { .. }, Entry::CodeAction { id, edits, .. })
                | (Action::Format { .. }, Entry::Format { id, edits })
                    if !id.is_empty() =>
                {
                    if let Action::Format {
                        selection: Some(r), ..
                    } = q.action
                        && edits
                            .iter()
                            .any(|e| e.range.start < r.start || e.range.end > r.end)
                    {
                        return Err(Status::Error);
                    }
                    checked(&text, edits)?;
                }
                _ => return Err(Status::Error),
            }
        }
        // A legacy host can reopen a different overlay with the same version
        // without advancing its saved revision. Confirm even empty responses.
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        if let Some(d) = &q.document
            && self.text(d, q.revision)? != text
        {
            return Err(Status::Stale);
        }
        Ok(b)
    }
    pub fn run(&self, t: Ticket, c: &Cancellation) -> Page {
        let check = || self.current(&t.q, &t.binding, &t.caps, c);
        let result = check().and_then(|_| self.execute(&t, c));
        let result = check().and(result);
        let Ticket {
            q,
            binding,
            caps,
            gap,
        } = t;
        let mut page = Page {
            request: Arc::new(q),
            items: vec![],
            status: Status::Error,
            complete: false,
            reason: None,
            next: None,
            binding,
            caps,
        };
        match result {
            Err(e) => {
                page.status = if matches!(e, Status::Ok | Status::Partial) {
                    Status::Error
                } else {
                    e
                }
            }
            Ok(b) => {
                page.reason = gap.or(b.partial_reason);
                page.complete = b.next_cursor.is_none() && page.reason.is_none();
                page.status = if page.reason.is_some() {
                    Status::Partial
                } else {
                    Status::Ok
                };
                page.items = b.items;
                if let Some(cursor) = b.next_cursor {
                    let mut q = (*page.request).clone();
                    q.cursor = Some(cursor);
                    page.next = Some(Ticket {
                        q,
                        binding: page.binding.clone(),
                        caps: page.caps.clone(),
                        gap: page.reason.clone(),
                    });
                }
            }
        }
        page
    }
}
