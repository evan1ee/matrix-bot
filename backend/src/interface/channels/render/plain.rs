//! The module HTML subset as plain text, for the body every client can show.
//!
//! Unlike `utils::strip_html`, which only flattens markup, this keeps what the
//! structure and links carry: a reader of the plain body sees the same list
//! items, code blocks and URLs as a reader of the HTML.

use super::html::{parse_tag, safe_href, Tag};
use super::markdown::{collapse_blank_lines, decode_entities};

#[derive(Default)]
struct Plain {
    out: String,
    /// One entry per open list: `Some(items so far)` for `ol`, `None` for `ul`.
    lists: Vec<Option<usize>>,
    /// The open link: where its text starts in `out`, and its target.
    link: Option<(usize, String)>,
}

impl Plain {
    /// Ends the current line, if there is one.
    fn line(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    /// Leaves an empty line before what follows.
    fn gap(&mut self) {
        self.line();
        if !self.out.is_empty() {
            self.out.push('\n');
        }
    }

    fn tag(&mut self, tag: &Tag) {
        let closing = tag.closing;
        match tag.name.as_str() {
            "br" if !closing => self.out.push('\n'),
            "p" => self.gap(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !closing => self.gap(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" | "blockquote" | "div" | "tr" => {
                self.line()
            }
            "ul" | "ol" if !closing => {
                self.line();
                self.lists.push((tag.name == "ol").then_some(0));
            }
            "ul" | "ol" => {
                if self.lists.pop().is_some() {
                    self.line();
                }
            }
            "li" if !closing => self.item(),
            "a" if !closing => {
                self.end_link();
                self.link = safe_href(&tag.attrs).map(|h| (self.out.len(), decode_entities(&h)));
            }
            "a" => self.end_link(),
            _ => {}
        }
    }

    fn item(&mut self) {
        self.line();
        let indent = "  ".repeat(self.lists.len().saturating_sub(1));
        self.out.push_str(&indent);
        match self.lists.last_mut() {
            Some(Some(n)) => {
                *n += 1;
                let marker = format!("{n}. ");
                self.out.push_str(&marker);
            }
            _ => self.out.push_str("- "),
        }
    }

    /// Writes the target after the link's text, unless the text already says it.
    /// `matrix.to` links are mentions, where the name is the information.
    fn end_link(&mut self) {
        let Some((start, href)) = self.link.take() else {
            return;
        };
        let text = self.out[start..].trim();
        let shown = href.strip_prefix("mailto:").unwrap_or(&href);
        if text.is_empty() {
            self.out.push_str(shown);
        } else if text.trim_end_matches('/') != shown.trim_end_matches('/')
            && !href.starts_with("https://matrix.to/")
        {
            let suffix = format!(" ({shown})");
            self.out.push_str(&suffix);
        }
    }
}

/// Renders bot-generated HTML as structured plain text: blocks on their own
/// lines, list markers, and link targets. Never fails.
pub fn html_to_plain(html: &str) -> String {
    let mut plain = Plain::default();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        plain.out.push_str(&decode_entities(&rest[..at]));
        rest = &rest[at..];
        match parse_tag(rest) {
            Some((tag, len)) => {
                plain.tag(&tag);
                rest = &rest[len..];
            }
            None => {
                plain.out.push('<');
                rest = &rest[1..];
            }
        }
    }
    plain.out.push_str(&decode_entities(rest));
    plain.end_link();
    collapse_blank_lines(&plain.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_structure_of_the_module_subset() {
        let cases = [
            ("<b>a</b> <i>b</i> <code>c</code>", "a b c"),
            ("a<br/>b<br>c<br />d", "a\nb\nc\nd"),
            ("<p>one</p><p>two</p>", "one\n\ntwo"),
            (
                "<b>List</b><br/><ul><li>x</li><li>y</li></ul>",
                "List\n- x\n- y",
            ),
            ("<ul><li>x</li></ul>after", "- x\nafter"),
            ("<ol><li>x</li><li>y</li></ol>", "1. x\n2. y"),
            (
                "<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>",
                "- a\n  - b\n- c",
            ),
            (
                "<h3>Title</h3>text<h4>Next</h4><ul><li>x</li></ul>",
                "Title\ntext\n\nNext\n- x",
            ),
            (
                "run:<pre><code>a\n  b</code></pre>done",
                "run:\na\n  b\ndone",
            ),
            ("x<blockquote>a<br/>b</blockquote>y", "x\na\nb\ny"),
            ("&lt;b&gt; &amp;amp; &#39;q&#39;", "<b> &amp; 'q'"),
            ("1 < 2", "1 < 2"),
            ("a</ul></li>b", "ab"),
            ("", ""),
        ];
        for (input, expected) in cases {
            assert_eq!(html_to_plain(input), expected, "input: {input}");
        }
    }

    #[test]
    fn keeps_link_addresses_the_text_does_not_show() {
        let cases = [
            (
                "<a href=\"https://x.y/p?a=1&amp;b=2\">Docs</a>",
                "Docs (https://x.y/p?a=1&b=2)",
            ),
            ("<a href=\"https://x.y/\">https://x.y</a>", "https://x.y"),
            ("<a href=\"mailto:a@b.c\">a@b.c</a>", "a@b.c"),
            ("<a href=\"mailto:a@b.c\">write</a>", "write (a@b.c)"),
            ("<a href=\"https://x.y\"></a>", "https://x.y"),
            ("<a href=\"https://matrix.to/#/@bob:x.y\">Bob</a>", "Bob"),
            ("<a href=\"javascript:alert(1)\">t</a>", "t"),
            ("<a href=\"https://x.y\">unclosed", "unclosed (https://x.y)"),
        ];
        for (input, expected) in cases {
            assert_eq!(html_to_plain(input), expected, "input: {input}");
        }
    }
}
