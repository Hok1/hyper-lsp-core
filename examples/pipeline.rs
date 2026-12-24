//! Synthetic, generated, non-executable JSON. Each run owns a new temporary directory.
use hyper_lsp_core::{index::Index, *};
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};
fn file(i: usize) -> String {
    format!("unit-{i}.json")
}
fn uri(i: usize) -> String {
    format!("file:///generated/{}", file(i))
}
fn analyze(root: &ReadRoot, i: usize, c: &Cancellation) -> Replacement {
    let text = root.read(file(i), 65536).unwrap();
    let (count, complete) = parser::parse(
        &tree_sitter_json::LANGUAGE.into(),
        &text,
        65536,
        Duration::from_secs(1),
        c,
        |node| node.named_child_count(),
    )
    .unwrap();
    assert_eq!(count, 1);
    assert!(complete);
    let name = format!("unit{i}");
    let start = text.find(&name).unwrap();
    let item = Item {
        uri: uri(i),
        range: Range {
            start: position(&text, start).unwrap(),
            end: position(&text, start + name.len()).unwrap(),
        },
        name: name.clone(),
        kind: "constant".into(),
        confidence: Confidence::Exact,
        provider_id: "sample".into(),
        detail: None,
        symbol_id: Some(format!("generated:demo:{name}:constant")),
        parent_symbol_id: None,
        reason: None,
    };
    Replacement {
        uri: uri(i),
        facts: vec![
            Fact::File {
                digest: text.to_string(),
                complete,
            },
            Fact::Symbol {
                item,
                qualified_name: name,
                module: "demo".into(),
                signature: String::new(),
            },
        ],
    }
}
fn main() {
    let cancel = Cancellation::default();
    let dir = std::env::temp_dir().join(format!("hyper-pipeline-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let src = dir.join("src");
    fs::create_dir(&src).unwrap();

    for n in [1000, 10000] {
        for i in (if n == 1000 { 0 } else { 1000 })..n {
            fs::write(src.join(file(i)),json!({"name":format!("unit{i}"),"id":i,"exports":["openFile","run","close"],"enabled":true,"path":format!("/items/{i}"),"ranges":[[0,1],[2,3],[4,5]]}).to_string()).unwrap();
        }
        let root = ReadRoot::open(&src).unwrap();

        let cache = dir.join(n.to_string());
        let start = Instant::now();
        let mut db = Index::open(&cache, "generated").unwrap();
        let manifest = cache.join("inventory.json");
        fs::write(
            &manifest,
            serde_json::to_vec(&root.scan(n, &cancel).unwrap()).unwrap(),
        )
        .unwrap();
        let mut revision = 0;
        for i in (0..n).step_by(500) {
            let chunk: Vec<_> = (i..i + 500).map(|j| analyze(&root, j, &cancel)).collect();
            revision = db.replace(revision, &chunk, &cancel).unwrap();
        }
        drop(db);
        let cold = start.elapsed().as_micros();
        let start = Instant::now();
        {
            let db = Index::open(&cache, "generated").unwrap();
            assert_eq!(db.snapshot().unwrap().revision, revision);
            let old: Inventory = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
            assert!(old.changes(&root.scan(n, &cancel).unwrap()).is_empty());
        }
        let reconcile = start.elapsed().as_micros();
        let start = Instant::now();
        let mut db = Index::open(&cache, "generated").unwrap();
        {
            let read = db.snapshot().unwrap();
            for i in 0..n {
                let text = root.read(file(i), 65536).unwrap();
                assert!(
                    matches!(&read.get(&uri(i)).unwrap()[..],[Fact::File{digest,complete:true},Fact::Symbol{..}] if digest==text.as_ref())
                )
            }
        }
        let warm = start.elapsed().as_micros();
        let mut timings = vec![];
        {
            let read = db.snapshot().unwrap();
            for id in 0..20 {
                let q = ["unit", "unit9", "unit23", "absent"][id % 4];
                let r:Request=serde_json::from_value(json!({"contract":"H1","requestId":id.to_string(),"workspaceId":"generated","sessionId":"S","revision":revision,"operation":"workspaceSymbol","query":q})).unwrap();
                let begin = Instant::now();
                let result = read.symbols(&r, &cancel).unwrap();
                timings.push(begin.elapsed().as_micros());
                assert_eq!(result.items.is_empty(), q == "absent");
                if id % 4 == 1 {
                    assert_eq!(result.items[0].name, "unit9")
                }
            }
        }
        timings.sort_unstable();
        let start = Instant::now();
        fs::write(
            src.join(file(0)),
            format!("{{\"name\":\"unit0\",\"changed\":{n}}}"),
        )
        .unwrap();
        db.replace(revision, &[analyze(&root, 0, &cancel)], &cancel)
            .unwrap();
        let update = start.elapsed().as_micros();
        drop(db);
        println!(
            "{}",
            json!({"files":n,"coldUs":cold,"symbolP95Us":timings[18],"reconcileUs":reconcile,"restartVerifyUs":warm,"saveUs":update,"dbBytes":fs::metadata(cache.join("index-v1.sqlite")).unwrap().len()})
        )
    }

    fs::remove_dir_all(dir).unwrap()
}
