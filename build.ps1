$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$output = Join-Path $root 'dist'

# The GNU toolchain needs MinGW binutils on PATH for linking; the local
# developer layout keeps rustup in ~/.cargo and WinLibs in ~/.winlibs.
$cargoBin = Join-Path $HOME '.cargo\bin'
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }
$winlibsBin = Join-Path $HOME '.winlibs\mingw64\bin'
if (Test-Path $winlibsBin) { $env:PATH = "$winlibsBin;$env:PATH" }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH. Install Rust from https://rustup.rs (stable toolchain).'
}

Push-Location $root
try {
    cargo build --release -p honor-app --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

$built = Join-Path $root 'target\release\HonorMagicBookHelper.exe'
if (-not (Test-Path $built)) {
    throw "Build output not found: $built"
}

Remove-Item $output -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $output -Force | Out-Null
Copy-Item $built (Join-Path $output 'HonorMagicBookHelper.exe')
# GNU toolchains link WebView2Loader.dll dynamically; MSVC embeds it statically.
$loader = Join-Path $root 'target\release\WebView2Loader.dll'
if (Test-Path $loader) {
    Copy-Item $loader (Join-Path $output 'WebView2Loader.dll')
}

Write-Host "Done: $output\HonorMagicBookHelper.exe"
