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
    for src in ["a | b\nc | d", "before\na | b\nc | d\nafter"] {
        assert_eq!(parse_blocks(src), vec![MdBlock::Paragraph(src.into())]);
    }
}

#[test]
fn deeply_nested_quotes_stop_at_a_bounded_depth() {
    for depth in [40, 10_000] {
        let input = format!("{} text", ">".repeat(depth));
        let blocks = parse_blocks(&input);
        let mut current = &blocks[0];
        while let MdBlock::Quote(inner) = current {
            current = &inner[0];
        }
        assert_eq!(current, &MdBlock::Paragraph(input[32..].to_owned()));
    }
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

#[test]
fn adjacent_blocks_preserve_the_first_line_of_each_block() {
    let source = "first\nsecond\n# title\n> a\n> b\n* one\n  continued\n\tmore\n+ two\n12) last";
    assert_eq!(
        parse_blocks(source),
        [
            MdBlock::Paragraph("first\nsecond".into()),
            MdBlock::Heading {
                level: 1,
                text: "title".into()
            },
            MdBlock::Quote(vec![MdBlock::Paragraph("a\nb".into())]),
            MdBlock::List {
                ordered: false,
                items: vec!["one continued more".into(), "two".into()]
            },
            MdBlock::List {
                ordered: true,
                items: vec!["last".into()]
            },
        ]
    );
    assert_eq!(
        parse_blocks(". item\n) item\n--x\n_ _ _\n* * *"),
        [
            MdBlock::Paragraph(". item\n) item\n--x".into()),
            MdBlock::Rule,
            MdBlock::Rule,
        ]
    );
}

#[test]
fn only_matching_fences_close_a_code_block() {
    assert_eq!(
        parse_blocks("~~~~ js extra\n~~~\n~~~~ more\n```\n~~~~~\nend"),
        [
            MdBlock::CodeBlock {
                lang: Some("js".into()),
                code: "~~~\n~~~~ more\n```".into()
            },
            MdBlock::Paragraph("end".into()),
        ]
    );
    assert_eq!(
        parse_blocks("```a`b"),
        [MdBlock::Paragraph("```a`b".into())]
    );
}

#[test]
fn table_rows_stop_at_new_blocks_even_if_the_line_contains_a_pipe() {
    for suffix in ["# a | b", "> a | b", "- a | b", "```a|b\nbody\n```"] {
        let blocks = parse_blocks(&format!("a|b\n-|-\nx|y|z\n{suffix}"));
        assert_eq!(
            blocks[0],
            MdBlock::Table {
                headers: vec!["a".into(), "b".into()],
                rows: vec![vec!["x".into(), "y".into()]],
            }
        );
        assert_eq!(blocks[1..], parse_blocks(suffix));
        let after_paragraph = parse_blocks(&format!("intro\n{suffix}"));
        assert_eq!(after_paragraph[1..], blocks[1..]);
    }
    for src in ["a|b\n-|-|-", "a|b\n-|x", "a\\|b\n-|", "|\n|-|", "a|b\n|-|"] {
        assert_eq!(parse_blocks(src), [MdBlock::Paragraph(src.into())]);
    }
}

#[test]
fn inline_delimiters_require_content_and_advance_by_complete_characters() {
    for src in [
        "``", "****", "~~~~", "[](url)", "* a*", "_a _", "**", "[a](",
    ] {
        assert_eq!(parse_inlines(src), [MdSpan::Text(src.into())], "{src}");
    }
    assert_eq!(
        parse_inlines("[文档](abc)好__bold__*多字*~~旧~~`x`"),
        [
            MdSpan::Link {
                label: "文档".into(),
                url: "abc".into()
            },
            MdSpan::Text("好".into()),
            MdSpan::Bold("bold".into()),
            MdSpan::Italic("多字".into()),
            MdSpan::Strike("旧".into()),
            MdSpan::Code("x".into()),
        ]
    );
}
