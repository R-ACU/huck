# Two real instances in throwaway %TEMP% folders: B hidden in the tray with
# HUCK_AUTO_ACCEPT, A pairs via HUCK_TEST_ADD and sends one file. Both start as
# services only (--minimized); B's service starts its UI process for the
# notification. HUCK_TRACE=1 writes timing lines to b-err.txt / a-err.txt.
#   -mode friend    B accepts the friend request, A sends a random file (no scan: friends are trusted)
#   -mode stranger  B never accepts the request, A sends a random file (Defender scans it)
#   -mode eicar     like stranger, but A sends the EICAR test string from memory (Defender must flag it)
# Prints "<base> <pidA> <pidB>" (service PIDs). Stop both afterwards by these PIDs
# only; a UI process still running is their child (ParentProcessId).
# The test backdoors only exist with the `testhooks` feature: without -exe this
# builds the testhooks profile (target\testhooks\huck.exe, never target\release).
param([string]$exe, [int]$mb = 60, [ValidateSet('friend', 'stranger', 'eicar')][string]$mode = 'friend')
if (-not $exe) {
    $root = Split-Path -Parent $PSScriptRoot
    Push-Location $root
    cargo build --profile testhooks --features testhooks | Out-Host
    $ok = $LASTEXITCODE -eq 0
    Pop-Location
    if (-not $ok) { throw 'cargo build --profile testhooks --features testhooks failed' }
    $exe = Join-Path $root 'target\testhooks\huck.exe'
}
$base = Join-Path $env:TEMP ("huck-live-" + (Get-Date -Format yyyyMMddHHmmss))
foreach ($d in 'a\data','a\dl','b\data','b\dl','src') { New-Item -ItemType Directory -Force (Join-Path $base $d) | Out-Null }
if ($mode -eq 'eicar') {
    # no file on disk: A sends the test string from memory under this name
    $src = Join-Path $base "src\eicar.com"
} else {
    $src = Join-Path $base "src\Testvideo $($mb)MB.bin"
    $bytes = New-Object byte[] ($mb * 1MB); (New-Object System.Random).NextBytes($bytes); [IO.File]::WriteAllBytes($src, $bytes)
}
$env:HUCK_DATA_DIR = "$base\b\data"; $env:RUST_BACKTRACE = '1'; $env:HUCK_TRACE = '1'
Start-Process $exe -ArgumentList "--export-code=$base\b-code.txt" -Wait -WindowStyle Hidden
$code = (Get-Content "$base\b-code.txt" -Raw).Trim()
$env:HUCK_DOWNLOAD_DIR = "$base\b\dl"; $env:HUCK_AUTO_ACCEPT = $(if ($mode -eq 'friend') { '1' } else { 'offers' })
$pb = Start-Process $exe -ArgumentList '--minimized' -PassThru -RedirectStandardError "$base\b-err.txt" -RedirectStandardOutput "$base\b-out.txt"
Start-Sleep -Seconds 2
Remove-Item Env:HUCK_AUTO_ACCEPT
$env:HUCK_DATA_DIR = "$base\a\data"; $env:HUCK_DOWNLOAD_DIR = "$base\a\dl"; $env:HUCK_TEST_ADD = $code; $env:HUCK_TEST_SEND = $src
if ($mode -ne 'friend') { $env:HUCK_TEST_STRANGER = '1' }
if ($mode -eq 'eicar') { $env:HUCK_TEST_EICAR = '1' }
$pa = Start-Process $exe -ArgumentList '--minimized' -PassThru -RedirectStandardError "$base\a-err.txt" -RedirectStandardOutput "$base\a-out.txt"
foreach ($v in 'HUCK_TEST_ADD', 'HUCK_TEST_SEND', 'HUCK_TEST_STRANGER', 'HUCK_TEST_EICAR', 'HUCK_TRACE') { Remove-Item "Env:$v" -ErrorAction SilentlyContinue }
"$base $($pa.Id) $($pb.Id)"
