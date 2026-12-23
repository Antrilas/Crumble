# Baut den Server, lädt ihn hoch und aktualisiert ihn. Klappt es nicht, läuft danach die alte
# Version weiter, siehe install.sh.
#   deploy\ausliefern.ps1 -Ziel <Benutzer@Host> -Schluessel <Datei>
param(
    [Parameter(Mandatory)][string]$Ziel,
    [Parameter(Mandatory)][string]$Schluessel
)
$ErrorActionPreference = 'Stop'
& "$PSScriptRoot\bauen.ps1"
$quelle = Join-Path (Split-Path $PSScriptRoot) 'target\vps'
$ssh = '-i', $Schluessel, '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes'
function Invoke-Step($Programm, $Angaben) {
    & $Programm @ssh @Angaben
    if ($LASTEXITCODE -ne 0) { Write-Host 'Nicht ausgeliefert.'; exit 1 }
}
Invoke-Step ssh @($Ziel, 'rm -rf claudecord-neu && mkdir claudecord-neu')
Invoke-Step scp @("$quelle\server", "$quelle\install.sh", "$quelle\claudecord.service", "${Ziel}:claudecord-neu/")
Invoke-Step ssh @($Ziel, 'sudo sh claudecord-neu/install.sh; code=$?; rm -rf claudecord-neu; exit $code')
