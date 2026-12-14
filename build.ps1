param(
    [switch]$Clean
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $Root

if ($Clean) {
    cargo clean
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found. Install Rust with the x86_64-pc-windows-msvc toolchain: https://rustup.rs/'
}

# Statically link the MSVC CRT and strip local machine paths from release binaries.
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$Sep = [char]0x1f
$env:CARGO_ENCODED_RUSTFLAGS = @(
    '-C', 'target-feature=+crt-static',
    "--remap-path-prefix=$CargoHome=/cargo",
    "--remap-path-prefix=$env:USERPROFILE=/user",
    "--remap-path-prefix=$Root=/src"
) -join $Sep
cargo build --release --locked
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed with exit code $LASTEXITCODE"
}

# The installer embeds target\release\antigravity-taskbar-widget.exe, so the
# application must be built before this second Cargo project is compiled.
cargo build --release --locked --manifest-path (Join-Path $Root 'installer\Cargo.toml')
if ($LASTEXITCODE -ne 0) {
    throw "installer cargo build failed with exit code $LASTEXITCODE"
}

$Dist = Join-Path $Root 'dist'
New-Item -ItemType Directory -Force -Path $Dist | Out-Null
$Source = Join-Path $Root 'target\release\antigravity-taskbar-widget.exe'
$Target = Join-Path $Dist 'AntigravityTaskbarUsage.exe'
Copy-Item -Force $Source $Target

$InstallerSource = Join-Path $Root 'installer\target\release\antigravity-taskbar-usage-installer.exe'
$InstallerTarget = Join-Path $Dist 'AntigravityTaskbarUsage-Setup.exe'
Copy-Item -Force $InstallerSource $InstallerTarget

$Size = (Get-Item $Target).Length / 1MB
$InstallerSize = (Get-Item $InstallerTarget).Length / 1MB
Write-Host ("Built {0} ({1:N2} MB)" -f $Target, $Size)
Write-Host ("Built {0} ({1:N2} MB)" -f $InstallerTarget, $InstallerSize)
Write-Host 'Try the app safely with: .\dist\AntigravityTaskbarUsage.exe --mock'
Write-Host 'Install it with: .\dist\AntigravityTaskbarUsage-Setup.exe'
