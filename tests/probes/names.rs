//! Test-only single-provider, one sealed base generation. No user cache is opened.
use super::*;
use hyper_lsp_core::index::Index;
use rusqlite::{Connection, params};
#[path = "../../src/digest.rs"]
mod hash;
use hash::digest;

const ROWS: usize = 3;
fn item(uri: &str, ord: usize, name: &str) -> Item {
    let p = |character| Position {
        line: ord as u32,
        character,
    };
    Item {
        uri: uri.into(),
        range: Range {
            start: p(0),
            end: p(name.len() as u32),
        },
        name: name.into(),
        kind: "class".into(),
        confidence: Confidence::Exact,
        provider_id: "p".into(),
        detail: None,
        reason: None,
        symbol_id: None,
        parent_symbol_id: None,
    }
}
fn legacy(index: &mut Index, files: &Manifest) -> u64 {
    let mut revision = 0;
    for chunk in files.uris.chunks(32) {
        let changes: Vec<_> = chunk
            .iter()
            .map(|uri| {
                let text = files.read(uri).unwrap();
                let facts = text
                    .lines()
                    .enumerate()
                    .map(|(ord, name)| Fact::Symbol {
                        item: item(uri, ord, name),
                        qualified_name: name.into(),
                        module: "m".into(),
                        signature: String::new(),
                    })
                    .collect();
                Replacement {
                    uri: uri.clone(),
                    facts,
                }
            })
            .collect();
        revision = index
            .replace(revision, &changes, &Cancellation::default())
            .unwrap();
    }
    revision
}
// Only an isolated, new database. Reuse the Core schema, never open a live Runtime file.
fn stage(db: &mut Connection, files: &Manifest) {
    db.execute_batch(
        "PRAGMA journal_mode=DELETE; PRAGMA page_size=8192;VACUUM;
    PRAGMA cache_size=-256; PRAGMA mmap_size=0; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;
    PRAGMA max_page_count=4069;",
    )
    .unwrap();
    let ddl = include_str!("../../src/index/store.rs")
        .split_once("CREATE TABLE IF NOT EXISTS shared_facts_v1")
        .unwrap()
        .1
        .split_once(';')
        .unwrap()
        .0;
    db.execute_batch(&format!("CREATE TABLE shared_facts_v1{ddl};"))
        .unwrap();
    for (i, chunk) in files.uris.chunks(32).enumerate() {
        let tx = db.transaction().unwrap();
        for uri in chunk {
            let text = files.read(uri).unwrap();
            let source = digest(text.as_bytes()).unwrap();
            let mut payload = [0_u8; 512];
            payload[..text.len()].copy_from_slice(text.as_bytes());
            let checksum = digest(&payload).unwrap();
            tx.prepare_cached("INSERT INTO shared_facts_v1 VALUES(?1,'p',1,'cfg',?2,?3,?4)")
                .unwrap()
                .execute(params![uri, source, payload.as_slice(), checksum])
                .unwrap();
            let mut stmt = tx
                .prepare_cached("INSERT INTO symbols_v2 VALUES(?1,?2,?3)")
                .unwrap();
            for (ord, name) in text.lines().enumerate() {
                stmt.execute(params![format!("p|{uri}"), ord, name.to_lowercase()])
                    .unwrap();
            }
        }
        assert_eq!(
            tx.execute(
                "UPDATE metadata SET revision=revision+1 WHERE revision=?1",
                [i]
            )
            .unwrap(),
            1
        );
        tx.commit().unwrap();
    }
    // Cancellation before commit must leave names, source rows and revision intact.
    let tx = db.transaction().unwrap();
    tx.execute_batch(
        "DELETE FROM symbols_v2 WHERE owner=(SELECT MIN(owner) FROM symbols_v2);
        DELETE FROM shared_facts_v1 WHERE uri=(SELECT MIN(uri) FROM shared_facts_v1);
        UPDATE metadata SET revision=revision+1;",
    )
    .unwrap();
    tx.rollback().unwrap();
    let counts=db.query_row("SELECT (SELECT COUNT(*) FROM shared_facts_v1),(SELECT COUNT(*) FROM symbols_v2),revision FROM metadata",[],|r|Ok((r.get::<_,usize>(0)?,r.get::<_,usize>(1)?,r.get::<_,usize>(2)?))).unwrap();
    assert_eq!(
        counts,
        (
            files.uris.len(),
            files.uris.len() * ROWS,
            files.uris.len().div_ceil(32)
        )
    );
}

