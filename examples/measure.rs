use hyper_lsp_core::{index::Index, *};
use serde_json::json;
use std::time::Instant;
fn main() {
    let (p, h) = conformance::fixture_host();
    let f: serde_json::Value = serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    let mut r: Request = serde_json::from_value(f["request"].clone()).unwrap();
    let c = Cancellation::default();
    let mut samples = Vec::new();
    for n in 0..10000 {
        r.request_id = n.to_string();
        let start = Instant::now();
        let page = collect(&p, &h, &r, &c);
        samples.push(start.elapsed().as_nanos());
        assert!(page.direct(&r).is_some())
    }
    samples.sort_unstable();
    for count in [1000, 10000] {
        let files: Vec<_> = (0..count)
            .map(|i| Replacement {
                uri: format!("file:///sample/{i}"),
                facts: vec![Fact::File {
                    digest: "fixture".into(),
                    complete: true,
                }],
            })
            .collect();
        let dir = std::env::temp_dir().join(format!("hyper-bench-{}-{count}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let start = Instant::now();
        let mut db = Index::open(&dir, "bench").unwrap();
        db.replace(0, &files, &c).unwrap();
        let cold = start.elapsed().as_micros();
        drop(db);
        let start = Instant::now();
        let mut db = Index::open(&dir, "bench").unwrap();
        {
            let snapshot = db.snapshot().unwrap();
            for f in &files {
                assert_eq!(snapshot.get(&f.uri).unwrap().len(), 1)
            }
        }
        let warm = start.elapsed().as_micros();
        let start = Instant::now();
        db.replace(1, &files[..1], &c).unwrap();
        let single = start.elapsed().as_micros();
        drop(db);
        println!(
            "{}",
            json!({"records":count,"coldWriteUs":cold,"restartReadAllUs":warm,"rewriteOneUs":single,"fixtureQueries":samples.len(),"definitionP95Ns":samples[9499]})
        );
        std::fs::remove_dir_all(dir).unwrap()
    }
}
