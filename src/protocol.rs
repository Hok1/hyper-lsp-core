use super::*;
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
    mut input: impl BufRead,
    output: impl Write + Send,
) -> io::Result<()> {
    let (tx, rx) = std::sync::mpsc::sync_channel(16);
    let pending = Pending::default();
    let result = std::thread::scope(|scope| {
        let state = &pending;
        let worker = scope.spawn(move || dispatch(p, h, session, rx, output, state));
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
fn dispatch(
    p: &dyn LanguageProvider,
    h: &Handle,
    session: &str,
    rx: std::sync::mpsc::Receiver<(Value, Cancellation)>,
    mut output: impl Write,
    pending: &Pending,
) -> io::Result<()> {
    let mut initialized = false;
    let mut shutdown = false;
    let definition = p.describe().operations.contains(&Operation::Definition);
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
        let result: std::result::Result<Value, (i32, &str)> = (|| {
            if msg["jsonrpc"] != "2.0" || shutdown {
                return Err((-32600, "invalid request"));
            }
            match method {
                "initialize" if !initialized => {
                    initialized = true;
                    Ok(
                        json!({"capabilities":{"textDocumentSync":{"openClose":true,"change":1,"save":true},"definitionProvider":definition}}),
                    )
                }
                _ if !initialized => Err((-32002, "not initialized")),
                "shutdown" => {
                    shutdown = true;
                    Ok(Value::Null)
                }
                "textDocument/definition" if definition => {
                    let uri = params["textDocument"]["uri"]
                        .as_str()
                        .ok_or((-32602, "uri"))?;
                    let snapshot = h
                        .read(session, uri)
                        .map_err(|_| (-32602, "document unavailable"))?;
                    let position = serde_json::from_value(params["position"].clone())
                        .map_err(|_| (-32602, "position"))?;
                    let mut request = Request {
                        contract: "H1".into(),
                        request_id: format!("{session}-{seq}"),
                        workspace_id: h.workspace.clone(),
                        session_id: session.into(),
                        revision: snapshot.revision,
                        operation: Operation::Definition,
                        document: Some(Document {
                            uri: uri.into(),
                            version: snapshot.version,
                        }),
                        position: Some(position),
                        query: None,
                        include_declaration: None,
                        limit: Some(200),
                        cursor: None,
                    };
                    let mut locations = Vec::new();
                    for _ in 0..16 {
                        let page = collect(p, h, &request, &token);
                        match page.status {
                            Status::Stale => return Err((-32801, "content modified")),
                            Status::Cancelled => return Err((-32800, "cancelled")),
                            Status::Ok | Status::Partial => {}
                            _ => return Err((-32603, "query failed")),
                        }
                        for item in page.items {
                            if item.confidence == Confidence::Exact {
                                locations.push(json!({"uri":item.uri,"range":item.range}))
                            }
                        }
                        request.cursor = page.next_cursor;
                        if request.cursor.is_none() {
                            return Ok(Value::Array(locations));
                        }
                    }
                    Err((-32603, "page budget exceeded"))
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
