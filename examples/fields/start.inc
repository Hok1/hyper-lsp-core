    let first_request: Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","sessionId":"S","requestId":"prefix","revision":revision,"operation":"workspaceSymbol","query":"get","includeDeclaration":false,"limit":200})).unwrap();
    let mut preview=Some(SymbolPage::new(&first_request,1).unwrap());
    let mut delivered=None;
    let mut parser=tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();
    let mut visited=0;
    let mut direct_parses=0;
    let mut tree_ns=0;
    let mut unit_ns=0;
