#![cfg(feature = "cli")]
use hyper_lsp_core::*;
use serde_json::{Value, json};
use std::io::Write;

struct Symbols(Item);
impl LanguageProvider for Symbols {
    fn describe(&self) -> Description {
        Description {
            operations: vec![Operation::WorkspaceSymbol],
            ..conformance::fixture_host().0.describe()
        }
    }
    fn attach(&self, _: &str, _: Value, _: usize) -> Result<Handle> {
        unreachable!()
    }
    fn query(&self, _: &Handle, r: &Request, _: &Cancellation, send: &mut dyn FnMut(Page)) {
        assert_eq!(r.limit, Some(200));
        let start = r.cursor.as_deref().unwrap_or("0").parse::<usize>().unwrap();
        let end = (start + 200).min(3201);
        let items = (start..end)
            .map(|i| Item {
                name: format!("第{i}项😀\n\""),
                ..self.0.clone()
            })
            .collect();
        let mut page = r.page(Status::Ok, items);
        if end < 3201 {
            page.next_cursor = Some(end.to_string());
        }
        send(page);
    }
}

fn request(query: &str) -> Value {
    let (fake, h) = conformance::fixture_host();
    let mut input = Vec::new();
    for msg in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
        json!({"jsonrpc":"2.0","id":"页","method":"workspace/symbol","params":{"query":query}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ] {
        let body = msg.to_string();
        write!(&mut input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    let mut out = Vec::new();
    protocol::serve(
        &Symbols(fake.targets[0].clone()),
        &h,
        "S1",
        input.as_slice(),
        &mut out,
    )
    .unwrap();
    let mut raw = std::str::from_utf8(&out).unwrap();
    let mut frames: Vec<Value> = vec![];
    while !raw.is_empty() {
        let (header, body) = raw.split_once("\r\n\r\n").unwrap();
        let size = header
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse()
            .unwrap();
        let (frame, rest) = body.split_at(size);
        frames.push(serde_json::from_str(frame).unwrap());
        raw = rest;
    }
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[1]["id"], "页");
    assert_eq!(frames[2]["id"], 3);
    frames.remove(1)
}

#[test]
fn standard_symbols_include_the_seventeenth_page_in_one_utf8_frame() {
    let response = request("all");
    assert!(response.get("error").is_none(), "{response}");
    let rows = response["result"].as_array().unwrap();
    assert_eq!(rows.len(), 3201);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["name"], format!("第{i}项😀\n\""));
    }
}
