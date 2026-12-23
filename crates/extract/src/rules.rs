//! Deterministic regex-based extractor. Lower recall/precision than the LLM,
//! but free, instant and fully reproducible.

use crate::Extraction;
use once_cell::sync::Lazy;
use regex::Regex;

/// Bump when rules change so previously processed items are re-extracted.
pub const RULES_ID: &str = "rules@2";

fn re(p: &str) -> Regex {
    Regex::new(&format!("(?i){p}")).unwrap()
}

static SENTENCE_SPLIT: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:[.!?]+\s+|\n+)").unwrap());
static PAIN_CUE: Lazy<Regex> = Lazy::new(|| {
    re(r"\b(wish|frustrat|annoy|hate|nightmare|painful|tedious|manually|waste|struggl|looking for|is there (a|an|any)|would pay|no good|why is there no|problem|headache|clunky|broken)")
});
static STRONG: Lazy<Regex> = Lazy::new(|| {
    re(r"\b(hate|nightmare|terrible|horrible|awful|killing me|desperate|worst|infuriat\w*|unbearable|insane|drives me (crazy|nuts))\b")
});
static RECURRING: Lazy<Regex> = Lazy::new(|| {
    re(r"\b(every (single )?(day|week|month|time|morning)|daily|weekly|constantly|all the time|again and again|over and over|always have to|each (week|month))\b")
});
static WTP: Lazy<Regex> = Lazy::new(|| {
    re(r"\b((would|will|happy to|gladly) (happily |gladly )?pay|pay (good money )?for (it|this|that|something)|take my money|worth paying|shut up and take)\b")
});
static PRICE: Lazy<Regex> = Lazy::new(|| re(r"\$\s?(\d{1,5}(?:\.\d{1,2})?)"));
static WORKAROUND: Lazy<Regex> = Lazy::new(|| {
    re(r"\b(?:i|we) (?:currently |just |still )?(?:use|am using|are using|rely on|hack together|cobble together) ([^.,;!?\n]{3,60})")
});
static ADEQUATE: Lazy<Regex> = Lazy::new(|| {
    re(r"\b(works? (just )?fine|works? (well|great) (enough )?for (me|us)|good enough|does the job|gets the job done|no complaints|works perfectly)\b")
});
static PAINFUL_WA: Lazy<Regex> = Lazy::new(|| {
    re(r"\b(manual\w*|tedious|clunky|hack\w*|spreadsheets?|copy[- ]?past\w*|duct tape|error[- ]prone|janky|by hand)\b")
});
static HOURS: Lazy<Regex> = Lazy::new(|| {
    re(r"(\d+(?:\.\d+)?)\s*(?:hours?|hrs?|h)\s*(?:a|an|per|each|every)\s*(day|week|month)")
});
static MONEY: Lazy<Regex> = Lazy::new(|| {
    re(r"(?:pay(?:ing)?|spend(?:ing)?|costs?|\bfor)\s*\$\s?(\d{1,6})\s*(?:/|a|an|per)\s*(month|mo|year|yr)")
});
static ALT_TO: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i:alternative to|switch(?:ed|ing)? from|replace) ([A-Z][\w.+-]{1,30})").unwrap());
static USING: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i:using|tried|use|pay for|paying for) ([A-Z][\w.+-]{1,30})").unwrap());

const NOT_TOOLS: &[&str] = &[
    "I", "The", "It", "This", "That", "A", "An", "My", "Our", "We", "You", "They", "Some", "Any", "AI", "Its",
    "There", "What", "When", "Excel's",
];

static CATEGORY_RULES: Lazy<Vec<(&'static str, Regex)>> = Lazy::new(|| {
    vec![
        ("healthcare", re(r"\b(patient|clinic\w*|hipaa|ehr|emr|medical|doctor|hospital|health ?care|therap\w*)\b")),
        ("real_estate", re(r"\b(real estate|landlord|tenant|property manag\w*|realtor|mortgage|listing)\b")),
        ("finance_accounting", re(r"\b(invoice\w*|accounting|bookkeep\w*|tax(es)?|payroll|expenses?|budget\w*|quickbooks|xero)\b")),
        ("developer_tools", re(r"\b(api|deploy\w*|ci/cd|github|debug\w*|code ?base|kubernetes|docker|devops|logging|ide|sdk)\b")),
        ("marketing_sales", re(r"\b(crm|leads?|marketing|seo|outreach|cold email|sales|newsletter|ads?|campaign)\b")),
        ("ecommerce", re(r"\b(shopify|e-?commerce|inventory|store front|storefront|orders?|dropship\w*|amazon seller)\b")),
        ("hr_recruiting", re(r"\b(hiring|recruit\w*|candidates?|onboarding|employees?|hr)\b")),
        ("education", re(r"\b(students?|teachers?|course|classroom|learning|tutor\w*)\b")),
        ("data_analytics", re(r"\b(dashboard|analytics|metrics|reporting|sql|data warehouse|etl|bi tool)\b")),
        ("communication", re(r"\b(slack|email|inbox|meetings?|calendar|notifications?|chat)\b")),
        ("mobile_utilities", re(r"\b(android|iphone|ios|phone|mobile app|widget|launcher|battery)\b")),
        ("productivity", re(r"\b(notes?|todo|to-do|tasks?|project management|notion|workflow|productiv\w*)\b")),
    ]
});

