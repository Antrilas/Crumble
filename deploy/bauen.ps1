# Baut den Server für Linux und legt alles für den VPS in target\vps ab.
# Benötigt Zig, cargo-zigbuild und das Rust-Ziel x86_64-unknown-linux-musl.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$ziel = 'x86_64-unknown-linux-musl'
cargo zigbuild --release -p server --target $ziel
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force target\vps | Out-Null
Copy-Item "target\$ziel\release\server", deploy\install.sh, deploy\claudecord.service target\vps
Write-Host "Fertig: $(Resolve-Path target\vps)"
