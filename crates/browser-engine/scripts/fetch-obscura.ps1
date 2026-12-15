<#
.SYNOPSIS
  VerifyOnly verifier for the pinned Obscura v0.2.7 archive (this slice).
  Verifies the quarantined zip and every entry against obscura-manifest.json.
  Downloads nothing, extracts nothing, executes nothing.
#>
param(
  [string]$ArchivePath = '',
  [switch]$VerifyOnly
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$PinnedVersion = '0.2.7'
$AssetName = 'obscura-x86_64-windows.zip'
$AssetUrl = 'https://github.com/h4ckf0r0day/obscura/releases/download/v0.2.7/obscura-x86_64-windows.zip'
$ExpectedZipSha256 = 'be983b663552e11faf8c1e07696578bad622dbeb48afb9f59036032ca8e97fb3'
$ExpectedZipSize = 72427564
$AssetApiUrl = 'https://api.github.com/repos/h4ckf0r0day/obscura/releases/assets/745456995'
$ReleaseApiUrl = 'https://api.github.com/repos/h4ckf0r0day/obscura/releases/tags/v0.2.7'

function Fail([string]$Reason) {
  Write-Host ("scripts\fetch-obscura.ps1: {0}; wrote nothing." -f $Reason)
  exit 1
}

if (-not $VerifyOnly) {
  Fail 'verifier-only slice: pass -VerifyOnly (no download, extract, or execute path exists in this slice)'
}

$ManifestPath = Join-Path $PSScriptRoot 'obscura-manifest.json'
if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
  Fail ("manifest missing: {0}" -f $ManifestPath)
}
try {
  $Manifest = Get-Content -LiteralPath $ManifestPath -Raw | ConvertFrom-Json -ErrorAction Stop
} catch {
  Fail ("manifest unparseable: {0}: {1}" -f $ManifestPath, $_.Exception.Message)
}

if ($Manifest.browser.version -ne $PinnedVersion -or $Manifest.browser.project -ne 'Obscura' -or
    $Manifest.asset.name -ne $AssetName -or $Manifest.asset.url -ne $AssetUrl -or
    ([string]$Manifest.asset.sha256).ToLowerInvariant() -ne $ExpectedZipSha256 -or
    [long]$Manifest.asset.size -ne [long]$ExpectedZipSize -or
    ([string]$Manifest.authenticatedBy.sha256).ToLowerInvariant() -ne $ExpectedZipSha256 -or
    $Manifest.authenticatedBy.urls -notcontains $AssetApiUrl -or
    $Manifest.authenticatedBy.urls -notcontains $ReleaseApiUrl) {
  Fail 'manifest drift: browser/asset/authenticatedBy do not match the pin constants in this script; update both in lockstep'
}

if ($Manifest.defaults.allowFileAccess -ne $true -or $Manifest.defaults.allowPrivateNetwork -ne $true) {
  Fail 'defaults drift: allowFileAccess and allowPrivateNetwork must both be true (Batch 1 unlock: owned launches pass both flags behind the proven loopback bind; runtime re-lock is launch arg/env, not a pin change)'
}
if ($Manifest.defaults.fileAccess -ne 'enabled') {
  Fail 'defaults drift: fileAccess must be enabled'
}