type Key = (String, i64);
const SEEK: &str = "SELECT substr(owner,3),ordinal,name FROM symbols_v2
 WHERE (owner,ordinal)>(?1,?2) AND owner<'p}' AND instr(name,?3)>0 AND owner<>?4
 ORDER BY owner,ordinal LIMIT 129";
fn seek(
    db: &Connection,
    h: &Handle,
    r: &Request,
    after: &Key,
    overlay: Option<&str>,
    c: &Cancellation,
) -> Result<(Vec<Item>, u64)> {
    if c.cancelled() {
        return Err(Error::Cancelled);
    }
    if h.revision() != r.revision {
        return Err(Error::Stale);
    }
    let q = r.query.as_ref().unwrap().to_lowercase();
    let start = Instant::now();
    let mut stmt = db.prepare_cached(SEEK)?;
    let mut hits = stmt
        .query_map(
            params![
                format!("p|{}", after.0),
                after.1,
                q,
                format!("p|{}", overlay.unwrap_or(""))
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let sql_us = start.elapsed().as_micros() as u64;
    if let Some(uri) = overlay {
        for (j, name) in h.read("s", uri)?.text.lines().enumerate() {
            if (uri, j as i64) > (after.0.as_str(), after.1) && name.to_lowercase().contains(&q) {
                hits.push((uri.into(), j as i64, name.to_lowercase()));
            }
        }
        hits.sort();
        hits.truncate(PAGE + 1);
    }
    let mut items = Vec::new();
    let mut check=db.prepare_cached("SELECT source FROM shared_facts_v1 WHERE uri=?1 AND provider='p' AND version=1 AND config='cfg'")?;
    for (uri, ord, lower) in hits {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let snap = h.read("s", &uri)?;
        if snap.revision != r.revision {
            return Err(Error::Stale);
        }
        if Some(uri.as_str()) != overlay {
            let stored: Vec<u8> = check.query_row([&uri], |row| row.get(0))?;
            if stored != digest(snap.text.as_bytes())? {
                return Err(Error::Stale);
            }
        }
        let name = snap.text.lines().nth(ord as usize).ok_or(Error::Stale)?;
        if name.to_lowercase() != lower {
            return Err(Error::Stale);
        }
        items.push(item(&uri, ord as usize, name));
    }
    Ok((items, sql_us))
}
fn deliver(h: &Handle, r: &Request, mut items: Vec<Item>, c: &Cancellation) -> Page {
    let more = items.len() > PAGE;
    items.truncate(PAGE);
    let mut page = r.page(Status::Ok, items);
    if more {
        page.next_cursor = Some("probe".into());
    }
    Delivery::begin(h, r, c).finish(page)
}
fn p95(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    v[18]
}
fn compare(
    n: usize,
    files: &Manifest,
    h: &Handle,
    stock: Option<(&Index, u64)>,
    db: Option<&Connection>,
) {
    let c = Cancellation::default();
    let end = (n * ROWS - 1) / PAGE * PAGE;
    for (label, q, skip, want) in [
        ("common", "term", 0, PAGE),
        ("rare", "zterm01234", 0, 1),
        ("zero", "absent", 0, 0),
        ("tail", "tailterm", 0, 1),
        ("deep", "term", end, n * ROWS - end),
    ] {
        let mut r = symbol_query(h);
        r.query = Some(q.into());
        let mut request = r.clone();
        if let Some((_, rev)) = stock {
            request.revision = rev;
            if skip != 0 {
                let mut key = request.clone();
                key.request_id.clear();
                request.cursor = Some(format!("{skip}:{}", serde_json::to_string(&key).unwrap()));
            }
        }
        let after = if skip == 0 {
            (String::new(), -1)
        } else {
            (
                files.uris[(skip - 1) / ROWS].clone(),
                ((skip - 1) % ROWS) as i64,
            )
        };
        let reads = files.reads.load(Relaxed);
        let mut lookup = Vec::new();
        let mut sql = Vec::new();
        let mut total = Vec::new();
        for _ in 0..TRIALS {
            let begin = Instant::now();
            let mut stock_cursor = None;
            let items = if let Some((idx, _)) = stock {
                let page = idx.snapshot().unwrap().symbols(&request, &c).unwrap();
                assert_eq!(page.status, Status::Ok);
                assert_eq!(page.next_cursor.is_some(), label == "common");
                stock_cursor = page.next_cursor;
                page.items
            } else {
                let (rows, us) = seek(db.unwrap(), h, &r, &after, None, &c).unwrap();
                sql.push(us);
                rows
            };
            lookup.push(begin.elapsed().as_micros() as u64);
            let out = if stock.is_some() {
                let mut page = r.page(Status::Ok, items);
                page.next_cursor = stock_cursor;
                Delivery::begin(h, &r, &c).finish(page)
            } else {
                deliver(h, &r, items, &c)
            };
            assert_eq!(out.next_cursor.is_some(), label == "common");
            total.push(begin.elapsed().as_micros() as u64);
            assert_eq!(out.status, Status::Ok);
            assert_eq!(out.items.len(), want);
            if label == "tail" {
                assert_eq!(out.items[0].uri, *files.uris.last().unwrap());
            }
            if label == "common" {
                assert!(
                    out.items[0]
                        .name
                        .starts_with(if stock.is_some() { "A" } else { "Z" })
                );
            }
        }
        let mode = if stock.is_some() { "stock" } else { "seek" };
        println!(
            "SCALE {}",
            json!({"files":n,"mode":mode,"phase":label,"offset":skip,"hits":want,"reads_per_trial":(files.reads.load(Relaxed)-reads)/TRIALS,"lookup_p95_us":p95(lookup),"total_p95_us":p95(total.clone()),"total_us":total,"sql_p95_us":if sql.is_empty(){None}else{Some(p95(sql))}})
        );
    }
}

fn verify(
    n: usize,
    db: &Connection,
    files: &Arc<Manifest>,
    rt: &Runtime,
    s: &Arc<Session>,
    path: &Path,
) {
    let h = s.handle_with_files(files.clone());
    let c = Cancellation::default();
    let mut r = symbol_query(&h);
    r.query = Some("term".into());
    let start = (String::new(), -1);
    let mut key = start.clone();
    let mut count = 0;
    let mut pages = 0;
    let mut max_charge = 0;
    loop {
        let _work = h.reserve(256 * 1024).unwrap();
        let (rows, _) = seek(db, &h, &r, &key, None, &c).unwrap();
        let charge = rows
            .iter()
            .map(|x| {
                size_of::<Item>()
                    + x.name.capacity()
                    + x.uri.capacity()
                    + x.kind.capacity()
                    + x.provider_id.capacity()
            })
            .sum::<usize>();
        max_charge = max_charge.max(charge);
        assert!(charge < 256 * 1024);
        let out = deliver(&h, &r, rows, &c);
        assert_eq!(out.status, Status::Ok);
        for item in out.items {
            assert_eq!(item.uri, files.uris[count / ROWS]);
            assert_eq!(item.range.start.line as usize, count % ROWS);
            key = (item.uri, item.range.start.line.into());
            count += 1;
        }
        pages += 1;
        if out.next_cursor.is_none() {
            break;
        }
    }
    assert_eq!(count, n * ROWS);
    println!(
        "SCALE {}",
        json!({"files":n,"mode":"seek","phase":"full","verified":count,"pages":pages,"items_capacity_max":max_charge})
    );
    let held = h.reserve(LIMIT - 1).unwrap();
    assert!(matches!(h.reserve(256 * 1024), Err(Error::BudgetExceeded)));
    drop(held);
    drop(h.reserve(256 * 1024).unwrap());
    let uri = &files.uris[0];
    let edit = |text: &str| Change::Edit {
        session: "s".into(),
        document: Document {
            uri: uri.clone(),
            version: 2,
        },
        text: text.into(),
    };
    rt.apply(&[edit("DraftTerm")]).unwrap();
    assert!(matches!(
        seek(db, &h, &r, &start, None, &c),
        Err(Error::Stale)
    ));
    let draft = s.handle_with_files(files.clone());
    r.revision = draft.revision();
    let (rows, _) = seek(db, &draft, &r, &start, Some(uri), &c).unwrap();
    assert_eq!(rows[0].name, "DraftTerm");
    assert_eq!(rows[1].uri, files.uris[1]);
    let peer = rt.session("peer").unwrap();
    let clean = peer.handle_with_files(files.clone());
    assert!(clean.read("peer", uri).unwrap().text.starts_with("Zterm"));
    rt.apply(&[Change::Close {
        session: "s".into(),
        uri: uri.clone(),
    }])
    .unwrap();
    rt.apply(&[edit("NextTerm")]).unwrap();
    assert!(matches!(
        seek(db, &draft, &r, &start, Some(uri), &c),
        Err(Error::Stale)
    ));
    let fresh = s.handle_with_files(files.clone());
    r.revision = fresh.revision();
    assert_eq!(
        seek(db, &fresh, &r, &start, Some(uri), &c).unwrap().0[0].name,
        "NextTerm"
    );
    let stop = Cancellation::default();
    stop.cancel();
    assert!(matches!(
        seek(db, &fresh, &r, &start, Some(uri), &stop),
        Err(Error::Cancelled)
    ));
    let tail = files.uris.last().unwrap();
    fs::write(path.join(tail.strip_prefix(ROOT).unwrap()), "NewHidden").unwrap();
    r.query = Some("tailterm".into());
    assert!(matches!(
        seek(db, &fresh, &r, &start, Some(uri), &c),
        Err(Error::Stale)
    ));
    r.query = Some("newhidden".into());
    // Deliberately missing a host generation event: a negative lookup is unsound.
    assert!(
        seek(db, &fresh, &r, &start, Some(uri), &c)
            .unwrap()
            .0
            .is_empty()
    );
    let now = Instant::now();
    let mut hits = 0;
    fresh
        .visit_files("s", r.revision, &c, &mut |u| {
            if fresh.read("s", u)?.text.contains("NewHidden") {
                hits += 1;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(hits, 1);
    println!(
        "SCALE {}",
        json!({"files":n,"mode":"seek","phase":"unsealed_fallback","raw_missed":true,"found":hits,"elapsed_us":now.elapsed().as_micros() as u64})
    );
    r.query = Some("term".into());
    let (rows, _) = seek(db, &fresh, &r, &start, Some(uri), &c).unwrap();
    rt.revoke();
    let out = deliver(&fresh, &r, rows, &c);
    assert_eq!(out.status, Status::Stale);
    assert!(out.items.is_empty() && out.next_cursor.is_none());
}
#[test]
#[ignore = "disposable Windows symbol probe"]
fn names() {
    let n: usize = std::env::var("SCALE_N").unwrap().parse().unwrap();
    assert!(matches!(n, 10000 | 30000));
    let tmp = std::env::temp_dir().join(format!("core-probe-{n}-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    let root = tmp.join("src");
    fs::create_dir(&root).unwrap();
    let mut uris = Vec::new();
    for i in 0..n {
        let file = format!("F{i:05}.java");
        let last = if i == n - 1 { "TailTerm" } else { "MidTerm" };
        fs::write(
            root.join(&file),
            format!("Zterm{i:05}\nAterm{i:05}\n{last}{i:05}\n"),
        )
        .unwrap();
        uris.push(format!("{ROOT}{file}"));
    }
    let files = Arc::new(Manifest {
        root: ReadRoot::open(&root).unwrap(),
        uris,
        reads: 0.into(),
    });
    let budget = Arc::new(Budget::new(LIMIT));
    let rt = Runtime::new("tree", ROOT, budget.clone()).unwrap();
    let s = rt.session("s").unwrap();
    let h = s.handle_with_files(files.clone());
    let dir = tmp.join("bench");
    let file = dir.join("index-v1.sqlite");
    {
        let mut index = Index::open(&dir, "tree").unwrap();
        let mut rev = 0;
        measured(n, "stock", "cold", || {
            rev = legacy(&mut index, &files);
            json!({"revision":rev,"rows":n*ROWS})
        });
        measured(n, "stock", "warm", || {
            compare(n, &files, &h, Some((&index, rev)), None);
            json!({})
        });
    }
    let stock_bytes = file.metadata().unwrap().len();
    fs::remove_dir_all(&dir).unwrap();
    drop(Index::open(&dir, "tree").unwrap());
    let mut db = Connection::open(&file).unwrap();
    measured(n, "seek", "cold", || {
        stage(&mut db, &files);
        json!({"stock_db":stock_bytes,"proto_db":file.metadata().unwrap().len(),"rows":n*ROWS,"transactions":n.div_ceil(32)})
    });
    measured(n, "seek", "warm", || {
        compare(n, &files, &h, None, Some(&db));
        json!({})
    });
    measured(n, "seek", "traverse", || {
        verify(n, &db, &files, &rt, &s, &root);
        json!({})
    });
    assert_eq!(budget.in_use(), 0);
    drop((s, h, rt, db, files));
    fs::remove_dir_all(tmp).unwrap();
}
