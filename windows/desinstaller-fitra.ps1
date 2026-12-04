[CmdletBinding()]
param(
  [switch]$Oui,
  [switch]$SansExport,
  [string]$ExporterVers = '',
  [string]$Sources = ''
)

. (Join-Path $PSScriptRoot 'fitra-commun.ps1')

trap { Sortir $Code.Erreur ('Erreur inattendue : ' + $_.Exception.Message) }

Verifier-Administrateur
if (-not (Prendre-Verrou)) { Sortir-Deja-En-Cours }
try {

$Restes = New-Object System.Collections.ArrayList

function Retrait {
  param(
    [Parameter(Mandatory = $true)][string]$Id,
    [Parameter(Mandatory = $true)][string]$Titre,
    [Parameter(Mandatory = $true)][scriptblock]$Present,
    [Parameter(Mandatory = $true)][scriptblock]$Retirer
  )
  Write-Host ''
  Write-Host "== $Titre ($Id)" -ForegroundColor Magenta
  if (-not (& $Present)) { Journal "[$Id] rien a retirer."; return }
  try { & $Retirer }
  catch { Journal "[$Id] a echoue : $($_.Exception.Message)" 'ERREUR' }
  if (& $Present) {
    Journal "[$Id] RESTE en place." 'ATTENTION'
    [void]$Restes.Add($Titre)
  } else {
    Journal "[$Id] retire."
  }
}

function Lire-Table-Legere {
  $candidats = @()
  if ($Sources) { $candidats += $Sources }
  $candidats += (Join-Path $D.Installateur 'sources.json')
  $candidats += (Join-Path $PSScriptRoot 'sources.json')
  foreach ($c in $candidats) {
    if ($c -and (Test-Path $c)) {
      try { return (Get-Content -Path $c -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { }
    }
  }
  return $null
}

function Processus-Ollama-Fitra {
  return @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($D.Programmes + '\', [StringComparison]::OrdinalIgnoreCase) })
}

function Lignes-Wslconfig-Fitra {
  $conf = Join-Path $env:USERPROFILE '.wslconfig'
  return ((Test-Path $conf) -and [bool](Select-String -Path $conf -Pattern '# fitra\s*$' -Quiet))
}

function Retirer-Lignes-Wslconfig {
  $conf = Join-Path $env:USERPROFILE '.wslconfig'
  $lignes = @(Get-Content -Path $conf -Encoding UTF8)
  $sans = @($lignes | Where-Object { $_ -notmatch '# fitra\s*$' })
  $utiles = @($sans | Where-Object { $_.Trim() -and $_ -notmatch '^\s*\[wsl2\]\s*$' })
  if ($utiles.Count -eq 0) { Remove-Item -LiteralPath $conf -Force }
  else { [IO.File]::WriteAllLines($conf, [string[]]$sans, (New-Object System.Text.UTF8Encoding($false))) }
}

function Identifiant-Present {
  param([string]$Cible)
  $r = Executer 'cmdkey.exe' @(('/list:' + $Cible))
  return ($r.Sortie -match ('target=' + [regex]::Escape($Cible)))
}

$Table = Lire-Table-Legere
$distroNotre = Distro-Est-La-Notre

if (-not $Oui) {
  Write-Host ''
  Write-Host 'Je vais retirer Fitra de ce PC :' -ForegroundColor Yellow
  Write-Host '  - arreter ses services, retirer ses taches planifiees et sa regle de pare-feu ;'
  Write-Host '  - supprimer sa distribution Linux (SA memoire, SON profil) et le dossier Fitra (dont Ollama et le modele) ;'
  if (-not $SansExport) { Write-Host '  - mais d abord exporter sa memoire et son profil dans un dossier a toi.' }
  else { Write-Host '  - SANS exporter sa memoire (-SansExport) : elle sera perdue.' -ForegroundColor Red }
  $reponse = Read-Host 'Tape OUI pour continuer'
  if ($reponse -ne 'OUI') { Sortir $Code.Ok 'Desinstallation annulee : rien n a ete retire.' }
}

if ($distroNotre -and -not $SansExport) {
  if ($null -eq $Table) { Sortir $Code.Erreur "Je ne trouve pas sources.json : je ne sais pas quoi exporter. Relance avec -SansExport pour supprimer sans export." }
  if (-not $ExporterVers) { $ExporterVers = Join-Path ([Environment]::GetFolderPath('MyDocuments')) 'Fitra-sauvegarde' }
  try {
    $export = Sauvegarder-Donnees $Table $ExporterVers
  } catch {
    Sortir $Code.Erreur "L'export de la memoire a echoue (rien n'est supprime) : $($_.Exception.Message). Relance avec -SansExport pour supprimer sans export."
  }
  if ($export) { Journal "Memoire et profil exportes dans : $export" } else { Journal 'Rien a exporter : la memoire et le profil sont encore vides.' }
}

Retrait 'services' 'Arreter les services de Fitra' -Present {
  return ($distroNotre -and ((Wsl @('--list', '--running', '--quiet') -Delai $DelaiWsl).Sortie -split "`n" | ForEach-Object { $_.Trim() }) -contains $NomDistro)
} -Retirer {
  if ($null -ne $Table) {
    $services = (@($Table.wsl.services) | Where-Object { $_ -match '^[A-Za-z0-9@._-]+$' }) -join ' '
    if ($services) { Dans-Distro ('systemctl --user stop ' + $services) | Out-Null }
  }
  Wsl @('--terminate', $NomDistro) -Delai $DelaiWsl | Out-Null
}

foreach ($cle in @('Garder', 'Ollama', 'Reprise')) {
  $nom = $TachesNoms[$cle]
  Retrait ('tache-' + $cle.ToLower()) "Tache planifiee : $nom" -Present { Tache-Existe $nom } -Retirer { Retirer-Tache $nom }
}

Retrait 'ollama-processus' "Ollama de Fitra (s'il tourne)" -Present { (Processus-Ollama-Fitra).Count -gt 0 } -Retirer {
  foreach ($proc in (Processus-Ollama-Fitra)) { Stop-Process -Id $proc.Id -Force }
  Start-Sleep -Seconds 2
}

Retrait 'pare-feu' "Regle de pare-feu : $RegleFeu" -Present { $null -ne (Get-NetFirewallRule -DisplayName $RegleFeu -ErrorAction SilentlyContinue) } -Retirer {
  Get-NetFirewallRule -DisplayName $RegleFeu | Remove-NetFirewallRule
}

Retrait 'wslconfig' 'Lignes marquees # fitra du fichier .wslconfig' -Present { Lignes-Wslconfig-Fitra } -Retirer { Retirer-Lignes-Wslconfig }

$cibles = @()
if ($null -ne $Table) { $cibles = @($Table.trousseau.cibles) }
foreach ($cible in $cibles) {
  if ($cible -notmatch '^[A-Za-z0-9._-]+$') { continue }
  Retrait ('identifiant-' + $cible) "Identifiant Windows : $cible" -Present { Identifiant-Present $cible } -Retirer { Executer 'cmdkey.exe' @(('/delete:' + $cible)) | Out-Null }
}

Retrait 'distribution' "La distribution WSL $NomDistro" -Present { Distro-Existe } -Retirer {
  if (-not (Distro-Est-La-Notre)) { throw "Une distribution nommee $NomDistro existe, mais elle ne porte pas notre marqueur : je n'y touche pas." }
  $r = Wsl @('--unregister', $NomDistro) -Afficher
  if ($r.Code -ne 0) { throw "wsl --unregister a echoue (code $($r.Code))." }
}

$copieJournal = Join-Path $env:TEMP 'fitra-desinstallation.log'
if (Test-Path $D.Journal) { Copy-Item -Path $D.Journal -Destination $copieJournal -Force }
Set-Location -Path $env:TEMP
Retrait 'dossier' "Le dossier $($D.Racine)" -Present { Test-Path -LiteralPath $D.Racine } -Retirer { Supprimer-Racine-Fitra }

Write-Host ''
if ($Restes.Count -eq 0) {
  $fin = 'Fitra est retire : il ne reste rien de ce que l installateur avait pose.'
  Write-Host $fin -ForegroundColor Green
  if (Test-Path $copieJournal) { Add-Content -Path $copieJournal -Value $fin -Encoding UTF8 }
  Write-Host ('Le journal est garde ici : ' + $copieJournal)
  exit $Code.Ok
}
$reste = 'Il reste : ' + ($Restes -join ' ; ')
Write-Host $reste -ForegroundColor Yellow
if (Test-Path $copieJournal) { Add-Content -Path $copieJournal -Value $reste -Encoding UTF8 }
Write-Host ('Le journal est garde ici : ' + $copieJournal)
exit $Code.Erreur
} finally { Rendre-Verrou }
