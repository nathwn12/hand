# Manual pre-push check: same static gates as .githooks/pre-push, with timing.
# Run scripts\precheck.ps1 for the fast gates, or -Full to add the serial suite.
[CmdletBinding()]
param(
    [switch]$Full
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

# Cap cargo parallelism at 8 physical-core jobs (matches .cargo/config.toml).
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '8' }

function Invoke-Gate {
    param(
        [Parameter(Mandatory)]
        [string]$Name,
        [Parameter(Mandatory)]
        [string[]]$Command
    )

    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    Write-Host "[precheck] $Name ..."
    $rest = @($Command[1..($Command.Count - 1)])
    & $Command[0] @rest
    $exitCode = $LASTEXITCODE
    $stopwatch.Stop()
    $seconds = [math]::Round($stopwatch.Elapsed.TotalSeconds, 1)

    if ($exitCode -ne 0) {
        Write-Host "[precheck] $Name failed (${seconds}s); exit $exitCode"
        exit $exitCode
    }
    Write-Host "[precheck] $Name ok (${seconds}s)"
}

Invoke-Gate -Name 'fmt' -Command @('cargo', 'fmt', '--all', '--check')
Invoke-Gate -Name 'clippy' -Command @('cargo', 'clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
Invoke-Gate -Name 'docs-check' -Command @('node', 'docs-check.mjs', '--strict')

if ($Full) {
    Invoke-Gate -Name 'desktop-engine tests (serial)' -Command @('cargo', 'test', '--locked', '-p', 'desktop-engine', '--lib', '--', '--test-threads=1')
}

Write-Host '[precheck] all gates passed'
exit 0
