$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$cargoBin = Join-Path $HOME '.cargo\bin'
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }
$winlibsBin = Join-Path $HOME '.winlibs\mingw64\bin'
if (Test-Path $winlibsBin) { $env:PATH = "$winlibsBin;$env:PATH" }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH. Install Rust from https://rustup.rs (stable toolchain).'
}

$script:Checks = 0
function Assert-True([bool]$Condition, [string]$Message) {
    $script:Checks++
    if (-not $Condition) { throw "Verification failed: $Message" }
}

function Assert-Contains([string]$Path, [string]$Needle, [string]$Label) {
    $full = Join-Path $root $Path
    Assert-True (Test-Path $full) "missing file $Path"
    $text = Get-Content $full -Raw
    Assert-True ($text.Contains($Needle)) "$Label ($Path) must contain '$Needle'"
}

# ---------------------------------------------------------------------------
# 1. Rust unit tests (pure protocol, settings, drivers, audio, devices)
# ---------------------------------------------------------------------------
Push-Location $root
try {
    cargo test --workspace --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo test failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

# ---------------------------------------------------------------------------
# 2. Version consistency
# ---------------------------------------------------------------------------
$cargoToml = Get-Content (Join-Path $root 'Cargo.toml') -Raw
$versionMatch = [regex]::Match($cargoToml, '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
Assert-True $versionMatch.Success 'Cargo.toml must declare [workspace.package] version'
$version = $versionMatch.Groups[1].Value

$appManifest = Get-Content (Join-Path $root 'crates\honor-app\Cargo.toml') -Raw
Assert-True (-not ($appManifest -match '(?m)^\s*tauri\s*=')) 'honor-app must not depend on Tauri/WebView2'
Assert-True (-not (Test-Path (Join-Path $root 'crates\honor-app\tauri.conf.json'))) 'tauri.conf.json must stay removed'

$notes = Get-Content (Join-Path $root 'RELEASE_NOTES.md')
$firstSection = $notes | Where-Object { $_.StartsWith('## ') } | Select-Object -First 1
Assert-True ($null -ne $firstSection -and $firstSection.Contains($version)) "RELEASE_NOTES.md first section must name $version"

# ---------------------------------------------------------------------------
# 3. Native panel assets and self-contained UI
# ---------------------------------------------------------------------------
$requiredNative = @(
    'crates\honor-app\src\native\mod.rs',
    'crates\honor-app\src\native\gfx.rs',
    'crates\honor-app\src\native\theme.rs',
    'crates\honor-app\src\native\widgets.rs',
    'crates\honor-app\src\native\i18n.rs',
    'crates\honor-app\src\native\pages\mod.rs',
    'crates\honor-app\src\native\pages\overview.rs',
    'crates\honor-app\src\native\pages\power.rs',
    'crates\honor-app\src\native\pages\keyboard.rs',
    'crates\honor-app\src\native\pages\display.rs',
    'crates\honor-app\src\native\pages\audio.rs',
    'crates\honor-app\src\native\pages\services.rs',
    'crates\honor-app\src\native\pages\settings.rs',
    'crates\honor-app\src\native\pages\drivers.rs',
    'crates\honor-app\src\notifications.rs',
    'crates\honor-app\src\tray.rs',
    'crates\honor-app\src\background.rs',
    'crates\honor-app\src\events.rs',
    'crates\honor-app\src\uninstall.rs',
    'crates\honor-devices\src\color.rs',
    'crates\honor-devices\src\eyecare.rs',
    'crates\honor-platform\src\wmi_events.rs'
)
foreach ($file in $requiredNative) {
    Assert-True (Test-Path (Join-Path $root $file)) "missing native UI/backend asset $file"
}
Assert-Contains 'crates\honor-app\src\native\i18n.rs' 'Honor Control' 'visible product name'
Assert-Contains 'crates\honor-app\src\native\mod.rs' 'w!("Honor Control")' 'native window title'
Assert-Contains 'crates\honor-app\src\notifications.rs' 'w!("Honor Control")' 'native notification title'
Assert-True (-not (Test-Path (Join-Path $root 'ui'))) 'static WebView UI must stay removed'
$nativeFiles = Get-ChildItem (Join-Path $root 'crates\honor-app\src\native') -Recurse -File
$nativeUrls = $nativeFiles | Select-String -Pattern 'https?://' -SimpleMatch:$false
Assert-True ($null -eq $nativeUrls -or @($nativeUrls).Count -eq 0) 'native UI must not load external URLs or CDN assets'
foreach ($page in @('overview', 'power', 'keyboard', 'display', 'audio', 'services', 'settings', 'drivers')) {
    Assert-Contains 'crates\honor-app\src\native\pages\mod.rs' "`"$page`"" "native page $page"
    Assert-Contains 'crates\honor-app\src\native\mod.rs' "id: `"$page`"" "navigation entry $page"
}

# ---------------------------------------------------------------------------
# 4. Privileged task / registry / CLI compatibility contract
# ---------------------------------------------------------------------------
Assert-Contains 'crates\honor-platform\src\privileged.rs' 'Honor MagicBook Helper Privileged Hardware' 'privileged task name'
Assert-Contains 'crates\honor-platform\src\privileged.rs' '--run-pending-hardware-command' 'task argument'
Assert-Contains 'crates\honor-platform\src\privileged.rs' 'Local\HonorMagicBookHelper.CommandSlot' 'slot mutex'
Assert-Contains 'crates\honor-core\src\settings.rs' 'Software\HonorMagicBookHelper' 'registry root'
Assert-Contains 'crates\honor-core\src\settings.rs' 'PendingHardwareCommand' 'pending command slot key'
Assert-Contains 'crates\honor-core\src\settings.rs' 'HardwareCommandResult' 'command result key'
Assert-Contains 'crates\honor-core\src\settings.rs' 'SensorSnapshot' 'sensor snapshot key'
Assert-Contains 'crates\honor-app\src\instance.rs' 'HonorMagicBookHelper.SingleInstance' 'single instance mutex'
Assert-Contains 'crates\honor-app\src\instance.rs' 'HonorMagicBookHelper.ActivatePanel' 'activation event'

foreach ($flag in @(
    '--set-battery-mode', '--apply-battery-mode', '--set-power-unlock', '--apply-power-unlock',
    '--set-noise-mode', '--apply-noise-mode', '--set-fan-level', '--apply-fan-level',
    '--set-performance-tuning', '--apply-performance-tuning', '--set-cpu-power-limits',
    '--apply-cpu-power-limits', '--set-gpu-overclock', '--apply-gpu-overclock',
    '--set-keyboard-backlight', '--apply-keyboard-backlight', '--set-fn-lock', '--apply-fn-lock',
    '--set-lid-open-power-on', '--apply-lid-open-power-on', '--set-honor-services',
    '--apply-honor-services', '--set-honor-security-sdk', '--apply-honor-security-sdk',
    '--set-audio-profile', '--apply-audio-profile', '--set-microphone-scene',
    '--apply-microphone-scene', '--apply-touchscreen-off', '--apply-backlight-state',
    '--apply-resume-state', '--read-sensors', '--write-battery-report',
    '--enable-diagnostic-policy', '--export-drivers', '--import-drivers',
    '--install-privileged-tasks', '--uninstall-privileged-tasks', '--remove-privileged-task',
    '--run-pending-hardware-command', '--gpu-mode-helper', '--cpu-power-limits-helper',
    '--restart-after', '--grant-camera-access', '--grant-brightness-access',
    '--apply-camera-off', '--set-camera-off', '--read-charger-watts',
    '--probe-hnsdk', '--probe-bios', '--probe-touchpad', '--probe-capabilities'
)) {
    $found = Get-ChildItem (Join-Path $root 'crates') -Recurse -Include *.rs |
        Select-String -SimpleMatch $flag | Select-Object -First 1
    Assert-True ($null -ne $found) "CLI flag $flag must remain supported"
}

# ---------------------------------------------------------------------------
# 5. Display / capability / safety invariants
# ---------------------------------------------------------------------------
$allRs = Get-ChildItem (Join-Path $root 'crates') -Recurse -Include *.rs
Assert-True ($null -eq ($allRs | Select-String -Pattern '\.unwrap\(\)' -SimpleMatch:$false | Where-Object { $_.Path -match 'src\\(main|backend|headless|services)\.rs' } | Select-Object -First 1)) 'startup/headless paths must not unwrap untrusted input'
Assert-Contains 'crates\honor-net\src\update.rs' 'api.github.com/repos/rd-zzzz/Honor-MagicBook-Helper/releases/latest' 'GitHub release endpoint'
Assert-True ((Get-Content (Join-Path $root 'Cargo.toml') -Raw).Contains('license = "MIT"')) 'workspace license must stay MIT'
Assert-True ((Get-Content (Join-Path $root 'LICENSE') -Raw).Contains('Wintego')) 'LICENSE must retain the Wintego copyright'
$manifest = Get-Content (Join-Path $root 'Cargo.toml') -Raw
Assert-True (-not $manifest.Contains('console = true')) 'release exe must use the Windows GUI subsystem'
Assert-Contains 'crates\honor-app\build.rs' 'Honor Control' 'resource display name'
Assert-Contains 'crates\honor-app\src\backend.rs' '--probe-bios' 'BIOS capability probe must back UI gating'
Assert-Contains 'crates\honor-platform\src\sensors.rs' 'probe_bios_capabilities' 'BIOS read-only capability probe must remain'
Assert-Contains 'crates\honor-app\src\backend.rs' 'performanceModeList' 'performance modes must be capability-gated'
Assert-Contains 'crates\honor-app\src\backend.rs' 'gestureWindowCorners' 'touchpad gestures must be capability-gated'
Assert-Contains 'crates\honor-platform\src\sensors.rs' 'BiosProbe' 'read-only BIOS capability probe must remain'
Assert-True (-not ((Get-Content (Join-Path $root 'crates\honor-devices\src\input.rs') -Raw).Contains('SUPPORTED_TOUCHPAD_DEVICES'))) 'touchpad detection must not use a fixed VID/PID whitelist'
Assert-True (-not ((Get-Content (Join-Path $root 'crates\honor-app\src\backend.rs') -Raw).Contains('"performanceModes": true'))) 'performanceModes must not be hardcoded true'

Write-Host "verify.ps1 passed: $script:Checks checks plus cargo test --workspace (version $version)"
