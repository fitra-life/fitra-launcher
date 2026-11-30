param([string]$Variante, [int]$Code, [double]$Duree = 0)
$ErrorActionPreference = 'Stop'
$dossierFitra = Join-Path $env:LOCALAPPDATA 'Fitra'
$nom = 'P-INSTALL-PUBLIEE-' + $Variante.ToUpper()
New-Item -ItemType Directory -Force -Path preuves-publiee | Out-Null
foreach ($f in @('journal.log', 'installation.json')) { Copy-Item (Join-Path $dossierFitra $f) ("preuves-publiee\$Variante-$f") -ErrorAction SilentlyContinue }
$mal = @()
$infos = @()
if ($Code -ne 0) { $mal += "code de sortie $Code" }
$etat = $null
try { $etat = Get-Content (Join-Path $dossierFitra 'installation.json') -Raw | ConvertFrom-Json } catch { $mal += 'installation.json illisible' }
$journal = ''
try { $journal = Get-Content (Join-Path $dossierFitra 'journal.log') -Raw } catch { $mal += 'journal.log illisible' }
if ($etat) {
  if ($null -eq $etat.sortie -or [int]$etat.sortie.code -ne 0) { $mal += 'installation.json : sortie.code n est pas 0' }
  $etapes = @($etat.etapes.PSObject.Properties)
  if ($etapes.Count -lt 5) { $mal += "installation.json : seulement $($etapes.Count) etapes" }
  $pasFaites = @($etapes | Where-Object { @('fait', 'saute') -notcontains [string]$_.Value.statut } | ForEach-Object { $_.Name })
  if ($pasFaites.Count -gt 0) { $mal += 'etapes pas faites : ' + ($pasFaites -join ', ') }
  $infos += "$($etapes.Count) etapes, toutes fait ou saute"
  $table = Get-Content (Join-Path $dossierFitra 'installateur\sources.json') -Raw | ConvertFrom-Json
  $sommeTable = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $dossierFitra 'installateur\sources.json')).Hash.ToLower()
  if ($sommeTable -ne 'b7ee76875e69fa43d582c6bfa4f2d60bc79383a667c5c26fddbd830cb5626c9d') { $mal += "la table utilisee n est pas la table publiee : $sommeTable" } else { $infos += "table utilisee = la table publiee (sha256 $sommeTable)" }
  $chez = @($table.paquets | Where-Object { $_.url -like 'https://fitra.life/*' })
  $ailleurs = @($table.paquets | Where-Object { $_.url -notlike 'https://*' })
  if ($ailleurs.Count -gt 0) { $mal += 'une adresse sans https dans la table utilisee : ' + ($ailleurs.id -join ', ') }
  foreach ($id in @('code', 'deps', 'python')) { if (@($chez | Where-Object { $_.id -eq $id }).Count -ne 1) { $mal += "le paquet $id ne vient pas de https://fitra.life/ dans la table utilisee" } }
  $infos += 'adresses fitra.life : ' + (($chez | ForEach-Object { $_.url }) -join ' ; ')
  foreach ($p in @(@('code', 'fitra-code-0.1.0-windows.tar.xz', '9fef4f11'), @('deps', 'fitra-deps-0.1.0-linux-x64.tar.xz', '74b616fb'))) {
    $f = Join-Path $dossierFitra ('telechargements\' + $p[1])
    if (-not (Test-Path $f)) { $mal += "$($p[1]) n est pas dans telechargements" }
    else {
      $h = (Get-FileHash -Algorithm SHA256 -LiteralPath $f).Hash.ToLower()
      if (-not $h.StartsWith($p[2])) { $mal += "$($p[0]) : somme $h, attendue $($p[2])..." } else { $infos += "$($p[0]) : sha256 $h" }
    }
    if ($journal -notmatch ('\[' + $p[0] + '\] telechargement')) { $mal += "[$($p[0])] pas telecharge dans ce run (le journal ne dit pas « telechargement »)" }
    if ($journal -match ('\[' + $p[0] + '\] deja telecharge')) { $mal += "[$($p[0])] etait deja la : ce n est pas un telechargement" }
    if ($journal -notmatch ('Signature verifiee : ' + [regex]::Escape($p[1]))) { $mal += "la signature de $($p[1]) n est pas verifiee" }
  }
  if ($journal -match 'minisign\.exe \(repli\)|repli sur minisign\.exe') { $mal += 'signatures verifiees par minisign.exe (repli), pas par le minisign Linux' }
  if (-not (Test-Path $env:LOCALAPPDATA)) { $mal += 'LOCALAPPDATA introuvable' }
  try { $dns = @(Get-DnsClientCache -Entry '*fitra.life*' -ErrorAction Stop | Select-Object -ExpandProperty Entry -Unique); $infos += 'cache DNS : ' + ($dns -join ', ') } catch { $infos += 'cache DNS : illisible' }
  if ($Code -eq 0) {
    $portOllama = [int]$etat.ports.ollama
    $ipVeth = [string](Get-NetIPAddress -AddressFamily IPv4 -InterfaceAlias 'vEthernet (WSL*)' -ErrorAction SilentlyContinue | Select-Object -First 1).IPAddress
    $ecoute = @(Get-NetTCPConnection -State Listen -LocalPort $portOllama -ErrorAction SilentlyContinue | ForEach-Object { [string]$_.LocalAddress })
    if (-not $ipVeth -or $ecoute.Count -eq 0) { $mal += "Ollama : pas d adresse de WSL ($ipVeth) ou rien n ecoute ($($ecoute -join ', '))" }
    elseif ($ecoute -contains '0.0.0.0' -or $ecoute -contains '::') { $mal += "Ollama ecoute sur TOUTES les adresses ($($ecoute -join ', '))" }
    elseif ($ecoute -notcontains $ipVeth) { $mal += "Ollama n ecoute pas sur l adresse de WSL $ipVeth ($($ecoute -join ', '))" }
    else { $infos += "Ollama n ecoute que sur $ipVeth, port $portOllama" }
    $regle = Get-NetFirewallRule -DisplayName 'Fitra - Ollama depuis WSL' -ErrorAction SilentlyContinue
    if (-not $regle) { $mal += 'la regle du pare-feu manque' }
    else {
      $filtreIf = $regle | Get-NetFirewallInterfaceFilter
      $filtreAdr = $regle | Get-NetFirewallAddressFilter
      if ($filtreIf.InterfaceAlias -notlike 'vEthernet (WSL*)' -or $filtreAdr.RemoteAddress -notcontains 'LocalSubnet') { $mal += "la regle du pare-feu vaut pour $($filtreIf.InterfaceAlias) et $($filtreAdr.RemoteAddress -join ', ')" }
      else { $infos += "pare-feu : interface $($filtreIf.InterfaceAlias), sous-reseau $($filtreAdr.RemoteAddress -join ', ')" }
    }
  }
}
if ($mal.Count -eq 0) { $r = "ok ($Duree min, sans modele, table embarquee, fichiers de fitra.life) : " + ($infos -join ' | ') } else { $r = 'echec : ' + ($mal -join ' ; ') }
[ordered]@{ $nom = $r } | ConvertTo-Json | Out-File -Encoding utf8 "preuves-publiee\resultat-$Variante.json"
Write-Host ($nom + ' : ' + $r)
if ($mal.Count -gt 0) { exit 1 }
