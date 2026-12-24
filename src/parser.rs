use super::*;
use std::time::{Duration, Instant};
use tree_sitter::{Language, Node, ParseOptions, ParseState, Parser};
/// The callback may return owned facts but cannot retain the tree.
pub fn parse<T>(
    language: &Language,
    text: &str,
    max_bytes: usize,
    timeout: Duration,
    c: &Cancellation,
    extract: impl FnOnce(Node<'_>) -> T,
) -> Result<(T, bool)> {
    let start = Instant::now();
    let check = || {
        if c.cancelled() {
            Err(Error::Cancelled)
        } else if text.len() > max_bytes || start.elapsed() >= timeout {
            Err(Error::BudgetExceeded)
        } else {
            Ok(())
        }
    };
    check()?;
    let mut parser = Parser::new();
    parser.set_language(language).map_err(|_| Error::Invalid)?;
    let mut stop = |_: &ParseState| check().is_err();
    let options = ParseOptions::new().progress_callback(&mut stop);
    let tree = parser.parse_with_options(
        &mut |i, _| text.as_bytes().get(i..).unwrap_or_default(),
        None,
        Some(options),
    );
    check()?;
    let tree = tree.ok_or(Error::Unavailable)?;
    let root = tree.root_node();
    let result = (extract(root), !root.has_error());
    check()?;
    Ok(result)
}
