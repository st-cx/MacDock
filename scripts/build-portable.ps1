# Build a Windows x64 portable package from this checkout.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$priorFlags = $env:CARGO_ENCODED_RUSTFLAGS
$priorComponent = $env:MACDOCK_HOTKEYS_BIN
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    $env:MACDOCK_HOTKEYS_BIN = $null
    # The Cargo cache lives outside the checkout for most contributors.
    # A dependency's panic location would otherwise embed its absolute path
    # in both the portable program and its embedded hotkey component.
    $cargoHome = $env:CARGO_HOME
    if ([string]::IsNullOrWhiteSpace($cargoHome)) {
        $cargoHome = Join-Path $HOME '.cargo'
    }
    $cargoHome = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($cargoHome)
    $env:CARGO_ENCODED_RUSTFLAGS = @(
        "--remap-path-prefix=$cargoHome=/build/cargo"
        "--remap-path-prefix=$((Get-Location).Path)=/build/macdock"
        "-Ctarget-feature=+crt-static"
    ) -join [char]31
    cargo build --locked --release --target x86_64-pc-windows-msvc --bin macdock-hotkeys
    if ($LASTEXITCODE -ne 0) { throw 'Component build failed' }
    $env:MACDOCK_HOTKEYS_BIN = (Resolve-Path -LiteralPath 'target\x86_64-pc-windows-msvc\release\macdock-hotkeys.exe').Path
    cargo build --locked --release --target x86_64-pc-windows-msvc --bin macdock
    if ($LASTEXITCODE -ne 0) { throw 'Application build failed' }
    $env:MACDOCK_HOTKEYS_BIN = $null
    $env:CARGO_ENCODED_RUSTFLAGS = $priorFlags
    cargo run --locked --example portable
    if ($LASTEXITCODE -ne 0) { throw 'Packaging failed' }
}
finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $priorFlags
    $env:MACDOCK_HOTKEYS_BIN = $priorComponent
    Pop-Location
}
