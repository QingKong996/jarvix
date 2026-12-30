use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    CodeBlock {
        lang: Option<String>,
        code: Arc<str>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Quote(Vec<MdBlock>),
    List(Vec<ListItem>),
    Rule,
    Paragraph(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListItem {
    pub depth: usize,
    pub number: Option<usize>,
    pub text: String,
    pub marker_digits: u32,
    pub column: usize,
    pub parent: Option<usize>,
}

impl ListItem {
    fn new(items: &[Self], line: &str, mut number: Option<usize>, text: &str) -> Self {
        let column = line
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        let mut parent = items.len().checked_sub(1);
        while let Some(index) = parent {
            let previous = &items[index];
            if previous.column < column {
                break;
            }
            parent = previous.parent;
            if previous.column == column {
                if let (Some(last), Some(_)) = (previous.number, number) {
                    number = Some(last.saturating_add(1));
                }
                break;
            }
        }
        let digits = number.and_then(usize::checked_ilog10).unwrap_or(0) + 1;
        Self {
            depth: parent.map_or(0, |i| items[i].depth + 1),
            number,
            text: text.to_owned(),
            marker_digits: digits.max(items.last().map_or(2, |item| item.marker_digits)),
            column,
            parent,
        }
    }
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
    let mut blocks = Vec::new();
    parse_into(src, depth, &mut blocks, &mut Boundary::default());
    blocks
}

#[derive(Default)]
pub(super) struct Boundary {
    pub(super) bytes: usize,
    blocks: usize,
    rows: Option<usize>,
    last_item_len: usize,
}

impl Boundary {
    fn before(src: &str, line: &str, blocks: usize) -> Self {
        Self {
            bytes: line.as_ptr() as usize - src.as_ptr() as usize,
            blocks,
            ..Self::default()
        }
    }

    fn restore(&self, blocks: &mut Vec<MdBlock>) {
        blocks.truncate(self.blocks);
        let Some(count) = self.rows else { return };
        match blocks.last_mut() {
            Some(MdBlock::Table { rows, .. }) => rows.truncate(count),
            Some(MdBlock::List(items)) => {
                items.truncate(count);
                // An unfinished indented line may have extended the last complete item.
                items.last_mut().unwrap().text.truncate(self.last_item_len);
            }
            _ => unreachable!(),
        }
    }

    fn append_row(&mut self, block: &mut MdBlock, line: &str) -> bool {
        match block {
            MdBlock::List(items) => {
                self.rows = Some(items.len());
                self.last_item_len = items.last().unwrap().text.len();
                let trimmed = line.trim();
                if trimmed.is_empty() || is_rule(trimmed) {
                    return false;
                }
                if let Some((number, text)) = parse_list_item(line) {
                    items.push(ListItem::new(items, line, number, text));
                } else if line.starts_with("  ") || line.starts_with('\t') {
                    let last = items.last_mut().unwrap();
                    last.text.push(' ');
                    last.text.push_str(trimmed);
                } else {
                    return false;
                }
            }
            MdBlock::Table { headers, rows } => {
                self.rows = Some(rows.len());
                if starts_block(line) {
                    return false;
                }
                let Some(mut row) = parse_table_row(line.trim()) else {
                    return false;
                };
                row.resize_with(headers.len(), String::new);
                rows.push(row);
            }
            _ => unreachable!(),
        }
        true
    }
}

pub(super) fn parse_into(
    src: &str,
    depth: usize,
    blocks: &mut Vec<MdBlock>,
    stable: &mut Boundary,
) {
    if depth >= 32 {
        blocks.push(MdBlock::Paragraph(src.to_owned()));
        return;
    }
    stable.restore(blocks);
    let mut in_rows = stable.rows.is_some();
    let mut lines = src[stable.bytes..].lines().peekable();
    while let Some(line) = lines.next() {
        if in_rows {
            *stable = Boundary::before(src, line, blocks.len());
            if stable.append_row(blocks.last_mut().unwrap(), line) {
                continue;
            }
            in_rows = false;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(&next) = lines.peek() {
                *stable = Boundary::before(src, next, blocks.len());
            }
            continue;
        }
        if let Some((ch, len, lang)) = parse_fence_open(trimmed) {
            let code = lines
                .by_ref()
                .take_while(|line| !is_fence_close(line.trim(), ch, len))
                .collect::<Vec<_>>()
                .join("\n");
            blocks.push(MdBlock::CodeBlock {
                lang,
                code: code.into(),
            });
        } else if is_rule(trimmed) {
            blocks.push(MdBlock::Rule);
        } else if let Some((level, text)) = parse_heading(trimmed) {
            blocks.push(MdBlock::Heading {
                level,
                text: text.to_owned(),
            });
        } else if trimmed.starts_with('>') {
            let mut quoted = vec![quote_body(trimmed)];
            while let Some(next) = lines.next_if(|next| next.trim_start().starts_with('>')) {
                quoted.push(quote_body(next.trim()));
            }
            blocks.push(MdBlock::Quote(parse_nested_blocks(
                &quoted.join("\n"),
                depth + 1,
            )));
        } else if let Some((number, text)) = parse_list_item(line) {
            blocks.push(MdBlock::List(vec![ListItem::new(&[], line, number, text)]));
            in_rows = true;
        } else if let Some(headers) = parse_table_row(trimmed)
            && lines
                .next_if(|sep| is_table_separator(sep.trim(), headers.len()))
                .is_some()
        {
            blocks.push(MdBlock::Table {
                headers,
                rows: Vec::new(),
            });
            in_rows = true;
        } else {
            let mut para = vec![trimmed];
            while let Some(&next) = lines.peek() {
                if starts_block(next)
                    || (next.contains('|')
                        && lines
                            .clone()
                            .nth(1)
                            .is_some_and(|sep| is_table_start(next.trim(), sep.trim())))
                {
                    break;
                }
                para.push(next.trim());
                lines.next();
            }
            blocks.push(MdBlock::Paragraph(para.join("\n")));
        }
    }
}

fn quote_body(line: &str) -> &str {
    let body = line.strip_prefix('>').unwrap();
    body.strip_prefix(' ').unwrap_or(body)
}

fn starts_block(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty()
        || parse_fence_open(trimmed).is_some()
        || is_rule(trimmed)
        || parse_heading(trimmed).is_some()
        || trimmed.starts_with('>')
        || parse_list_item(line).is_some()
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

fn parse_list_item(line: &str) -> Option<(Option<usize>, &str)> {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        return Some((None, rest.trim()));
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        let after = trimmed.get(digits..)?;
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            return Some((Some(trimmed[..digits].parse().ok()?), rest.trim()));
        }
    }
    None
}

pub(super) fn parse_inlines(src: &str) -> Vec<MdSpan> {
    // Bracketed logs can contain thousands of '[' with no complete link ahead.
    let last_link = src
        .rsplit_once(')')
        .and_then(|(prefix, _)| prefix.rfind("]("))
        .unwrap_or(0);
    let mut out = Vec::new();
    let mut plain_start = 0;
    for (index, byte) in src.bytes().enumerate() {
        if index < plain_start || !matches!(byte, b'`' | b'~' | b'*' | b'_' | b'[') {
            continue;
        }
        if byte == b'[' && index >= last_link {
            continue;
        }
        let Some((span, rest)) = inline_span(&src[index..], char::from(byte)) else {
            continue;
        };
        if index > plain_start {
            out.push(MdSpan::Text(src[plain_start..index].to_owned()));
        }
        out.push(span);
        plain_start = src.len() - rest.len();
    }
    if plain_start < src.len() {
        out.push(MdSpan::Text(src[plain_start..].to_owned()));
    }
    out
}

fn inline_span(src: &str, ch: char) -> Option<(MdSpan, &str)> {
    if ch == '[' {
        let (label, link) = src.strip_prefix('[')?.split_once("](")?;
        if label.is_empty() {
            return None;
        }
        let (url, rest) = link.split_once(')')?;
        return Some((
            MdSpan::Link {
                label: label.into(),
                url: url.into(),
            },
            rest,
        ));
    }

    let (delim, wrap): (&str, fn(String) -> MdSpan) = match ch {
        '`' => ("`", MdSpan::Code),
        '~' => ("~~", MdSpan::Strike),
        '*' if src.starts_with("**") => ("**", MdSpan::Bold),
        '_' if src.starts_with("__") => ("__", MdSpan::Bold),
        '*' => ("*", MdSpan::Italic),
        '_' => ("_", MdSpan::Italic),
        _ => return None,
    };
    let (body, rest) = src.strip_prefix(delim)?.split_once(delim)?;
    if body.is_empty()
        || (matches!(delim, "*" | "_") && (body.starts_with(' ') || body.ends_with(' ')))
    {
        return None;
    }
    Some((wrap(body.to_owned()), rest))
}

fn parse_table_row(trimmed: &str) -> Option<Vec<String>> {
    if !trimmed.contains('|') {
        return None;
    }
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut saw_pipe = false;
    let mut chars = trimmed.chars().peekable();
    if chars.peek() == Some(&'|') {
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
    if !trailing.is_empty() {
        cells.push(trailing.to_owned());
    }
    (!cells.is_empty()).then_some(cells)
}

fn is_table_separator(trimmed: &str, expected_cols: usize) -> bool {
    let Some(cells) = parse_table_row(trimmed) else {
        return false;
    };
    if cells.len() != expected_cols {
        return false;
    }
    cells.iter().all(|cell| {
        let inner = cell.strip_prefix(':').unwrap_or(cell);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        !inner.is_empty() && inner.chars().all(|c| c == '-')
    })
}

fn is_table_start(header: &str, separator: &str) -> bool {
    parse_table_row(header).is_some_and(|headers| is_table_separator(separator, headers.len()))
}

pub(super) fn is_safe_web_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.trim().split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !rest.is_empty()
        && !rest.chars().any(|c| c.is_whitespace() || c.is_control())
}
