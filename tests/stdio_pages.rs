#![cfg(feature = "cli")]
use hyper_lsp_core::*;
use serde_json::{Value, json};
use std::io::Write;

struct Symbols(Item, std::sync::atomic::AtomicUsize);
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
    fn query(&self, h: &Handle, r: &Request, c: &Cancellation, send: &mut dyn FnMut(Page)) {
        assert_eq!(r.limit, Some(200));
        if r.query.as_deref() == Some("cycle") {
            let n = self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // A broken adapter must fail deterministically rather than hang CI.
            let mut page = r.page(Status::Ok, vec![]);
            if n < 12 {
                page.next_cursor = Some(["a", "b", "c"][n % 3].into());
            }
            send(page);
            return;
        }
        let start = r.cursor.as_deref().unwrap_or("0").parse::<usize>().unwrap();
        if r.query.as_deref() == Some("short") {
            send(r.page(Status::Ok, vec![self.0.clone()]));
            return;
        }
        if start == 3200 {
            match r.query.as_deref() {
                Some("cancel") => c.cancel(),
                Some("changed") => {
                    h.apply(&[Change::Saved {
                        uri: self.0.uri.clone(),
                        text: "updated".into(),
                    }])
                    .unwrap();
                }
                Some("error") => {
                    send(r.page(Status::Error, vec![]));
                    return;
                }
                #[cfg(windows)]
                Some("private") => {
                    let files = std::fs::read_dir(std::env::temp_dir())
                        .unwrap()
                        .map(|f| f.unwrap().path())
                        .collect::<Vec<_>>();
                    assert_eq!(files.len(), 1);
                    assert!(std::fs::File::open(&files[0]).is_err());
                }
                _ => {}
            }
        }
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
        &Symbols(fake.targets[0].clone(), 0.into()),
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

#[test]
fn a_three_cursor_loop_is_an_error_not_a_successful_prefix() {
    let out = request("cycle");
    assert_eq!(out["error"]["code"], -32603);
    assert!(out.get("result").is_none());
}

#[test]
fn a_late_failure_never_publishes_earlier_pages() {
    for (query, code) in [("cancel", -32800), ("changed", -32801), ("error", -32603)] {
        let out = request(query);
        assert_eq!(out["error"]["code"], code, "{query}");
        assert!(out.get("result").is_none());
    }
}

#[cfg(windows)]
#[test]
fn isolated_staging() {
    use std::{env, fs, process::Command};
    // Only a child changes TEMP. No global mutation in a parallel test process.
    if let Ok(mode) = env::var("HYPER_TEST_STAGING") {
        if mode == "missing" {
            assert_eq!(request("short")["result"].as_array().unwrap().len(), 1);
            assert_eq!(request("all")["error"]["code"], -32603);
        } else {
            assert_eq!(request("private")["result"].as_array().unwrap().len(), 3201);
            a_late_failure_never_publishes_earlier_pages();
            assert_eq!(fs::read_dir(env::temp_dir()).unwrap().count(), 0);
        }
        return;
    }
    let dir = env::temp_dir().join(format!("stdio-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (mode, path) in [("missing", dir.join("absent")), ("private", dir.clone())] {
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", "isolated_staging", "--nocapture"])
            .env("HYPER_TEST_STAGING", mode)
            .env("TMP", &path)
            .env("TEMP", &path)
            .status()
            .unwrap();
        assert!(result.success(), "{mode}");
    }
    fs::remove_dir(dir).unwrap();
}
