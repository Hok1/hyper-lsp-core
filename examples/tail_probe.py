"""Disposable runner-only Java consumer shim for the pinned red fixture."""
import os
from pathlib import Path
assert os.environ.get("GITHUB_ACTIONS")=="true"
path = Path("src/adapter/hosted.rs")
text = path.read_text()
a = text.index("    fn read_with_facts(")
b = text.index("    fn file_facts(",a)
method = text[a:b].replace("read_with_facts","read_cached_facts").replace("AnalyzedSnapshot","CachedSnapshot")
path.write_text(text[:a]+method+text[a:])

path = Path("src/adapter/hosted/shared.rs")
text = path.read_text()
a = text.index("        let snap = h.read(&r.session_id, uri)?;",text.index("pub(super) fn method_unit"))
b = text.index("        self.parses.fetch_add",a)
header = text[text.index("        let bytes = facts.as_slice();"):text.index("        let section = match part")]
path.write_text(text[:a]+'''
        let pair = h.read_cached_facts(&r.session_id, &self.analysis, uri, c)?;
        let snap = &pair.snapshot;
        if snap.revision != r.revision { return Err(Error::Stale); }
        if let Some(facts)=&pair.facts {
'''+header+'''
            let unit=serde_json::from_slice(&bytes[routes_end..end]).map_err(|_| Error::Invalid)?;
            if c.cancelled(){return Err(Error::Cancelled);}
            if h.revision()!=r.revision{return Err(Error::Stale);}
            return Ok(unit);
        }
'''+text[b:])
