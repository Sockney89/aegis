# From Windows, run the Linux/WSL gate on a clean copy of this repo.
#
#   .\tools\wsl-verify.ps1                    # sync + cargo test + tests/e2e.sh
#   .\tools\wsl-verify.ps1 -Distro Ubuntu     # pick a WSL distro
#
# The copy lands in $HOME/aegis-linux inside WSL (override with WSL_WORK) and
# excludes the Windows-only build output. See DEPENDENCIES.md, "Linux / WSL",
# for the one-time toolchain setup.
param([string]$Distro)

$repo = Split-Path -Parent $PSScriptRoot

if ($repo -notmatch '^[A-Za-z]:\\') {
    throw "wsl-verify: repo path '$repo' is not a drive-letter path; run tools/wsl-verify.sh inside WSL instead"
}
$repoWsl = '/mnt/' + $repo.Substring(0, 1).ToLower() + $repo.Substring(2).Replace('\', '/')

$base = @()
if ($Distro) { $base += @('-d', $Distro) }

& wsl @base -e bash "$repoWsl/tools/wsl-verify.sh"
exit $LASTEXITCODE
