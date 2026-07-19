param([Parameter(Mandatory)][string]$Cmd, [string]$CrateDir = "src-tauri", [string]$CmdArgs = "")
$ErrorActionPreference = "Stop"
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\nyxportal-target"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$repo = Split-Path $PSScriptRoot -Parent
Set-Location (Join-Path $repo $CrateDir)
switch ($Cmd) {
  "build"  { cargo build }
  "test"   { cargo test }
  "clippy" { cargo clippy -- -D warnings }
  "run"    { if ($CmdArgs) { cargo run -- $CmdArgs.Split(" ") } else { cargo run } }
  default  { throw "unknown cmd $Cmd" }
}
exit $LASTEXITCODE
