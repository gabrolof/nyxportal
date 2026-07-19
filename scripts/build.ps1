param(
  [Parameter(Mandatory)]
  [ValidateSet("build", "test", "clippy", "run", "installer")]
  [string]$Cmd,
  [string]$CrateDir = "src-tauri",
  [string]$CmdArgs = ""
)
$ErrorActionPreference = "Stop"
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\nyxportal-target"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  throw "Rust is required. Install it with: winget install --id Rustlang.Rustup -e"
}

$repo = Split-Path $PSScriptRoot -Parent
Set-Location (Join-Path $repo $CrateDir)
switch ($Cmd) {
  "build"  { cargo build }
  "test"   { cargo test }
  "clippy" { cargo clippy -- -D warnings }
  "run"    { if ($CmdArgs) { cargo run -- $CmdArgs.Split(" ") } else { cargo run } }
  "installer" {
    if (-not (Get-Command cargo-tauri -ErrorAction SilentlyContinue)) {
      Write-Host "Installing the Tauri CLI (one-time setup)..."
      cargo install tauri-cli --version "^2.0.0" --locked
      if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    cargo tauri build --bundles nsis
  }
}
exit $LASTEXITCODE
