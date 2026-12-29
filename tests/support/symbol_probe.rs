// Private fixture provider: each source is a symbol name.
mod symbol_probe {
    use super::*;
    fn projection(name: &str) -> Vec<String> {
        vec![name.to_lowercase()]
    }
    fn needle(q: &str) -> String {
        q.to_lowercase()
    }

    #[test]
    fn exact_key_is_not_a_substring_proof() {
        let dir = CacheDir::new();
        let rt = dir.open();
        let id = key("symbols-v1");
        rt.install_elastic(id.clone(), |_, text, _, out| {
            out.candidate_keys(&projection(text))?;
            out.append(text.as_bytes())
        })
        .unwrap();
        rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
        let s = rt.session("s").unwrap();
        let c = Cancellation::default();
        s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
            .unwrap();
        let files = Arc::new(Inventory {
            tail: false,
            epoch: 1.into(),
            visits: 0.into(),
        });
        let h = s.handle_with_files(files);
        let p = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
        let mut actual = vec![];
        let q = CandidateQuery {
            session: "s",
            revision: h.revision(),
            analysis: &id,
            proven_keys: Some(&[needle("ThE")]),
        };
        assert!(
            h.visit_candidates(&p, q, &c, &mut |u| {
                actual.push(u.to_string());
                Ok(())
            })
            .unwrap()
        );
        assert_eq!(actual, [X], "full name equality lost a valid substring");
    }
}