static COMPLEXITY_RULES: Lazy<Vec<(&'static str, Regex)>> = Lazy::new(|| {
    vec![
        ("regulated", re(r"\b(hipaa|ehr|emr|patient data|phi|gdpr|compliance|regulat\w*|banking|kyc|aml|legal advice|fda)\b")),
        ("hardware", re(r"\b(hardware|device|sensor|iot|bluetooth|arduino|raspberry pi|printer|scanner|camera)\b")),
        ("integrations", re(r"\b(integrat\w*|syncs? (with|between)|connects? (to|with)|zapier|webhooks?|apis?)\b")),
        ("data_heavy", re(r"\b(machine learning|train(ing)? (a )?model|dataset|large language model|llm|computer vision)\b")),
    ]
});

static WORD: Lazy<Regex> = Lazy::new(|| Regex::new(r"[A-Za-z][A-Za-z0-9+#.'-]+").unwrap());

/// Words that carry emotion or filler but say nothing about *what* the
/// problem is. Used to judge how specific a sentence is.
const VAGUE: &[&str] = &[
    "i", "im", "i'm", "it", "its", "it's", "this", "that", "so", "very", "really", "just", "the", "a", "an", "and",
    "or", "but", "is", "are", "was", "be", "been", "to", "of", "in", "on", "for", "with", "my", "me", "we", "you",
    "they", "them", "sort", "kind", "thing", "things", "stuff", "way", "lot", "get", "getting", "got", "make",
    "myself", "too", "also", "about", "frustrated", "frustrating", "frustrates", "annoying", "annoyed", "hate",
    "tedious", "painful", "nightmare", "struggle", "struggling", "wish", "there", "was", "were", "have", "has", "do",
    "does", "not", "no", "can't", "cant", "don't", "dont", "same", "other", "others", "different", "much", "many",
    "people", "someone", "anyone", "everyone", "something", "anything", "everything", "here", "what", "how", "why",
    "when", "who", "as", "at", "by", "from", "if", "then", "than", "more", "most", "some", "any", "all", "one",
    "currently", "use", "using", "used", "would", "could", "should", "which", "will", "tool", "app", "want", "need",
];

/// Number of words that say something concrete about the problem.
pub fn specificity(sentence: &str) -> usize {
    WORD.find_iter(sentence)
        .map(|m| m.as_str().to_lowercase())
        .filter(|w| w.len() >= 3 && !VAGUE.contains(&w.as_str()))
        .count()
}

/// The most specific sentence that states the pain (verbatim). Vague
/// sentences ("It's so tedious") lose to ones naming the actual task.
pub fn best_sentence(text: &str) -> String {
    let sentences: Vec<&str> = SENTENCE_SPLIT
        .split(text)
        .map(|s| s.trim().trim_start_matches(['>', ' ']))
        .filter(|s| s.len() >= 12)
        .collect();
    let cue: Vec<&&str> = sentences.iter().filter(|s| PAIN_CUE.is_match(s)).collect();
    let pool: Vec<&&str> = if cue.is_empty() { sentences.iter().collect() } else { cue };
    let pick = pool
        .iter()
        .enumerate()
        // most specific (capped so walls of text don't win), earliest on ties
        .max_by(|(ia, a), (ib, b)| specificity(a).min(25).cmp(&specificity(b).min(25)).then(ib.cmp(ia)))
        .map(|(_, s)| **s)
        .unwrap_or(text.trim());
    pick.chars().take(300).collect()
}

pub fn categorize(text: &str) -> String {
    let mut best = ("other", 0usize);
    for (cat, r) in CATEGORY_RULES.iter() {
        let n = r.find_iter(text).count();
        if n > best.1 {
            best = (cat, n);
        }
    }
    best.0.to_string()
}

fn to_weekly_hours(v: f64, unit: &str) -> f64 {
    match unit.to_lowercase().as_str() {
        "day" => v * 5.0,
        "month" => v / 4.33,
        _ => v,
    }
}

