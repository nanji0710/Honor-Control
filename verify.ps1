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

$tauriConfig = Get-Content (Join-Path $root 'crates\honor-app\tauri.conf.json') -Raw | ConvertFrom-Json
Assert-True ([string]$tauriConfig.version -eq $version) "tauri.conf.json version $($tauriConfig.version) must match Cargo.toml $version"
Assert-True ([string]$tauriConfig.productName -eq 'HonorMagicBook Helper') 'tauri.conf.json productName changed'

$notes = Get-Content (Join-Path $root 'RELEASE_NOTES.md')
$firstSection = $notes | Where-Object { $_.StartsWith('## ') } | Select-Object -First 1
Assert-True ($null -ne $firstSection -and $firstSection.Contains($version)) "RELEASE_NOTES.md first section must name $version"

# ---------------------------------------------------------------------------
# 3. Static UI assets and self-contained frontend
# ---------------------------------------------------------------------------
$requiredUi = @(
    'ui\index.html', 'ui\styles\tokens.css', 'ui\styles\base.css', 'ui\styles\components.css',
    'ui\styles\pages.css', 'ui\styles\responsive.css', 'ui\js\api.js', 'ui\js\app.js',
    'ui\js\i18n.js', 'ui\js\ui.js', 'ui\js\icons.js', 'ui\js\pages\index.js',
    'ui\js\pages\overview.js', 'ui\js\pages\power.js', 'ui\js\pages\keyboard.js',
    'ui\js\pages\display.js', 'ui\js\pages\audio.js', 'ui\js\pages\services.js',
    'ui\js\pages\settings.js', 'ui\js\pages\drivers.js'
)
foreach ($file in $requiredUi) {
    Assert-True (Test-Path (Join-Path $root $file)) "missing UI asset $file"
}
$uiFiles = Get-ChildItem (Join-Path $root 'ui') -Recurse -File
$uiUrls = $uiFiles | Select-String -Pattern 'https?://' -SimpleMatch:$false
Assert-True ($null -eq $uiUrls -or @($uiUrls).Count -eq 0) 'UI must not load external URLs or CDN assets'
$indexText = Get-Content (Join-Path $root 'ui\index.html') -Raw
Assert-True ($indexText.Contains('type="module"')) 'index.html must load the ES-module frontend'

foreach ($id in @('overview', 'power', 'keyboard', 'display', 'audio', 'services', 'settings', 'drivers')) {
    Assert-Contains 'ui\js\pages\index.js' $id "page module $id"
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
    '--restart-after'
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

Write-Host "verify.ps1 passed: $script:Checks checks plus cargo test --workspace (version $version)"
