$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$env:WSL_UTF8 = '1'
try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 } catch { }
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch { }

$DossierScripts = $PSScriptRoot

function Date-Texte {
  return (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')
}

function Lire-Date {
  param($Valeur)
  if ($Valeur -is [datetime]) { return $Valeur }
  return [datetime]::ParseExact([string]$Valeur, 'yyyy-MM-dd HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture)
}

$Code = @{
  Ok = 0
  Erreur = 1
  Redemarrage = 10
  AutreWslEnMarche = 12
  DejaEnCours = 13
  Virtualisation = 20
  Impossible = 30
  Filtre = 31
  Table = 40
  Somme = 41
  Signature = 42
  Descente = 43
}

$NomDistro = 'Fitra'
$Utilisateur = 'fitra'
$Marqueur = '/etc/fitra-distro'
$JetonWsl = '.config/fitra-jeton'
$PontEntree = 'IFS=; set -f; f=$1; shift; cd ~' + $Utilisateur + ' && exec runuser -u ' + $Utilisateur + ' -- $@ < $f'
$PontSortie = 'IFS=; set -f; f=$1; shift; cd ~' + $Utilisateur + ' && exec runuser -u ' + $Utilisateur + ' -- $@ > $f'
$TachesNoms = @{ Garder = 'Fitra - garder WSL'; Ollama = 'Fitra - Ollama'; Reprise = 'Fitra - reprise installation' }
$RegleFeu = 'Fitra - Ollama depuis WSL'

$Racine = Join-Path $env:LOCALAPPDATA 'Fitra'
$D = @{
  Racine = $Racine
  Installateur = Join-Path $Racine 'installateur'
  Telechargements = Join-Path $Racine 'telechargements'
  Programmes = Join-Path $Racine 'programmes'
  Modeles = Join-Path $Racine 'modeles'
  Sauvegardes = Join-Path $Racine 'sauvegardes'
  Distro = Join-Path $Racine 'distribution'
  Journal = Join-Path $Racine 'journal.log'
  Etat = Join-Path $Racine 'installation.json'
  Marqueur = Join-Path $Racine '.fitra-support'
}

$NomVerrou = 'Global\Fitra-installation'
$script:Verrou = $null

function Prendre-Verrou {
  $m = $null
  try { $m = New-Object System.Threading.Mutex($false, $NomVerrou) } catch { return $false }
  $pris = $false
  try {
    $pris = $m.WaitOne(0)
  } catch [System.Threading.AbandonedMutexException] {
    $pris = $true
    Journal 'Le verrou de Fitra etait abandonne : l installation ou la desinstallation precedente s est arretee sans le rendre. Je le reprends et je continue.' 'ATTENTION'
  } catch {
    $pris = $false
  }
  if (-not $pris) { $m.Dispose(); return $false }
  $script:Verrou = $m
  return $true
}

function Rendre-Verrou {
  if ($null -eq $script:Verrou) { return }
  try { $script:Verrou.ReleaseMutex() } catch { }
  try { $script:Verrou.Dispose() } catch { }
  $script:Verrou = $null
}

function Sortir-Deja-En-Cours {
  Write-Host ''
  Write-Host 'Une installation ou une desinstallation de Fitra est deja en cours sur ce PC : attends qu elle se termine, puis relance si besoin.' -ForegroundColor Yellow
  exit $Code.DejaEnCours
}

function Ecrire-Texte-LF {
  param([string]$Chemin, [string]$Texte)
  $propre = $Texte.Replace("`r`n", "`n")
  [IO.File]::WriteAllText($Chemin, $propre, (New-Object System.Text.UTF8Encoding($false)))
}

function Journal-Brut {
  param([string]$Ligne)
  try {
    if (Test-Path $D.Racine) { [IO.File]::AppendAllText($D.Journal, ('   | ' + $Ligne + "`r`n"), (New-Object System.Text.UTF8Encoding($false))) }
  } catch { }
}

function Journal {
  param([string]$Texte, [string]$Niveau = 'INFO')
  $ligne = '{0} [{1}] {2}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Niveau, $Texte
  try {
    if (Test-Path $D.Racine) { [IO.File]::AppendAllText($D.Journal, $ligne + "`r`n", (New-Object System.Text.UTF8Encoding($false))) }
  } catch { }
  if ($Niveau -eq 'ERREUR') { Write-Host $ligne -ForegroundColor Red }
  elseif ($Niveau -eq 'ATTENTION') { Write-Host $ligne -ForegroundColor Yellow }
  else { Write-Host $ligne }
}

function ConvertTo-Hashtable {
  param($Objet)
  if ($null -eq $Objet) { return $null }
  if ($Objet -is [System.Management.Automation.PSCustomObject]) {
    $h = @{}
    foreach ($p in $Objet.PSObject.Properties) { $h[$p.Name] = ConvertTo-Hashtable $p.Value }
    return $h
  }
  if ($Objet -is [System.Collections.IList]) {
    $liste = @(foreach ($x in $Objet) { ConvertTo-Hashtable $x })
    return , $liste
  }
  return $Objet
}

function Lire-Etat {
  if (Test-Path $D.Etat) {
    try {
      $brut = Get-Content -Path $D.Etat -Raw -Encoding UTF8 | ConvertFrom-Json
      $h = ConvertTo-Hashtable $brut
      if (-not $h.ContainsKey('etapes')) { $h['etapes'] = @{} }
      if (-not $h.ContainsKey('parametres')) { $h['parametres'] = @{} }
      return $h
    } catch {
      Journal 'installation.json est illisible : je repars de zero (l ancien est garde en .illisible).' 'ATTENTION'
      Move-Item -Path $D.Etat -Destination ($D.Etat + '.illisible') -Force
    }
  }
  return @{ version = 1; etapes = @{}; parametres = @{} }
}

function Ecrire-Etat {
  param($Etat)
  $tmp = $D.Etat + '.tmp'
  [IO.File]::WriteAllText($tmp, ($Etat | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))
  Move-Item -Path $tmp -Destination $D.Etat -Force
}

function Marquer {
  param([string]$Id, [string]$Statut, [string]$Detail = '')
  $e = Lire-Etat
  $e.etapes[$Id] = @{ statut = $Statut; date = (Date-Texte); detail = $Detail }
  Ecrire-Etat $e
}

function Sortir {
  param([int]$Numero, [string]$Message)
  $niveau = 'ERREUR'
  if ($Numero -eq 0) { $niveau = 'INFO' }
  Journal $Message $niveau
  if ($Numero -ne $Code.Redemarrage) { try { Retirer-Tache $TachesNoms.Reprise } catch { } }
  try {
    if (Test-Path $D.Racine) {
      $e = Lire-Etat
      $e['sortie'] = @{ code = $Numero; message = $Message; date = (Date-Texte) }
      Ecrire-Etat $e
    }
  } catch { }
  exit $Numero
}

$DelaiWsl = 300

function Ligne-Arguments {
  param([string[]]$Arguments)
  $morceaux = foreach ($a in @($Arguments)) {
    if ($a.Contains('"')) { throw "Executer : un guillemet double dans un argument ($a)" }
    if ($a -eq '' -or $a -match '\s') { '"' + ($a -replace '(\\+)$', '$1$1') + '"' } else { $a }
  }
  return (@($morceaux) -join ' ')
}

function Executer {
  param([string]$Exe, [string[]]$Arguments, [switch]$Afficher, [int]$Delai = 0)
  if ($Delai -gt 0) {
    if ($Afficher) { throw 'Executer : -Delai ne va pas avec -Afficher.' }
    $psi = New-Object System.Diagnostics.ProcessStartInfo($Exe, (Ligne-Arguments $Arguments))
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [Console]::OutputEncoding
    $psi.StandardErrorEncoding = [Console]::OutputEncoding
    $p = [System.Diagnostics.Process]::Start($psi)
    $lu = $p.StandardOutput.ReadToEndAsync()
    $luErr = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit($Delai * 1000)) {
      try { $p.Kill() } catch { }
      return [pscustomobject]@{ Code = -1; Sortie = ''; Expire = $true }
    }
    $p.WaitForExit()
    $morceaux = @(([string]$lu.Result), ([string]$luErr.Result)) | ForEach-Object { (($_ -replace "`0", '') -replace "`r`n", "`n") -replace "`n$", '' } | Where-Object { $_ -ne '' }
    return [pscustomobject]@{ Code = $p.ExitCode; Sortie = (@($morceaux) -join "`n"); Expire = $false }
  }
  $ancien = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  $lignes = New-Object System.Collections.ArrayList
  $retour = 0
  try {
    & $Exe @Arguments 2>&1 | ForEach-Object {
      $l = ("$_") -replace "`0", ''
      [void]$lignes.Add($l)
      if ($Afficher) { Write-Host ('   ' + $l); Journal-Brut $l }
    }
    $retour = $LASTEXITCODE
  } finally { $ErrorActionPreference = $ancien }
  return [pscustomobject]@{ Code = $retour; Sortie = ($lignes -join "`n"); Expire = $false }
}

function Wsl-Ne-Repond-Plus {
  param([string[]]$Arguments, [int]$Delai)
  $debut = (@($Arguments) | Select-Object -First 4) -join ' '
  Journal "wsl.exe ne repond plus : aucune reponse en $Delai secondes ($debut ...), je l'ai arrete." 'ERREUR'
  if (Get-Command Demander-Redemarrage -ErrorAction SilentlyContinue) { Demander-Redemarrage 'WSL ne repond plus' }
  Sortir $Code.Erreur 'WSL ne repond plus : redemarre le PC, puis relance Fitra.'
}

function Wsl {
  param([string[]]$Arguments, [switch]$Afficher, [int]$Delai = 0)
  $r = Executer 'wsl.exe' $Arguments -Afficher:$Afficher -Delai $Delai
  if ($r.Expire) { Wsl-Ne-Repond-Plus $Arguments $Delai }
  return $r
}

function Dans-Distro {
  param([string]$Commande, [string]$Qui = $Utilisateur, [switch]$Afficher, [int]$Delai = 0)
  return (Wsl @('-d', $NomDistro, '-u', $Qui, '--cd', '~', '--exec', 'bash', '-lc', $Commande) -Afficher:$Afficher -Delai $Delai)
}

function Pont-Entree {
  param([string]$CheminLinux, [string[]]$Commande)
  return (Wsl (@('-d', $NomDistro, '-u', 'root', '--cd', '/', '--exec', 'sh', '-c', $PontEntree, 'sh', $CheminLinux) + $Commande))
}

function Pont-Sortie {
  param([string]$CheminLinux, [string[]]$Commande)
  return (Wsl (@('-d', $NomDistro, '-u', 'root', '--cd', '/', '--exec', 'sh', '-c', $PontSortie, 'sh', $CheminLinux) + $Commande))
}

function Vers-Fitra {
  param([string]$Fichier, [string]$Vers)
  $r = Pont-Entree (Chemin-Linux $Fichier) @('dd', ('of=' + $Vers), 'bs=1M', 'status=none')
  if ($r.Code -ne 0) { throw "Copie de $(Split-Path -Leaf $Fichier) dans la distribution : code $($r.Code) : $($r.Sortie)" }
  return $Vers
}

function Distros-Connues {
  $r = Wsl @('--list', '--quiet') -Delai $DelaiWsl
  if ($r.Code -ne 0) { return @() }
  return @($r.Sortie -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
}

function Distro-Existe {
  return ((Distros-Connues) -contains $NomDistro)
}

function Distro-Est-La-Notre {
  if (-not (Distro-Existe)) { return $false }
  $r = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'test', '-f', $Marqueur) -Delai $DelaiWsl
  return ($r.Code -eq 0)
}

function Chemin-Linux {
  param([string]$Chemin)
  $r = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'wslpath', '-a', $Chemin) -Delai $DelaiWsl
  if ($r.Code -ne 0 -or -not $r.Sortie.Trim()) { throw "wslpath n'a pas su traduire : $Chemin" }
  return $r.Sortie.Trim()
}

