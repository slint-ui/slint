//! Rendering-time sanitization (docs/plan.md §5): raw HTML is dropped, link
//! URLs are restricted to safe schemes, and no remote resources are fetched —
//! the editor is offline by design, so images degrade to their alt text.

/// Schemes a link may use to be rendered as a link.
pub fn is_safe_url(url: &str) -> bool {
    // browsers strip ASCII tab/newline/CR from URLs before parsing the
    // scheme, so "java\tscript:…" is a live javascript: URL — strip them
    // ourselves before any check.
    let cleaned: String = url.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let u = cleaned.trim();
    if u.is_empty() {
        return true; // empty / anchor-only links are safe
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("ftp://")
    {
        return true;
    }
    // relative URLs and fragments: no scheme before the first ':' (or a
    // protocol-relative '//' is NOT allowed — that's a remote fetch)
    if lower.starts_with("//") {
        return false;
    }
    if let Some(colon) = u.find(':') {
        // anything with a scheme other than the allowed ones is rejected
        let scheme = &u[..colon];
        if scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
            && !scheme.is_empty()
        {
            return false;
        }
    }
    if lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("vbscript:") {
        return false;
    }
    true
}

/// Strip raw HTML: used by the renderer to drop `Html`/`InlineHtml` content.
/// (The parser already records it as concealed markers; this is a second
/// line of defense for any text that would slip through.)
pub fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            // skip until '>' (tags/comments); text between is dropped
            let mut depth = 1;
            for c2 in chars.by_ref() {
                if c2 == '<' {
                    depth += 1;
                } else if c2 == '>' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_urls() {
        assert!(is_safe_url("https://slint.dev"));
        assert!(is_safe_url("http://x"));
        assert!(is_safe_url("mailto:a@b.c"));
        assert!(is_safe_url("#anchor"));
        assert!(is_safe_url("docs/page.md"));
        assert!(is_safe_url(""));
        assert!(!is_safe_url("javascript:alert(1)"));
        assert!(!is_safe_url("data:text/html,<b>"));
        assert!(!is_safe_url("//evil.com/x"));
        assert!(!is_safe_url("JAVASCRIPT:x"));
        assert!(!is_safe_url("vbscript:x"));
    }

    #[test]
    fn html_stripped() {
        // tags are dropped, text content is kept
        assert_eq!(strip_html("a<b>c</b>d"), "acd");
        assert_eq!(strip_html("<!-- c -->x"), "x");
    }
}
