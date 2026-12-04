# Drag and drop onto our OWN test window, without the mouse (testhooks build).
# The UI process of the test instance drags the given paths onto its own main
# window through the IDropTarget that winit registered (see src/ui/dndtest.rs),
# so winit, egui and Huck's drop logic run exactly as for a drag from Explorer.
#   -mode staged  one instance without friends (onboarded): the drop is staged
#   -mode friend  B in the tray (auto accept), A pairs with B and shows its window;
#                 once B is A's selected friend, A drops: the files go straight to B
#   -target popup (with -mode friend) A runs in the tray only; once B is its
#                 friend the service "clicks" the tray icon (HUCK_TEST_POPUP), the
#                 popup opens and the drop lands on it. -pick after: dropped files
#                 are staged, then the first friend is clicked; -pick before: the
#                 friend is picked first and the drop sends at once. The popup
#                 then shows "Sent to" and closes; check with dnd-check.py <base> popup
# Paths default to a throwaway file plus a throwaway folder tree (nested, empty
# sub folder, umlauts, one bigger file) under the run folder.
# Prints "<base> <pidA> [<pidB>]" (service PIDs). Check with tools\dnd-check.py,
# then stop the instances by these PIDs only (UI processes are their children).
param([string]$exe, [ValidateSet('staged', 'friend')][string]$mode = 'staged', [string[]]$paths,
      [ValidateSet('main', 'popup')][string]$target = 'main', [ValidateSet('before', 'after')][string]$pick = 'after')
if (-not $exe) {
    $root = Split-Path -Parent $PSScriptRoot
    Push-Location $root
    cargo build --profile testhooks --features testhooks | Out-Host
    $ok = $LASTEXITCODE -eq 0
    Pop-Location
    if (-not $ok) { throw 'cargo build --profile testhooks --features testhooks failed' }
    $exe = Join-Path $root 'target\testhooks\huck.exe'
}
$base = Join-Path $env:TEMP ("huck-dnd-" + (Get-Date -Format yyyyMMddHHmmss))
foreach ($d in 'a\data', 'a\dl', 'b\data', 'b\dl', 'src') { New-Item -ItemType Directory -Force (Join-Path $base $d) | Out-Null }
if (-not $paths) {
    $file = Join-Path $base 'src\Notiz für Finn.txt'
    [IO.File]::WriteAllText($file, "Hallo aus dem DnD-Test`r`n")
    $tree = Join-Path $base 'src\Übungsordner Ä'
    foreach ($d in 'Kapitel 1\Bilder', 'Kapitel 2', 'Leer\Auch leer') { New-Item -ItemType Directory -Force (Join-Path $tree $d) | Out-Null }
    [IO.File]::WriteAllText((Join-Path $tree 'Lies mich.txt'), 'Ordner-Test')
    [IO.File]::WriteAllText((Join-Path $tree 'Kapitel 1\Größen.txt'), 'äöü ß')
    $big = New-Object byte[] (24MB); (New-Object System.Random 7).NextBytes($big)
    [IO.File]::WriteAllBytes((Join-Path $tree 'Kapitel 1\Bilder\groß.bin'), $big)
    [IO.File]::WriteAllText((Join-Path $tree 'Kapitel 2\leer.txt'), '')
    $paths = @($file, $tree)
}
# onboarded, so the window shows the normal app
$settings = '{"display_name":"DnD-Test","allow_requests":true,"autostart":false,"onboarded":true}'
foreach ($d in 'a', 'b') { [IO.File]::WriteAllText((Join-Path $base "$d\data\settings.json"), $settings) }
$env:RUST_BACKTRACE = '1'; $env:HUCK_TRACE = '1'
if ($mode -eq 'friend') {
    $env:HUCK_DATA_DIR = "$base\b\data"
    Start-Process $exe -ArgumentList "--export-code=$base\b-code.txt" -Wait -WindowStyle Hidden
    $code = (Get-Content "$base\b-code.txt" -Raw).Trim()
    $env:HUCK_DOWNLOAD_DIR = "$base\b\dl"; $env:HUCK_AUTO_ACCEPT = '1'
    $pb = Start-Process $exe -ArgumentList '--minimized' -PassThru -RedirectStandardError "$base\b-err.txt" -RedirectStandardOutput "$base\b-out.txt"
    Start-Sleep -Seconds 2
    Remove-Item Env:HUCK_AUTO_ACCEPT
    $env:HUCK_TEST_ADD = $code
    if ($target -eq 'popup') {
        $env:HUCK_TEST_POPUP = '500'; $env:HUCK_TEST_POPUP_WHEN = 'friend'
        $env:HUCK_TEST_DROP_TARGET = 'popup'; $env:HUCK_TEST_POPUP_PICK = $pick; $env:HUCK_TEST_POPUP_NOFOCUS = '1'
    } else {
        $env:HUCK_TEST_DROP_WHEN = 'friend'
    }
}
$env:HUCK_DATA_DIR = "$base\a\data"; $env:HUCK_DOWNLOAD_DIR = "$base\a\dl"
$env:HUCK_TEST_DROP = ($paths -join '|')
# without --minimized: the service opens the window right away; the popup run stays in the tray
$sp = @{ FilePath = $exe; PassThru = $true; RedirectStandardError = "$base\a-err.txt"; RedirectStandardOutput = "$base\a-out.txt" }
if ($target -eq 'popup') { $sp.ArgumentList = '--minimized' }
$pa = Start-Process @sp
foreach ($v in 'HUCK_TEST_ADD', 'HUCK_TEST_DROP', 'HUCK_TEST_DROP_WHEN', 'HUCK_TEST_DROP_TARGET', 'HUCK_TEST_POPUP', 'HUCK_TEST_POPUP_WHEN', 'HUCK_TEST_POPUP_PICK', 'HUCK_TEST_POPUP_NOFOCUS', 'HUCK_TRACE', 'HUCK_DATA_DIR', 'HUCK_DOWNLOAD_DIR') { Remove-Item "Env:$v" -ErrorAction SilentlyContinue }
if ($mode -eq 'friend') { "$base $($pa.Id) $($pb.Id)" } else { "$base $($pa.Id)" }
