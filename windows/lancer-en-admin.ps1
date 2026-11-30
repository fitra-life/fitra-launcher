$ErrorActionPreference = 'Stop'
$ci = ($env:FITRA_LANCEUR_CI -eq '1')

function Attendre-Touche {
  param([string]$Message)
  Write-Host ''
  Write-Host $Message
  if (-not $ci) { [void](Read-Host 'Appuie sur Entree pour fermer cette fenetre') }
}

function Litteral {
  param([string]$Texte)
  return ("'" + $Texte.Replace("'", "''") + "'")
}

$scripts = @{ installer = 'installer-fitra.ps1'; desinstaller = 'desinstaller-fitra.ps1' }
if ($args.Count -lt 1 -or -not $scripts.ContainsKey([string]$args[0])) {
  Attendre-Touche 'Usage : lancer-en-admin.ps1 installer|desinstaller [arguments]'
  exit 2
}
$cible = [string]$args[0]
$reste = @()
if ($args.Count -gt 1) { $reste = @($args[1..($args.Count - 1)] | ForEach-Object { [string]$_ }) }

$dossier = $PSScriptRoot
$script = Join-Path $dossier $scripts[$cible]
if (-not (Test-Path -LiteralPath $script)) {
  Attendre-Touche ("Je ne trouve pas " + $scripts[$cible] + " a cote de ce fichier. Extrais d'abord le ZIP en entier (clic droit, Extraire tout).")
  exit 3
}

$estAdmin = (New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($estAdmin) {
  Set-Location -LiteralPath $dossier
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @reste
  $code = [int]$LASTEXITCODE
  Attendre-Touche ('Termine : code de sortie ' + $code + '.')
  exit $code
}

try {
  $groupes = @(& (Join-Path $env:SystemRoot 'System32\whoami.exe') /groups /fo csv /nh)
  if ($LASTEXITCODE -ne 0) { throw ('whoami : code ' + $LASTEXITCODE) }
  $membre = [bool](@($groupes | Where-Object { $_ -match ',"S-1-5-32-544",' }).Count -gt 0)
} catch {
  $membre = $true
}
if (-not $membre) {
  Attendre-Touche ("Fitra doit etre installe depuis un compte administrateur : connecte-toi avec ce compte, puis relance le fichier.")
  exit 5
}

$modele = @'
$ErrorActionPreference = 'Stop'
$c = 1
try {
  if ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value -ne __APPELANT__) {
    Write-Host 'Fitra doit etre installe depuis un compte administrateur : connecte-toi avec ce compte, puis relance le fichier.' -ForegroundColor Red
    $c = 5
  } else {
    Set-Location -LiteralPath __DOSSIER__
    $a = @(__ARGUMENTS__)
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File __SCRIPT__ @a
    $c = [int]$LASTEXITCODE
  }
} catch {
  Write-Host $_.Exception.Message -ForegroundColor Red
}
Write-Host ''
Write-Host ('Termine : code de sortie ' + $c + '.')
if (-not __SANSPAUSE__) { [void](Read-Host 'Appuie sur Entree pour fermer cette fenetre') }
exit $c
'@
$sansPause = '$false'
if ($ci) { $sansPause = '$true' }
$appelant = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$arguments = ($reste | ForEach-Object { Litteral $_ }) -join ','
$commande = $modele.Replace('__DOSSIER__', (Litteral $dossier)).Replace('__ARGUMENTS__', $arguments).Replace('__SCRIPT__', (Litteral $script)).Replace('__SANSPAUSE__', $sansPause).Replace('__APPELANT__', (Litteral $appelant))
$encode = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($commande))
$options = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', $encode)

try {
  if ($ci) {
    $p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -ArgumentList $options
    if ($null -eq $p -or $null -eq $p.ExitCode) { exit 1 }
    exit ([int]$p.ExitCode)
  }
  Start-Process -FilePath 'powershell.exe' -Verb RunAs -ArgumentList $options
} catch {
  Attendre-Touche ("L'installation n'a pas demarre : Windows n'a pas obtenu ton accord (fenetre de controle de compte d'utilisateur). Relance le fichier, puis reponds Oui. (" + $_.Exception.Message + ')')
  exit 4
}
