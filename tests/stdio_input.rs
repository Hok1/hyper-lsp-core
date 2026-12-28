#![cfg(feature = "cli")]
use hyper_lsp_core::*;
use serde_json::{Value, json};
use std::io::Write;

const URI: &str = "file:///fixture/tail.rs";
struct Tail;
impl LanguageProvider for Tail {
    fn describe(&self) -> Description {
        conformance::fixture_host().0.describe()
    }
    fn attach(&self, _: &str, _: Value, _: usize) -> Result<Handle> {
        unreachable!()
    }
    fn query(&self, h: &Handle, q: &Request, _: &Cancellation, send: &mut dyn FnMut(Page)) {
        let doc = q.document.as_ref().unwrap();
        let snap = h.read(&q.session_id, &doc.uri).unwrap();
        assert_eq!(doc.version, snap.version);
        assert!(snap.text.len() > 2 * 1024 * 1024);
        let offset = byte_offset(&snap.text, q.position.unwrap()).unwrap();
        let name = snap.text[offset..].strip_suffix("()").unwrap();
        let start = snap.text.find(&format!("fn {name}()")).unwrap() + 3;
        let item = Item {
            uri: doc.uri.clone(),
            name: name.into(),
            range: Range {
                start: position(&snap.text, start).unwrap(),
                end: position(&snap.text, start + name.len()).unwrap(),
            },
            ..conformance::fixture_host().0.targets.remove(0)
        };
        send(q.page(Status::Ok, vec![item]));
    }
}

fn push(input: &mut Vec<u8>, message: Value) {
    let body = message.to_string();
    write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
}

fn init() -> Vec<u8> {
    let mut input = vec![];
    push(
        &mut input,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
    );
    input
}

fn source(name: &str) -> String {
    format!("//{}\r\nfn {name}() {{}}\r\n{name}()", "😀".repeat(524288))
}

#[test]
fn definitions_resolve_at_the_end_of_large_utf8_open_and_change() {
    let mut input = init();
    for (version, name) in [(1, "first"), (2, "second")] {
        let mut doc = json!({"uri":URI,"version":version});
        let text = source(name);
        let msg = if version == 1 {
            doc["text"] = text.into();
            json!({"method":"textDocument/didOpen","params":{"textDocument":doc}})
        } else {
            json!({"method":"textDocument/didChange","params":{"textDocument":doc,"contentChanges":[{"text":text}]}})
        };
        push(&mut input, msg);
        push(
            &mut input,
            json!({"jsonrpc":"2.0","id":version+1,"method":"textDocument/definition","params":{"textDocument":{"uri":URI},"position":{"line":2,"character":0}}}),
        );
    }
    push(
        &mut input,
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
    );
    push(&mut input, json!({"jsonrpc":"2.0","method":"exit"}));
    let h = conformance::fixture_host().1;
    let mut out = vec![];
    protocol::serve(&Tail, &h, "S1", input.as_slice(), &mut out).unwrap();
    let responses = String::from_utf8(out)
        .unwrap()
        .split("Content-Length: ")
        .skip(1)
        .map(|s| serde_json::from_str::<Value>(s.split_once("\r\n\r\n").unwrap().1).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(responses.len(), 4);
    for (idx, end) in [(1, 8), (2, 9)] {
        assert_eq!(
            responses[idx]["result"],
            json!([{"uri":URI,"range":{"start":{"line":1,"character":3},"end":{"line":1,"character":end}}}])
        );
    }
    assert!(matches!(h.read("S1", URI), Err(Error::Missing)));
}

#[test]
fn malformed_frames_cannot_reach_the_dispatcher() {
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
    let n = hello.len();
    for (header, body) in [
        ("18446744073709551615".to_owned(), hello.to_owned()),
        ("18446744073709551616".to_owned(), hello.to_owned()),
        (format!("+{n}"), hello.to_owned()),
        ((n + 1).to_string(), hello.to_owned()),
        (format!("{n}\r\ncontent-length: {n}"), hello.to_owned()),
        ((n * 2).to_string(), hello.repeat(2)),
        ((n - 1).to_string(), hello.to_owned()),
        (
            format!("{n}\r\nLong: {}", "a".repeat(8192)),
            hello.to_owned(),
        ),
    ] {
        let input = format!("Content-Length: {header}\r\n\r\n{body}");
        let mut output = Vec::new();
        let h = conformance::fixture_host().1;
        assert!(protocol::serve(&Tail, &h, "S1", input.as_bytes(), &mut output).is_err());
        assert!(output.is_empty());
    }
}

#[test]
fn a_body_read_reports_memory_pressure_instead_of_disconnect() {
    use std::io::{self, Read};
    struct Pressure;
    impl Read for Pressure {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::OutOfMemory.into())
        }
    }
    let input = b"Content-Length: 2000000\r\n\r\n{\"a\":"
        .as_slice()
        .chain(io::BufReader::new(Pressure));
    let err = protocol::serve(
        &Tail,
        &conformance::fixture_host().1,
        "S1",
        input,
        io::sink(),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
}