if ([string]::IsNullOrWhiteSpace($ArchivePath)) {
  $RepoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\..'))
  $ArchivePath = Join-Path $RepoRoot '.build\obscura-quarantine\v0.2.7\obscura-x86_64-windows.zip'
}
$ArchivePath = [System.IO.Path]::GetFullPath($ArchivePath)
if (-not (Test-Path -LiteralPath $ArchivePath -PathType Leaf)) {
  Fail ("archive missing: {0}" -f $ArchivePath)
}
$ArchiveItem = Get-Item -LiteralPath $ArchivePath
if ([long]$ArchiveItem.Length -ne [long]$Manifest.asset.size -or [long]$ArchiveItem.Length -ne [long]$ExpectedZipSize) {
  Fail ("archive size mismatch: got {0}, want {1}" -f $ArchiveItem.Length, $Manifest.asset.size)
}
$ActualZipSha256 = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
if ($ActualZipSha256 -ne ([string]$Manifest.asset.sha256).ToLowerInvariant() -or
    $ActualZipSha256 -ne ([string]$Manifest.authenticatedBy.sha256).ToLowerInvariant() -or
    $ActualZipSha256 -ne $ExpectedZipSha256) {
  Fail ("archive sha256 mismatch: got {0}, want {1}" -f $ActualZipSha256, $ExpectedZipSha256)
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$Zip = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
try {
  $Seen = @{}
  $ActualFiles = @()
  $TotalSize = [long]0
  foreach ($Entry in $Zip.Entries) {
    $Name = $Entry.FullName
    $Norm = $Name.Replace('\', '/')
    $Segments = $Norm.Split('/')
    if ($Name.StartsWith('/') -or $Name.StartsWith('\') -or $Name -match '^[A-Za-z]:') {
      Fail ("unsafe entry (absolute/drive): {0}" -f $Name)
    }
    if ($Segments -contains '..') {
      Fail ("unsafe entry (traversal): {0}" -f $Name)
    }
    if ($Seen.ContainsKey($Name)) {
      Fail ("unsafe entry (duplicate): {0}" -f $Name)
    }
    $Seen[$Name] = $true
    $UnixMode = ([int64]$Entry.ExternalAttributes -shr 16) -band 0xFFFF
    $FileType = $UnixMode -band 0xF000
    if ($FileType -eq 0xA000) {
      Fail ("unsafe entry (symlink): {0}" -f $Name)
    }
    if ($FileType -ne 0 -and $FileType -ne 0x8000 -and $FileType -ne 0x4000) {
      Fail ("unsafe entry (special file type {0}): {1}" -f $FileType, $Name)
    }
    if ($Norm.EndsWith('/')) { continue }
    $Stream = $Entry.Open()
    try {
      $Sha = [System.Security.Cryptography.SHA256]::Create()
      try { $EntrySha256 = ([System.BitConverter]::ToString($Sha.ComputeHash($Stream))).Replace('-', '').ToLowerInvariant() }
      finally { $Sha.Dispose() }
    } finally { $Stream.Dispose() }
    $ActualFiles += [pscustomobject]@{ name = $Name; sha256 = $EntrySha256; size = [long]$Entry.Length }
    $TotalSize += [long]$Entry.Length
  }
  $ManifestFiles = @($Manifest.files | ForEach-Object { [pscustomobject]@{ name = [string]$_.name; sha256 = ([string]$_.sha256).ToLowerInvariant(); size = [long]$_.size } } | Sort-Object name)
  $ActualSorted = @($ActualFiles | Sort-Object name)
  if ($ActualSorted.Count -ne $ManifestFiles.Count -or [long]$Manifest.entryCount -ne $ActualSorted.Count) {
    Fail ("entry set mismatch: archive has {0} files, manifest lists {1}" -f $ActualSorted.Count, $ManifestFiles.Count)
  }
  if ([long]$Manifest.totalSize -ne $TotalSize) {
    Fail ("total size mismatch: archive {0}, manifest {1}" -f $TotalSize, $Manifest.totalSize)
  }
  for ($i = 0; $i -lt $ActualSorted.Count; $i++) {
    if ($ActualSorted[$i].name -ne $ManifestFiles[$i].name -or
        $ActualSorted[$i].sha256 -ne $ManifestFiles[$i].sha256 -or
        $ActualSorted[$i].size -ne $ManifestFiles[$i].size) {
      Fail ("entry mismatch: archive {0} ({1}, {2}), manifest {3} ({4}, {5})" -f $ActualSorted[$i].name, $ActualSorted[$i].sha256, $ActualSorted[$i].size, $ManifestFiles[$i].name, $ManifestFiles[$i].sha256, $ManifestFiles[$i].size)
    }
  }
} finally {
  $Zip.Dispose()
}

Write-Host ("obscura v{0} verified: {1} sha256={2} size={3} entries={4}" -f $PinnedVersion, $AssetName, $ActualZipSha256, $ExpectedZipSize, $Manifest.entryCount)
exit 0
