use hyper_lsp_core::{Cancellation, collect, conformance};
fn main() {
    let (provider, handle) = conformance::fixture_host();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    let request = serde_json::from_value(fixture["request"].clone()).unwrap();
    let response = collect(&provider, &handle, &request, &Cancellation::default());
    println!("{}", serde_json::to_string(&response).unwrap());
}
