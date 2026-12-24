#![cfg(feature = "cli")]
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
fn run() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hyper-lsp-core"))
}
fn fixture() -> Value {
    serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap()
}
#[test]
fn cli_matches_library() {
    let out = run()
        .args([
            "query",
            "--root",
            "file:///fixture/",
            "--request",
            "docs/fixtures.json",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        fixture()["response"]
    );
    assert!(!run().arg("bad").output().unwrap().status.success());
}
#[test]
fn framed_lsp_lifecycle() {
    let mut child = run()
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut params = fixture()["request"].clone();
    params["textDocument"] = params["document"].take();
    let mut doc = params["textDocument"].clone();
    doc["text"] = json!("unsaved");
    for (id, method, data) in [
        (1, "initialize", json!({"capabilities":{}})),
        (0, "initialized", json!({})),
        (2, "textDocument/definition", params.clone()),
        (0, "textDocument/didOpen", json!({"textDocument":doc})),
        (3, "textDocument/definition", params.clone()),
        (0, "textDocument/didClose", params.clone()),
        (4, "textDocument/definition", params),
        (5, "shutdown", Value::Null),
        (0, "exit", Value::Null),
    ] {
        let mut msg = json!({"jsonrpc":"2.0","method":method,"params":data});
        if id != 0 {
            msg["id"] = id.into()
        }
        let body = msg.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let raw = String::from_utf8(out.stdout).unwrap();
    let mut rest = raw.as_str();
    let mut results = vec![];
    while !rest.is_empty() {
        let (header, body) = rest.split_once("\r\n\r\n").unwrap();
        let size = header
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse()
            .unwrap();
        let (msg, tail) = body.split_at(size);
        rest = tail;
        results.push(serde_json::from_str::<Value>(msg).unwrap());
    }
    assert_eq!(results.len(), 5);
    assert_eq!(
        results[0]["result"]["capabilities"]["definitionProvider"],
        true
    );
    let item = &fixture()["response"]["items"][0];
    let locations = json!([{"uri":item["uri"],"range":item["range"]}]);
    assert_eq!(results[1]["result"], locations);
    assert_eq!(results[2]["result"], json!([]));
    assert_eq!(results[3]["result"], locations);
}
#[test]
fn cancel_while_provider_is_busy() {
    use hyper_lsp_core::*;
    struct Slow;
    impl LanguageProvider for Slow {
        fn describe(&self) -> Description {
            conformance::fixture_host().0.describe()
        }
        fn attach(&self, _: &str, _: Value, _: usize) -> Result<Handle> {
            Ok(conformance::fixture_host().1)
        }
        fn query(&self, _: &Handle, r: &Request, c: &Cancellation, send: &mut dyn FnMut(Page)) {
            let start = std::time::Instant::now();
            while !c.cancelled() && start.elapsed() < std::time::Duration::from_millis(300) {
                std::thread::yield_now()
            }
            send(r.page(Status::Ok, vec![]));
        }
    }
    let mut input = Vec::new();
    for msg in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
        json!({"jsonrpc":"2.0","id":"q","method":"textDocument/definition","params":{"textDocument":fixture()["request"]["document"],"position":fixture()["request"]["position"]}}),
        json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":"q"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ] {
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    let mut out = Vec::new();
    protocol::serve(
        &Slow,
        &conformance::fixture_host().1,
        "S1",
        input.as_slice(),
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8(out).unwrap().contains("-32800"));
}
