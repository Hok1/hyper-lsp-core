# File facts through an authorized manifest

On 85f05885 a released file could only be read as text. Session::view requires a resident base or overlay. Replaying Saved during a read would change the session revision and invalidate the traversal.

For Java, Web and Rust install the same shared::Analysis and file-local extractor used during indexing. Attach session.handle_with_files after registration and synchronization. Keep the binding for the whole query. The provider decodes its own bytes.

```rust
let revision = h.revision();
h.visit_files(session_id, revision, cancel, &mut |uri| {
    if accepts_language(uri) {
        let facts = h.file_facts(session_id, &analysis, uri, cancel)?;
        consume(uri, facts.as_slice())?;
    }
    Ok(())
})?;
```

Only use results after successful traversal and a final revision and cancellation check. Failed traversal cannot establish completeness. Never convert denial, cancellation, stale, missing, unavailable or budget failure to an empty success. Preserve the host requirement for a complete manifest. A legacy handle returns Unavailable. Use existing resident Session APIs only for known resident inputs. A temporary full-text analysis on the same authorized snapshot remains possible when the durable cache is unavailable.

- Bound resident and draft reads use Session::facts. Draft slots are isolated by session and never persisted. For a released file, the host must recheck authorization, membership and actual contents on every WorkspaceFiles::read. Keep current() valid for the snapshot. Serialize scope changes, file events and revocation through Runtime. Rebind after changes. A host that silently reuses a stale inventory cannot establish complete results.
- The same SQLite store validates workspace, worktree grant, provider, configuration, analyzer version, URI, source digest and checksum. A miss runs the registered extractor outside the workspace lock. Runtime::invalidate still requires the language to identify affected consumers. Delete, rename and authoritative rescan invalidate the binding even for released inputs. A stale, cancelled or revoked extraction cannot publish at the final check.
- A returned Arc pins its result lease. Drop it after consumption. Nonresident calls reserve the analyzer allowance before invoking the host and account for text after read returns. The host is responsible for allocation during read. There is no permanent per-file resident slot. Concurrent misses may repeat extraction. Cache writes follow ordinary facts semantics, including valid live answers on persistence failure. Use cache_stats and facts_batch for durable rebuild accounting. Do not treat a live answer as proof of persistence.
- Keep bulk indexing on facts_batch and release_saved. Use file_facts for query-time reuse. A cold scan through file_facts can incur one FULL transaction per miss.

Run cargo test --offline --locked -j1 --test manifest and cargo test --offline --locked -j1 --all-features --test persisted_facts nonresident.


## Joint text and facts

For a nonresident source, read followed by file_facts runs the authorized host read twice even when SQLite hits. When the same operation consumes both text and analysis, replace both calls at the point of first access.

```rust
let pair = h.read_with_facts(session_id, &analysis, uri, cancel)?;
if pair.snapshot.revision != requested_revision {
    return Err(Error::Stale);
}
consume(&pair.snapshot.text, pair.facts.as_slice())?;
```

Use the same provider configuration and verify any requested document version. Keep the pair alive while using its text. Retaining text independently requires the consumer's own budget. Never cache pairs across a traversal. Keep text-only reads for inputs without an installed analyzer and file_facts for facts-only consumers. An unsupported host returns Unavailable. Do not downgrade an authorization or snapshot error to unverified input.

For Rust navigation pass the pair from the deferred source reader into the leaf decoder. Avoid a preliminary read for the same leaf. If a current document was already loaded, plan its first access separately. Hosted callers restoring a packet against source text can use the same pattern. The API accepts no caller-supplied bytes or digest. Each joint call rechecks the host snapshot. Core still hashes the actual bytes for persistent lookup and computes the in-process fingerprint. An authorized disk reader must retain its own content and path checks.

Windows regression: cargo test --offline --locked --all-features -j1 --test persisted_facts counted_authorized_reads -- --nocapture. The synthetic 183-file fixture counts host callbacks over a real SQLite restart. Its in-memory file service does not measure filesystem or language costs.


## Windows memory-only joint reads

With Runtime::new, use read_with_facts for a nonresident manifest input when both text and facts are needed. Each call still obtains authorized bytes from WorkspaceFiles::read. Core compares SHA-256 of those bytes under the current grant, URI and installed analysis identity. Two sessions can share verified base facts. Drafts continue through the owning session. Rebind after changes and explicitly invalidate dependent consumers. Do not use this path for a different target or projection.

Core retains only leased opaque facts and charged slot metadata in the existing eviction pool. The source lease ends with the returned snapshot. Admission is optional, and pressure may require another extraction. Under pressure Core can discard a manifest key even while the caller holds the result. Its payload remains leased and readable. Release returned values promptly. The last session detaching removes the workspace's cache references. Caller-held facts remain charged until dropped. Budget counters cover explicit reservations, excluding allocator and map overhead. These are not process memory figures.

The facts-only file_facts call keeps its nonresident one-shot lifetime. SQLite and its persistence semantics are unchanged. No new API, feature or schema is required.

Run cargo test --locked --offline -j1 --test manifest joint_ -- --nocapture on Windows. Repeat with --all-features before --test. The 222-file two-pass fixture uses synthetic data and does not measure a language provider.

## Windows SQLite joint reads

