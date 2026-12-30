use super::parser::*;
use super::{Block, Shared, StreamingMarkdown};
use std::sync::Arc;

#[test]
fn streamed_blocks_match_full_parsing_across_edits_and_partial_lines() {
    let mut cache = StreamingMarkdown::default();
    for body in [
        "## 开头\r\n\r\n> quoted\n> text\n\n- item\n  detail\n\nlast",
        "99. first\n    - item\n        2. nested\n1. last\n- - -\n- done",
        "- 中文\r\n  更多\r\n\t说明\r\n  - nested\r\n1. next\r\n2. last\nend",
        "x|y\r\n-|-\r\na|b\r\nc\\|d|e\r\n# 结尾\n- one\n- two",
        "before\n\n```rust\nfn test() {\n\n}\n```\n\nafter",
        "before\n\nkey | value\n--- | ---\na | b\n \t\n**done**",
        "before\n\nparagraph\n\noriginal",
        "before\n\ndifferent\n\nreplaced",
        " \n\n \n ",
    ] {
        let prefixes = body.char_indices().map(|(i, _)| i);
        for end in [body.len()].into_iter().chain(prefixes).chain([body.len()]) {
            let src = &body[..end];
            let input = Some(Shared(Arc::new(Block::Markdown(src.into()))));
            let mut expected = parse_blocks(src);
            if expected.is_empty() {
                expected.push(MdBlock::Paragraph(src.into()));
            }
            assert_eq!(cache.read(input), expected, "{src:?}");
        }
    }
    assert!(cache.read(None).is_empty());
}

fn list(items: &[(Option<usize>, &str)]) -> MdBlock {
    MdBlock::List(
        items
            .iter()
            .map(|&(number, text)| ListItem {
                depth: 0,
                number,
                text: text.to_owned(),
                marker_digits: 2,
                column: 0,
                parent: None,
            })
            .collect(),
    )
}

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
            list(&[(None, "one"), (None, "two")]),
            list(&[(Some(1), "first"), (Some(2), "second")]),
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
fn mixed_lists_keep_their_depth_and_resume_outer_numbering() {
    let src = "9. 方案\n   - 原型\n     - 动画\n       续行\n   - 验证\n1. 交付\n\n结论";
    let blocks = parse_blocks(src);
    let [MdBlock::List(items), MdBlock::Paragraph(end)] = blocks.as_slice() else {
        panic!()
    };
    assert_eq!(end, "结论");
    assert_eq!(
        items
            .iter()
            .map(|i| (i.depth, i.number, i.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (0, Some(9), "方案"),
            (1, None, "原型"),
            (2, None, "动画 续行"),
            (1, None, "验证"),
            (0, Some(10), "交付")
        ],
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
            list(&[
                (None, "one continued more"),
                (None, "two"),
                (Some(12), "last")
            ]),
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

#[test]
fn bracketed_logs_keep_text_and_markup_after_the_last_complete_link() {
    assert_eq!(
        parse_inlines("[](skip) [说明](doc) [INFO] **完成**\n[DEBUG] `x` [pending]("),
        [
            MdSpan::Text("[](skip) ".into()),
            MdSpan::Link {
                label: "说明".into(),
                url: "doc".into(),
            },
            MdSpan::Text(" [INFO] ".into()),
            MdSpan::Bold("完成".into()),
            MdSpan::Text("\n[DEBUG] ".into()),
            MdSpan::Code("x".into()),
            MdSpan::Text(" [pending](".into()),
        ]
    );
}

#[test]
#[ignore = "manual release timing"]
fn measure_inline_logs() {
    use std::{hint::black_box, time::Instant};

    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    for lines in [32, 1_000, 8_000] {
        let input = (0..lines)
            .map(|i| format!("[INFO] task {i} completed in 12 ms\n"))
            .collect::<String>();
        let mut samples = Vec::new();
        for _ in 0..11 {
            let start = Instant::now();
            let spans = parse_inlines(black_box(&input));
            samples.push(start.elapsed().as_nanos());
            assert!(matches!(&spans[..], [MdSpan::Text(text)] if text == &input));
        }
        samples.sort_unstable();
        tracing::info!(lines, bytes = input.len(), median_ns = samples[5]);
    }
}
