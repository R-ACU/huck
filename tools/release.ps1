# Prepare (and only with -Publish: publish) a signed GitHub release.
#   .\tools\release.ps1 -Version 0.2.0                      build, sign, write target\dist\v0.2.0\, print the gh command
#   .\tools\release.ps1 -Version 0.2.0 -Notes notes.md      use these release notes (English)
#   .\tools\release.ps1 -Version 0.2.0 -Notes notes.md -Publish   also run `gh release create`
# Steps: set the version in Cargo.toml, `cargo build --release` (no testhooks),
# refuse an exe that contains test backdoors, sign it with the private key from
# %USERPROFILE%\.toss-signing (huck-sign), verify the signature against brand.rs,
# copy exe + .sig under the asset name from brand.rs (what installed apps update
# from) and the same exe once more as the setup asset (what people download:
# started from Downloads it installs itself), draft notes.
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Notes,
    [switch]$Publish
)
# 'Continue': cargo and gh write progress to stderr, which Windows PowerShell
# would turn into terminating errors; every step checks its result instead.
$ErrorActionPreference = 'Continue'
$PSDefaultParameterValues = @{ '*:ErrorAction' = 'Stop' }  # script-local copy, the caller's session stays untouched
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') { throw "Version must look like 1.2.3 (got '$Version')" }

# --- names from brand.rs (single source)
$brand = Get-Content src\brand.rs -Raw
function Get-BrandConst([string]$name) {
    $m = [regex]::Match($brand, "pub const $name`: &str = `"([^`"]*)`"")
    if (-not $m.Success) { throw "$name not found in src\brand.rs" }
    $m.Groups[1].Value
}
$owner = Get-BrandConst 'UPDATE_OWNER'
$repo = Get-BrandConst 'UPDATE_REPO'
$asset = Get-BrandConst 'UPDATE_ASSET'
$setupAsset = Get-BrandConst 'SETUP_ASSET'
$app = Get-BrandConst 'APP_NAME'
if ((Get-BrandConst 'UPDATE_PUBLIC_KEY') -match '^0+$') { throw 'UPDATE_PUBLIC_KEY in brand.rs is not set' }

# --- 1. version in Cargo.toml (first `version =` line is the package)
$cargo = Get-Content Cargo.toml -Raw
$new = [regex]::Replace($cargo, '(?m)^version = "[^"]*"', "version = `"$Version`"", 1)
if ($new -ne $cargo) { [IO.File]::WriteAllText((Join-Path $root 'Cargo.toml'), $new) }
Write-Host "Cargo.toml: version $Version"

# --- 2. clean release build (never with --features testhooks)
cargo build --release 2>&1 | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
$exe = Join-Path $root 'target\release\huck.exe'
$sign = Join-Path $root 'target\release\huck-sign.exe'

# --- 3. no test backdoors in what we ship
$bytes = [IO.File]::ReadAllBytes($exe)
$text = [Text.Encoding]::ASCII.GetString($bytes)
foreach ($needle in 'HUCK_AUTO_ACCEPT', 'HUCK_TEST_', 'export-code', 'HUCK_UPDATE_BASE') {
    if ($text.Contains($needle)) { throw "release exe contains test hook '$needle'; was it built with --features testhooks?" }
}
Write-Host 'exe contains no test hooks'

# --- 4. sign and verify (private key stays in %USERPROFILE%\.toss-signing)
& $sign sign $exe $Version
if ($LASTEXITCODE -ne 0) { throw 'signing failed' }
& $sign verify $exe $Version
if ($LASTEXITCODE -ne 0) { throw 'signature check failed' }

# --- 5. release folder with the asset names installed apps look for
$dist = Join-Path $root "target\dist\v$Version"
New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item $exe (Join-Path $dist $asset) -Force
Copy-Item "$exe.sig" (Join-Path $dist "$asset.sig") -Force
# same bytes under the name people download (Huck-Setup.exe); updates keep using huck.exe + .sig
Copy-Item $exe (Join-Path $dist $setupAsset) -Force
$info = (Get-Item $exe).VersionInfo
if ($info.FileDescription -ne $app -or $info.ProductVersion -ne $Version) { throw "version resource says '$($info.FileDescription)' $($info.ProductVersion), expected '$app' $Version" }

# --- 6. release notes (English). Without -Notes a draft is written to fill in.
$notesFile = Join-Path $dist 'notes.md'
if ($Notes) {
    Copy-Item $Notes $notesFile -Force
} elseif (-not (Test-Path $notesFile)) {
    $draft = @"
## What's new
- TODO

## Fixes
- TODO

Every update is signed; $app checks the signature before it installs anything.
"@
    [IO.File]::WriteAllText($notesFile, $draft)
}
$hash = (Get-FileHash (Join-Path $dist $asset) -Algorithm SHA256).Hash.ToLower()
Write-Host ""
Write-Host "release folder: $dist"
Write-Host "  $asset  sha256 $hash"
Write-Host "  $asset.sig"
Write-Host "  $setupAsset  (same bytes as $asset)"
Write-Host "  notes.md"
$cmd = "gh release create v$Version `"$dist\$setupAsset`" `"$dist\$asset`" `"$dist\$asset.sig`" --repo $owner/$repo --title `"$app $Version`" --notes-file `"$notesFile`""
if (-not $Publish) {
    Write-Host ""
    Write-Host 'Not published. Check notes.md, then run this script again with -Publish, or:'
    Write-Host "  $cmd"
    return
}
if ((Get-Content $notesFile -Raw) -match 'TODO') { throw "notes.md still contains TODO: $notesFile" }
if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw 'gh (GitHub CLI) not found' }
gh release create "v$Version" (Join-Path $dist $setupAsset) (Join-Path $dist $asset) (Join-Path $dist "$asset.sig") --repo "$owner/$repo" --title "$app $Version" --notes-file $notesFile
if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' }
Write-Host "published v$Version to $owner/$repo"
