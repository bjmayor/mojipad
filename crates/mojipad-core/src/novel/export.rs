//! Chapters in the form serial sites take: BBCode for Bahamut's source mode,
//! bare HTML for Royal Road's source view, plain text with full-width
//! indents for Chinese sites, and Markdown merged into one file (for
//! Pandoc and the like).
//!
//! Every line of a paragraph is a paragraph of its own: web novels are
//! written one paragraph per line, without blank lines between.

use markdown::mdast::Node;
use serde::Deserialize;

use super::front;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Format {
    /// Bahamut (巴哈姆特) and other BBCode forums.
    #[serde(rename = "bbcode")]
    Bbcode,
    /// Royal Road's source view: `<p>`, `<em>`, `<strong>`, `<hr>`.
    #[serde(rename = "rr-html", alias = "html")]
    RrHtml,
    /// Plain text: "　　" before each paragraph, a blank line between.
    #[serde(rename = "txt", alias = "text")]
    Text,
    /// The Markdown itself, front matter removed.
    #[serde(rename = "md", alias = "markdown")]
    Markdown,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Bbcode, Format::RrHtml, Format::Text, Format::Markdown];

    /// The file extension of an exported file.
    pub fn ext(self) -> &'static str {
        match self {
            Format::Bbcode => "bbcode.txt",
            Format::RrHtml => "html",
            Format::Text => "txt",
            Format::Markdown => "md",
        }
    }
}

/// One chapter, ready to paste. Front matter goes; for BBCode and HTML the
/// title heading at the top goes too (the sites take the title separately).
pub fn chapter(md: &str, fmt: Format) -> String {
    let body = front::split(md).1;
    match fmt {
        Format::Markdown => body.trim().to_string() + "\n",
        Format::Bbcode | Format::RrHtml => render(drop_title(body), fmt),
        Format::Text => render(body, fmt),
    }
}

/// Chapters `(title, markdown)` as one text, each under its title.
pub fn book(chapters: &[(String, String)], fmt: Format) -> String {
    let parts: Vec<String> = chapters
        .iter()
        .map(|(title, md)| {
            let body = front::split(md).1;
            let titled = format!("# {}\n\n{}", title, drop_title(body).trim());
            if fmt == Format::Markdown { titled } else { render(&titled, fmt).trim_end().to_string() }
        })
        .collect();
    let sep = match fmt {
        Format::RrHtml => "\n",
        _ => "\n\n",
    };
    parts.join(sep) + "\n"
}

/// `note_before` / `note_after` from the front matter (Royal Road takes
/// author's notes in their own boxes).
pub fn author_notes(md: &str) -> (Option<String>, Option<String>) {
    let f = front::split(md).0.unwrap_or_default();
    (f.get("note_before").map(str::to_string), f.get("note_after").map(str::to_string))
}

/// The text without the headings at its top (the chapter's title, and a
/// volume's above it): sites have a title box.
fn drop_title(body: &str) -> &str {
    let mut rest = body.trim_start();
    while rest.starts_with('#') && super::project::first_heading(rest.lines().next().unwrap_or("")).is_some() {
        rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
    }
    if rest.len() == body.trim_start().len() { body } else { rest }
}

fn render(md: &str, fmt: Format) -> String {
    let opts = markdown::ParseOptions::gfm();
    let Ok(root) = markdown::to_mdast(md, &opts) else { return md.to_string() };
    let mut blocks = Vec::new();
    for n in root.children().into_iter().flatten() {
        block(n, fmt, &mut blocks);
    }
    let sep = if fmt == Format::RrHtml { "\n" } else { "\n\n" };
    blocks.join(sep) + "\n"
}

