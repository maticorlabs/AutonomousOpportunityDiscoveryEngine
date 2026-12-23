use once_cell::sync::Lazy;
use regex::Regex;

static PARA: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)<\s*(p|br|/p|li|div)\b[^>]*>").unwrap());
static TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());
static WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ \t\r\f\v]+").unwrap());
static NL: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n\s*\n+").unwrap());

/// Convert an HTML fragment (HN comments, PH descriptions) to plain text.
pub fn html_to_text(html: &str) -> String {
    let s = PARA.replace_all(html, "\n");
    let s = TAG.replace_all(&s, " ");
    let s = html_escape::decode_html_entities(&s).to_string();
    normalize_ws(&s)
}

pub fn normalize_ws(s: &str) -> String {
    let s = WS.replace_all(s, " ");
    let s = NL.replace_all(&s, "\n\n");
    s.lines().map(|l| l.trim()).collect::<Vec<_>>().join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_html_and_entities() {
        let t = html_to_text("I wish&#x27;d <i>there</i> was a tool.<p>Second &amp; last<a href=\"x\">link</a>");
        assert_eq!(t, "I wish'd there was a tool.\nSecond & last link");
    }
}
