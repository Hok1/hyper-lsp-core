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
fn rpc(
    provider: &dyn hyper_lsp_core::LanguageProvider,
    caps: Value,
    calls: Vec<(&str, Value)>,
) -> Vec<Value> {
    use hyper_lsp_core::*;
    let mut input = vec![];
    for (i, (method, params)) in std::iter::once(("initialize", json!({"capabilities":caps})))
        .chain(calls)
        .chain([("shutdown", Value::Null), ("exit", Value::Null)])
        .enumerate()
    {
        let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if method != "exit" {
            msg["id"] = json!(i)
        }
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    let mut out = vec![];
    protocol::serve(
        provider,
        &conformance::fixture_host().1,
        "S1",
        input.as_slice(),
        &mut out,
    )
    .unwrap();
    String::from_utf8(out)
        .unwrap()
        .split("Content-Length: ")
        .skip(1)
        .map(|v| serde_json::from_str(v.split_once("\r\n\r\n").unwrap().1).unwrap())
        .collect()
}
struct Navigation;
impl hyper_lsp_core::LanguageProvider for Navigation {
    fn describe(&self) -> hyper_lsp_core::Description {
        use hyper_lsp_core::{Operation::*, conformance};
        let mut desc = conformance::fixture_host().0.describe();
        desc.operations = vec![
            Definition,
            Implementation,
            TypeDefinition,
            References,
            DocumentSymbol,
            WorkspaceSymbol,
            Hover,
        ];
        desc
    }
    fn attach(
        &self,
        _: &str,
        _: Value,
        _: usize,
    ) -> hyper_lsp_core::Result<hyper_lsp_core::Handle> {
        Ok(hyper_lsp_core::conformance::fixture_host().1)
    }
    fn query(
        &self,
        _: &hyper_lsp_core::Handle,
        r: &hyper_lsp_core::Request,
        _: &hyper_lsp_core::Cancellation,
        send: &mut dyn FnMut(hyper_lsp_core::Page),
    ) {
        use hyper_lsp_core::*;
        if r.operation == Operation::References {
            assert_eq!(r.include_declaration, Some(false))
        }
        if r.operation == Operation::WorkspaceSymbol {
            assert_eq!(r.query.as_deref(), Some("run"));
            assert!(r.document.is_none())
        }
        let mut items = conformance::fixture_host().0.targets;
        items[0].detail = Some("run()".into());
        if r.operation == Operation::DocumentSymbol {
            items[0].uri = r.document.as_ref().unwrap().uri.clone()
        }
        let mut alt = items[0].clone();
        alt.confidence = Confidence::Inferred;
        items.push(alt);
        send(r.page(Status::Ok, items))
    }
}
#[test]
fn standard_clients_get_typed_results_and_confirmed_locations() {
    let params = json!({"textDocument":fixture()["request"]["document"],"position":fixture()["request"]["position"],"context":{"includeDeclaration":false}});
    let out = rpc(
        &Navigation,
        json!({}),
        vec![
            ("textDocument/implementation", params.clone()),
            ("textDocument/typeDefinition", params.clone()),
            ("textDocument/references", params.clone()),
            ("textDocument/hover", params.clone()),
            ("textDocument/documentSymbol", params),
            ("workspace/symbol", json!({"query":"run"})),
        ],
    );
    assert_eq!(out[0]["result"]["capabilities"]["referencesProvider"], true);
    for row in &out[1..4] {
        assert_eq!(row["result"].as_array().unwrap().len(), 1)
    }
    assert_eq!(
        out[4]["result"]["contents"],
        json!({"kind":"plaintext","value":"run()"})
    );
    assert_eq!(out[5]["result"][0]["kind"], 6);
    assert_eq!(
        out[6]["result"][0]["location"]["uri"],
        "file:///fixture/Api.java"
    );
}
#[test]
fn candidates_are_opt_in_h1_pages() {
    let args = fixture()["request"].clone();
    let disabled = rpc(
        &Navigation,
        json!({}),
        vec![("hyper/candidates", args.clone())],
    );
    assert_eq!(disabled[1]["error"]["code"], -32601);
    let enabled = rpc(
        &Navigation,
        json!({"experimental":{"hyper/candidates":true}}),
        vec![("hyper/candidates", args)],
    );
    assert_eq!(
        enabled[0]["result"]["capabilities"]["experimental"]["hyper/candidates"],
        true
    );
    assert_eq!(enabled[1]["result"]["items"][1]["confidence"], "inferred");
    assert_eq!(enabled[1]["result"]["requestId"], "r1");
}
#[test]
fn routes_adapter_limits_to_negotiated_snapshot() {
    let result = route_response(&hyper_lsp_core::conformance::fixture_host().1);
    assert_eq!(result["result"]["items"], fixture()["routes"]);
}

#[test]
fn retired_route_snapshot_reports_content_modified() {
    use hyper_lsp_core::*;
    let rt = shared::Runtime::new(
        fixture()["request"]["workspaceId"].as_str().unwrap(),
        "file:///fixture/",
        std::sync::Arc::new(Budget::new(4096)),
    )
    .unwrap();
    let h = rt.session("S1").unwrap().handle();
    rt.try_revoke().unwrap();
    let response = route_response(&h);
    assert_eq!(response["error"]["code"], -32801);
    assert!(response.get("result").is_none());
}

fn route_response(h: &hyper_lsp_core::Handle) -> Value {
    use hyper_lsp_core::*;
    let mut input = vec![];
    let mut r = fixture()["request"].clone();
    r["revision"] = h.revision().into();
    r["operation"] = "routes".into();
    r["query"] = "/users".into();
    for msg in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"experimental":{"hyper/routes":true}}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"hyper/routes","params":r}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ] {
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    let mut output = vec![];
    protocol::serve_with_routes(
        &Navigation,
        h,
        "S1",
        input.as_slice(),
        &mut output,
        &|_, _| {
            let mut routes: Vec<Route> =
                serde_json::from_value(fixture()["routes"].clone()).unwrap();
            let mut foreign = routes[0].clone();
            foreign.workspace_id = "W2".into();
            routes.push(foreign);
            Ok(routes)
        },
    )
    .unwrap();
    let raw = String::from_utf8(output).unwrap();
    serde_json::from_str(
        raw.split("Content-Length: ")
            .nth(2)
            .unwrap()
            .split_once("\r\n\r\n")
            .unwrap()
            .1,
    )
    .unwrap()
}
#[test]
fn reusable_cli_respects_authorized_root_and_query_budget() {
    use hyper_lsp_core::*;
    let (_, h) = conformance::fixture_host();
    let run = |root: &str| {
        cli::run(
            &Navigation,
            &h,
            "file:///fixture/",
            &[
                "query",
                "--root",
                root,
                "--request",
                "docs/fixtures.json",
                "--json",
            ],
        )
    };
    assert_eq!(run("file:///different/"), Err(Error::Denied));
    let page = run("file:///fixture/").unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let index = cli::run(
        &Navigation,
        &h,
        "file:///fixture/",
        &["index", "--root", "file:///fixture/", "--json"],
    )
    .unwrap();
    assert_eq!(index["revision"], 7);
}
