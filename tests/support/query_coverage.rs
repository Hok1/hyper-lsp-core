//! Consumer-side assertions only. Use with a fresh request and Core's collect.
use hyper_lsp_core::{Confidence, Operation, Page, Range, Request, Status};
#[derive(Clone, Copy)]
pub enum Expected<'a> {
    Direct(&'a str, Range),
    Unresolved,
    Competition,
    IncompleteEnumeration,
}
pub fn check(request: &Request, page: &Page, expected: Expected<'_>) -> Result<(), &'static str> {
    if request.contract != "H1"
        || page.contract != request.contract
        || page.request_id != request.request_id
        || page.workspace_id != request.workspace_id
        || page.session_id != request.session_id
        || page.revision != request.revision
    {
        return Err("page does not belong to the H1 request");
    }
    match expected {
        Expected::Competition
            if request.operation == Operation::Definition
                && page.status == Status::Ok
                && page.complete
                && !page.items.is_empty()
                && page
                    .items
                    .iter()
                    .all(|item| item.confidence == Confidence::Inferred)
                && page.direct(request).is_none() =>
        {
            Ok(())
        }
        Expected::Unresolved | Expected::Competition | Expected::IncompleteEnumeration => {
            let operation_ok = match expected {
                Expected::IncompleteEnumeration => matches!(
                    request.operation,
                    Operation::References | Operation::WorkspaceSymbol
                ),
                _ => request.operation == Operation::Definition,
            };
            if !operation_ok
                || page.status != Status::Partial
                || page.complete
                || page.reason.as_deref().is_none_or(|s| s.trim().is_empty())
                || page.direct(request).is_some()
            {
                return Err("incomplete query must retain a reasoned partial result");
            }
            Ok(())
        }
        Expected::Direct(uri, range) => {
            if request.operation != Operation::Definition {
                return Err("expected a definition request");
            }
            let item = page
                .direct(request)
                .ok_or("proven binding was not direct")?;
            if item.uri != uri || item.range != range {
                return Err("wrong definition URI or UTF-16 range");
            }
            Ok(())
        }
    }
}
/// Run both queries without intervening edits. A revision alone cannot identify overlays.
pub fn check_pair(
    (local, definition): (&Request, &Page),
    (global, enumeration): (&Request, &Page),
    uri: &str,
    range: Range,
) -> Result<(), &'static str> {
    if local.request_id == global.request_id
        || local.workspace_id != global.workspace_id
        || local.session_id != global.session_id
        || local.revision != global.revision
    {
        return Err("expected distinct requests against the same workspace, session and revision");
    }
    check(local, definition, Expected::Direct(uri, range))?;
    check(global, enumeration, Expected::IncompleteEnumeration)
}
