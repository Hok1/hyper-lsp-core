use super::*;
mod page_buffer;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
fn frame(input: &mut impl BufRead) -> io::Result<Value> {
    let mut size = None;
    let mut header = input.take(8192);
    loop {
        let mut line = String::new();
        if header.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').ok_or(io::ErrorKind::InvalidData)?;
        if name.eq_ignore_ascii_case("Content-Length") {
            if size.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            size = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| io::ErrorKind::InvalidData)?,
            );
        }
    }
    let mut body = vec![
        0;
        size.filter(|s| *s <= 1048576)
            .ok_or(io::ErrorKind::InvalidData)?
    ];
    input.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}
fn change(
    provider: &dyn LanguageProvider,
    h: &Handle,
    session: &str,
    method: &str,
    params: &Value,
) -> Result<()> {
    let doc = &params["textDocument"];
    let uri = doc["uri"].as_str().ok_or(Error::Invalid)?.to_owned();
    let session = session.to_owned();
    let edit = match method {
        "textDocument/didOpen" | "textDocument/didChange" => {
            let text = if method.ends_with("Open") {
                &doc["text"]
            } else {
                &params["contentChanges"]
                    .as_array()
                    .and_then(|a| a.last())
                    .filter(|v| v.get("range").is_none())
                    .ok_or(Error::Invalid)?["text"]
            };
            Change::Edit {
                session,
                document: Document {
                    uri,
                    version: doc["version"].as_i64().ok_or(Error::Invalid)?,
                },
                text: text.as_str().ok_or(Error::Invalid)?.into(),
            }
        }
        "textDocument/didClose" => Change::Close { uri, session },
        // didSave alone cannot attest to the contents of disk.
        _ => return Ok(()),
    };
    provider.apply(h, &[edit])?;
    Ok(())
}
type Pending = std::sync::Mutex<std::collections::HashMap<String, Cancellation>>;
/// A single request worker keeps the reader available for cancellation.
pub fn serve(
    p: &dyn LanguageProvider,
    h: &Handle,
    session: &str,
    input: impl BufRead,
    output: impl Write + Send,
) -> io::Result<()> {
    connect(p, h, session, input, output, None)
}
type Routes<'a> = dyn Fn(&Request, &Cancellation) -> Result<Vec<Route>> + Sync + 'a;
pub fn serve_with_routes(
    p: &dyn LanguageProvider,
    h: &Handle,
    session: &str,
    input: impl BufRead,
    output: impl Write + Send,
    routes: &Routes<'_>,
) -> io::Result<()> {
    connect(p, h, session, input, output, Some(routes))
}
fn connect(
    p: &dyn LanguageProvider,
    h: &Handle,
    session: &str,
    mut input: impl BufRead,
    output: impl Write + Send,
    routes: Option<&Routes<'_>>,
) -> io::Result<()> {
    let (tx, rx) = std::sync::mpsc::sync_channel(16);
    let pending = Pending::default();
    let result = std::thread::scope(|scope| {
        let state = &pending;
        let worker = scope.spawn(move || dispatch(p, h, session, rx, output, state, routes));
        let read_result = loop {
            let msg = match frame(&mut input) {
                Ok(m) => m,
                Err(e) => break Err(e),
            };
            if msg["method"] == "$/cancelRequest" {
                if let Some(token) = pending
                    .lock()
                    .unwrap()
                    .get(&msg["params"]["id"].to_string())
                {
                    token.cancel()
                }
                continue;
            }
            let exit = msg["method"] == "exit";
            let token = Cancellation::default();
            if let Some(id) = msg.get("id") {
                let mut active = pending.lock().unwrap();
                if active.contains_key(&id.to_string()) {
                    break Err(io::ErrorKind::InvalidData.into());
                }
                active.insert(id.to_string(), token.clone());
            }
            if tx.send((msg, token)).is_err() || exit {
                break Ok(());
            }
        };
        drop(tx);
        if read_result.is_err() {
            for token in pending.lock().unwrap().values() {
                token.cancel()
            }
        }
        worker
            .join()
            .map_err(|_| io::Error::other("request worker stopped"))?
            .and(read_result)
    });
    p.release(h, Some(session), "disconnect");
    result
}
// Brent's cycle check keeps one checkpoint, independent of page count.
// A provider must advance deterministically for the same snapshot and cursor.
#[derive(Default)]
struct Cursors {
    checkpoint: Option<String>,
    span: usize,
    remaining: usize,
}
impl Cursors {
    fn advance(&mut self, previous: Option<&str>, next: &str) -> bool {
        if next.is_empty() || Some(next) == previous || self.checkpoint.as_deref() == Some(next) {
            return false;
        }
        if self.remaining == 0 {
            self.checkpoint = Some(next.to_owned());
            self.span = self.span.saturating_mul(2).max(1);
            self.remaining = self.span;
        }
        self.remaining -= 1;
        true
    }
}

