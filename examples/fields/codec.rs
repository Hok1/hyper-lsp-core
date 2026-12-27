// Disposable consumer-side projection, only valid for the measured immutable manifest.
type Stamps = BTreeMap<String, [u8; 32]>;
type Kinds = Vec<&'static str>;
const SCAN: &str = "SELECT uri,source,payload,checksum FROM shared_facts_v1 WHERE provider='java.fields' AND version=11 AND config='frozen-1' ORDER BY uri";
fn put(b: &mut Vec<u8>, mut n: u32) {
    while n >= 128 {
        b.push(n as u8 | 128);
        n >>= 7
    }
    b.push(n as u8)
}
fn get(b: &mut &[u8]) -> u32 {
    let mut n = 0;
    for shift in (0..32).step_by(7) {
        let a = b[0];
        *b = &b[1..];
        n |= ((a & 127) as u32) << shift;
        if a < 128 {
            return n;
        }
    }
    panic!("invalid probe encoding")
}
fn pack(row: &Row, p: &Pool, kinds: &mut Kinds) -> Vec<u8> {
    let mut b = vec![row.gap as u8];
    for n in [
        row.decls.len(),
        row.names.len(),
        row.parents.len(),
        row.base.len(),
    ] {
        put(&mut b, n as u32)
    }
    let mut last = 0;
    for &(name, owner, line, col, end, kind) in &row.decls {
        if !kinds.contains(&kind) {
            kinds.push(kind)
        }
        let k = kinds.iter().position(|&v| v == kind).unwrap();
        for n in [
            name,
            owner,
            line.abs_diff(last) * 2 + u32::from(line < last),
            col,
            end - col,
            k as u32,
        ] {
            put(&mut b, n)
        }
        last = line;
    }
    last = 0;
    for &(id, role) in &row.names {
        put(&mut b, id - last);
        b.push(role);
        last = id
    }
    for (k, v) in &row.parents {
        put(&mut b, p.map[k.as_str()]);
        put(&mut b, v.len() as u32);
        for t in v {
            put(&mut b, p.map[t.as_str()])
        }
    }
    for (k, v) in &row.base {
        put(&mut b, p.map[k.as_str()]);
        put(&mut b, p.map[v.as_str()])
    }
    b
}
fn unpack(mut b: &[u8], p: &Pool, kinds: &Kinds) -> Row {
    let mut r = Row {
        gap: get(&mut b) != 0,
        ..Default::default()
    };
    let [ds, ns, ps, bs] = [(); 4].map(|_| get(&mut b));
    let mut line = 0;
    for _ in 0..ds {
        let [id, o, d, col, len, k] = [(); 6].map(|_| get(&mut b));
        if d % 2 == 0 {
            line += d / 2
        } else {
            line -= d / 2
        }
        r.decls
            .push((id, o, line, col, col + len, kinds[k as usize]));
    }
    let mut id = 0;
    for _ in 0..ns {
        id += get(&mut b);
        r.names.push((id, get(&mut b) as u8))
    }
    let word = |b: &mut &[u8]| p.v[get(b) as usize].to_string();
    for _ in 0..ps {
        let k = word(&mut b);
        let n = get(&mut b);
        r.parents.insert(k, (0..n).map(|_| word(&mut b)).collect());
    }
    for _ in 0..bs {
        r.base.insert(word(&mut b), word(&mut b));
    }
    assert!(b.is_empty());
    r
}
fn check(uri: &str, stamp: &[u8], data: &[u8]) -> [u8; 32] {
    digest(
        &[
            b"W/worktree/grant/java.fields/11/frozen-1/".as_slice(),
            uri.as_bytes(),
            stamp,
            data,
        ]
        .concat(),
    )
    .unwrap()
}
fn fetch(
    raw: Option<&rusqlite::Row<'_>>,
    uri: &str,
    stamps: &Stamps,
    p: &Pool,
    kinds: &Kinds,
) -> Result<Row> {
    let raw = raw.ok_or(Error::Missing)?;
    let actual: String = raw.get(0).unwrap();
    if actual != uri {
        return Err(Error::Missing);
    }
    let stamp = stamps.get(uri).ok_or(Error::Denied)?;
    let source: Vec<u8> = raw.get(1).unwrap();
    if source.as_slice() != stamp {
        return Err(Error::Stale);
    }
    let data: Vec<u8> = raw.get(2).unwrap();
    let sum: Vec<u8> = raw.get(3).unwrap();
    if sum != check(uri, stamp, &data) {
        return Err(Error::Stale);
    }
    Ok(unpack(&data, p, kinds))
}
fn open_db() -> rusqlite::Connection {
    let db = rusqlite::Connection::open("target/fields.sqlite").unwrap();
    db.execute_batch("PRAGMA page_size=8192;PRAGMA journal_mode=DELETE;PRAGMA synchronous=FULL;PRAGMA secure_delete=ON;PRAGMA cache_size=-256;PRAGMA mmap_size=0;PRAGMA max_page_count=4069;CREATE TABLE IF NOT EXISTS shared_facts_v1(uri TEXT NOT NULL,provider TEXT NOT NULL,version INTEGER NOT NULL,config TEXT NOT NULL,source BLOB NOT NULL,payload BLOB NOT NULL,checksum BLOB NOT NULL,PRIMARY KEY(uri,provider)) WITHOUT ROWID;").unwrap();
    db
}
const INSERT: &str = "INSERT INTO shared_facts_v1 VALUES(?1,'java.fields',11,'frozen-1',?2,?3,?4)";
fn store(
    rows: &BTreeMap<String, Row>,
    pool: &Pool,
    files: &Inputs,
) -> (rusqlite::Connection, Stamps, Kinds, Pool) {
    let t = Instant::now();
    let mut db = open_db();
    let mut stamps = Stamps::new();
    let mut kinds = Kinds::new();
    let mut bytes = 0;
    let mut peak = 0;
    let mut it = rows.iter().peekable();
    while it.peek().is_some() {
        let tx = db.transaction().unwrap();
        {
            let mut insert = tx.prepare_cached(INSERT).unwrap();
            for (uri, row) in it.by_ref().take(32) {
                let source = digest(files.read(uri).unwrap().as_bytes()).unwrap();
                let data = pack(row, pool, &mut kinds);
                bytes += data.len();
                let sum = check(uri, &source, &data);
                insert
                    .execute(rusqlite::params![uri, source, data, sum])
                    .unwrap();
                stamps.insert(uri.clone(), source);
            }
        }
        peak = peak.max(
            std::fs::metadata("target/fields.sqlite-journal")
                .unwrap()
                .len(),
        );
        tx.commit().unwrap();
    }
    let mut dict = vec![];
    put(&mut dict, kinds.len() as u32);
    for k in &kinds {
        put(&mut dict, k.len() as u32);
        dict.extend_from_slice(k.as_bytes())
    }
    for word in &pool.v {
        put(&mut dict, word.len() as u32);
        dict.extend_from_slice(word.as_bytes())
    }
    let hash = digest(&dict).unwrap();
    db.execute(
        "INSERT INTO shared_facts_v1 VALUES('dictionary','java.dict',11,'frozen-1',?1,?2,?1)",
        rusqlite::params![hash, dict],
    )
    .unwrap();
    drop(db);
    let disk = std::fs::metadata("target/fields.sqlite").unwrap().len();
    println!(
        "FIELDS disk={disk} journal_sample={peak} body={bytes} dictionary={} kinds={kinds:?} build_us={}",
        dict.len(),
        t.elapsed().as_micros()
    );
    assert!(disk <= 100_000_000 / 3);
    drop(dict);
    let db = open_db();
    let stored: Vec<u8> = db
        .query_row(
            "SELECT payload FROM shared_facts_v1 WHERE provider='java.dict'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(digest(&stored).unwrap(), hash);
    let mut b = stored.as_slice();
    let mut restored = Pool::default();
    assert_eq!(get(&mut b) as usize, kinds.len());
    for k in &kinds {
        let len = get(&mut b) as usize;
        assert_eq!(&b[..len], k.as_bytes());
        b = &b[len..];
    }
    while !b.is_empty() {
        let n = get(&mut b) as usize;
        restored
            .v
            .push(std::str::from_utf8(&b[..n]).unwrap().into());
        b = &b[n..]
    }
    {
        let mut stmt = db.prepare(SCAN).unwrap();
        let mut cursor = stmt.query([]).unwrap();
        for (uri, expected) in rows {
            let raw = cursor.next().unwrap();
            assert_eq!(
                &fetch(raw, uri, &stamps, &restored, &kinds).unwrap(),
                expected
            );
        }
        assert!(cursor.next().unwrap().is_none());
    }
    let first = rows.keys().next().unwrap();
    let mut denied = stamps.remove(first).unwrap();
    {
        let mut stmt = db.prepare(SCAN).unwrap();
        let mut cursor = stmt.query([]).unwrap();
        let raw = cursor.next().unwrap();
        assert_eq!(
            fetch(raw, first, &stamps, &restored, &kinds).unwrap_err(),
            Error::Denied
        );
        let old = denied;
        denied = digest(b"class NewlyAddedName {}").unwrap();
        stamps.insert(first.clone(), denied);
        assert_eq!(
            fetch(raw, first, &stamps, &restored, &kinds).unwrap_err(),
            Error::Stale
        );
        stamps.insert(first.clone(), old);
        assert_eq!(
            fetch(
                raw,
                "file:///fixture/Added.java",
                &stamps,
                &restored,
                &kinds
            )
            .unwrap_err(),
            Error::Missing
        );
        assert_eq!(
            fetch(None, first, &stamps, &restored, &kinds).unwrap_err(),
            Error::Missing
        );
    }
    println!(
        "FIELDS verified={} denied=true stale=true missing=true",
        rows.len()
    );
    (db, stamps, kinds, restored)
}
