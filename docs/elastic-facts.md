# Opt-in leased extraction

Keep Runtime::install for existing providers with fixed scratch plus output limits. Its size also bounds the vector capacity and warm reads. A temporary external lease does not raise that ceiling. Reinstalling per file invalidates active views and other slots. Avoid doing so.

Use Runtime::install_elastic for complete payloads with variable size. Keep the same Analysis only if the encoding and meaning are unchanged. The new path uses the existing index, scope and provider key. No H1, SQLite schema, CLI, disk or global budget changes.

```rust
runtime.install_elastic(analysis, move |uri, text, cancel, out| {
    let _scratch = out.scratch(plan.workspace_bytes(uri, text)?)?;
    let projection = parse_complete(uri, text, cancel)?;
    serde_json::to_writer(out, &projection).map_err(|_| Error::Invalid)
})?;
```

The example uses provider-specific planning and parsing. Charge live workspace before allocating it. Drop each scratch lease after freeing its temporary structures. Account for parser, serializer and any preexisting buffers. Do not prebuild a large unleased Vec and then append it. For an opaque parser use a measured conservative plan or a bounded execution strategy. Core cannot meter third-party heap allocations. Operation-specific projection must still cover every requested declaration. Recheck cancellation during long parsing.

- FactWriter implements std::io::Write. append returns Core errors. reserve_output accepts an absolute capacity when a length is known. Growth accounts for old and new buffers together. A failed write or scratch request prevents publication even if the provider suppresses the error.
- A cold extraction initially reserves the Facts header. Scratch is temporary. Output capacity remains leased with the returned Arc. SQLite reads measure the matching payload before fetching it and retain the original digest, size and checksum checks. A reservation failure stops before materializing the result. Nonresident reads use the same accounting plus the transient source lease.
- facts_batch pins up to 32 results until atomic commit. On pressure retry smaller groups with fresh views after releasing prior pins. Never omit a file or relabel failed persistence as complete. A single result still requires one contiguous allocation and must fit the shared budget and database quota. This is streaming encoding, not paged SQLite storage. The host must schedule concurrent workers within the same budget. SQLite internals, resident input, process overhead and uninstrumented parser allocations require separate process measurement.
- Existing H1 pagination and provider decoders are unchanged. Test the provider's real first, middle and last pages before rollout.

Run cargo test --offline --locked --all-features -j1 --test persisted_facts --test shared_facts elastic -- --nocapture. The synthetic 3,000-row case accounts for 6,780,000 bytes of scratch by reservation, encodes 3,000,000 bytes, verifies every row in groups of 20 and checks restart and released reads. It does not run a real parser or UI.