function Charger-Motifs {
  $f = Join-Path $DossierScripts 'motifs-wsl.json'
  return (Get-Content -Path $f -Raw -Encoding UTF8 | ConvertFrom-Json)
}

function Classer-Sortie-Wsl {
  param([string]$Sortie)
  $m = Charger-Motifs
  foreach ($p in @($m.virtualisation)) { if ($Sortie -match $p) { return 'virtualisation' } }
  foreach ($p in @($m.redemarrage)) { if ($Sortie -match $p) { return 'redemarrage' } }
  return 'autre'
}

function Supprimer-Dans-Fitra {
  param([string]$Chemin)
  if (-not $Chemin) { throw 'Supprimer-Dans-Fitra : chemin vide.' }
  $complet = [IO.Path]::GetFullPath($Chemin).TrimEnd('\')
  $base = [IO.Path]::GetFullPath($D.Racine).TrimEnd('\')
  if ($complet.Length -le $base.Length -or -not $complet.StartsWith($base + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw "Je refuse de supprimer hors du dossier Fitra : $complet"
  }
  if (Test-Path -LiteralPath $complet) { Remove-Item -LiteralPath $complet -Recurse -Force }
}

function Supprimer-Racine-Fitra {
  $complet = [IO.Path]::GetFullPath($D.Racine).TrimEnd('\')
  $attendu = [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'Fitra')).TrimEnd('\')
  $profil = [IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd('\')
  if ($complet -ne $attendu) { throw "Je refuse de supprimer ce dossier : $complet" }
  if ($complet.Length -le 3 -or $profil.StartsWith($complet, [StringComparison]::OrdinalIgnoreCase)) { throw "Je refuse de supprimer ce dossier : $complet" }
  if (-not (Test-Path -LiteralPath (Join-Path $complet '.fitra-support'))) { throw "Ce dossier ne porte pas le marqueur de Fitra : je n'y touche pas ($complet)." }
  Remove-Item -LiteralPath $complet -Recurse -Force
}

function Verifier-Administrateur {
  $id = [Security.Principal.WindowsIdentity]::GetCurrent()
  $principal = New-Object Security.Principal.WindowsPrincipal($id)
  if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'Il faut lancer ce programme en administrateur (clic droit, Executer en tant qu administrateur).' -ForegroundColor Red
    exit $Code.Impossible
  }
}

function Sauvegardes-Triees {
  if (-not (Test-Path $D.Sauvegardes)) { return @() }
  return @(Get-ChildItem -Path $D.Sauvegardes -Directory | Sort-Object Name -Descending)
}

function Derniere-Sauvegarde {
  foreach ($s in (Sauvegardes-Triees)) {
    $tar = Join-Path $s.FullName 'donnees.tar'
    $somme = Join-Path $s.FullName 'donnees.tar.sha256'
    if ((Test-Path $tar) -and (Test-Path $somme)) {
      $attendue = (Get-Content -Path $somme -Raw).Trim().ToLower()
      if ((Get-FileHash -Algorithm SHA256 -Path $tar).Hash.ToLower() -eq $attendue) { return $s.FullName }
    }
  }
  return $null
}

function Sauvegarder-Donnees {
  param($Table, [string]$VersDossier)
  if (-not (Distro-Est-La-Notre)) { return $null }
  $horo = Get-Date -Format 'yyyyMMdd-HHmmss'
  $dossier = Join-Path $VersDossier $horo
  New-Item -ItemType Directory -Force -Path $dossier | Out-Null
  $tar = Join-Path $dossier 'donnees.tar'
  $cible = Chemin-Linux $tar
  $chemins = @($Table.sauvegarde.chemins_wsl)
  foreach ($c in $chemins) { if ($c -notmatch '^[A-Za-z0-9._/-]+$' -or $c -match '\.\.' -or $c.StartsWith('/')) { throw "Chemin de sauvegarde refuse : $c" } }
  $commande = @('tar', '-cf', '-', '--ignore-failed-read', ('--exclude=' + $JetonWsl), ('--exclude=' + $JetonWsl + '/*')) + $chemins
  $r = Pont-Sortie $cible $commande
  if ($r.Code -ne 0) { throw "La sauvegarde a echoue (tar, code $($r.Code)) : $($r.Sortie)" }
  $liste = Pont-Entree $cible @('tar', '-tf', '-')
  if ($liste.Code -ne 0) { throw "La sauvegarde est illisible (tar -t, code $($liste.Code)) : je refuse de continuer sans copie sure de la memoire." }
  if (-not $liste.Sortie.Trim()) {
    Remove-Item -LiteralPath $tar -Force
    Remove-Item -LiteralPath $dossier -Force
    Journal 'Rien a sauvegarder pour le moment (profil et memoire encore vides).'
    return $null
  }
  $somme = (Get-FileHash -Algorithm SHA256 -Path $tar).Hash.ToLower()
  if ($VersDossier -eq $D.Sauvegardes) {
    $derniere = Derniere-Sauvegarde
    if ($derniere -and ((Get-Content -Path (Join-Path $derniere 'donnees.tar.sha256') -Raw).Trim().ToLower() -eq $somme)) {
      Remove-Item -LiteralPath $tar -Force
      Remove-Item -LiteralPath $dossier -Force
      Journal "Profil et memoire inchanges depuis la derniere sauvegarde : $derniere"
      return $derniere
    }
  }
  [IO.File]::WriteAllText((Join-Path $dossier 'donnees.tar.sha256'), $somme, (New-Object System.Text.UTF8Encoding($false)))
  Journal "Sauvegarde du profil et de la memoire : $dossier"
  return $dossier
}

function Restaurer-Donnees {
  param([string]$Dossier)
  $tar = Join-Path $Dossier 'donnees.tar'
  $source = Chemin-Linux $tar
  $r = Pont-Entree $source @('tar', '-xf', '-', ('--exclude=' + $JetonWsl), ('--exclude=' + $JetonWsl + '/*'))
  if ($r.Code -ne 0) { throw "La restauration a echoue (tar, code $($r.Code)) : $($r.Sortie)" }
  Journal "Profil et memoire restaures depuis $Dossier"
}

function Enregistrer-Tache-Au-Logon {
  param([string]$Nom, [string]$Programme, [string]$Arguments, [string]$Niveau = 'Limited')
  $qui = $env:USERDOMAIN + '\' + $env:USERNAME
  $action = New-ScheduledTaskAction -Execute $Programme -Argument $Arguments
  $declencheur = New-ScheduledTaskTrigger -AtLogOn -User $qui
  $reglages = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
  $principal = New-ScheduledTaskPrincipal -UserId $qui -LogonType Interactive -RunLevel $Niveau
  Register-ScheduledTask -TaskName $Nom -Action $action -Trigger $declencheur -Settings $reglages -Principal $principal -Force | Out-Null
}

function Tache-Existe {
  param([string]$Nom)
  return ($null -ne (Get-ScheduledTask -TaskName $Nom -ErrorAction SilentlyContinue))
}

function Garde-En-Marche {
  $r = Wsl @('-d', $NomDistro, '--exec', 'pgrep', '-f', '^/bin/sleep infinity$') -Delai $DelaiWsl
  return ($r.Code -eq 0)
}

function Retirer-Tache {
  param([string]$Nom)
  if (Tache-Existe $Nom) { Unregister-ScheduledTask -TaskName $Nom -Confirm:$false }
}
