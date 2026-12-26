# editor.v1

Use hyper_lsp_core::editor::* in process. No H1 or CLI changes. Run cargo test --offline --locked -j1 --test editor. The same fixture covers legacy providers, Chinese, surrogate pairs, CRLF, overlap, stale overlays, foreign cursors and cancellation.

Attach Editor::new(&handle, session_id, &generation, provider). Use Session::handle and keep the binding alive across pages. None means Unsupported. Implement EditorProvider::capabilities and query. Advertise major 1, provider, language, configuration, index_version, max_page and only implemented operations. Increase generation on every relevant host, scope, configuration or overlay change, including raw MemoryHost edits. Host checks scope, path epoch, selection and request sequence on delivery and before applying. Encode 64-bit integers as decimal strings crossing JS.

Editor::query(id, document, action, limit) captures a single-use Ticket. Editor::run(ticket, cancel) echoes Query and returns one Page. Pass page.next directly back to run. Each cursor stays bound to the same parameters. Ok with complete=false has more pages. Partial requires a reason and persists across pages. Return Err(Status::Unsupported), Cancelled, Stale, BudgetExceeded or Error for failures. Never convert an incomplete set to clean diagnostics. For project coverage track the authoritative manifest separately from resident handles.

| Action | Entry | Coverage |
| --- | --- | --- |
| Completion | Completion | stable id, qualified label, type, kind, sort key, replacement and imports |
| SignatureHelp | SignatureHelp | signatures, active overload and parameter |
| Hover | Hover | declaration, signature, summary and versioned source |
| Diagnostics | Diagnostic | File uses Some(document), Project and Affected use None. Emit rule, severity, related locations and fix IDs |
| CodeActions | CodeAction | diagnostic and range to same-file edits |
| Format | Format | whole file or exact selection, newline and style |

Before applying, call Editor::revalidate and compare the latest document, host epochs and selection. apply_edits validates expected text and UTF-16 half-open ranges on the original snapshot. It never writes files. Apply one validated edit set in one host transaction. Language providers own semantics. Existing definition, references, implementation, symbols, routes and flat Hover remain H1. Structure and relations remain Hosted.


## Complete manifest and reverse queries

Desktop provides shared::WorkspaceFiles for a single authorized worktree snapshot. visit emits each canonical URI once in strictly increasing Rust string order, propagates callback errors and observes cancellation. read rechecks membership, permissions and actual bytes, denying unknown paths. current must track changes unless the host invalidates the session synchronously. Keep links and external dependency grants under host control. Do not bind a manifest from another grant. The snapshot must include all saved sources, including those released from the runtime.

Bind with session.handle_with_files(files). Rebind after revision changes. In a Hosted or editor provider call h.visit_files(session_id, revision, cancel, &mut |uri| { ... Ok(()) }). Use h.read(session_id, uri) inside the callback. Source version 1 denotes a saved input at this revision. A current session overlay takes precedence. Fold language-specific edges or identifiers into bounded pages and drop text promptly. Propagate any traversal failure, discard staged answers on stale or cancelled, never infer project completeness from list(). Old handles without a manifest return Unavailable from visit_files. Use the regular Session for ingest and facts_batch, not the read adapter. Do not change the runtime revision mid-visit.

Core does not guess reverse edges. Providers supply affected URIs to Runtime::invalidate. For project checks map each file to checked, uncertain or failed coverage before asserting completion. A page limit bounds one response, never total project scope. Test with cargo test --offline --locked -j1 --test manifest --test editor and cargo test --offline --locked -j1 --all-features --test persisted_facts.


### Manifest capability

On 85f05885, only the caller that attached the manifest knows it was required. Keep that flag until the host and any decorators support has_manifest(). The default is false. Session::handle_with_files always returns true, even if opening the first page fails or the grant was revoked. Forward has_manifest and visit_files together. The flag describes binding, never permission or successful coverage.

For Web, Java and Rust, try visit_files. Only consider a legacy inventory after Unavailable **before any callback**, when both has_manifest() and any caller requirement are false and the legacy caller independently guarantees complete inputs. Otherwise propagate failure and discard the traversal. Never claim completeness from a resident subset. Host adapters must propagate callback errors.

