param(
    [string]$Base = 'origin/master',
    [switch]$Bump
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$manifestPath = Join-Path $repoRoot 'Cargo.toml'
$versionPattern = [regex]@'
(?mx)
^[ \t]*\[workspace\.package\][ \t]*(?:\#[^\r\n]*)?\r?\n
(?:(?![ \t]*\[)[^\n]*\n)*?
^[ \t]*version[ \t]*=[ \t]*"(?<version>[0-9]+\.[0-9]+\.[0-9]+)"
'@

$baseManifest = git -C $repoRoot show "${Base}:Cargo.toml"
if ($LASTEXITCODE -ne 0) {
    throw "Could not read Cargo.toml at $Base. Fetch the target branch and check -Base."
}

$manifest = Get-Content -LiteralPath $manifestPath -Raw
$baseVersion = $versionPattern.Match(($baseManifest -join "`n")).Groups['version']
$currentVersion = $versionPattern.Match($manifest).Groups['version']
if (!$baseVersion.Success -or !$currentVersion.Success) {
    throw 'Expected a major.minor.patch version in [workspace.package] in both Cargo.toml files.'
}

$major, $minor, $patch = $baseVersion.Value.Split('.')
$expected = "$major.$minor.$([bigint]$patch + 1)"

if ($Bump) {
    if ($currentVersion.Value -ne $expected) {
        $manifest = $manifest.Remove($currentVersion.Index, $currentVersion.Length).Insert($currentVersion.Index, $expected)
        Set-Content -LiteralPath $manifestPath -Value $manifest -NoNewline -Encoding utf8NoBOM
    }

    cargo update --workspace --manifest-path $manifestPath
    if ($LASTEXITCODE -ne 0) {
        throw 'Could not update the workspace packages in Cargo.lock.'
    }
} elseif ($currentVersion.Value -ne $expected) {
    throw "Expected workspace version $expected for base $($baseVersion.Value), found $($currentVersion.Value). Run scripts/check-pr-version.ps1 -Base <target branch ref> -Bump locally."
}

Write-Output "Workspace version $expected follows $($baseVersion.Value)."