fn dispatch(
    p: &dyn LanguageProvider,
    h: &Handle,
    session: &str,
    rx: std::sync::mpsc::Receiver<(Value, Cancellation)>,
    mut output: impl Write,
    pending: &Pending,
    routes: Option<&Routes<'_>>,
) -> io::Result<()> {
    let mut initialized = false;
    let mut shutdown = false;
    let operations = p.describe().operations;
    let mut capabilities = json!({"textDocumentSync":{"openClose":true,"change":1,"save":true}});
    for &(_, operation, key) in METHODS {
        if operations.contains(&operation) {
            capabilities[key] = true.into()
        }
    }
    let mut seq = 0u64;
    loop {
        let (msg, token) = rx.recv().map_err(|_| io::ErrorKind::UnexpectedEof)?;
        let method = msg["method"].as_str().unwrap_or("");
        let params = &msg["params"];
        if method == "exit" {
            return if shutdown {
                Ok(())
            } else {
                Err(io::ErrorKind::InvalidData.into())
            };
        }
        let Some(id) = msg.get("id") else {
            if initialized
                && !shutdown
                && let Err(err) = change(p, h, session, method, params)
            {
                h.log(&format!("{err:?}"))
            }
            continue;
        };
        seq += 1;
        let mut prepared = None;
        let result: std::result::Result<Value, (i32, &str)> = (|| {
            if msg["jsonrpc"] != "2.0" || shutdown {
                return Err((-32600, "invalid request"));
            }
            match method {
                "initialize" if !initialized => {
                    initialized = true;
                    if routes.is_some()
                        && params["capabilities"]["experimental"]["hyper/routes"] == true
                    {
                        capabilities["experimental"]["hyper/routes"] = true.into()
                    }
                    if params["capabilities"]["experimental"]["hyper/candidates"] == true
                        && !operations.is_empty()
                    {
                        capabilities["experimental"]["hyper/candidates"] = true.into()
                    }
                    Ok(json!({"capabilities":capabilities}))
                }
                _ if !initialized => Err((-32002, "not initialized")),
                "hyper/routes" if capabilities["experimental"]["hyper/routes"] == true => {
                    let r: Request = serde_json::from_value(params.clone())
                        .map_err(|_| (-32602, "H1 request"))?;
                    if r.contract != "H1"
                        || r.workspace_id != h.workspace
                        || r.session_id != session
                        || r.operation != Operation::Routes
                        || r.query.is_none()
                        || r.request_id.is_empty()
                    {
                        return Err((-32602, "scope or operation"));
                    }
                    if !h.matches_revision(r.revision) {
                        return Err((-32801, "content modified"));
                    }
                    let mut facts =
                        routes.unwrap()(&r, &token).map_err(|_| (-32603, "route lookup failed"))?;
                    if !h.matches_revision(r.revision) {
                        return Err((-32801, "content modified"));
                    }
                    facts.retain(|f| f.workspace_id == r.workspace_id && f.revision == r.revision);
                    let (page, window) = page_window(&r, facts.len());
                    let mut payload = json!(page);
                    payload["items"] = json!(&facts[window]);
                    Ok(payload)
                }
                "hyper/candidates" if capabilities["experimental"]["hyper/candidates"] == true => {
                    let request: Request = serde_json::from_value(params.clone())
                        .map_err(|_| (-32602, "H1 request"))?;
                    if request.session_id != session
                        || request.workspace_id != h.workspace
                        || request.contract != "H1"
                        || !operations.contains(&request.operation)
                    {
                        return Err((-32602, "scope or operation"));
                    }
                    serde_json::to_value(collect(p, h, &request, &token))
                        .map_err(|_| (-32603, "invalid response"))
                }
                "shutdown" => {
                    shutdown = true;
                    Ok(Value::Null)
                }
                method
                    if METHODS
                        .iter()
                        .any(|&(name, op, _)| name == method && operations.contains(&op)) =>
                {
                    let operation = METHODS.iter().find(|entry| entry.0 == method).unwrap().1;
                    let mut request = translate(operation, params, h, session, seq)?;
                    let mut array = page_buffer::Array::new();
                    let mut hover = None;
                    let mut multiple = false;
                    let mut cursors = Cursors::default();
                    let staging = (-32603, "cannot stage response");
                    {
                        use serde::ser::{SerializeSeq, Serializer};
                        let mut encoder = serde_json::Serializer::new(&mut array);
                        let mut rows = encoder.serialize_seq(None).map_err(|_| staging)?;
                        loop {
                            if token.cancelled() {
                                return Err((-32800, "cancelled"));
                            }
                            let page = collect(p, h, &request, &token);
                            match page.status {
                                Status::Stale => return Err((-32801, "content modified")),
                                Status::Cancelled => return Err((-32800, "cancelled")),
                                Status::Ok | Status::Partial => {}
                                _ => return Err((-32603, "query failed")),
                            }
                            if let Some(next) = page.next_cursor.as_deref()
                                && !cursors.advance(request.cursor.as_deref(), next)
                            {
                                return Err((-32603, "invalid pagination cursor"));
                            }
                            for item in page.items {
                                if token.cancelled() {
                                    return Err((-32800, "cancelled"));
                                }
                                if item.confidence != Confidence::Exact {
                                    continue;
                                }
                                if operation == Operation::Hover {
                                    if hover.is_some() {
                                        multiple = true;
                                    } else {
                                        hover = Some(
                                            json!({"contents":{"kind":"plaintext","value":item.detail.unwrap_or(item.name)},"range":item.range}),
                                        );
                                    }
                                    continue;
                                }
                                let location = json!({"uri":item.uri,"range":item.range});
                                let row = match operation {
                                    Operation::DocumentSymbol | Operation::WorkspaceSymbol => {
                                        json!({"name":item.name,"kind":symbol_kind(&item.kind),"location":location})
                                    }
                                    _ => location,
                                };
                                rows.serialize_element(&row).map_err(|_| staging)?;
                            }
                            request.cursor = page.next_cursor;
                            if request.cursor.is_none() {
                                break;
                            }
                        }
                        rows.end().map_err(|_| staging)?;
                    }
                    if operation == Operation::Hover {
                        return Ok(if multiple {
                            Value::Null
                        } else {
                            hover.unwrap_or(Value::Null)
                        });
                    }
                    let body = array.finish().map_err(|_| staging)?;
                    if !h.matches_revision(request.revision) {
                        return Err((-32801, "content modified"));
                    }
                    prepared = Some(body);
                    Ok(Value::Null)
                }
                _ => Err((-32601, "unsupported method")),
            }
        })();
        pending.lock().unwrap().remove(&id.to_string());
        let result = if token.cancelled() {
            Err((-32800, "cancelled"))
        } else {
            result
        };
        if result.is_ok()
            && let Some(body) = prepared
        {
            body.send(id, &mut output)?;
            continue;
        }
        let response = match result {
            Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
            Err((code, message)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
            }
        };
        let body = response.to_string();
        write!(output, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
        output.flush()?;
    }
}
const METHODS: &[(&str, Operation, &str)] = &[
    (
        "textDocument/definition",
        Operation::Definition,
        "definitionProvider",
    ),
    (
        "textDocument/implementation",
        Operation::Implementation,
        "implementationProvider",
    ),
    (
        "textDocument/typeDefinition",
        Operation::TypeDefinition,
        "typeDefinitionProvider",
    ),
    (
        "textDocument/references",
        Operation::References,
        "referencesProvider",
    ),
    (
        "textDocument/documentSymbol",
        Operation::DocumentSymbol,
        "documentSymbolProvider",
    ),
    (
        "workspace/symbol",
        Operation::WorkspaceSymbol,
        "workspaceSymbolProvider",
    ),
    ("textDocument/hover", Operation::Hover, "hoverProvider"),
];
fn symbol_kind(name: &str) -> usize {
    [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enumMember",
        "struct",
        "event",
        "operator",
        "typeParameter",
    ]
    .iter()
    .position(|k| k.eq_ignore_ascii_case(name))
    .map_or(13, |i| i + 1)
}
fn translate(
    operation: Operation,
    params: &Value,
    h: &Handle,
    session: &str,
    seq: u64,
) -> std::result::Result<Request, (i32, &'static str)> {
    let bad = (-32602, "invalid parameters");
    let mut r = Request {
        contract: "H1".into(),
        request_id: format!("{session}-{seq}"),
        workspace_id: h.workspace.clone(),
        session_id: session.into(),
        revision: h.revision(),
        operation,
        document: None,
        position: None,
        query: None,
        include_declaration: None,
        limit: Some(200),
        cursor: None,
    };
    if operation == Operation::WorkspaceSymbol {
        r.query = Some(params["query"].as_str().ok_or(bad)?.into());
        return Ok(r);
    }
    let uri = params["textDocument"]["uri"].as_str().ok_or(bad)?;
    let snapshot = h.read(session, uri).map_err(|_| bad)?;
    r.revision = snapshot.revision;
    r.document = Some(Document {
        uri: uri.into(),
        version: snapshot.version,
    });
    if operation != Operation::DocumentSymbol {
        r.position = Some(serde_json::from_value(params["position"].clone()).map_err(|_| bad)?)
    }
    if operation == Operation::References {
        r.include_declaration = Some(
            params["context"]["includeDeclaration"]
                .as_bool()
                .ok_or(bad)?,
        )
    }
    Ok(r)
}