fn tools(text: &str) -> Vec<String> {
    let mut out: Vec<String> = ALT_TO
        .captures_iter(text)
        .chain(USING.captures_iter(text))
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim_end_matches(['.', ',']).to_string()))
        .filter(|t| !NOT_TOOLS.contains(&t.as_str()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Rules-based extraction. `prefilter_score` comes from
/// [`crate::prefilter::pain_score`].
pub fn extract(text: &str, prefilter_score: u32) -> Extraction {
    let quote = best_sentence(text);
    let strong = STRONG.find_iter(text).count() as u8;
    let intensity = (2 + strong + if prefilter_score >= 6 { 1 } else { 0 }).min(5);
    let willing_to_pay = WTP.is_match(text);
    let price = PRICE
        .captures(text)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<f64>().ok());
    let workaround = WORKAROUND
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string());
    let workaround_sentiment = if ADEQUATE.is_match(text) {
        "works_fine"
    } else if workaround.is_some() && PAINFUL_WA.is_match(text) {
        "painful"
    } else if PAINFUL_WA.is_match(text) {
        "painful"
    } else {
        "none"
    };
    let hours = HOURS.captures(text).and_then(|c| {
        let v: f64 = c.get(1)?.as_str().parse().ok()?;
        Some(to_weekly_hours(v, c.get(2)?.as_str()))
    });
    let money = MONEY.captures(text).and_then(|c| {
        let v: f64 = c.get(1)?.as_str().parse().ok()?;
        let unit = c.get(2)?.as_str().to_lowercase();
        Some(if unit.starts_with('y') { v / 12.0 } else { v })
    });
    let complexity = COMPLEXITY_RULES
        .iter()
        .filter(|(_, r)| r.is_match(text))
        .map(|(n, _)| n.to_string())
        .collect();
    // A pain point must name *something*: vague venting can't be clustered
    // into an opportunity.
    let specific = specificity(&quote) >= 3;
    Extraction {
        is_pain_point: specific && (prefilter_score >= 2 && workaround_sentiment != "works_fine" || prefilter_score >= 5),
        pain_statement: quote.clone(),
        quote,
        intensity,
        recurring: RECURRING.is_match(text),
        willing_to_pay,
        price_usd: if willing_to_pay { price } else { None },
        workaround: workaround.or_else(|| {
            if workaround_sentiment == "works_fine" {
                Some("existing workaround".into())
            } else {
                None
            }
        }),
        workaround_sentiment: workaround_sentiment.into(),
        hours_lost_per_week: hours,
        money_spent_usd_per_month: money,
        existing_tools: tools(text),
        category: categorize(text),
        complexity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_core_fields() {
        let t = "I hate reconciling invoices every week. It's a nightmare and I waste 3 hours a week on it. \
                 I currently use Excel spreadsheets which are tedious. I would pay $30 for a tool that syncs with QuickBooks.";
        let ex = extract(t, 8);
        assert!(ex.is_pain_point);
        assert!(ex.recurring);
        assert!(ex.willing_to_pay);
        assert_eq!(ex.price_usd, Some(30.0));
        assert_eq!(ex.hours_lost_per_week, Some(3.0));
        assert_eq!(ex.workaround_sentiment, "painful");
        assert_eq!(ex.category, "finance_accounting");
        assert!(ex.intensity >= 4);
        assert!(ex.complexity.contains(&"integrations".to_string()));
        assert!(ex.quote.contains("hate reconciling invoices"));
    }

    #[test]
    fn works_fine_is_detected() {
        let t = "Honestly I just use Google Sheets for invoices and it works fine for me. No need for a tool.";
        let ex = extract(t, 1);
        assert_eq!(ex.workaround_sentiment, "works_fine");
        assert!(!ex.is_pain_point);
    }

    #[test]
    fn prefers_specific_sentence_over_vague_venting() {
        let t = "It's so tedious. I hate reconciling Stripe payouts against QuickBooks invoices every month.";
        assert_eq!(best_sentence(t), "I hate reconciling Stripe payouts against QuickBooks invoices every month.");
        let vague = extract("I'm getting frustrated with this sort of thing myself, it's so tedious.", 4);
        assert!(!vague.is_pain_point);
    }

    #[test]
    fn hours_per_day_are_converted() {
        let ex = extract("I lose 2 hours a day on manual data entry, it's tedious", 3);
        assert_eq!(ex.hours_lost_per_week, Some(10.0));
    }

    #[test]
    fn tools_exclude_pronouns() {
        let ex = extract("Looking for an alternative to Calendly. I tried Acuity too.", 3);
        assert_eq!(ex.existing_tools, vec!["Acuity".to_string(), "Calendly".to_string()]);
    }
}
