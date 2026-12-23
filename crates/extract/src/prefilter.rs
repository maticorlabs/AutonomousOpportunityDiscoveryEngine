//! Cheap lexical prefilter: how likely is this text to describe a pain point?
//! Used to rank candidates for the (slow) LLM and to gate the rules extractor.

use once_cell::sync::Lazy;
use regex::Regex;

struct Cue {
    re: Regex,
    weight: u32,
}

static CUES: Lazy<Vec<Cue>> = Lazy::new(|| {
    let raw: &[(&str, u32)] = &[
        (r"\bi wish (there (was|were|is)|i could|someone)", 3),
        (r"\b(is|are) there (a|an|any) (tool|app|service|way|software|product|saas)", 3),
        (r"\bsomebody (should )?make\b|\bsomeone (should )?(build|make)\b", 3),
        (r"\blooking for (a|an) (tool|app|service|solution|software|way)", 2),
        (r"\b(would|will|happy to|gladly) (happily |gladly )?pay\b|\btake my money\b", 3),
        (r"\b(frustrat\w*|annoy\w*|infuriat\w*|maddening)\b", 2),
        (r"\b(hate|loathe|can'?t stand)\b", 2),
        (r"\b(nightmare|painful|pain in the|pain point|headache|tedious|cumbersome|clunky)\b", 2),
        (r"\b(waste|wasting|lose|losing|spend|spending) (\d+ )?(hours|hrs|days|so much time)\b", 2),
        (r"\b(manually|by hand|copy[- ]?past\w*|spreadsheet hell)\b", 1),
        (r"\balternative to\b", 1),
        (r"\b(struggl\w*|stuck|broken|unusable|doesn'?t work|keeps crashing)\b", 1),
        (r"\b(why is there no|why isn'?t there|surprised (that )?no one|no good (tool|app|solution))\b", 3),
        (r"\b(problem|issue) (is|with)\b", 1),
    ];
    raw.iter()
        .map(|(p, w)| Cue { re: Regex::new(&format!("(?i){p}")).unwrap(), weight: *w })
        .collect()
});

static NOISE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(we'?re hiring|job opening|apply now|i built|i made|launching today|we launched|check out my|show hn)\b")
        .unwrap()
});

/// Sum of cue weights (each cue counted once), minus a penalty for
/// self-promotion. Texts shorter than 30 chars score 0.
pub fn pain_score(text: &str) -> u32 {
    if text.trim().len() < 30 {
        return 0;
    }
    let mut s: u32 = CUES.iter().filter(|c| c.re.is_match(text)).map(|c| c.weight).sum();
    if NOISE.is_match(text) {
        s = s.saturating_sub(2);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_pain_higher_than_noise() {
        let pain = "I wish there was a tool for this, reconciling invoices manually is a nightmare.";
        let noise = "Show HN: I built a new static site generator in Rust, check out my repo.";
        let meh = "Nice weather today, going for a walk with the dog later.";
        assert!(pain_score(pain) >= 5);
        assert!(pain_score(noise) < 2);
        assert_eq!(pain_score(meh), 0);
        assert_eq!(pain_score("short"), 0);
    }
}