/// Render a block node: one or more blocks (a paragraph per line).
fn block(n: &Node, fmt: Format, out: &mut Vec<String>) {
    match n {
        Node::Paragraph(p) => {
            for line in lines(&p.children, fmt) {
                out.push(match fmt {
                    Format::RrHtml => format!("<p>{line}</p>"),
                    Format::Text => format!("\u{3000}\u{3000}{line}"),
                    _ => line,
                });
            }
        }
        Node::Heading(h) => {
            let text = lines(&h.children, fmt).join(" ");
            out.push(match (fmt, h.depth) {
                (Format::Bbcode, 1) => format!("[size=5]{text}[/size]"),
                (Format::Bbcode, 2) => format!("[size=4]{text}[/size]"),
                (Format::Bbcode, _) => format!("[b]{text}[/b]"),
                (Format::RrHtml, d) => format!("<h{d}>{text}</h{d}>"),
                _ => text,
            });
        }
        Node::ThematicBreak(_) => out.push(match fmt {
            Format::RrHtml => "<hr>".into(),
            _ => "◇ ◇ ◇".into(),
        }),
        Node::Blockquote(q) => {
            let mut inner = Vec::new();
            for c in &q.children {
                block(c, fmt, &mut inner);
            }
            match fmt {
                Format::Bbcode => out.push(format!("[quote]{}[/quote]", inner.join("\n"))),
                Format::RrHtml => out.push(format!("<blockquote>{}</blockquote>", inner.join(""))),
                _ => out.extend(inner),
            }
        }
        Node::List(l) => {
            let mut items = Vec::new();
            for (i, item) in l.children.iter().enumerate() {
                let mut inner = Vec::new();
                for c in item.children().into_iter().flatten() {
                    // A paragraph in an item: its text, no <p> or indent.
                    match c {
                        Node::Paragraph(p) => inner.extend(lines(&p.children, fmt)),
                        c => block(c, fmt, &mut inner),
                    }
                }
                let text = inner.join(" ");
                let n = l.start.unwrap_or(1) as usize + i;
                items.push(match fmt {
                    Format::RrHtml => format!("<li>{text}</li>"),
                    _ if l.ordered => format!("{n}. {text}"),
                    _ => format!("・{text}"),
                });
            }
            out.push(match fmt {
                Format::RrHtml if l.ordered => format!("<ol>{}</ol>", items.join("")),
                Format::RrHtml => format!("<ul>{}</ul>", items.join("")),
                _ => items.join("\n"),
            });
        }
        Node::Code(c) => out.push(match fmt {
            Format::Bbcode => format!("[code]{}[/code]", c.value),
            Format::RrHtml => format!("<pre>{}</pre>", escape(&c.value)),
            _ => c.value.clone(),
        }),
        Node::Table(t) => {
            for row in &t.children {
                let cells: Vec<String> = row.children().into_iter().flatten().map(|c| lines(c.children().map_or(&[][..], |v| v), fmt).join(" ")).collect();
                out.push(match fmt {
                    Format::RrHtml => format!("<p>{}</p>", cells.join(" | ")),
                    _ => cells.join(" | "),
                });
            }
        }
        // Comments, definitions, front matter: not text.
        Node::Html(_) | Node::Definition(_) | Node::Yaml(_) | Node::Toml(_) => {}
        other => {
            for c in other.children().into_iter().flatten() {
                block(c, fmt, out);
            }
        }
    }
}

