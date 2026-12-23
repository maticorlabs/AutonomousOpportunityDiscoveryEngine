use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};

static TOKEN: Lazy<Regex> = Lazy::new(|| Regex::new(r"[a-zA-Z][a-zA-Z0-9+#.-]{1,}").unwrap());

pub static STOPWORDS: Lazy<HashSet<&'static str>> = Lazy::new(|| {
    "a about above after again against all am an and any are as at be because been before being below between both but by \
     can could did do does doing down during each few for from further had has have having he her here hers him his how i if \
     in into is it its itself just me more most my myself no nor not now of off on once only or other our ours out over own \
     same she should so some such than that the their theirs them then there these they this those through to too under until \
     up very was we were what when where which while who whom why will with would you your yours really get got want need \
     like make use using used one also even much many way thing things lot people someone something tool tools app apps \
     there's it's i'm don't can't im dont cant problem issue currently still every time hard find better good new without"
        .split_whitespace()
        .collect()
});

pub fn tokens(text: &str) -> Vec<String> {
    TOKEN
        .find_iter(text)
        .map(|m| m.as_str().trim_end_matches(['.', '-']).to_lowercase())
        .filter(|t| t.len() >= 3 && !STOPWORDS.contains(t.as_str()))
        .collect()
}

/// Most frequent content words across texts (document frequency), ties by
/// alphabetical order.
pub fn top_keywords(texts: &[&str], k: usize) -> Vec<String> {
    let mut df: BTreeMap<String, usize> = BTreeMap::new();
    for t in texts {
        let uniq: HashSet<String> = tokens(t).into_iter().collect();
        for w in uniq {
            *df.entry(w).or_default() += 1;
        }
    }
    let mut v: Vec<(String, usize)> = df.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.into_iter().take(k).map(|(w, _)| w).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_by_document_frequency() {
        let k = top_keywords(&["Invoice reconciliation is slow", "Reconciling invoice data", "invoice export"], 2);
        assert_eq!(k, vec!["invoice".to_string(), "data".to_string()]);
    }
}
