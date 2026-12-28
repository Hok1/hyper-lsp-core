fn inline_keys(unit:&Unit)->Result<Vec<String>>{
        if unit.syntax_gap{return Ok(vec!["*".into()])}
        let mut keys=std::collections::BTreeSet::new();
        for site in &unit.sites {
            if !site.call { keys.insert(format!("D/{}",site.name)); }
            keys.insert(format!("R/{}",site.name));
            if matches!(site.kind,"class"|"interface"|"record"|"enum"){keys.insert(format!("O/{}",site.owner));}
        }
        for (_,key,_) in unit.accessors.keys(){keys.insert(format!("D/{key}"));}
        if !unit.parents.is_empty() || !unit.base.is_empty(){keys.insert("E".into());}
        Ok(keys.into_iter().collect())
}
