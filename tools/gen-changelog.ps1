# gen-changelog.ps1 - generate a changelog entry from git log since last tag.
param([string]$Base = "", [string]$Out = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not $Base) { $Base = (git describe --tags --abbrev=0 2>$null) }
    if (-not $Base) { $Base = "HEAD~20" }
    $log = git log "$Base..HEAD" --pretty=format:"%s" 2>$null
    $groups = @{ feat=@(); fix=@(); docs=@(); chore=@(); other=@() }
    foreach ($line in $log) {
        if ($line -match '^feat') { $groups.feat += $line }
        elseif ($line -match '^fix') { $groups.fix += $line }
        elseif ($line -match '^docs') { $groups.docs += $line }
        elseif ($line -match '^chore') { $groups.chore += $line }
        else { $groups.other += $line }
    }
    $sb = New-Object System.Text.StringBuilder
    foreach ($k in @("feat","fix","docs","chore","other")) {
        if ($groups[$k].Count -gt 0) {
            [void]$sb.AppendLine("### $k")
            foreach ($l in $groups[$k]) { [void]$sb.AppendLine("- $l") }
            [void]$sb.AppendLine("")
        }
    }
    $text = $sb.ToString()
    if ($Out) { [IO.File]::WriteAllText($Out, $text, [Text.UTF8Encoding]::new($false)) }
    else { Write-Output $text }
} finally { Pop-Location }
exit 0