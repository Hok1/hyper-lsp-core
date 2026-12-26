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

