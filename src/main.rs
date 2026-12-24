use hyper_lsp_core::*;
use serde_json::{Value, json};
use std::io::Read;
fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (p, h) = conformance::fixture_host();
    match args.as_slice() {
        ["--stdio"] => {
            return protocol::serve(&p, &h, "S1", std::io::stdin().lock(), std::io::stdout())
                .map_err(|_| Error::Invalid);
        }
        ["--version"] => println!("{}", env!("CARGO_PKG_VERSION")),
        ["index", "--root", "file:///fixture/", "--json"] => println!(
            "{}",
            json!({"revision":h.revision(),"files":h.list(),"fixture":true})
        ),
        [
            "query",
            "--root",
            "file:///fixture/",
            "--request",
            file,
            "--json",
        ] => {
            let mut v: Value = serde_json::from_reader(
                std::fs::File::open(file)
                    .map_err(|_| Error::Denied)?
                    .take(1048576),
            )
            .map_err(|_| Error::Invalid)?;
            if v.get("request").is_some() {
                v = v["request"].take()
            }
            let r = serde_json::from_value(v).map_err(|_| Error::Invalid)?;
            let page = collect(&p, &h, &r, &Cancellation::default());
            println!(
                "{}",
                serde_json::to_string(&page).map_err(|_| Error::Invalid)?
            );
            if !matches!(page.status, Status::Ok | Status::Partial) {
                std::process::exit(1)
            }
        }
        _ => return Err(Error::Invalid),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{}", json!({"error":format!("{e:?}")}));
        std::process::exit(2)
    }
}
