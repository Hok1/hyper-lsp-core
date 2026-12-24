use hyper_lsp_core::*;
use serde_json::json;
fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (p, h) = conformance::fixture_host();
    match args.as_slice() {
        ["--stdio"] => protocol::serve(&p, &h, "S1", std::io::stdin().lock(), std::io::stdout())
            .map_err(|_| Error::Invalid)?,
        ["--version"] => println!("{}", env!("CARGO_PKG_VERSION")),
        args => {
            let value = cli::run_with_index(&p, &h, "file:///fixture/", args, || {
                Ok(json!({"revision":h.revision(),"files":h.list(),"fixture":true}))
            })?;
            println!("{value}");
            if value.get("status").is_some()
                && !matches!(value["status"].as_str(), Some("ok" | "partial"))
            {
                std::process::exit(1)
            }
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{}", json!({"error":format!("{e:?}")}));
        std::process::exit(2)
    }
}
