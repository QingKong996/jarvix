use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Parser;

const MAX_PARSE_BYTES: usize = 8 * 1024;

static POWERSHELL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix-u)\A(?:
            (?:(?P<pwsh>pwsh(?:-preview)?)|powershell)(?:\.exe)?
            | (?:Windows\x20)?PowerShell(?:\x20Core)?\x20(?P<major>[567])(?:\.[0-9]+){0,3}
        )\z",
    )
    .expect("valid PowerShell names")
});

static UNIX_SHELL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)\A(?:sh|bash|rbash|dash|zsh|ksh|ksh93|mksh|ash|yash)(?:\.exe)?\z")
        .expect("valid Unix shell names")
});

pub(super) enum Dialect {
    Unix,
    PowerShell { chains: bool },
    Fish,
}

pub(super) enum Stage<'a> {
    First(&'a str),
    PowerShellValue(&'a str),
    Piped(&'a str),
}

impl Dialect {
    pub(super) fn from_program(program: &str) -> Option<Self> {
        let name = program.rsplit(['/', '\\']).next()?;
        if let Some(parts) = POWERSHELL.captures(name) {
            let chains = parts.name("pwsh").is_some()
                || parts.name("major").is_some_and(|v| v.as_str() == "7");
            Some(Self::PowerShell { chains })
        } else if UNIX_SHELL.is_match(name) {
            Some(Self::Unix)
        } else if name.eq_ignore_ascii_case("fish") || name.eq_ignore_ascii_case("fish.exe") {
            Some(Self::Fish)
        } else {
            None
        }
    }

    pub(super) fn parse(self, script: &str) -> Option<Vec<Stage<'_>>> {
        if script.len() > MAX_PARSE_BYTES
            || !script
                .bytes()
                .all(|byte| matches!(byte, b' '..=b'~' | b'\t' | b'\n' | b'\r'))
        {
            return None;
        }
        let language = match self {
            Self::Unix => tree_sitter_bash::LANGUAGE,
            Self::PowerShell { .. } => tree_sitter_powershell::LANGUAGE,
            // Fish has its own grammar. Only match the complete input as a single query.
            Self::Fish => return Some(vec![Stage::First(script)]),
        };
        let mut parser = Parser::new();
        parser.set_language(&language.into()).ok()?;
        let tree = parser.parse(script, None)?;
        let root = tree.root_node();
        if root.has_error() {
            return None;
        }

        let powershell = matches!(self, Self::PowerShell { .. });
        let allow_chains = matches!(self, Self::Unix | Self::PowerShell { chains: true });
        let mut stages = Vec::new();
        let mut pending = vec![root];
        let mut end = 0;
        while let Some(node) = pending.pop() {
            match node.kind() {
                "program" | "pipeline" | "list" | "statement_list" | "pipeline_chain" => {
                    for index in (0..node.named_child_count()).rev() {
                        pending.push(node.named_child(index)?);
                    }
                }
                // PowerShell represents separators as named nodes. Check the full gap below.
                "empty_statement" | "pipeline_chain_tail" if powershell => {}
                "command" | "logical_expression" => {
                    let gap = script
                        .get(end..node.start_byte())?
                        .trim_matches([' ', '\t']);
                    let text = script.get(node.byte_range())?;
                    let piped = match (stages.is_empty(), gap) {
                        (true, "") | (false, ";" | "\n") => false,
                        (false, "\r\n") if powershell => false,
                        (false, "&&" | "||") if allow_chains => false,
                        (false, "|") => true,
                        _ => return None,
                    };
                    stages.push(match (node.kind(), piped) {
                        ("command", false) => Stage::First(text),
                        ("command", true) => Stage::Piped(text),
                        ("logical_expression", false) if powershell => Stage::PowerShellValue(text),
                        _ => return None,
                    });
                    end = node.end_byte();
                }
                _ => return None,
            }
        }
        let suffix = script.get(end..)?.trim_matches([' ', '\t']);
        (!stages.is_empty() && suffix.is_empty()).then_some(stages)
    }
}