/// Inline content as lines: line breaks split it, formatting closed at
/// the end of each line and opened again on the next.
fn lines(nodes: &[Node], fmt: Format) -> Vec<String> {
    let mut w = Inline { fmt, lines: vec![String::new()], open: Vec::new() };
    for n in nodes {
        w.node(n);
    }
    w.lines.into_iter().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

struct Inline {
    fmt: Format,
    lines: Vec<String>,
    /// Open formatting: (opening, closing).
    open: Vec<(String, String)>,
}

impl Inline {
    fn push(&mut self, s: &str) {
        self.lines.last_mut().unwrap().push_str(s);
    }

    fn text(&mut self, s: &str) {
        for (i, part) in s.split('\n').enumerate() {
            if i > 0 {
                self.newline();
            }
            let part = if self.fmt == Format::RrHtml { escape(part) } else { part.to_string() };
            self.push(&part);
        }
    }

    fn newline(&mut self) {
        let closes: String = self.open.iter().rev().map(|(_, c)| c.as_str()).collect();
        self.push(&closes);
        let opens: String = self.open.iter().map(|(o, _)| o.as_str()).collect();
        self.lines.push(opens);
    }

    fn wrap(&mut self, open: String, close: String, children: &[Node]) {
        self.push(&open);
        self.open.push((open, close.clone()));
        for c in children {
            self.node(c);
        }
        self.open.pop();
        self.push(&close);
    }

    fn node(&mut self, n: &Node) {
        let html = self.fmt == Format::RrHtml;
        let bb = self.fmt == Format::Bbcode;
        match n {
            Node::Text(t) => self.text(&t.value),
            Node::InlineCode(c) => self.text(&c.value),
            Node::Break(_) => self.newline(),
            Node::Strong(s) if bb => self.wrap("[b]".into(), "[/b]".into(), &s.children),
            Node::Strong(s) if html => self.wrap("<strong>".into(), "</strong>".into(), &s.children),
            Node::Emphasis(e) if bb => self.wrap("[i]".into(), "[/i]".into(), &e.children),
            Node::Emphasis(e) if html => self.wrap("<em>".into(), "</em>".into(), &e.children),
            Node::Delete(d) if bb => self.wrap("[s]".into(), "[/s]".into(), &d.children),
            Node::Delete(d) if html => self.wrap("<s>".into(), "</s>".into(), &d.children),
            Node::Link(l) if bb => self.wrap(format!("[url={}]", l.url), "[/url]".into(), &l.children),
            Node::Link(l) if html => self.wrap(format!("<a href=\"{}\">", escape(&l.url)), "</a>".into(), &l.children),
            Node::Image(i) if bb => self.push(&format!("[img={}]", i.url)),
            Node::Image(i) if html => self.push(&format!("<img src=\"{}\" alt=\"{}\">", escape(&i.url), escape(&i.alt))),
            Node::Image(_) | Node::Html(_) | Node::FootnoteReference(_) => {}
            other => {
                for c in other.children().into_iter().flatten() {
                    self.node(c);
                }
            }
        }
    }
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "---\ntitle: 灯\nnote_after: 下周三更新\n---\n# 第一章 灯\n\n他推开门，**看见\n一盏灯**。\n她说：*走吧*。\n\n***\n\n> 灯下有字。\n\n去[官网](https://example.com/?a=1&b=2)看看 ~~不~~。\n";

    #[test]
    fn bbcode_for_bahamut() {
        assert_eq!(
            chapter(MD, Format::Bbcode),
            "他推开门，[b]看见[/b]\n\n[b]一盏灯[/b]。\n\n她说：[i]走吧[/i]。\n\n◇ ◇ ◇\n\n[quote]灯下有字。[/quote]\n\n去[url=https://example.com/?a=1&b=2]官网[/url]看看 [s]不[/s]。\n"
        );
    }

    #[test]
    fn volume_and_chapter_headings_both_go_to_the_title_box() {
        assert_eq!(chapter("# 卷一　一盏灯\n\n## 第一章　湖底的灯\n\n正文。\n", Format::Bbcode), "正文。\n");
        assert_eq!(chapter("# 卷一\n\n## 第一章\n\n正文。\n", Format::Text), "卷一\n\n第一章\n\n\u{3000}\u{3000}正文。\n", "plain text keeps them");
    }

    #[test]
    fn html_for_royal_road() {
        assert_eq!(
            chapter(MD, Format::RrHtml),
            "<p>他推开门，<strong>看见</strong></p>\n<p><strong>一盏灯</strong>。</p>\n<p>她说：<em>走吧</em>。</p>\n<hr>\n<blockquote><p>灯下有字。</p></blockquote>\n<p>去<a href=\"https://example.com/?a=1&amp;b=2\">官网</a>看看 <s>不</s>。</p>\n"
        );
        assert_eq!(chapter("Tom & Jerry < 3 \"x\"\n", Format::RrHtml), "<p>Tom &amp; Jerry &lt; 3 &quot;x&quot;</p>\n");
    }

    #[test]
    fn plain_text_with_indents() {
        assert_eq!(
            chapter(MD, Format::Text),
            "第一章 灯\n\n\u{3000}\u{3000}他推开门，看见\n\n\u{3000}\u{3000}一盏灯。\n\n\u{3000}\u{3000}她说：走吧。\n\n◇ ◇ ◇\n\n\u{3000}\u{3000}灯下有字。\n\n\u{3000}\u{3000}去官网看看 不。\n"
        );
    }

    #[test]
    fn markdown_without_front_matter() {
        assert!(chapter(MD, Format::Markdown).starts_with("# 第一章 灯\n"));
    }

    #[test]
    fn a_book_has_each_title_once() {
        let book = book(&[("第一章".into(), "# 第一章\n\n一\n".into()), ("第二章".into(), "二\n".into())], Format::Markdown);
        assert_eq!(book, "# 第一章\n\n一\n\n# 第二章\n\n二\n");
        let html = super::book(&[("One".into(), "one\n".into())], Format::RrHtml);
        assert_eq!(html, "<h1>One</h1>\n<p>one</p>\n");
    }

    #[test]
    fn author_notes_from_front_matter() {
        assert_eq!(author_notes(MD), (None, Some("下周三更新".into())));
    }

    #[test]
    fn lists_and_code() {
        assert_eq!(chapter("- 甲\n- 乙\n", Format::Bbcode), "・甲\n・乙\n");
        assert_eq!(chapter("1. a\n2. b\n", Format::RrHtml), "<ol><li>a</li><li>b</li></ol>\n");
    }
}