After a successful SQLite lookup, a nonresident `read_with_facts` may retain the verified opaque payload and charged key in the same evictable slots as memory-only sessions. It never retains the source. The next joint read reauthorizes through the host and hashes the current text before checking that slot. A memory hit does not increment SQLite `CacheStats.hits`. This counter describes actual database reads. Cold misses, repairs and failed writes do not admit a payload. The facts-only path remains one-shot.

The existing shared budget and eviction rules apply. Hot entries can raise working set while active. Release caller references promptly. Explicit invalidation, edits, session replacement and grant revocation still require the host lifecycle described above. A memory answer does not certify disk integrity or persistence. Use `facts_batch` for durable accounting.

## Persistent lookup without fill

For an authorized scan that can parse a cheaper projection on a miss, forward
`HostServices::read_cached_facts(session, analysis, uri, cancel)` through every
host decorator, including its normal active-session check. The default returns
`Error::Unavailable`. On Windows with SQLite, use a handle from
`Session::handle_with_files` with the registered analysis.

```rust
let pair = h.read_cached_facts(session, analysis, uri, cancel)?;
if pair.snapshot.revision != request.revision {
    return Err(Error::Stale);
}
let answer = match &pair.facts {
    Some(row) => decode(row.as_slice())?,
    None => parse_projection(&pair.snapshot.text, cancel)?,
};
// Recheck cancellation and delivery authority after semantic work.
```

Keep the pair alive while using the text. Budget parser scratch and retained
results separately. A saved file requires a fresh manifest read, even when
resident. A conflicting resident base is stale. A private overlay returns its
own text with no persisted facts. No extractor runs and no row is admitted or
written. A miss, an invalid payload or insufficient spare payload budget gives
no facts. This never proves the document has no declarations. An error yields
no usable snapshot. Unavailable can also mean failed I/O. A fallback must
still enforce the same manifest, grant, revision and cancellation checks.

## Background indexing and first use

Opening a Runtime does not enumerate or build a project. A host can bind one
Runtime per authorized worktree and grant, share the global Budget, install
providers and reserve a dedicated indexing Session. Check `cache_stats()`
for an active store. A disabled store can have a successful open and return
stats with zero `reserved_bytes` and a `last_error`. Never
label live-only analysis as persisted.

1. Enumerate the authorized saved inventory and account for provider inputs
   and project configuration separately. Never submit editor overlays as Saved.
2. Schedule small groups outside the UI and dispatch locks. Confirm current
   content and authorization, apply Saved inputs, capture
   `let batch_revision = session.revision();` before creating fresh views, then
   call `facts_batch` on 1–32 distinct saved URIs per provider. On pressure
   retry smaller groups. On cancellation or stale authority discard progress
   for the obsolete generation. Never count a failed transaction as indexed.
3. Drop batch results and views. Release only idle saved sources with
   `release_saved(&session, batch_revision, uris, cancel)`. Never refresh the
   expected revision to force a release. Reconfirm inputs on Stale and keep host
   source leases until release succeeds. Success advances revisions.
   Rebind handles and restart stale pages. Coalesce parallel edits
   and yield to interactive work between groups. Keep in-use sources intact.
4. Publish planned, confirmed, failed and pending counts for one generation.
   Mark ready only after matching all required inputs and revalidating the
   inventory, configuration and grant. A watcher alone cannot prove coverage.
   Persisted hits still require current digests. Invalidate dependent facts,
   process removals and renames, and retry changed inputs before declaring ready.
5. On close cancel and drain workers, then drop handles, sessions and Runtime.
   On revocation fence delivery immediately and call `try_revoke`. Never reuse
   the retired grant. Measure cold indexing through verified readiness, first
   navigation after readiness, repeated navigation and reopening separately.
   Do not insert a hidden warm-up query.

## Windows disk management

For the Desktop path, use a registered private directory for each worktree and
grant. Open it with `Runtime::open_managed(scope, root, budget, dir, min_free_bytes)`.
For a host reserving 3 GiB on that volume, pass `3_u64 << 30`. Do not pass a
project size. `open_cached` remains available to independent consumers that
explicitly request a fixed allowance, including its legacy journal split.
Existing healthy databases keep their schema, page size and rows. No conversion
or deletion is required. Never retry a failed grant as another project.

Run `index::trim_idle_caches(&registered, index::GLOBAL_BYTES)` from host
maintenance outside request locks. The returned byte count can exceed the
target when all eligible caches are active. It is not an admission test.
Use only known rebuildable private caches. Never supply source directories.
Exclude the pending worktree before it acquires its lease. Registered databases
that are locked, fenced, unrecognized or accompanied by recovery files are
protected. Cleanup does not enumerate the filesystem for other candidates.

On each managed transaction, check space available to the current user on the
cache volume. Account for each original page plus its 8-byte record overhead
and two 4096-byte Windows sectors for alignment and spill headers. A 4 MiB
margin covers small filesystem and SQLite bookkeeping changes. Bound SQLite
growth for this transaction by twice input bytes plus 256 KiB per row for
splits. These are protective estimates. They do not allocate RAM or define
a total project size. `database_limit` estimates capacity at sampling time,
not a guarantee or an assertion of full coverage.

Concurrent managed writers in the process subtract outstanding claims, even
across volumes. This is conservative. Other processes can still consume space
between a check and a write. SQLite FULL remains a transaction failure.
On BudgetExceeded, stop the background job and expose incomplete progress.
Keep authorized on-demand analysis available. Reclaim idle caches and retry
only after checking space and grant again. A failed invalidation or revocation
fences the grant even when the old bytes cannot be physically cleared.
