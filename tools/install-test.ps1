# Real install and uninstall with the testhooks build, into throwaway targets only:
# HUCK_TEST_INSTALL_ROOT (a folder below %TEMP%) redirects the programs folder,
# the Start menu folder, the uninstall entry and the autostart value
# (HKCU\Software\HuckTest\<hash>\...). HUCK_DATA_DIR keeps the test away from the
# real data folder and the real Huck. Never touches Run, Uninstall or the Start menu.
#   1. an "old" portable copy runs as the service on the test data folder
#   2. Huck-Setup.exe (a copy of the build) installs itself (HUCK_TEST_SETUP_AUTO
#      presses Install): the old service ends, the installed copy starts
#   3. shortcut (target, icon, AppUserModelID) and uninstall entry are checked
#   4. Setup again while the installed copy runs: it is replaced and restarted
#   5. the UninstallString from the test entry runs (like "Apps" in the Windows
#      settings), confirms by itself with "also delete my data": everything goes
#   6. HKCU\Software\HuckTest and the run folder are removed again
# Prints PASS/FAIL per step. Only processes started from the run folder are touched.
param([string]$exe)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $exe) {
    Push-Location $root
    cargo build --profile testhooks --features testhooks | Out-Host
    $ok = $LASTEXITCODE -eq 0
    Pop-Location
    if (-not $ok) { throw 'cargo build --profile testhooks --features testhooks failed' }
    $exe = Join-Path $root 'target\testhooks\huck.exe'
}
$base = Join-Path $env:TEMP ("huck-install-e2e-" + (Get-Date -Format yyyyMMddHHmmss))
foreach ($d in 'data', 'dl', 'Downloads', 'old') { New-Item -ItemType Directory -Force (Join-Path $base $d) | Out-Null }
[IO.File]::WriteAllText("$base\data\settings.json", '{"display_name":"Install-Test","allow_requests":true,"autostart":false,"onboarded":true}')
$setup = "$base\Downloads\Huck-Setup.exe"
Copy-Item $exe $setup
Copy-Item $exe "$base\old\huck.exe"
$installed = "$base\Programs\Huck\huck.exe"
$lnk = "$base\StartMenu\Programs\Huck.lnk"
$results = @()
function Check([string]$what, [bool]$ok) { $script:results += [pscustomobject]@{ ok = $ok; what = $what }; Write-Host ("{0}  {1}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $what) }
function Ours { Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($base, [StringComparison]::OrdinalIgnoreCase) } }
function Wait-Until([scriptblock]$cond, [int]$sec = 30) { $t = [Diagnostics.Stopwatch]::StartNew(); while ($t.Elapsed.TotalSeconds -lt $sec) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 250 }; return [bool](& $cond) }

