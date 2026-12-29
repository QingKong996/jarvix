use std::sync::LazyLock;

use regex::Regex;

use super::parser::{Dialect, Stage};

fn whole_command(pattern: &str) -> Regex {
    Regex::new(&format!(r"(?x)\A[\x20\t]*(?:{pattern})[\x20\t]*\z"))
        .expect("valid shell command allowlist")
}

static UNIX_QUERY: LazyLock<Regex> = LazyLock::new(|| {
    whole_command(
        r#"
        pwd(?:[\x20\t]+-[LP])?
        | ls(?:[\x20\t]+(?:-[aAlh1dFirtSUG]+|--(?:all|almost-all|human-readable|color=never)))*
            (?:[\x20\t]+--)?(?:[\x20\t]+(?:\./?|'\./?'|"\./?"))?
        | whoami|hostname|arch|nproc
        | uname(?:[\x20\t]+-[asnrvmpio]+)*
        | id(?:[\x20\t]+-[ugGnr]+)*
        | date(?:[\x20\t]+-u)?(?:[\x20\t]+\+[A-Za-z0-9%:._-]+)?
        | getconf[\x20\t]+(?:_NPROCESSORS_ONLN|LONG_BIT|PAGESIZE)
        | (?:which(?:[\x20\t]+-a)?|type[\x20\t]+-[pP])
            (?:[\x20\t]+[A-Za-z0-9_][A-Za-z0-9_.+-]*)+
        "#,
    )
});

static UNIX_FILTER: LazyLock<Regex> = LazyLock::new(|| {
    whole_command(
        r"cat | wc(?:[\x20\t]+-[clmw]+)* | (?:head|tail)(?:[\x20\t]+-n[\x20\t]+[0-9]{1,5})?",
    )
});

const CURRENT_DIR: &str = r#"(?:-(?:LiteralPath|Path)[\x20\t]+)?
    (?:\.[\\/]?|'\.[\\/]?'|"\.[\\/]?"|\$PWD)"#;
const CHILD_ITEM_FLAGS: &str =
    r"(?:[\x20\t]+-(?:Force|File|Directory|Hidden|Name|ReadOnly|System))*";
const DATE_FORMAT: &str = r#"(?:[a-z0-9_][a-z0-9_-]*|'[a-z0-9_.:\x20-]+'|"[a-z0-9_.:\x20-]+")"#;

static POWERSHELL_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    whole_command(
        r"(?i-u:
        \$PWD(?:\.(?:Path|ProviderPath))?
        | \$PSVersionTable(?:\.(?:PSVersion(?:\.(?:Major|Minor|Patch|Build))?|PSEdition|OS|Platform|GitCommitId))?
        | \$(?:PSEdition|PSHOME|IsWindows|IsMacOS|IsLinux|IsCoreCLR|Host\.(?:Version|Name))
        )",
    )
});

static POWERSHELL_QUERY: LazyLock<Regex> = LazyLock::new(|| {
    whole_command(&format!(
        r#"(?i-u:
        Get-Location|gl|pwd
        | Get-Host|Get-Culture|Get-UICulture|Get-TimeZone
        | Get-Date(?:[\x20\t]+-AsUTC)?(?:[\x20\t]+-Format[\x20\t]+{DATE_FORMAT})?
        | (?:Get-Alias|gal|(?:Get-Command|gcm)[\x20\t]+-ListImported)
            (?:[\x20\t]+(?:-Name[\x20\t]+)?[a-z0-9_][a-z0-9_.-]*)?
        | (?:Get-Item|gi|Resolve-Path|Convert-Path)[\x20\t]+{CURRENT_DIR}
        | Test-Path[\x20\t]+{CURRENT_DIR}(?:[\x20\t]+-PathType[\x20\t]+(?:Container|Leaf|Any))?
        | (?:Get-ChildItem|gci|ls|dir){CHILD_ITEM_FLAGS}(?:[\x20\t]+{CURRENT_DIR}{CHILD_ITEM_FLAGS})?
        )"#
    ))
});

static POWERSHELL_FILTER: LazyLock<Regex> = LazyLock::new(|| {
    whole_command(
        r"(?i-u:
        Measure-Object
        | (?:Select-Object|select)
            (?:[\x20\t]+-(?:First|Last)[\x20\t]+[0-9]{1,5})?
            (?:[\x20\t]+(?:-Property[\x20\t]+)?(?:Name|FullName|Length))?
        )",
    )
});

pub(super) fn safe_command(program: &str, script: &str) -> bool {
    let Some(shell) = Dialect::from_program(program) else {
        return false;
    };
    let (query, filter) = match shell {
        Dialect::PowerShell { .. } => (&POWERSHELL_QUERY, &POWERSHELL_FILTER),
        Dialect::Unix | Dialect::Fish => (&UNIX_QUERY, &UNIX_FILTER),
    };
    shell.parse(script).is_some_and(|stages| {
        stages.iter().all(|stage| match stage {
            Stage::First(text) => query.is_match(text),
            Stage::PowerShellValue(text) => POWERSHELL_VALUE.is_match(text),
            Stage::Piped(text) => filter.is_match(text),
        })
    })
}
