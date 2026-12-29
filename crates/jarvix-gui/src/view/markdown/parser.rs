#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Quote(Vec<MdBlock>),
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Rule,
    Paragraph(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MdSpan {
    Text(String),
    Code(String),
    Bold(String),
    Italic(String),
    Strike(String),
    Link { label: String, url: String },
}

pub(super) fn parse_blocks(src: &str) -> Vec<MdBlock> {
    parse_nested_blocks(src, 0)
}

fn parse_nested_blocks(src: &str, depth: usize) -> Vec<MdBlock> {
    if depth >= 32 {
        return vec![MdBlock::Paragraph(src.to_owned())];
    }
    let lines: Vec<&str> = src.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if let Some((fence_ch, fence_len, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if is_fence_close(lines[i].trim(), fence_ch, fence_len) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(MdBlock::CodeBlock {
                lang,
                code: code_lines.join("\n"),
            });
            continue;
        }
        if is_rule(trimmed) {
            blocks.push(MdBlock::Rule);
            i += 1;
            continue;
        }
        if let Some((level, text)) = parse_heading(trimmed) {
            blocks.push(MdBlock::Heading {
                level,
                text: text.to_owned(),
            });
            i += 1;
            continue;
        }
        if trimmed.starts_with('>') {
            let mut quoted = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let raw = lines[i].trim().strip_prefix('>').unwrap_or("");
                quoted.push(raw.strip_prefix(' ').unwrap_or(raw));
                i += 1;
            }
            blocks.push(MdBlock::Quote(parse_nested_blocks(
                &quoted.join("\n"),
                depth + 1,
            )));
            continue;
        }
        if let Some((ordered, first)) = parse_list_item(lines[i]) {
            let mut items = vec![first.to_owned()];
            i += 1;
            while i < lines.len() {
                let next_trimmed = lines[i].trim();
                if next_trimmed.is_empty() {
                    break;
                }
                if let Some((next_ordered, item)) = parse_list_item(lines[i])
                    && next_ordered == ordered
                {
                    items.push(item.to_owned());
                    i += 1;
                    continue;
                }
                if lines[i].starts_with("  ") || lines[i].starts_with('\t') {
                    if let Some(last) = items.last_mut() {
                        last.push(' ');
                        last.push_str(next_trimmed);
                    }
                    i += 1;
                    continue;
                }
                break;
            }
            blocks.push(MdBlock::List { ordered, items });
            continue;
        }
        if i + 1 < lines.len()
            && let Some(headers) = parse_table_row(trimmed)
            && !headers.is_empty()
            && is_table_separator(lines[i + 1].trim(), headers.len())
        {
            let cols = headers.len();
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() {
                let next = lines[i].trim();
                if next.is_empty()
                    || parse_fence_open(next).is_some()
                    || is_rule(next)
                    || parse_heading(next).is_some()
                    || next.starts_with('>')
                    || parse_list_item(lines[i]).is_some()
                {
                    break;
                }
                let Some(mut row) = parse_table_row(next) else {
                    break;
                };
                row.truncate(cols);
                while row.len() < cols {
                    row.push(String::new());
                }
                rows.push(row);
                i += 1;
            }
            blocks.push(MdBlock::Table { headers, rows });
            continue;
        }

        let mut para = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let next = lines[i].trim();
            if next.is_empty()
                || parse_fence_open(next).is_some()
                || is_rule(next)
                || parse_heading(next).is_some()
                || next.starts_with('>')
                || parse_list_item(lines[i]).is_some()
                || (i + 1 < lines.len() && is_table_start(next, lines[i + 1].trim()))
            {
                break;
            }
            para.push(next);
            i += 1;
        }
        blocks.push(MdBlock::Paragraph(para.join("\n")));
    }

    blocks
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize, Option<String>)> {
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    if ch == '`' && rest.contains('`') {
        return None;
    }
    let lang = (!rest.is_empty()).then(|| rest.split_whitespace().next().unwrap_or("").to_owned());
    Some((ch, count, lang))
}

