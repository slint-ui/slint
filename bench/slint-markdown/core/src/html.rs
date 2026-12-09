//! HTML export: render the Markdown source to a standalone HTML document.
//!
//! This is the "export / copy as HTML" feature every WYSIWYG web editor has:
//! the same pulldown-cmark pipeline (same options as [`crate::parse`]) emits
//! real HTML, wrapped in a minimal stylesheet so the exported page looks like
//! the editor's light theme. Pure core: no Slint, no I/O.

/// Render `src` as a complete standalone HTML document (UTF-8, light theme).
pub fn render_html(src: &str) -> String {
    render_html_ext(src, false)
}

/// `dark` selects the dark variant of the embedded stylesheet.
pub fn render_html_ext(src: &str, dark: bool) -> String {
    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, pulldown_cmark::Parser::new_ext(src, crate::parse::parser_options()));
    let css = if dark { CSS_DARK } else { CSS_LIGHT };
    let mut out = String::with_capacity(body.len() + css.len() + 512);
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str("<title>Markdown</title>\n<style>\n");
    out.push_str(css);
    out.push_str("\n</style>\n</head>\n<body>\n<main class=\"page\">\n");
    out.push_str(&body);
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

const CSS_LIGHT: &str = r#"html { color-scheme: light; }
body { margin: 0; background: #f3f4f6; color: #1a1a1a;
  font: 16px/1.6 -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif; }
.page { max-width: 46rem; margin: 0 auto; padding: 2rem 1.5rem 4rem; background: #ffffff;
  min-height: 100vh; box-sizing: border-box; }
h1, h2, h3, h4, h5, h6 { line-height: 1.25; margin: 1.4em 0 0.5em; font-weight: 700; }
h1 { font-size: 2em; border-bottom: 1px solid #e5e7eb; padding-bottom: 0.2em; }
h2 { font-size: 1.5em; border-bottom: 1px solid #e5e7eb; padding-bottom: 0.2em; }
h3 { font-size: 1.25em; } h4 { font-size: 1.1em; } h5 { font-size: 1em; } h6 { font-size: 0.9em; color: #6b7280; }
p { margin: 0.7em 0; }
a { color: #2563eb; }
code { background: #f3f4f6; border-radius: 4px; padding: 0.15em 0.35em; font-size: 0.9em;
  font-family: ui-monospace, "Cascadia Code", Consolas, monospace; }
pre { background: #f3f4f6; border-radius: 6px; padding: 0.9em 1em; overflow-x: auto; }
pre code { background: transparent; padding: 0; }
blockquote { margin: 0.8em 0; padding: 0.1em 1em; border-left: 4px solid #d1d5db; color: #4b5563; }
ul, ol { margin: 0.6em 0; padding-left: 1.6em; }
li { margin: 0.25em 0; }
li > input[type=checkbox] { margin-right: 0.4em; }
table { border-collapse: collapse; margin: 1em 0; }
th, td { border: 1px solid #d1d5db; padding: 0.35em 0.7em; }
th { background: #f9fafb; font-weight: 600; }
hr { border: none; border-top: 1px solid #e5e7eb; margin: 1.6em 0; }
img { max-width: 100%; }
del { color: #6b7280; }
.footnote-ref, sup a { text-decoration: none; }
.footnotes { font-size: 0.9em; color: #4b5563; border-top: 1px solid #e5e7eb; margin-top: 2em; padding-top: 0.5em; }
"#;

const CSS_DARK: &str = r#"html { color-scheme: dark; }
body { margin: 0; background: #17171a; color: #d8d8de;
  font: 16px/1.6 -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif; }
.page { max-width: 46rem; margin: 0 auto; padding: 2rem 1.5rem 4rem; background: #1e1e22;
  min-height: 100vh; box-sizing: border-box; }
h1, h2, h3, h4, h5, h6 { line-height: 1.25; margin: 1.4em 0 0.5em; font-weight: 700; color: #f0f0f5; }
h1 { font-size: 2em; border-bottom: 1px solid #33333a; padding-bottom: 0.2em; }
h2 { font-size: 1.5em; border-bottom: 1px solid #33333a; padding-bottom: 0.2em; }
h3 { font-size: 1.25em; } h4 { font-size: 1.1em; } h5 { font-size: 1em; } h6 { font-size: 0.9em; color: #8a8a94; }
p { margin: 0.7em 0; }
a { color: #7aa2ff; }
code { background: #26262c; border-radius: 4px; padding: 0.15em 0.35em; font-size: 0.9em;
  font-family: ui-monospace, "Cascadia Code", Consolas, monospace; }
pre { background: #26262c; border-radius: 6px; padding: 0.9em 1em; overflow-x: auto; }
pre code { background: transparent; padding: 0; }
blockquote { margin: 0.8em 0; padding: 0.1em 1em; border-left: 4px solid #3a3a42; color: #a8a8b3; }
ul, ol { margin: 0.6em 0; padding-left: 1.6em; }
li { margin: 0.25em 0; }
li > input[type=checkbox] { margin-right: 0.4em; }
table { border-collapse: collapse; margin: 1em 0; }
th, td { border: 1px solid #3a3a42; padding: 0.35em 0.7em; }
th { background: #26262c; font-weight: 600; }
hr { border: none; border-top: 1px solid #33333a; margin: 1.6em 0; }
img { max-width: 100%; }
del { color: #8a8a94; }
.footnote-ref, sup a { text-decoration: none; }
.footnotes { font-size: 0.9em; color: #a8a8b3; border-top: 1px solid #33333a; margin-top: 2em; padding-top: 0.5em; }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_basic_elements() {
        let src = "# Title\n\nSome **bold** and *it* and `code` and ~~strike~~.\n\n- a\n- b\n\n1. one\n2. two\n\n> quote\n\n```rust\nfn main() {}\n```\n\n[a](https://x.y) and ![alt](img.png)\n\n| h1 | h2 |\n|----|----|\n| a  | b  |\n\n---\n\n- [ ] todo\n- [x] done\n";
        let html = render_html(src);
        assert!(html.starts_with("<!DOCTYPE html>"), "standalone document");
        assert!(html.contains("<h1>Title</h1>"), "heading: {html}");
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<em>it</em>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("<del>strike</del>"));
        assert!(html.contains("<li>a</li>"));
        assert!(html.contains("<ol>"));
        assert!(html.contains("<li>one</li>"));
        assert!(html.contains("<blockquote>"));
        assert!(html.contains("<pre><code class=\"language-rust\">"));
        assert!(html.contains("<a href=\"https://x.y\">a</a>"));
        assert!(html.contains("<img src=\"img.png\" alt=\"alt\""));
        assert!(html.contains("<table>"));
        assert!(html.contains("<th>h1</th>"));
        assert!(html.contains("<td>a</td>"));
        assert!(html.contains("<hr"));
        assert!(html.contains("type=\"checkbox\"") && html.contains("disabled"), "task list checkboxes");
    }

    #[test]
    fn html_dark_variant() {
        let html = render_html_ext("# T\n", true);
        assert!(html.contains("color-scheme: dark"));
        assert!(html.contains("<h1>T</h1>"));
    }

    #[test]
    fn html_escapes_raw_text() {
        let html = render_html("a < b & \"c\"\n");
        assert!(html.contains("a &lt; b &amp; \"c\""), "text escaped: {html}");
    }

    #[test]
    fn html_footnote() {
        let html = render_html("Text[^1].\n\n[^1]: note\n");
        assert!(html.contains("footnote-ref"), "footnote ref: {html}");
        assert!(html.contains("note"));
    }
}