#[test]
fn two_dense_short_arrays_do_not_both_queue_behind_a_busy_query() {
    use std::{
        io::{self, Read},
        sync::{Mutex, mpsc},
        time::Duration,
    };
    struct Busy(Mutex<mpsc::Receiver<()>>);
    impl LanguageProvider for Busy {
        fn describe(&self) -> Description {
            Description {
                operations: vec![Operation::WorkspaceSymbol],
                ..Tail.describe()
            }
        }
        fn attach(&self, _: &str, _: Value, _: usize) -> Result<Handle> {
            unreachable!()
        }
        fn query(&self, _: &Handle, q: &Request, _: &Cancellation, send: &mut dyn FnMut(Page)) {
            let events = self.0.lock().unwrap();
            // The reader got as far as the second dense JSON message.
            events.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(
                events.recv_timeout(Duration::from_secs(1)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            send(q.page(Status::Ok, vec![]));
        }
    }
    struct Marker(mpsc::Sender<()>);
    impl Read for Marker {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.0.send(()).unwrap();
            Ok(0)
        }
    }
    let (tx, rx) = mpsc::channel();
    let mut before = init();
    push(
        &mut before,
        json!({"jsonrpc":"2.0","method":"workspace/symbol","id":2,"params":{"query":""}}),
    );
    let mut dense = vec![];
    push(
        &mut dense,
        json!({"jsonrpc":"2.0","method":"example/ignore","params":vec![0;50000]}),
    );
    assert!(dense.len() < 1024 * 1024);
    let mut after = vec![];
    push(
        &mut after,
        json!({"jsonrpc":"2.0","method":"shutdown","id":3}),
    );
    push(&mut after, json!({"jsonrpc":"2.0","method":"exit"}));
    let stream = before
        .as_slice()
        .chain(dense.as_slice())
        .chain(Marker(tx.clone()))
        .chain(dense.as_slice())
        .chain(Marker(tx))
        .chain(after.as_slice());
    protocol::serve(
        &Busy(Mutex::new(rx)),
        &conformance::fixture_host().1,
        "S1",
        io::BufReader::new(stream),
        io::sink(),
    )
    .unwrap();
}

#[test]
fn large_overlay_is_released_on_cancel_then_exit_or_truncated_disconnect() {
    use std::time::{Duration, Instant};
    struct Pending;
    impl LanguageProvider for Pending {
        fn describe(&self) -> Description {
            Tail.describe()
        }
        fn attach(&self, _: &str, _: Value, _: usize) -> Result<Handle> {
            unreachable!()
        }
        fn query(&self, h: &Handle, q: &Request, c: &Cancellation, send: &mut dyn FnMut(Page)) {
            assert!(h.read(&q.session_id, URI).unwrap().text.len() > 2 * 1024 * 1024);
            let start = Instant::now();
            while !c.cancelled() && start.elapsed() < Duration::from_secs(5) {
                std::thread::yield_now();
            }
            assert!(c.cancelled());
            send(q.page(Status::Cancelled, vec![]));
        }
    }
    for disconnect in [false, true] {
        let mut input = init();
        push(
            &mut input,
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":URI,"version":1,"text":source("first")}}}),
        );
        push(
            &mut input,
            json!({"jsonrpc":"2.0","method":"textDocument/definition","id":2,"params":{"textDocument":{"uri":URI},"position":{"line":2,"character":0}}}),
        );
        if disconnect {
            input.extend_from_slice(b"Content-Length: 4000000000\r\n\r\n{}");
        } else {
            push(
                &mut input,
                json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":2}}),
            );
            push(
                &mut input,
                json!({"jsonrpc":"2.0","method":"shutdown","id":3}),
            );
            push(&mut input, json!({"jsonrpc":"2.0","method":"exit"}));
        }
        let h = conformance::fixture_host().1;
        let mut out = vec![];
        let result = protocol::serve(&Pending, &h, "S1", input.as_slice(), &mut out);
        if disconnect {
            assert_eq!(
                result.unwrap_err().kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        } else {
            result.unwrap();
        }
        assert!(String::from_utf8(out).unwrap().contains("\"code\":-32800"));
        assert!(matches!(h.read("S1", URI), Err(Error::Missing)));
    }
}