fn is_fence_close(trimmed: &str, ch: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn is_rule(trimmed: &str) -> bool {
    let Some(marker @ ('-' | '*' | '_')) = trimmed.chars().next() else {
        return false;
    };
    let mut count = 0;
    for c in trimmed.chars() {
        if c == marker {
            count += 1;
        } else if !c.is_whitespace() {
            return false;
        }
    }
    count >= 3
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?.strip_prefix(' ')?;
    let cleaned = rest.trim().trim_end_matches('#').trim();
    Some((hashes as u8, cleaned))
}

fn parse_list_item(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        return Some((false, rest.trim()));
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let after = trimmed.get(digits..)?;
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            return Some((true, rest.trim()));
        }
    }
    None
}

pub(super) fn parse_inlines(src: &str) -> Vec<MdSpan> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let bytes = src.as_bytes();
    let mut i = 0;

    let flush = |plain: &mut String, out: &mut Vec<MdSpan>| {
        if !plain.is_empty() {
            out.push(MdSpan::Text(std::mem::take(plain)));
        }
    };

    while i < bytes.len() {
        let rest = &src[i..];
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
            && end > 0
        {
            flush(&mut plain, &mut out);
            out.push(MdSpan::Code(rest[1..1 + end].to_owned()));
            i += end + 2;
            continue;
        }
        if let Some(delim) = ["**", "__"].into_iter().find(|d| rest.starts_with(d))
            && let Some(end) = rest[2..].find(delim)
            && end > 0
        {
            flush(&mut plain, &mut out);
            out.push(MdSpan::Bold(rest[2..2 + end].to_owned()));
            i += end + 4;
            continue;
        }
        if rest.starts_with("~~")
            && let Some(end) = rest[2..].find("~~")
            && end > 0
        {
            flush(&mut plain, &mut out);
            out.push(MdSpan::Strike(rest[2..2 + end].to_owned()));
            i += end + 4;
            continue;
        }
        if rest.starts_with('[')
            && let Some(mid) = rest.find("](")
            && let Some(end) = rest[mid + 2..].find(')')
            && mid > 1
        {
            flush(&mut plain, &mut out);
            out.push(MdSpan::Link {
                label: rest[1..mid].to_owned(),
                url: rest[mid + 2..mid + 2 + end].to_owned(),
            });
            i += mid + 3 + end;
            continue;
        }
        if let Some(ch) = ['*', '_']
            .into_iter()
            .find(|&c| rest.starts_with(c) && !rest[1..].starts_with(c))
            && let Some(end) = rest[1..].find(ch)
            && end > 0
            && !rest[1..1 + end].starts_with(' ')
            && !rest[1..1 + end].ends_with(' ')
        {
            flush(&mut plain, &mut out);
            out.push(MdSpan::Italic(rest[1..1 + end].to_owned()));
            i += end + 2;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut plain, &mut out);
    out
}

fn parse_table_row(trimmed: &str) -> Option<Vec<String>> {
    if !trimmed.contains('|') {
        return None;
    }
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut saw_pipe = false;
    let mut chars = trimmed.chars().peekable();
    let mut leading_pipe = false;

    if chars.peek() == Some(&'|') {
        leading_pipe = true;
        saw_pipe = true;
        chars.next();
    }

    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            current.push('|');
            chars.next();
        } else if ch == '|' {
            saw_pipe = true;
            cells.push(current.trim().to_owned());
            current.clear();
        } else {
            current.push(ch);
        }
    }

    if !saw_pipe {
        return None;
    }

    let trailing = current.trim();
    if !trailing.is_empty() || (!leading_pipe && !cells.is_empty()) {
        if !trailing.is_empty() || !trimmed.ends_with('|') {
            cells.push(trailing.to_owned());
        }
    } else if cells.is_empty() {
        return None;
    }

    Some(cells)
}

fn is_table_separator(trimmed: &str, expected_cols: usize) -> bool {
    let Some(cells) = parse_table_row(trimmed) else {
        return false;
    };
    if cells.len() != expected_cols || cells.is_empty() {
        return false;
    }
    cells.iter().all(|cell| {
        let inner = cell.strip_prefix(':').unwrap_or(cell);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        !inner.is_empty() && inner.chars().all(|c| c == '-')
    })
}

fn is_table_start(header: &str, separator: &str) -> bool {
    parse_table_row(header)
        .is_some_and(|headers| !headers.is_empty() && is_table_separator(separator, headers.len()))
}

pub(super) fn is_safe_web_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.trim().split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !rest.is_empty()
        && !rest.chars().any(|c| c.is_whitespace() || c.is_control())
}