$env:HUCK_TEST_INSTALL_ROOT = $base; $env:HUCK_DATA_DIR = "$base\data"; $env:HUCK_DOWNLOAD_DIR = "$base\dl"; $env:HUCK_TRACE = '1'
try {
    # 1. old portable copy as the running service
    $old = Start-Process "$base\old\huck.exe" -ArgumentList '--minimized' -PassThru -RedirectStandardError "$base\old-err.txt" -RedirectStandardOutput "$base\old-out.txt"
    Start-Sleep -Seconds 3
    Check 'old service runs' (-not $old.HasExited)

    # 2. setup from Downloads
    $env:HUCK_TEST_SETUP_AUTO = '1'
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $s1 = Start-Process $setup -PassThru -RedirectStandardError "$base\setup1-err.txt" -RedirectStandardOutput "$base\setup1-out.txt"
    Remove-Item Env:HUCK_TEST_SETUP_AUTO
    Check 'setup finished' ($s1.WaitForExit(60000))
    Write-Host ("      setup took {0:n1} s (incl. stopping the old service)" -f $sw.Elapsed.TotalSeconds)
    Check 'old service ended' ($old.WaitForExit(5000))
    Check 'exe installed' (Test-Path $installed)
    Check 'installed copy runs as the service' (Wait-Until { @(Ours | Where-Object { $_.ExecutablePath -ieq $installed -and $_.CommandLine -notmatch '--ui' }).Count -eq 1 } 20)
    $svc1 = (Ours | Where-Object { $_.ExecutablePath -ieq $installed -and $_.CommandLine -notmatch '--ui' } | Select-Object -First 1)
    Write-Host "      service: $($svc1.ProcessId) $($svc1.CommandLine)"

    # 3. shortcut and uninstall entry
    $env:HUCK_TEST_SETUP_AUTO = $null
    Start-Process $setup -ArgumentList "--inspect-lnk=$lnk" -Wait -RedirectStandardOutput "$base\lnk.json" -RedirectStandardError "$base\lnk-err.txt"
    $l = Get-Content "$base\lnk.json" -Raw | ConvertFrom-Json
    Write-Host "      lnk: $(Get-Content "$base\lnk.json" -Raw)"
    Check 'shortcut name Huck.lnk' ((Split-Path $lnk -Leaf) -eq 'Huck.lnk' -and (Test-Path $lnk))
    Check 'shortcut target = installed exe' ($l.target -ieq $installed)
    Check 'shortcut icon = installed exe, index 0' ($l.icon -ieq $installed -and $l.icon_index -eq 0)
    Check 'shortcut AppUserModelID RACU.Huck' ($l.aumid -eq 'RACU.Huck')
    $key = Get-ChildItem 'HKCU:\Software\HuckTest' | Select-Object -First 1
    $u = Get-ItemProperty "$($key.PSPath)\Uninstall\Huck"
    Write-Host "      entry: $($u.DisplayName) $($u.DisplayVersion) $($u.Publisher) size $($u.EstimatedSize) KB | $($u.UninstallString)"
    Check 'uninstall entry complete' ($u.DisplayName -eq 'Huck' -and $u.DisplayVersion -and $u.Publisher -eq 'R-ACU' -and $u.InstallLocation -ieq "$base\Programs\Huck" -and $u.DisplayIcon -ieq "$installed,0" -and $u.EstimatedSize -gt 0 -and $u.UninstallString -ieq "`"$installed`" --uninstall")
    Check 'autostart value -> installed exe' (Wait-Until { (Get-ItemProperty "$($key.PSPath)\Run" -ErrorAction SilentlyContinue).Huck -ieq "`"$installed`" --minimized" } 10)

    # 4. setup again while the installed copy runs: replaced and restarted
    $env:HUCK_TEST_SETUP_AUTO = '1'
    $s2 = Start-Process $setup -PassThru -RedirectStandardError "$base\setup2-err.txt" -RedirectStandardOutput "$base\setup2-out.txt"
    Remove-Item Env:HUCK_TEST_SETUP_AUTO
    Check 'second setup finished' ($s2.WaitForExit(60000))
    Check 'installed service was ended' (Wait-Until { -not (Get-Process -Id $svc1.ProcessId -ErrorAction SilentlyContinue) } 10)
    Check 'new installed service runs' (Wait-Until { @(Ours | Where-Object { $_.ExecutablePath -ieq $installed -and $_.CommandLine -notmatch '--ui' -and $_.ProcessId -ne $svc1.ProcessId }).Count -eq 1 } 20)
    $svc2 = (Ours | Where-Object { $_.ExecutablePath -ieq $installed -and $_.CommandLine -notmatch '--ui' } | Select-Object -First 1)
    Start-Sleep -Seconds 2

    # 5. uninstall exactly as "Apps" does: the UninstallString
    $cmd = (Get-ItemProperty "$($key.PSPath)\Uninstall\Huck").UninstallString
    if ($cmd -notmatch '^"([^"]+)"\s+(.*)$') { throw "unexpected UninstallString $cmd" }
    $env:HUCK_TEST_SETUP_AUTO = '1'; $env:HUCK_TEST_UNINSTALL_DATA = '1'
    $un = Start-Process $Matches[1] -ArgumentList $Matches[2] -PassThru -RedirectStandardError "$base\uninstall-err.txt" -RedirectStandardOutput "$base\uninstall-out.txt"
    Remove-Item Env:HUCK_TEST_SETUP_AUTO; Remove-Item Env:HUCK_TEST_UNINSTALL_DATA
    Check 'uninstall finished' ($un.WaitForExit(60000))
    Check 'service and UI ended' (Wait-Until { -not (Get-Process -Id $svc2.ProcessId -ErrorAction SilentlyContinue) -and @(Ours).Count -eq 0 } 15)
    Check 'shortcut removed' (-not (Test-Path $lnk))
    Check 'uninstall entry removed' (-not (Test-Path "$($key.PSPath)\Uninstall\Huck"))
    Check 'autostart value removed' ($null -eq (Get-ItemProperty "$($key.PSPath)\Run" -ErrorAction SilentlyContinue).Huck)
    Check 'running exe deleted itself, folder gone' (Wait-Until { -not (Test-Path "$base\Programs\Huck") } 30)
    Check 'data deleted (asked for)' (-not (Test-Path "$base\data"))
    Check 'downloaded setup kept' (Test-Path $setup)
} finally {
    foreach ($v in 'HUCK_TEST_INSTALL_ROOT', 'HUCK_DATA_DIR', 'HUCK_DOWNLOAD_DIR', 'HUCK_TRACE', 'HUCK_TEST_SETUP_AUTO', 'HUCK_TEST_UNINSTALL_DATA') { Remove-Item "Env:$v" -ErrorAction SilentlyContinue }
    # only processes started from the run folder
    foreach ($p in @(Ours)) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 500
    if (Test-Path 'HKCU:\Software\HuckTest') { Remove-Item 'HKCU:\Software\HuckTest' -Recurse -Force }
    Copy-Item "$base\*.txt" -Destination (New-Item -ItemType Directory -Force "$env:TEMP\huck-install-e2e-logs").FullName -ErrorAction SilentlyContinue
    Remove-Item $base -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host ("cleanup: HuckTest key {0}, run folder {1}" -f $(if (Test-Path 'HKCU:\Software\HuckTest') { 'LEFT' } else { 'gone' }), $(if (Test-Path $base) { 'LEFT' } else { 'gone' }))
}
$failed = @($results | Where-Object { -not $_.ok }).Count
Write-Host ("{0} checks, {1} failed" -f $results.Count, $failed)
