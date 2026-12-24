//! JSON adapter over a handle already authorized and initialized by the caller.
use super::*;
use serde_json::{Value, json};
use std::io::Read;
pub fn run(
    provider: &dyn LanguageProvider,
    h: &Handle,
    root: &str,
    args: &[&str],
) -> Result<Value> {
    run_with_index(provider, h, root, args, || {
        Ok(json!({"revision":h.revision(),"files":h.list()}))
    })
}
pub fn run_with_index(
    provider: &dyn LanguageProvider,
    h: &Handle,
    root: &str,
    args: &[&str],
    index: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    match args {
        ["index", "--root", selected, "--json"] => {
            if *selected == root {
                index()
            } else {
                Err(Error::Denied)
            }
        }
        ["query", "--root", selected, "--request", file, "--json"] => {
            if *selected != root {
                return Err(Error::Denied);
            }
            let source = std::fs::File::open(file).map_err(|_| Error::Denied)?;
            let meta = source.metadata().map_err(|_| Error::Unavailable)?;
            if !meta.is_file() {
                return Err(Error::Denied);
            }
            const MAX: u64 = 1 << 20;
            if meta.len() > MAX {
                return Err(Error::BudgetExceeded);
            }
            let mut bytes = Vec::new();
            source
                .take(MAX + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| Error::Unavailable)?;
            if bytes.len() as u64 > MAX {
                return Err(Error::BudgetExceeded);
            }
            let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
            if value.get("request").is_some() {
                value = value["request"].take()
            }
            let r = serde_json::from_value(value).map_err(|_| Error::Invalid)?;
            serde_json::to_value(collect(provider, h, &r, &Cancellation::default()))
                .map_err(|_| Error::Invalid)
        }
        _ => Err(Error::Invalid),
    }
}
