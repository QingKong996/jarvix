use super::parser::*;

#[test]
fn parses_headings_lists_quotes_rules_and_fenced_code() {
    let src = "\
# Title

Paragraph with `code` and **bold**.

- one
- two

1. first
2. second

> quoted line

---

```rust
fn main() {}
```
";
    let blocks = parse_blocks(src);
    assert_eq!(
        blocks,
        vec![
            MdBlock::Heading {
                level: 1,
                text: "Title".into()
            },
            MdBlock::Paragraph("Paragraph with `code` and **bold**.".into()),
            MdBlock::List {
                ordered: false,
                items: vec!["one".into(), "two".into()]
            },
            MdBlock::List {
                ordered: true,
                items: vec!["first".into(), "second".into()]
            },
            MdBlock::Quote(vec![MdBlock::Paragraph("quoted line".into())]),
            MdBlock::Rule,
            MdBlock::CodeBlock {
                lang: Some("rust".into()),
                code: "fn main() {}".into()
            },
        ]
    );
}

#[test]
fn parses_inline_formatting_and_links() {
    let spans = parse_inlines("a `b` **c** *d* ~~e~~ [f](https://example.com)");
    assert_eq!(
        spans,
        vec![
            MdSpan::Text("a ".into()),
            MdSpan::Code("b".into()),
            MdSpan::Text(" ".into()),
            MdSpan::Bold("c".into()),
            MdSpan::Text(" ".into()),
            MdSpan::Italic("d".into()),
            MdSpan::Text(" ".into()),
            MdSpan::Strike("e".into()),
            MdSpan::Text(" ".into()),
            MdSpan::Link {
                label: "f".into(),
                url: "https://example.com".into()
            },
        ]
    );
}

#[test]
fn handles_unclosed_code_fence_during_streaming() {
    let blocks = parse_blocks("```ts\nconst x = 1;");
    assert_eq!(
        blocks,
        vec![MdBlock::CodeBlock {
            lang: Some("ts".into()),
            code: "const x = 1;".into()
        }]
    );
}

#[test]
fn parses_gfm_pipe_table_with_alignment_and_escaped_pipes() {
    let src = "\
Intro line
| Name | Role | Notes |
| :--- | :---: | ---: |
| `main` | Host | Handles \\| pipes |
| worker | Child |
";
    let blocks = parse_blocks(src);
    assert_eq!(
        blocks,
        vec![
            MdBlock::Paragraph("Intro line".into()),
            MdBlock::Table {
                headers: vec!["Name".into(), "Role".into(), "Notes".into()],
                rows: vec![
                    vec!["`main`".into(), "Host".into(), "Handles | pipes".into()],
                    vec!["worker".into(), "Child".into(), String::new()],
                ],
            },
        ]
    );
}

#[test]
fn leaves_plain_pipe_lines_without_separator_as_paragraph() {
    let blocks = parse_blocks("a | b\nc | d");
    assert_eq!(blocks, vec![MdBlock::Paragraph("a | b\nc | d".into())]);
}

#[test]
fn deeply_nested_quotes_stop_at_a_bounded_depth() {
    let input = format!("{} text", ">".repeat(10_000));
    let blocks = parse_blocks(&input);
    let mut current = &blocks[0];
    while let MdBlock::Quote(inner) = current {
        current = &inner[0];
    }
    assert!(matches!(current, MdBlock::Paragraph(text) if text.ends_with(" text")));
}

#[test]
fn validates_safe_web_urls() {
    assert!(is_safe_web_url("https://github.com/org/repo"));
    assert!(is_safe_web_url("HTTP://example.com/path"));
    assert!(!is_safe_web_url("javascript:alert(1)"));
    assert!(!is_safe_web_url("file:///etc/passwd"));
    assert!(!is_safe_web_url("https://"));
    assert!(!is_safe_web_url("abcd\u{4e2d}\u{6587}"));
    assert!(is_safe_web_url("http://\u{4e2d}\u{6587}"));
    assert!(!is_safe_web_url("https://example.com/bad url"));
}
