[CmdletBinding()]
param(
  [string]$Sources = '',
  [ValidateSet('auto', 'local', 'heberge')][string]$Coeur = 'auto',
  [ValidateSet('auto', 'nat', 'miroir')][string]$Reseau = 'auto',
  [string]$Createur = '',
  [switch]$Reprise,
  [switch]$SansModele,
  [switch]$AutoriserDescente,
  [switch]$Rapport
)

. (Join-Path $PSScriptRoot 'fitra-commun.ps1')

trap { Sortir $Code.Erreur ('Erreur inattendue : ' + $_.Exception.Message) }

function Destination-Valide {
  param([string]$Dest)
  if (-not $Dest) { return $false }
  if ($Dest.StartsWith('/') -or $Dest.Contains('\') -or $Dest.Contains(':')) { return $false }
  foreach ($c in $Dest.Split('/')) { if ($c -eq '' -or $c -eq '.' -or $c -eq '..') { return $false } }
  return ($Dest -match '^[A-Za-z0-9._/-]+$')
}

function Url-Permise {
  param([string]$Url)
  if (-not $Url -or $Url -match '[\s"''\\]') { return $false }
  try { $u = [Uri]$Url } catch { return $false }
  if (-not $u.IsAbsoluteUri -or $u.UserInfo -ne '' -or -not $u.Host) { return $false }
  if ($u.Scheme -eq 'https') { return $true }
  if ($u.Scheme -eq 'http') { return (@('127.0.0.1', 'localhost', '::1') -contains $u.Host) }
  return $false
}

function Cles-Publiques {
  param($Valeur)
  $cles = @($Valeur | ForEach-Object { [string]$_ })
  if ($cles.Count -lt 1 -or $cles.Count -gt 2) { return $null }
  foreach ($c in $cles) { if ($c -cnotmatch '^RW[A-Za-z0-9+/]{54}$') { return $null } }
  if ($cles.Count -eq 2 -and $cles[0] -ceq $cles[1]) { return $null }
  return ,$cles
}

function Somme-Texte {
  param([string]$Texte)
  $sha = [Security.Cryptography.SHA256]::Create()
  try { return (-join ($sha.ComputeHash((New-Object System.Text.UTF8Encoding($false)).GetBytes($Texte)) | ForEach-Object { $_.ToString('x2') })) } finally { $sha.Dispose() }
}

function Refuser-Sans-Pensees {
  param([string]$Pourquoi)
  Sortir $Code.Impossible ($Pourquoi + ' Le coeur heberge n est pas propose dans la beta, et sans modele ton IA ne pourrait pas penser : Fitra ne s installe pas ici.')
}

function Propriete {
  param($Objet, [string]$Nom)
  $p = $Objet.PSObject.Properties[$Nom]
  if ($null -eq $p) { return $null }
  return $p.Value
}

function Lire-Table {
  if (-not $Sources) { $script:Sources = Join-Path $PSScriptRoot 'sources.json' }
  if (-not (Test-Path $Sources)) { Sortir $Code.Table "Je ne trouve pas sources.json : $Sources" }
  try { $t = Get-Content -Path $Sources -Raw -Encoding UTF8 | ConvertFrom-Json } catch { Sortir $Code.Table "sources.json est illisible : $($_.Exception.Message)" }
  return $t
}

function Paquet {
  param($Table, [string]$Id)
  $p = @($Table.paquets | Where-Object { $_.id -eq $Id })
  if ($p.Count -ne 1) { Sortir $Code.Table "sources.json : le paquet $Id manque ou est en double." }
  return $p[0]
}

function Valider-Table {
  param($T, [string]$ModeCoeur)
  if ($T.version -ne 1 -or $T.plateforme -ne 'windows-x64') { Sortir $Code.Table "sources.json : version ou plateforme non prevue ($($T.version), $($T.plateforme))." }
  if ($T.profil -notmatch '^[A-Za-z0-9_-][A-Za-z0-9._-]{0,79}$') { Sortir $Code.Table "sources.json : nom de profil refuse : $($T.profil)" }
  $requis = @('minisign', 'minisign-linux', 'ubuntu', 'node', 'python', 'code', 'deps', 'ollama')
  $vus = @{}
  $pasRemplis = @()
  foreach ($p in @($T.paquets)) {
    if ($p.id -notmatch '^[a-z0-9-]{1,40}$') { Sortir $Code.Table "sources.json : identifiant de paquet refuse : $($p.id)" }
    if ($vus.ContainsKey($p.id)) { Sortir $Code.Table "sources.json : le paquet $($p.id) est en double." }
    $vus[$p.id] = $true
    if ($requis -notcontains $p.id) { continue }
    if (Propriete $p 'a_remplir') { $pasRemplis += $p.id; continue }
    if (@('windows', 'wsl') -notcontains $p.cote) { Sortir $Code.Table "sources.json : $($p.id) : cote refuse ($($p.cote))." }
    if ([string]$p.sha256 -notmatch '^[0-9a-f]{64}$') { Sortir $Code.Table "sources.json : $($p.id) : somme SHA-256 invalide." }
    if ([int64]$p.taille -lt 1 -or [int64]$p.taille -gt 21474836480) { Sortir $Code.Table "sources.json : $($p.id) : taille invalide." }
    if (-not (Url-Permise $p.url)) { Sortir $Code.Table "sources.json : $($p.id) : adresse refusee (https obligatoire, pas d'identifiant)." }
    if (-not (Destination-Valide $p.dest)) { Sortir $Code.Table "sources.json : $($p.id) : destination refusee ($($p.dest))." }
    $v = Propriete $p 'verifie'
    if ($v -and -not (Destination-Valide $v)) { Sortir $Code.Table "sources.json : $($p.id) : fichier verifie refuse ($v)." }
    $sv = Propriete $p 'sha256_verifie'
    if (($p.id -eq 'minisign-linux' -or $sv) -and [string]$sv -notmatch '^[0-9a-f]{64}$') { Sortir $Code.Table "sources.json : $($p.id) : somme du fichier verifie invalide." }
    $s = Propriete $p 'signature_url'
    if ($s -and -not (Url-Permise $s)) { Sortir $Code.Table "sources.json : $($p.id) : adresse de signature refusee." }
    if ($s -and -not (Cles-Publiques $T.cle_publique)) { Sortir $Code.Table 'sources.json : la cle publique minisign (une, ou deux au plus) manque ou est illisible.' }
  }
  foreach ($r in $requis) { if (-not $vus.ContainsKey($r)) { Sortir $Code.Table "sources.json : le paquet requis $r manque." } }
  if ($pasRemplis.Count -gt 0) { Sortir $Code.Table ('Cette table n est pas prete : la Release n a pas rempli ' + ($pasRemplis -join ', ') + '. Je ne telecharge rien.') }
  if ($T.version_code -notmatch '^\d+\.\d+\.\d+$') { Sortir $Code.Table "sources.json : version_code illisible ($($T.version_code))." }
  if ($T.wsl.installateur_linux -notmatch '^[A-Za-z0-9._/-]+$' -or $T.wsl.filtre -notmatch '^[A-Za-z0-9._/-]+$' -or $T.wsl.profils -notmatch '^[A-Za-z0-9._/-]+$') { Sortir $Code.Table 'sources.json : un chemin de la section wsl est refuse.' }
  if ($T.wsl.juge -notmatch '^[A-Za-z0-9._/-]+$' -or $T.wsl.naissance -notmatch '^[A-Za-z0-9._/-]+$' -or $T.wsl.filtre -notmatch '/filtre-identite\.json$' -or ($T.wsl.juge + '/' + $T.wsl.naissance) -match '(^|/)\.\.(/|$)') { Sortir $Code.Table 'sources.json : le juge du dictionnaire (wsl.juge, wsl.naissance, wsl.filtre) est refuse.' }
  foreach ($s in @($T.wsl.services)) { if ($s -notmatch '^[A-Za-z0-9@._-]+$') { Sortir $Code.Table "sources.json : nom de service refuse : $s" } }
  if ($ModeCoeur -eq 'local' -and -not $SansModele) {
    $m = $T.modele
    if ($null -eq $m) { Sortir $Code.Table 'sources.json : coeur local demande, mais la table ne contient pas de modele.' }
    if ($m.nom -notmatch '^[A-Za-z0-9._-]{1,80}$' -or $m.tag -notmatch '^[A-Za-z0-9._-]{1,80}$') { Sortir $Code.Table 'sources.json : nom ou etiquette du modele refuse.' }
    if (-not (Url-Permise ([string]$m.registre)) -or -not ([string]$m.registre).EndsWith('/library/')) { Sortir $Code.Table 'sources.json : l adresse du registre du modele est refusee.' }
    if ([string]$m.manifeste_sha256 -notmatch '^[0-9a-f]{64}$' -or -not [string]$m.manifeste_texte -or (Somme-Texte $m.manifeste_texte) -ne [string]$m.manifeste_sha256) { Sortir $Code.Table 'sources.json : le manifeste du modele n a pas la somme de la table.' }
    try { $man = [string]$m.manifeste_texte | ConvertFrom-Json } catch { Sortir $Code.Table 'sources.json : le manifeste du modele est illisible.' }
    $duManifeste = @(@($man.config) + @($man.layers) | ForEach-Object { ([string]$_.digest).Replace('sha256:', '') + '/' + [string]$_.size } | Sort-Object)
    $deLaTable = @(@($m.blobs) | ForEach-Object { [string]$_.sha256 + '/' + [string]$_.taille } | Sort-Object)
    if (($duManifeste -join ',') -ne ($deLaTable -join ',')) { Sortir $Code.Table 'sources.json : les morceaux du modele ne sont pas ceux de son manifeste.' }
    foreach ($b in @($m.blobs)) {
      if ([string]$b.sha256 -notmatch '^[0-9a-f]{64}$' -or [int64]$b.taille -lt 1 -or -not (Url-Permise $b.url)) { Sortir $Code.Table 'sources.json : un morceau du modele est refuse (somme, taille ou adresse).' }
      if ($b.url -ne ([string]$m.registre + $m.nom + '/blobs/sha256:' + $b.sha256)) { Sortir $Code.Table 'sources.json : un morceau du modele n est pas a son adresse dans le registre (adresse par contenu).' }
    }
  }
}

function Place-Fitra-Go {
  $s = [int64]0
  if (Test-Path -LiteralPath $D.Racine) {
    try { foreach ($f in [IO.Directory]::EnumerateFiles($D.Racine, '*', [IO.SearchOption]::AllDirectories)) { try { $s += (New-Object IO.FileInfo($f)).Length } catch { } } } catch { }
  }
  return [math]::Round($s / 1GB, 1)
}

function Besoin-Disque-Go {
  param([double]$SeuilGo, [double]$DejaGo)
  $b = $SeuilGo - $DejaGo
  if ($b -lt 0) { $b = 0 }
  return [math]::Round($b, 1)
}

function Verifier-Machine {
  param($T)
  $ex = $T.exigences
  $os = Get-CimInstance Win32_OperatingSystem
  $cs = Get-CimInstance Win32_ComputerSystem
  $build = [int]$os.BuildNumber
  $ramGo = [math]::Round($cs.TotalPhysicalMemory / 1GB, 1)
  $arch = $env:PROCESSOR_ARCHITECTURE
  if ($env:PROCESSOR_ARCHITEW6432) { $arch = $env:PROCESSOR_ARCHITEW6432 }
  $lecteur = (Split-Path -Qualifier $D.Racine).TrimEnd(':')
  $libreGo = [math]::Round((Get-PSDrive -Name $lecteur).Free / 1GB, 1)
  Journal "Machine : $($os.Caption), build $build, $arch, $ramGo Go de memoire, $libreGo Go libres sur $lecteur"

  if ($arch -ne 'AMD64') { Sortir $Code.Impossible "Ce PC n'a pas un processeur x64 ($arch) : Windows sur ARM n'est pas pris en charge pour l'instant." }
  if ($build -lt [int]$ex.windows_build_minimum) { Sortir $Code.Impossible "Windows est trop ancien (build $build) : WSL2 demande au moins le build $($ex.windows_build_minimum). Fais les mises a jour de Windows." }
  $dejaGo = Place-Fitra-Go
  $besoinGo = Besoin-Disque-Go ([double]$ex.disque_libre_go) $dejaGo
  if ($libreGo -lt $besoinGo) { Sortir $Code.Impossible "Il faut encore $besoinGo Go libres sur $lecteur pour Fitra (il lui faut $($ex.disque_libre_go) Go en tout, et il en occupe deja $dejaGo) : il n'y en a que $libreGo. Libere de la place, puis relance." }
  $connecte = $cs.UserName
  $moi = $env:USERDOMAIN + '\' + $env:USERNAME
  if ($connecte -and ($connecte -ne $moi)) {
    Sortir $Code.Impossible "Ce programme tourne sous $moi, mais la session ouverte est celle de $connecte : Fitra s'installerait chez le mauvais utilisateur. Relance-le depuis ta propre session."
  }
  $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
  if ($cpu.VirtualizationFirmwareEnabled -eq $false -and -not $cs.HypervisorPresent) {
    Journal 'La virtualisation semble eteinte (BIOS), ou ce PC est une machine virtuelle sans virtualisation imbriquee : je continue, la vraie mesure est le demarrage de WSL.' 'ATTENTION'
  }
  if ((Distro-Existe) -and -not (Distro-Est-La-Notre)) {
    Sortir $Code.Impossible "Une distribution WSL nommee $NomDistro existe deja et n'est pas la notre : je n'y touche pas. Renomme-la ou exporte-la, puis relance."
  }
  $mode = $Coeur
  if ($mode -eq 'heberge') { Sortir $Code.Impossible 'Le coeur heberge n est pas propose dans la beta : Fitra pense avec son petit modele, sur ce PC (le coeur local).' }
  $faible = @()
  if ($ramGo -lt [double]$ex.memoire_min_local_go) { $faible += "au moins $($ex.memoire_min_local_go) Go de memoire (ce PC en a $ramGo)" }
  if ($build -lt [int]$ex.windows_build_local) { $faible += "Windows 10 22H2 (build $($ex.windows_build_local)) ou plus recent (ce PC : build $build)" }
  if ($faible.Count -gt 0) { Refuser-Sans-Pensees ('Ce PC est trop faible pour Fitra : son petit modele (le coeur local) demande ' + ($faible -join ' et ') + '.') }
  $mode = 'local'
  $res = $Reseau
  if ($res -eq 'auto') { $res = 'nat' }
  if ($res -eq 'miroir' -and (Lire-Etat).parametres['reseau_repli'] -eq 'nat') { Journal 'Le mode miroir a deja echoue sur ce PC : je garde le NAT.' 'ATTENTION'; $res = 'nat' }
  Journal "Coeur : $mode ; reseau de WSL : $res"
  return @{ coeur = $mode; reseau = $res; build = $build }
}

function Port-Libre {
  param([int]$Depart, [int[]]$Interdits)
  $occupes = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $_.LocalPort })
  for ($p = $Depart; $p -lt ($Depart + 200); $p++) {
    if ($Interdits -contains $p) { continue }
    if ($occupes -contains $p) { continue }
    return $p
  }
  throw "Aucun port libre a partir de $Depart"
}

function Ports-Choisis {
  param($T)
  $e = Lire-Etat
  if ($e.ContainsKey('ports')) { return $e.ports }
  $interdits = [int[]]@($T.ports.interdits)
  $c = Port-Libre ([int]$T.ports.cockpit_depart) $interdits
  $o = Port-Libre ([int]$T.ports.ollama_depart) ($interdits + @($c))
  $e['ports'] = @{ cockpit = $c; ollama = $o }
  Ecrire-Etat $e
  Journal "Ports choisis : cockpit $c, Ollama $o (jamais un port reserve : voir ports.interdits dans sources.json)."
  return $e.ports
}

function Nom-Fichier {
  param([string]$Url)
  $nom = ([Uri]$Url).Segments[-1]
  if ($nom -notmatch '^[A-Za-z0-9._-]{1,120}$') { Sortir $Code.Table "Nom de fichier refuse dans l'adresse : $nom" }
  return $nom
}

function Fichier-Conforme {
  param([string]$Chemin, [string]$Sha256, [int64]$Taille)
  if (-not (Test-Path -LiteralPath $Chemin)) { return $false }
  if ((Get-Item -LiteralPath $Chemin).Length -ne $Taille) { return $false }
  return ((Get-FileHash -Algorithm SHA256 -LiteralPath $Chemin).Hash.ToLower() -eq $Sha256.ToLower())
}

function Telecharger-Avec-Reprise {
  param([string]$Url, [string]$Part, [int64]$Taille)
  $deja = 0
  if ($Taille -gt 0 -and (Test-Path -LiteralPath $Part)) { $deja = (Get-Item -LiteralPath $Part).Length }
  if ($Taille -le 0 -and (Test-Path -LiteralPath $Part)) { Remove-Item -LiteralPath $Part -Force }
  if ($deja -gt $Taille) { Remove-Item -LiteralPath $Part -Force; $deja = 0 }
  if ($Taille -gt 0 -and $deja -eq $Taille) { return }
  $req = [Net.HttpWebRequest]::Create($Url)
  $req.UserAgent = 'Fitra-installateur'
  $req.Timeout = 30000
  $req.ReadWriteTimeout = 60000
  if ($deja -gt 0) { $req.AddRange([int64]$deja) }
  $rep = $req.GetResponse()
  try {
    $ouverture = [IO.FileMode]::Create
    if ($deja -gt 0) {
      if ([int]$rep.StatusCode -eq 206) { $ouverture = [IO.FileMode]::Append } else { $deja = 0 }
    }
    $fs = New-Object IO.FileStream($Part, $ouverture, [IO.FileAccess]::Write)
    try {
      $flux = $rep.GetResponseStream()
      $tampon = New-Object byte[] (1024 * 1024)
      $total = $deja
      $dernier = Get-Date
      while (($n = $flux.Read($tampon, 0, $tampon.Length)) -gt 0) {
        $fs.Write($tampon, 0, $n)
        $total += $n
        if ($Taille -gt 0 -and ((Get-Date) - $dernier).TotalSeconds -ge 10) {
          Journal ('   ' + [math]::Round(100 * $total / $Taille) + ' %')
          $dernier = Get-Date
        }
      }
    } finally { $fs.Dispose() }
  } finally { $rep.Close() }
}

function Telecharger-Fichier {
  param([string]$Url, [string]$Sha256, [int64]$Taille, [string]$Dest, [string]$Id)
  if (Fichier-Conforme $Dest $Sha256 $Taille) { Journal "[$Id] deja telecharge et verifie."; return }
  if (Test-Path -LiteralPath $Dest) { Remove-Item -LiteralPath $Dest -Force }
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Dest) | Out-Null
  $part = $Dest + '.part'
  Journal ("[$Id] telechargement (" + [math]::Round($Taille / 1MB) + ' Mo)')
  for ($essai = 1; $essai -le 3; $essai++) {
    try { Telecharger-Avec-Reprise $Url $part $Taille; break }
    catch {
      Journal "[$Id] essai $essai : $($_.Exception.Message)" 'ATTENTION'
      if ($essai -eq 3) { throw }
      Start-Sleep -Seconds (5 * $essai)
    }
  }
  if (-not (Fichier-Conforme $part $Sha256 $Taille)) {
    Remove-Item -LiteralPath $part -Force
    Sortir $Code.Somme "[$Id] la somme SHA-256 ou la taille ne correspond pas a sources.json : fichier refuse et supprime."
  }
  Move-Item -LiteralPath $part -Destination $Dest -Force
}

function Telecharger-Paquet {
  param($P)
  $dest = Join-Path $D.Telechargements (Nom-Fichier $P.url)
  Telecharger-Fichier $P.url $P.sha256 ([int64]$P.taille) $dest $P.id
  return $dest
}

function Chemin-Minisign {
  $p = Paquet $script:Table 'minisign'
  return (Join-Path (Join-Path $Racine $p.dest.Replace('/', '\')) $p.verifie.Replace('/', '\'))
}

function Normaliser-Signature {
  param([string]$Chemin)
  $t = [IO.File]::ReadAllText($Chemin)
  if ($t.TrimStart().StartsWith('untrusted comment:')) { return $Chemin }
  try { $decode = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($t.Trim())) } catch { return $Chemin }
  if (-not $decode.TrimStart().StartsWith('untrusted comment:')) { return $Chemin }
  $sortie = $Chemin + '.minisig'
  [IO.File]::WriteAllText($sortie, $decode, (New-Object System.Text.UTF8Encoding($false)))
  return $sortie
}

$MinisignRacine = '/usr/local/lib/fitra/minisign'
$PoserMinisign = 'set -e; t=$(/usr/bin/mktemp -d); /usr/bin/tar -xzf $1 -C $t --strip-components=$2 --no-same-owner; /usr/bin/install -D -o root -g root -m 0755 $t/$3 $4; /usr/bin/rm -rf $t'
$SommeRacine = 'IFS=; set -f; cd ~' + $Utilisateur + ' && test ! -L $1 && test -f $1 && exec /usr/bin/sha256sum -- $1'

function Somme-Racine {
  param([string]$Chemin)
  $s = Wsl @('-d', $NomDistro, '-u', 'root', '--cd', '/', '--exec', '/usr/bin/env', '-i', '/usr/bin/sh', '-c', $SommeRacine, 'sh', $Chemin)
  if ($s.Code -ne 0) { return '' }
  return $s.Sortie.Trim().Split(' ')[0].ToLower()
}

function Minisign-Linux {
  $p = Paquet $script:Table 'minisign-linux'
  if (-not (Somme-Racine $MinisignRacine)) {
    $tar = Chemin-Linux (Telecharger-Paquet $p)
    $r = Wsl @('-d', $NomDistro, '-u', 'root', '--cd', '/', '--exec', '/usr/bin/env', '-i', '/usr/bin/sh', '-c', $PoserMinisign, 'sh', $tar, [string]$p.strip, $p.verifie, $MinisignRacine)
    if ($r.Code -ne 0) { Journal "Le minisign Linux ne se pose pas (code $($r.Code)) : $($r.Sortie)" 'ATTENTION'; return $null }
  }
  if ((Somme-Racine $MinisignRacine) -ne ([string]$p.sha256_verifie).ToLower()) { Sortir $Code.Signature "Le minisign de la distribution n'a pas la somme de sources.json : je refuse de verifier les signatures avec lui." }
  return $MinisignRacine
}

function Verifier-Signature {
  param([string]$Fichier, [string]$SigFichier, $Cles)
  $sig = Normaliser-Signature $SigFichier
  $derniere = 'aucune cle publique valide'
  $linux = Minisign-Linux
  if ($linux) { $fLinux = Chemin-Linux $Fichier; $sLinux = Chemin-Linux $sig }
  else { Journal 'Le minisign Linux manque dans la distribution : je verifie la signature avec minisign.exe (repli).' 'ATTENTION' }
  foreach ($cle in (Cles-Publiques $Cles)) {
    $r = $null
    if ($linux) { $r = Wsl @('-d', $NomDistro, '-u', 'root', '--cd', '/', '--exec', '/usr/bin/env', '-i', $linux, '-V', '-P', $cle, '-m', $fLinux, '-x', $sLinux) }
    if ($r -and ($r.Code -eq 126 -or $r.Code -eq 127)) { Journal ('Le minisign Linux ne peut pas s executer (code ' + $r.Code + ') : repli sur minisign.exe.') 'ATTENTION'; $r = $null }
    if ($null -eq $r) { $r = Executer (Chemin-Minisign) @('-V', '-P', $cle, '-m', $Fichier, '-x', $sig) }
    if ($r.Code -eq 0) {
      Journal ('Signature verifiee : ' + (Split-Path -Leaf $Fichier))
      return
    }
    $derniere = $r.Sortie
  }
  Sortir $Code.Signature ('La signature de ' + (Split-Path -Leaf $Fichier) + " est fausse ou absente : fichier refuse. ($derniere)")
}

function Extraire-Zip {
  param([string]$Zip, [string]$Dest, [string]$Verifie)
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $a = [IO.Compression.ZipFile]::OpenRead($Zip)
  try {
    foreach ($e in $a.Entries) {
      if ($e.FullName -match '(^|[\\/])\.\.([\\/]|$)' -or [IO.Path]::IsPathRooted($e.FullName) -or $e.FullName.Contains(':')) {
        Sortir $Code.Somme "Archive refusee : chemin dangereux ($($e.FullName))."
      }
    }
  } finally { $a.Dispose() }
  $tmp = $Dest + '.extraction'
  Supprimer-Dans-Fitra $tmp
  [IO.Compression.ZipFile]::ExtractToDirectory($Zip, $tmp)
  if (-not (Test-Path (Join-Path $tmp $Verifie.Replace('/', '\')))) { Supprimer-Dans-Fitra $tmp; Sortir $Code.Somme "Archive refusee : $Verifie n'y est pas." }
  Supprimer-Dans-Fitra $Dest
  Move-Item -LiteralPath $tmp -Destination $Dest
}

function Installer-Paquet-Wsl {
  param($T, $P)
  $fichier = Telecharger-Paquet $P
  $urlSig = Propriete $P 'signature_url'
  if ($urlSig) {
    $sig = $fichier + '.sig'
    if (Test-Path -LiteralPath $sig) { Remove-Item -LiteralPath $sig -Force }
    Telecharger-Avec-Reprise $urlSig ($sig + '.part') 0
    Move-Item -LiteralPath ($sig + '.part') -Destination $sig -Force
    if ((Get-Item -LiteralPath $sig).Length -gt 4096) { Sortir $Code.Signature "La signature de $($P.id) est trop grosse pour en etre une." }
    Verifier-Signature $fichier $sig $T.cle_publique
  }
  $nom = Nom-Fichier $P.url
  Wsl @('-d', $NomDistro, '-u', $Utilisateur, '--cd', '~', '--exec', 'mkdir', '-p', '.fitra/telechargements') -Delai $DelaiWsl | Out-Null
  Vers-Fitra $fichier ('.fitra/telechargements/' + $nom) | Out-Null
  if ((Somme-Racine ('.fitra/telechargements/' + $nom)) -ne ([string]$P.sha256).ToLower()) {
    Sortir $Code.Somme "[$($P.id)] la somme refaite dans la distribution ne correspond pas : archive refusee, rien n'est extrait."
  }
  $strip = Propriete $P 'strip'
  if (-not $strip) { $strip = 0 }
  $dest = $P.dest
  $verifie = Propriete $P 'verifie'
  $test = ''
  if ($verifie) { $test = " && test -e '$dest.tmp/$verifie'" }
  $cmd = "cd ~/.fitra && rm -rf '$dest.tmp' && mkdir -p '$dest.tmp' && tar -xf 'telechargements/$nom' -C '$dest.tmp' --strip-components=$strip$test && rm -rf '$dest' && mv '$dest.tmp' '$dest'"
  $x = Dans-Distro $cmd
  if ($x.Code -ne 0) { throw "Extraction de $nom : code $($x.Code) : $($x.Sortie)" }
  Journal "[$($P.id)] extrait dans ~/.fitra/$dest"
}

function Fonction-Etat {
  $f = Get-WindowsOptionalFeature -Online -FeatureName 'VirtualMachinePlatform' -ErrorAction SilentlyContinue
  if ($null -eq $f) { return 'inconnue' }
  return [string]$f.State
}

function Fonctions-Pretes {
  $etat = Fonction-Etat
  if ($etat -ne 'inconnue' -and $etat -ne 'Enabled') { return $false }
  $v = Wsl @('--version') -Delai $DelaiWsl
  return ($v.Code -eq 0)
}

function Activer-Fonctions {
  $r = Wsl @('--install', '--no-distribution') -Afficher
  if ($r.Code -ne 0) {
    Journal 'wsl --install a echoue (Windows 10 ancien ?) : j active les deux fonctions de Windows a la main.' 'ATTENTION'
    Executer 'dism.exe' @('/online', '/enable-feature', '/featurename:Microsoft-Windows-Subsystem-Linux', '/all', '/norestart') -Afficher | Out-Null
    Executer 'dism.exe' @('/online', '/enable-feature', '/featurename:VirtualMachinePlatform', '/all', '/norestart') -Afficher | Out-Null
  }
}

function Demander-Redemarrage {
  param([string]$Raison)
  $e = Lire-Etat
  $e['redemarrage'] = @{ date = (Date-Texte); raison = $Raison }
  Ecrire-Etat $e
  $script = Join-Path $D.Installateur 'installer-fitra.ps1'
  $arguments = '-NoProfile -ExecutionPolicy Bypass -File "' + $script + '" -Reprise'
  Enregistrer-Tache-Au-Logon $TachesNoms.Reprise 'powershell.exe' $arguments 'Highest'
  Journal 'Une tache planifiee reprendra l installation a ta prochaine ouverture de session.'
  Sortir $Code.Redemarrage "Redemarre le PC maintenant ($Raison) : l'installation reprendra toute seule quand tu rouvriras ta session."
}

function Ecran-Virtualisation {
  Write-Host ''
  Write-Host '================================================================' -ForegroundColor Yellow
  Write-Host ' Ce PC ne peut pas lancer WSL2 : la virtualisation est absente ou éteinte.' -ForegroundColor Yellow
  Write-Host '================================================================' -ForegroundColor Yellow
  Write-Host ' Déjà fait : la plateforme de machine virtuelle de Windows est activée, et le PC a redémarré.'
  Write-Host ' Ce qui reste à essayer, dans cet ordre :'
  Write-Host '   1. Dans le BIOS du PC, allume la virtualisation (Intel : VT-x / Virtualization Technology ; AMD : SVM Mode), puis relance ce programme.'
  Write-Host '   2. Si ce PC est une machine virtuelle : active la virtualisation imbriquée dans le logiciel qui la fait tourner.'
  Write-Host '   3. Sinon, Fitra ne peut pas vivre sur ce PC pour l instant.'
  Write-Host ' Rien n est perdu : relance ce programme quand c est fait, il reprend où il s est arrêté.'
  Sortir $Code.Virtualisation 'WSL2 ne peut pas demarrer : la virtualisation est absente ou eteinte (BIOS, ou machine virtuelle sans virtualisation imbriquee).'
}

function Traiter-Erreur-Wsl {
  param($R, [string]$Contexte)
  $classe = Classer-Sortie-Wsl $R.Sortie
  $extrait = $R.Sortie
  if ($extrait.Length -gt 600) { $extrait = $extrait.Substring(0, 600) }
  Journal "wsl.exe a echoue ($Contexte), code $($R.Code), classe $classe : $extrait" 'ERREUR'
  if ($classe -eq 'redemarrage') { Demander-Redemarrage "WSL demande un redemarrage ($Contexte)" }
  if ($classe -eq 'virtualisation') {
    $e = Lire-Etat
    $dejaRedemarre = $false
    if ($e.ContainsKey('redemarrage')) { $dejaRedemarre = ((Lire-Date $e.redemarrage.date) -lt (Get-CimInstance Win32_OperatingSystem).LastBootUpTime) }
    if ((Fonction-Etat) -eq 'Enabled' -or $dejaRedemarre) { Ecran-Virtualisation }
    Activer-Fonctions
    Demander-Redemarrage 'activation de la plateforme de machine virtuelle'
  }
  throw "wsl.exe a echoue ($Contexte) : code $($R.Code)"
}

function Reseau-Voulu {
  param($Machine)
  return $Machine.reseau
}

function Mettre-A-Jour-Wslconfig {
  param([string]$Reseau)
  $conf = Join-Path $env:USERPROFILE '.wslconfig'
  $sauve = $conf + '.avant-fitra'
  $lignes = @()
  if (Test-Path $conf) {
    if (-not (Test-Path $sauve)) { Copy-Item -Path $conf -Destination $sauve }
    $lignes = @(Get-Content -Path $conf -Encoding UTF8)
  }
  $sans = @($lignes | Where-Object { $_ -notmatch '# fitra\s*$' })
  if ($Reseau -ne 'miroir') {
    if ($sans.Count -eq $lignes.Count) { return $false }
    [IO.File]::WriteAllLines($conf, [string[]]$sans, (New-Object System.Text.UTF8Encoding($false)))
    return $true
  }
  $sortie = @()
  $dedans = $false
  $pose = $false
  foreach ($l in $sans) {
    if ($l -match '^\s*\[') {
      if ($dedans -and -not $pose) { $sortie += 'networkingMode=mirrored # fitra'; $pose = $true }
      $dedans = ($l -match '^\s*\[wsl2\]\s*$')
    }
    if ($dedans -and $l -match '^\s*networkingMode\s*=') { continue }
    $sortie += $l
  }
  if ($dedans -and -not $pose) { $sortie += 'networkingMode=mirrored # fitra'; $pose = $true }
  if (-not $pose) { $sortie += '[wsl2]'; $sortie += 'networkingMode=mirrored # fitra' }
  [IO.File]::WriteAllLines($conf, [string[]]$sortie, (New-Object System.Text.UTF8Encoding($false)))
  return $true
}

function Wslconfig-Conforme {
  param([string]$Reseau)
  $conf = Join-Path $env:USERPROFILE '.wslconfig'
  $marque = (Test-Path $conf) -and [bool](Select-String -Path $conf -Pattern 'networkingMode=mirrored # fitra' -Quiet)
  if ($Reseau -eq 'miroir') { return $marque }
  return (-not $marque)
}

function Appliquer-Wslconfig {
  $r = Wsl @('--list', '--running', '--quiet') -Delai $DelaiWsl
  $lignes = @($r.Sortie -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
  $enMarche = @((Distros-Connues) | Where-Object { $lignes -contains $_ })
  $autres = @($enMarche | Where-Object { $_ -ne $NomDistro })
  if ($autres.Count -gt 0) {
    Sortir $Code.AutreWslEnMarche ('Une autre distribution WSL tourne (' + ($autres -join ', ') + ') : ferme-la, puis relance ce programme. Je ne coupe pas WSL sous elle.')
  }
  if ($enMarche.Count -gt 0) { Wsl @('--shutdown') -Delai $DelaiWsl | Out-Null; Start-Sleep -Seconds 8 }
}

function Reseau-Distro-Present {
  $r = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', 'ip route show default | grep -q .') -Delai $DelaiWsl
  return ($r.Code -eq 0)
}

function Assurer-Reseau-Wsl {
  param($Machine)
  if (Reseau-Distro-Present) { return }
  if ($Machine.reseau -eq 'miroir') {
    Journal "Le mode miroir de WSL ne marche pas sur ce PC (WSL a bascule sur 'None' : pas de reseau dans la distribution) : je repasse en NAT." 'ATTENTION'
    Mettre-A-Jour-Wslconfig 'nat' | Out-Null
    $Machine.reseau = 'nat'
    $e = Lire-Etat
    $e.parametres['reseau'] = 'nat'
    $e.parametres['reseau_repli'] = 'nat'
    Ecrire-Etat $e
    Appliquer-Wslconfig
    $r = Wsl @('-d', $NomDistro, '--exec', '/bin/true') -Delai $DelaiWsl
    if ($r.Code -ne 0) { Traiter-Erreur-Wsl $r 'redemarrage de la distribution en NAT' }
    if (Reseau-Distro-Present) { Journal 'Le reseau de WSL est en NAT : la distribution a le reseau.'; return }
  }
  Sortir $Code.Erreur 'La distribution Fitra n a pas de reseau, meme en NAT : verifie ta connexion a Internet, et un VPN ou un pare-feu qui bloquerait WSL, puis relance ce programme (il reprend ou il s est arrete).'
}

function Ecrire-Fichier-Distro {
  param([string]$Nom, [string]$Texte, [string]$Cible, [string]$Mode)
  $tmp = Join-Path $D.Installateur $Nom
  Ecrire-Texte-LF $tmp $Texte
  $src = Chemin-Linux $tmp
  $r = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'install', '-D', '-m', $Mode, $src, $Cible)
  if ($r.Code -ne 0) { throw "Installation de $Cible : code $($r.Code) : $($r.Sortie)" }
}

function Texte-Wsl-Conf {
  $t = @'
[boot]
systemd=true

[user]
default={utilisateur}

[automount]
enabled=true
root=/mnt/ferme/
options="uid=0,gid=0,umask=077"

[network]
generateResolvConf=false

[interop]
enabled=false
appendWindowsPath=false
'@
  return ($t.Replace("`r`n", "`n").Replace('{utilisateur}', $Utilisateur) + "`n")
}

function Texte-Fermer-Partage {
  $t = @'
#!/bin/sh
P=/mnt/ferme
MODE=prefixe
SRC=$P/wsl
if ! /usr/bin/mountpoint -q $P/wsl; then
  if /usr/bin/mountpoint -q /mnt/wsl; then MODE=surmontage; SRC=/mnt/wsl; else MODE=aucun; SRC=; fi
fi
RES=absent
if [ -n "$SRC" ] && [ -L "$SRC/resolv.conf" ]; then RES=refuse-lien
elif [ -n "$SRC" ] && [ -f "$SRC/resolv.conf" ]; then
  if /usr/bin/timeout 5 /usr/bin/dd if="$SRC/resolv.conf" of=/etc/.fitra-resolv.tmp iflag=nofollow bs=65536 count=1 status=none; then
    /usr/bin/chown root:root /etc/.fitra-resolv.tmp && /usr/bin/chmod 0644 /etc/.fitra-resolv.tmp && /usr/bin/mv -f -T /etc/.fitra-resolv.tmp /etc/resolv.conf && RES=copie
  else RES=refuse; /usr/bin/rm -f /etc/.fitra-resolv.tmp; fi
fi
if [ "$RES" != copie ]; then /usr/bin/rm -f /etc/resolv.conf; : > /etc/resolv.conf; /usr/bin/chmod 0644 /etc/resolv.conf; fi
for w in /mnt/wsl /mnt/wslg; do
  if /usr/bin/mountpoint -q $w; then
    /usr/bin/mount --make-private $w && /usr/bin/mount -t tmpfs -o mode=0700,uid=0,gid=0,size=64k fitra-ferme $w && MODE=surmontage
  elif [ -d $w ]; then
    /usr/bin/chmod 0700 $w
  fi
done
echo "mode=$MODE resolv=$RES" > /run/fitra-partage.etat
/usr/bin/chmod 0644 /run/fitra-partage.etat
'@
  return ($t.Replace("`r`n", "`n") + "`n")
}

function Texte-Unite-Partage {
  $t = @'
[Unit]
Description=Fitra : le partage de WSL ferme aux utilisateurs, et un resolv.conf a root (a chaque demarrage)
DefaultDependencies=no
After=local-fs.target
Before=sysinit.target systemd-user-sessions.service nss-lookup.target network.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/lib/fitra/fermer-partage.sh

[Install]
WantedBy=sysinit.target
'@
  return ($t.Replace("`r`n", "`n") + "`n")
}

function Wsl-Conf-Conforme {
  $attendu = Join-Path $D.Installateur 'wsl.conf.attendu'
  Ecrire-Texte-LF $attendu (Texte-Wsl-Conf)
  $somme = (Get-FileHash -Algorithm SHA256 -LiteralPath $attendu).Hash.ToLower()
  $s = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', 'sha256sum /etc/wsl.conf') -Delai $DelaiWsl
  if ($s.Code -ne 0 -or $s.Sortie.Trim().Split(' ')[0].ToLower() -ne $somme) { return (Wsl-Conf-Manque 'wsl.conf absent ou pas le texte attendu') }
  $attenduU = Join-Path $D.Installateur 'fitra-partage.service.attendu'
  Ecrire-Texte-LF $attenduU (Texte-Unite-Partage)
  $sommeU = (Get-FileHash -Algorithm SHA256 -LiteralPath $attenduU).Hash.ToLower()
  $u = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', 'sha256sum /etc/systemd/system/fitra-partage.service') -Delai $DelaiWsl
  if ($u.Code -ne 0 -or $u.Sortie.Trim().Split(' ')[0].ToLower() -ne $sommeU) { return (Wsl-Conf-Manque 'fitra-partage.service absent ou pas le texte attendu') }
  $attenduS = Join-Path $D.Installateur 'fermer-partage.sh.attendu'
  Ecrire-Texte-LF $attenduS (Texte-Fermer-Partage)
  $sommeS = (Get-FileHash -Algorithm SHA256 -LiteralPath $attenduS).Hash.ToLower()
  $f = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', 'sha256sum /usr/local/lib/fitra/fermer-partage.sh') -Delai $DelaiWsl
  if ($f.Code -ne 0 -or $f.Sortie.Trim().Split(' ')[0].ToLower() -ne $sommeS) { return (Wsl-Conf-Manque 'fermer-partage.sh absent ou pas le texte attendu') }
  $fermes = 'm() { echo manque=$1; exit 1; }; p=/mnt/ferme; test -L /etc/systemd/system/sysinit.target.wants/fitra-partage.service || m lien-sysinit; i=0; while [ ! -e /run/fitra-partage.etat ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done; test -e /run/fitra-partage.etat || m etat-absent; grep -Eq ''^mode=(prefixe|surmontage) resolv=copie$'' /run/fitra-partage.etat || m etat-mauvais; test $(stat -c %u:%a $p) = 0:700 || m ferme-droits; if runuser -u ' + $Utilisateur + ' -- test -x $p; then m ferme-traversable; fi; for w in /mnt/wsl /mnt/wslg; do if [ -e $w ]; then if runuser -u ' + $Utilisateur + ' -- test -r $w; then m partage-lisible$w; fi; if runuser -u ' + $Utilisateur + ' -- test -x $w; then m partage-traversable$w; fi; fi; done; n=0; for d in $(awk ''$3 ~ /^(9p|drvfs|virtiofs)$/ && $2 ~ /^\/mnt\/ferme\/[a-z]$/ {print $2}'' /proc/self/mounts); do n=$((n+1)); test $(stat -c %u:%a $d) = 0:700 || m disque-droits$d; done; test $n -gt 0 || m aucun-disque; test ! -L /etc/resolv.conf || m resolv-lien; test $(stat -c %u /etc/resolv.conf) = 0 || m resolv-pas-a-root; runuser -u ' + $Utilisateur + ' -- grep -q nameserver /etc/resolv.conf || m resolv-sans-serveur'
  $m = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'nsenter', '--mount=/proc/1/ns/mnt', '--', 'sh', '-c', $fermes) -Delai $DelaiWsl
  if ($m.Code -eq 0) { return $true }
  return (Wsl-Conf-Manque ('l effet, dans l espace de montage de systemd : ' + (Manque-Lu $m.Sortie)))
}

function Manque-Lu {
  param([string]$Sortie)
  $dites = @(([string]$Sortie -split "`n") | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^manque=([a-z0-9/-]{1,60})$' })
  if ($dites.Count -gt 0) { return $dites[-1].Substring(7) }
  return 'aucune condition dite (nsenter ou le shell ont echoue avant)'
}

function Wsl-Conf-Manque {
  param([string]$Raison)
  Journal "[wsl-conf] pas conforme : $Raison"
  if ($script:WslConfApresFaire) { Releve-Partage | Out-Null }
  return $false
}

function Releve-Partage {
  $releve = 'echo pid1=$(cat /proc/1/comm 2>&1); echo systeme=$(systemctl is-system-running 2>&1); echo -- systemctl status fitra-partage; systemctl status fitra-partage --no-pager --lines=0 2>&1 | head -n 12; echo -- journalctl -u fitra-partage -b; journalctl -u fitra-partage -b --no-pager -o cat 2>&1 | tail -n 15; echo -- /run/fitra-partage.etat; head -c 200 /run/fitra-partage.etat 2>&1; echo; echo -- /etc/wsl.conf; head -c 1000 /etc/wsl.conf 2>&1; echo -- /proc/1/mounts /mnt; grep -F '' /mnt'' /proc/1/mounts 2>&1 | cut -c1-200 | head -n 24; echo -- droits; stat -c ''%N %U:%G %a'' /etc/resolv.conf /mnt /mnt/ferme /mnt/ferme/wsl /mnt/wsl /mnt/wslg /mnt/ferme/? 2>&1 | head -n 16'
  try {
    $r = Executer 'wsl.exe' @('-d', $NomDistro, '-u', 'root', '--exec', 'nsenter', '--mount=/proc/1/ns/mnt', '--', 'sh', '-c', $releve) -Delai 60
    if ($r.Expire) { Journal '[wsl-conf] releve : pas de reponse en 60 s.'; return }
    Journal "[wsl-conf] releve (code $($r.Code)) :"
    foreach ($l in @(([string]$r.Sortie -split "`n") | Where-Object { $_.Trim() } | Select-Object -First 80)) {
      $t = $l.TrimEnd()
      if ($t.Length -gt 240) { $t = $t.Substring(0, 240) }
      Journal-Brut $t
      Write-Host ('   | ' + $t)
    }
  } catch { try { Journal "[wsl-conf] releve impossible : $($_.Exception.Message)" } catch { } }
}

function Assurer-Wsl-Conf {
  Ecrire-Fichier-Distro 'wsl.conf' (Texte-Wsl-Conf) '/etc/wsl.conf' '0644'
  Ecrire-Fichier-Distro 'fermer-partage.sh' (Texte-Fermer-Partage) '/usr/local/lib/fitra/fermer-partage.sh' '0755'
  Ecrire-Fichier-Distro 'fitra-partage.service' (Texte-Unite-Partage) '/etc/systemd/system/fitra-partage.service' '0644'
  $d = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', 'install -d -o root -g root -m 0700 /mnt/ferme && chmod 0700 /mnt/ferme && mkdir -p /etc/systemd/system/sysinit.target.wants && ln -sfn /etc/systemd/system/fitra-partage.service /etc/systemd/system/sysinit.target.wants/fitra-partage.service') -Delai $DelaiWsl
  if ($d.Code -ne 0) { throw "Le dossier /mnt/ferme ou le service fitra-partage ne se posent pas (code $($d.Code)) : $($d.Sortie)" }
  Journal "wsl.conf ecrit (disques de Windows fermes a fitra, interop coupee) : je redemarre la distribution $NomDistro, elle seule."
  $services = (@($Table.wsl.services) | Where-Object { $_ -match '^[A-Za-z0-9@._-]+$' }) -join ' '
  if ($services) { Dans-Distro ('systemctl --user stop ' + $services) -Delai $DelaiWsl | Out-Null }
  Wsl @('--terminate', $NomDistro) -Delai $DelaiWsl | Out-Null
  $script:WslConfApresFaire = $true
}

function Chemin-Ollama { return (Join-Path $D.Programmes 'ollama\ollama.exe') }

function Ip-Vethernet-Wsl {
  for ($i = 0; $i -lt 30; $i++) {
    $ip = (Get-NetIPAddress -AddressFamily IPv4 -InterfaceAlias 'vEthernet (WSL*)' -ErrorAction SilentlyContinue | Select-Object -First 1).IPAddress
    if ($ip) { return [string]$ip }
    Start-Sleep -Seconds 2
  }
  return $null
}

function Hote-Ollama {
  param([string]$Reseau)
  if ($Reseau -eq 'miroir') { return '127.0.0.1' }
  $ip = Ip-Vethernet-Wsl
  if (-not $ip) { throw "L'interface de WSL (vEthernet) n'a pas d'adresse : Ollama n'ecoutera nulle part ailleurs." }
  return $ip
}

function Avec-Env-Ollama {
  param([scriptblock]$Bloc, [int]$Port, [string]$Hote)
  $h = $env:OLLAMA_HOST
  $m = $env:OLLAMA_MODELS
  $env:OLLAMA_HOST = $Hote + ':' + $Port
  $env:OLLAMA_MODELS = $D.Modeles
  try { return (& $Bloc) } finally { $env:OLLAMA_HOST = $h; $env:OLLAMA_MODELS = $m }
}

function Attendre-Http {
  param([string]$Url, [int]$Secondes)
  $fin = (Get-Date).AddSeconds($Secondes)
  while ((Get-Date) -lt $fin) {
    try { $r = Invoke-WebRequest -Uri $Url -UseBasicParsing -TimeoutSec 5; if ($r.StatusCode -eq 200) { return $true } } catch { }
    Start-Sleep -Seconds 2
  }
  return $false
}

function Assurer-Garde {
  $vGarder = Join-Path $D.Installateur 'garder-wsl.vbs'
  $fin = (Get-Date).AddSeconds(20)
  while (-not (Garde-En-Marche) -and (Get-Date) -lt $fin) { Start-Sleep -Seconds 2 }
  if (Garde-En-Marche) { return }
  Journal "La tache '$($TachesNoms.Garder)' n'a pas lance la garde de WSL : je la lance directement." 'ATTENTION'
  Start-Process -FilePath 'wscript.exe' -ArgumentList ('"' + $vGarder + '"') -WindowStyle Hidden
  $fin = (Get-Date).AddSeconds(20)
  while (-not (Garde-En-Marche) -and (Get-Date) -lt $fin) { Start-Sleep -Seconds 2 }
  if (-not (Garde-En-Marche)) { throw "La garde de WSL ne demarre pas : sans elle, la distribution s'arrete et le cockpit avec elle." }
}

function Adresse-Cockpit-Vm {
  param([string]$Modele, [int]$Port)
  $sortie = [string](Dans-Distro '/bin/ip -4 -o addr show dev eth0' -Delai $DelaiWsl).Sortie
  if ($sortie -notmatch '(?m)^\d+:\s+eth0\s+inet\s+(\d{1,3}(\.\d{1,3}){3})/') { return '' }
  $ip = $Matches[1]
  if ($ip.StartsWith('127.') -or $ip.StartsWith('0.')) { return '' }
  if (-not $Modele.Contains('127.0.0.1')) { return '' }
  return $Modele.Replace('127.0.0.1', $ip).Replace('{port}', [string]$Port)
}

function Diagnostiquer-Cockpit {
  param([string]$Url, [string]$Services)
  try { Journal ('Distributions en marche : ' + ((Wsl @('--list', '--running', '--quiet') -Delai $DelaiWsl).Sortie -replace "`r?`n", ' ')) } catch { }
  try { Journal ('Garde de WSL en marche : ' + [string](Garde-En-Marche)) } catch { }
  try {
    $i = Get-ScheduledTask -TaskName $TachesNoms.Garder -ErrorAction Stop | Get-ScheduledTaskInfo
    Journal ('Tache ' + $TachesNoms.Garder + ' : dernier resultat ' + $i.LastTaskResult + ', dernier lancement ' + $i.LastRunTime)
  } catch { }
  try { foreach ($l in ((Dans-Distro 'ss -ltn' -Delai $DelaiWsl).Sortie -split "`n")) { if ($l.Trim()) { Journal-Brut $l.Trim() } } } catch { }
  try { foreach ($l in ((Dans-Distro ('systemctl --user --no-pager --lines=8 status ' + $Services) -Delai $DelaiWsl).Sortie -split "`n")) { if ($l.Trim()) { Journal-Brut $l.Trim() } } } catch { }
  try { Journal ('Le cockpit vu depuis Linux : HTTP ' + (Dans-Distro ("curl -s -o /dev/null -w '%{http_code}' --max-time 5 '" + $Url + "'") -Delai $DelaiWsl).Sortie.Trim()) } catch { }
}

function Ecrire-Vbs {
  param([string]$Chemin, [string[]]$Lignes)
  Set-Content -Path $Chemin -Value $Lignes -Encoding Unicode
}

function Etape-Fitra {
  param(
    [Parameter(Mandatory = $true)][string]$Id,
    [Parameter(Mandatory = $true)][ValidateSet('wsl', 'programmes', 'modele')][string]$Groupe,
    [Parameter(Mandatory = $true)][string]$Titre,
    [Parameter(Mandatory = $true)][scriptblock]$Deja,
    [Parameter(Mandatory = $true)][scriptblock]$Faire
  )
  Write-Host ''
  Write-Host "== $Titre ($Id)" -ForegroundColor Magenta
  if (& $Deja) {
    Journal "[$Id] deja en place : je passe."
    Marquer $Id 'fait' 'deja en place'
    return
  }
  $e = Lire-Etat
  $e.etapes[$Id] = @{ statut = 'en_cours'; groupe = $Groupe; date = (Date-Texte); detail = $Titre }
  Ecrire-Etat $e
  Journal "[$Id] $Titre"
  try { & $Faire }
  catch {
    Marquer $Id 'echoue' $_.Exception.Message
    Journal "[$Id] a echoue : $($_.Exception.Message)" 'ERREUR'
    throw
  }
  if (-not (& $Deja)) {
    Marquer $Id 'echoue' 'le test d etat dit que ce n est pas fait'
    Sortir $Code.Erreur "[$Id] l'etape s'est terminee mais son test d'etat dit que ce n'est pas fait : j'arrete plutot que de continuer sur du sable."
  }
  Marquer $Id 'fait'
}

function Saute {
  param([string]$Id, [string]$Raison)
  Journal "[$Id] saute : $Raison"
  Marquer $Id 'saute' $Raison
}

function Comparer-Versions {
  param([string]$A, [string]$B)
  return ([version]$A).CompareTo([version]$B)
}

function Afficher-Rapport {
  if (-not (Test-Path $D.Journal)) { Write-Host 'Pas encore de journal.'; return }
  Get-Content -Path $D.Journal -Tail 60 -Encoding UTF8
  if (Test-Path $D.Etat) { Write-Host ''; Write-Host ('Etat : ' + $D.Etat) }
}

$EtatsJuge = @{ 0 = 'bon'; 1 = 'interne'; 2 = 'usage'; 3 = 'absent'; 4 = 'illisible'; 5 = 'invalide'; 6 = 'noms_manquants' }

function Commande-Juge {
  param($T)
  $jarvis = $T.wsl.filtre.Substring(0, $T.wsl.filtre.LastIndexOf('/'))
  return 'cd ~/.fitra/code/{juge} && exec python3 -m plateforme.filtre_identite verifier --jarvis ~/{jarvis} --naissance ~/{naissance}'.Replace('{juge}', $T.wsl.juge).Replace('{jarvis}', $jarvis).Replace('{naissance}', $T.wsl.naissance)
}

function Commande-Ecarter-Filtre {
  param([string]$Filtre)
  return 'f=~/{filtre}; c=$f.casse-$(date +%Y%m%d-%H%M%S); [ ! -e $c ] && mv $f $c && [ ! -e $f ] && echo $c'.Replace('{filtre}', $Filtre)
}

function Juger-Filtre {
  param($T)
  $r = Dans-Distro (Commande-Juge $T)
  if (-not $EtatsJuge.ContainsKey([int]$r.Code)) { return 'inconnu' }
  $etat = $EtatsJuge[[int]$r.Code]
  $json = @(([string]$r.Sortie) -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_.StartsWith('{') })
  if ($json.Count -lt 1) { return 'inconnu' }
  try { $v = $json[$json.Count - 1] | ConvertFrom-Json } catch { return 'inconnu' }
  if ($v.etat -ne $etat) { return 'inconnu' }
  return $etat
}

function Ecarter-Filtre-Illisible {
  param($T)
  if ((Juger-Filtre $T) -ne 'illisible') { return }
  $r = Dans-Distro (Commande-Ecarter-Filtre $T.wsl.filtre)
  if ($r.Code -ne 0) { throw "Le dictionnaire du filtre d'identite est illisible et je n'arrive pas a le mettre de cote (code $($r.Code))." }
  Journal ('[filtre] le dictionnaire illisible est mis de cote, tel quel : ' + ([string]$r.Sortie).Trim()) 'ATTENTION'
}

function Verifier-Installation {
  param($T, $Machine, $Ports)
  Journal 'Verification finale.'
  $etatFiltre = Juger-Filtre $T
  if ($etatFiltre -ne 'bon') {
    $services = (@($T.wsl.services) -join ' ')
    Dans-Distro ('systemctl --user stop ' + $services) | Out-Null
    Sortir $Code.Filtre "Le juge du dictionnaire du filtre d'identite dit : $etatFiltre, meme apres l'installateur Linux du code : j'arrete les services. Rien ne doit partir sans lui. Une relance n'y changera rien (journal : $($D.Journal))."
  }
  Assurer-Garde
  $url = $T.adresses.cockpit.Replace('{port}', [string]$Ports.cockpit)
  if ($Machine.reseau -eq 'nat') {
    $url = Adresse-Cockpit-Vm $T.adresses.cockpit ([int]$Ports.cockpit)
    if (-not $url) { Sortir $Code.Erreur "L'adresse de la VM (eth0) est illisible depuis Windows : le cockpit ne peut pas etre joint (journal : $($D.Journal))." }
  }
  if (-not (Attendre-Http $url 90)) { Diagnostiquer-Cockpit $url (@($T.wsl.services) -join ' '); Sortir $Code.Erreur "Le cockpit ne repond pas apres 90 secondes : regarde le journal ($($D.Journal))." }
  Journal 'Le cockpit repond.'
  if ($Machine.coeur -eq 'local') {
    $local = $T.adresses.ollama_depuis_wsl.Replace('{hote}', (Hote-Ollama $Machine.reseau)).Replace('{port}', [string]$Ports.ollama)
    if (-not (Attendre-Http $local 30)) { Sortir $Code.Erreur 'Ollama ne repond pas sur ce PC.' }
    $hote = (Dans-Distro 'fitra-hote-windows' -Delai $DelaiWsl).Sortie.Trim()
    if ($hote -notmatch '^[0-9.]{7,15}$') { Sortir $Code.Erreur "L'adresse de Windows vue depuis Linux est illisible : $hote" }
    $u = $T.adresses.ollama_depuis_wsl.Replace('{hote}', $hote).Replace('{port}', [string]$Ports.ollama)
    $r = Dans-Distro ("curl -fsS --max-time 8 '" + $u + "' > /dev/null") -Delai $DelaiWsl
    if ($r.Code -ne 0) { Sortir $Code.Erreur "Ollama n'est pas joignable depuis Linux (adresse $hote, port $($Ports.ollama)) : le reseau de WSL ou le pare-feu bloque." }
    Journal 'Ollama est joignable depuis Linux.'
  }
}

if ($Rapport) { Afficher-Rapport; exit 0 }
Verifier-Administrateur
if (-not (Prendre-Verrou)) { Sortir-Deja-En-Cours }
try {
foreach ($rep in @($D.Racine, $D.Installateur, $D.Telechargements, $D.Programmes, $D.Modeles, $D.Sauvegardes)) { New-Item -ItemType Directory -Force -Path $rep | Out-Null }
if (-not (Test-Path $D.Marqueur)) { [IO.File]::WriteAllText($D.Marqueur, 'Dossier cree par l installateur Fitra : seul un dossier portant ce fichier peut etre supprime par le desinstallateur.', (New-Object System.Text.UTF8Encoding($false))) }

$SessionId = [guid]::NewGuid().ToString()
$etat0 = Lire-Etat
if ($Reprise) {
  Journal 'Reprise apres redemarrage.'
  $p = $etat0.parametres
  if (-not $Sources) { $Sources = Join-Path $D.Installateur 'sources.json' }
  if ($p.ContainsKey('coeur')) { $Coeur = $p.coeur }
  if ($p.ContainsKey('reseau')) { $Reseau = $p.reseau }
  if ($p.ContainsKey('createur') -and -not $Createur) { $Createur = $p.createur }
  if ($p.ContainsKey('sansmodele') -and $p.sansmodele) { $SansModele = [switch]$true }
}

if ($SansModele -and $env:FITRA_ESSAI_SANS_MODELE -ne '1') { Refuser-Sans-Pensees 'Installer Fitra sans son petit modele (-SansModele) est reserve aux essais.' }

$Table = Lire-Table
$Machine = Verifier-Machine $Table
Valider-Table $Table $Machine.coeur
if ($Createur -and $Createur -notmatch '^[\p{L}\p{N} ._-]{1,40}$') { Sortir $Code.Impossible 'Le prenom donne contient des caracteres que je refuse (lettres, chiffres, espace, point, tiret).' }

$etat0 = Lire-Etat
$etat0.parametres['sources'] = (Resolve-Path $Sources).Path
$etat0.parametres['coeur'] = $Machine.coeur
$etat0.parametres['reseau'] = $Machine.reseau
$etat0.parametres['createur'] = $Createur
$etat0.parametres['sansmodele'] = [bool]$SansModele
Ecrire-Etat $etat0

if ($etat0.ContainsKey('code_version') -and -not $AutoriserDescente) {
  if ((Comparer-Versions $Table.version_code $etat0.code_version) -lt 0) {
    Sortir $Code.Descente "Refus : la version $($Table.version_code) est plus ancienne que celle qui est installee ($($etat0.code_version)). Pour revenir en arriere a la main : -AutoriserDescente."
  }
}

$Ports = Ports-Choisis $Table
$local = ($Machine.coeur -eq 'local')
$pOllama = $null
if ($local) { $pOllama = Paquet $Table 'ollama' }

Etape-Fitra 'copie-installateur' 'programmes' "Copie de l'installateur dans le dossier Fitra" -Deja {
  $ok = $true
  foreach ($f in @('installer-fitra.ps1', 'desinstaller-fitra.ps1', 'fitra-commun.ps1', 'motifs-wsl.json')) {
    $copie = Join-Path $D.Installateur $f
    $origine = Join-Path $PSScriptRoot $f
    if (-not (Test-Path $copie)) { $ok = $false; break }
    if ((Test-Path $origine) -and ((Get-FileHash -Path $copie).Hash -ne (Get-FileHash -Path $origine).Hash)) { $ok = $false; break }
  }
  if (-not (Test-Path (Join-Path $D.Installateur 'sources.json'))) { $ok = $false }
  return $ok
} -Faire {
  foreach ($f in @('installer-fitra.ps1', 'desinstaller-fitra.ps1', 'fitra-commun.ps1', 'motifs-wsl.json')) { Copy-Item -Path (Join-Path $PSScriptRoot $f) -Destination (Join-Path $D.Installateur $f) -Force }
  Copy-Item -Path $Sources -Destination (Join-Path $D.Installateur 'sources.json') -Force
}

Etape-Fitra 'sauvegarde' 'programmes' 'Sauvegarde du profil et de la memoire avant toute modification' -Deja {
  if (-not (Distro-Est-La-Notre)) { return $true }
  $e = Lire-Etat
  return ($e.parametres.ContainsKey('sauvegarde_session') -and ($e.parametres.sauvegarde_session -eq $SessionId))
} -Faire {
  $dossier = Sauvegarder-Donnees $Table $D.Sauvegardes
  $e = Lire-Etat
  $e.parametres['sauvegarde_session'] = $SessionId
  Ecrire-Etat $e
  if (-not $dossier) { return }
  Journal "Sauvegarde : $dossier"
  $gardes = [int]$Table.sauvegarde.a_garder
  $toutes = Sauvegardes-Triees
  if ($toutes.Count -gt $gardes) { foreach ($vieille in ($toutes | Select-Object -Skip $gardes)) { Supprimer-Dans-Fitra $vieille.FullName } }
}

$pMini = Paquet $Table 'minisign'
Etape-Fitra 'minisign' 'programmes' 'minisign (verifier les signatures)' -Deja {
  $exe = Chemin-Minisign
  return ((Test-Path $exe) -and ((Get-FileHash -Algorithm SHA256 -Path $exe).Hash.ToLower() -eq ([string]$pMini.sha256_verifie).ToLower()))
} -Faire {
  $zip = Telecharger-Paquet $pMini
  Extraire-Zip $zip (Join-Path $Racine $pMini.dest.Replace('/', '\')) $pMini.verifie
}

Etape-Fitra 'fonctions-wsl' 'wsl' 'WSL2 : activer la plateforme de machine virtuelle et mettre WSL a jour' -Deja { Fonctions-Pretes } -Faire {
  if ((Fonction-Etat) -ne 'Enabled') {
    Activer-Fonctions
    if (-not (Fonctions-Pretes)) { Demander-Redemarrage 'activation de WSL2' }
  } else {
    Wsl @('--update') -Afficher | Out-Null
    Wsl @('--set-default-version', '2') | Out-Null
  }
}

Etape-Fitra 'reseau-wsl' 'wsl' "Reseau de WSL ($($Machine.reseau))" -Deja { Wslconfig-Conforme $Machine.reseau } -Faire {
  if (Mettre-A-Jour-Wslconfig $Machine.reseau) { Appliquer-Wslconfig }
}

Etape-Fitra 'distribution' 'wsl' 'La distribution Linux de Fitra (importee, sans question)' -Deja { Distro-Est-La-Notre } -Faire {
  $rootfs = Telecharger-Paquet (Paquet $Table 'ubuntu')
  New-Item -ItemType Directory -Force -Path $D.Distro | Out-Null
  $r = Wsl @('--import', $NomDistro, $D.Distro, $rootfs, '--version', '2') -Afficher
  if ($r.Code -ne 0) { Traiter-Erreur-Wsl $r "import de la distribution $NomDistro" }
  $u = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', ("id $Utilisateur >/dev/null 2>&1 || useradd -m -s /bin/bash $Utilisateur; echo fitra > $Marqueur"))
  if ($u.Code -ne 0) { Traiter-Erreur-Wsl $u 'configuration de la distribution' }
  $derniere = Derniere-Sauvegarde
  if ($derniere) { Restaurer-Donnees $derniere }
}

Assurer-Reseau-Wsl -Machine $Machine

Etape-Fitra 'wsl-conf' 'wsl' 'Les disques de Windows fermes a la distribution, et son interop coupee (wsl.conf)' -Deja { Wsl-Conf-Conforme } -Faire { Assurer-Wsl-Conf }

Etape-Fitra 'demarrage-wsl' 'wsl' 'Demarrer la distribution et mesurer systemd' -Deja {
  $r = Wsl @('-d', $NomDistro, '--exec', '/bin/true') -Delai $DelaiWsl
  return ($r.Code -eq 0 -and (Lire-Etat).ContainsKey('systemd'))
} -Faire {
  $r = Wsl @('-d', $NomDistro, '--exec', '/bin/true') -Delai $DelaiWsl
  if ($r.Code -ne 0) { Traiter-Erreur-Wsl $r 'demarrage de la distribution' }
  $present = $false
  for ($i = 0; $i -lt 20; $i++) {
    $s = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'test', '-d', '/run/systemd/system') -Delai $DelaiWsl
    if ($s.Code -eq 0) { $present = $true; break }
    Start-Sleep -Seconds 1
  }
  $e = Lire-Etat
  $e['systemd'] = $present
  Ecrire-Etat $e
  if ($present) { Journal 'systemd tourne dans la distribution.' }
  else { Journal 'systemd ne tourne pas ici (Windows 10 sans le WSL du Store ?) : l installateur Linux demarrera les services autrement.' 'ATTENTION' }
}

Assurer-Reseau-Wsl $Machine

$versionCode = $Table.version_code
$LinuxLance = $false
function Etape-Linux {
  Etape-Fitra 'linux' 'programmes' 'Fitra dans la distribution : programmes verifies, code, installateur Linux' -Deja {
    $r = Dans-Distro ("test -f ~/.fitra/linux-$versionCode.ok") -Delai $DelaiWsl
    return ($r.Code -eq 0)
  } -Faire {
    $script:LinuxLance = $true
    $q = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'sh', '-c', 'for p in zstd xz jq python3 bwrap ffmpeg; do command -v $p >/dev/null 2>&1 || N=1; done; ldconfig -p | grep -q libatomic.so.1 || N=1; [ ${N:-0} = 0 ] || (apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq zstd xz-utils jq libatomic1 python3 bubblewrap ffmpeg)') -Afficher
    if ($q.Code -ne 0) { throw "Installation de zstd, xz, jq, libatomic1, python3, bubblewrap et ffmpeg dans la distribution : code $($q.Code)" }
    Installer-Paquet-Wsl $Table (Paquet $Table 'minisign-linux')
    foreach ($p in @($Table.paquets | Where-Object { $_.cote -eq 'wsl' -and $_.id -ne 'minisign-linux' })) { Installer-Paquet-Wsl $Table $p }
    $nodePaquet = @($Table.paquets | Where-Object { $_.id -eq 'node' })[0]
    $essaiNode = Dans-Distro ('~/.fitra/' + $nodePaquet.dest + '/bin/node --version') -Delai $DelaiWsl
    if ($essaiNode.Code -ne 0) { Sortir $Code.Erreur "Node ne demarre pas dans la distribution (code $($essaiNode.Code)) : $($essaiNode.Sortie.Trim())" }
    Journal ('Node demarre dans la distribution : ' + $essaiNode.Sortie.Trim())

    $profils = Dans-Distro ("jq -e --arg p " + $Table.profil + " '.profils | has(`$p)' ~/.fitra/code/" + $Table.wsl.profils + ' > /dev/null')
    if ($profils.Code -ne 0) { Sortir $Code.Table "Le code installe n'a pas de profil '$($Table.profil)' (jq : code $($profils.Code)) : je refuse de continuer avec un autre profil." }

    $hote = @'
#!/bin/sh
# Ecrit par l'installateur Fitra : l'adresse de Windows vue depuis cette distribution.
. /etc/fitra/reseau.env
if [ "$FITRA_OLLAMA_MODE" = "miroir" ]; then echo 127.0.0.1; else ip route show default | awk '{print $3}' | head -n 1; fi
'@
    Ecrire-Fichier-Distro 'hote-windows.sh' $hote '/usr/local/bin/fitra-hote-windows' '0755'
    $envTexte = "FITRA_COEUR=$($Machine.coeur)`nFITRA_OLLAMA_MODE=$($Machine.reseau)`nFITRA_OLLAMA_PORT=$($Ports.ollama)`nFITRA_PORT=$($Ports.cockpit)`n"
    Ecrire-Fichier-Distro 'reseau.env' $envTexte '/etc/fitra/reseau.env' '0644'
    $session = @'
XDG_RUNTIME_DIR=/run/user/$(id -u)
DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
export XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS
'@
    Ecrire-Fichier-Distro 'session.sh' $session '/etc/profile.d/fitra-session.sh' '0644'
    $linger = Wsl @('-d', $NomDistro, '-u', 'root', '--exec', 'loginctl', 'enable-linger', $Utilisateur) -Delai $DelaiWsl
    if ($linger.Code -ne 0 -and (Lire-Etat).systemd) { throw "loginctl enable-linger $Utilisateur : code $($linger.Code) : $($linger.Sortie)" }
    for ($n = 0; $n -lt 20; $n++) {
      if ((Dans-Distro 'systemctl --user show-environment > /dev/null 2>&1' -Delai $DelaiWsl).Code -eq 0) { break }
      Start-Sleep -Seconds 1
    }

    $variables = @("FITRA_PORT=$($Ports.cockpit)", "FITRA_COEUR=$($Machine.coeur)", "FITRA_OLLAMA_MODE=$($Machine.reseau)", "FITRA_OLLAMA_PORT=$($Ports.ollama)", "FITRA_PROGRAMMES=`$HOME/.fitra/programmes", "FITRA_PROFIL=$($Table.profil)")
    foreach ($prop in $Table.wsl.env.PSObject.Properties) {
      if ($prop.Name -notmatch '^[A-Z_]+$' -or [string]$prop.Value -notmatch '^[A-Za-z0-9,._-]+$') { Sortir $Code.Table "sources.json : variable refusee : $($prop.Name)" }
      $variables += ($prop.Name + '=' + $prop.Value)
    }
    if ($Createur) { $variables += ("NAISSANCE_CREATEUR='" + $Createur + "'") }
    Ecarter-Filtre-Illisible $Table
    $i = Dans-Distro ('cd ~/.fitra/code && env ' + ($variables -join ' ') + " bash '" + $Table.wsl.installateur_linux + "'") -Afficher
    if ($i.Code -ne 0) { throw "L'installateur Linux s'est arrete (code $($i.Code)) : lis les lignes au-dessus, puis relance." }
    Dans-Distro ("touch ~/.fitra/linux-$versionCode.ok") -Delai $DelaiWsl | Out-Null
    $e = Lire-Etat
    $e['code_version'] = $versionCode
    Ecrire-Etat $e
  }
}
Etape-Linux

if (-not $LinuxLance) {
  $etatRelance = Juger-Filtre $Table
  if ($etatRelance -ne 'bon') {
    Journal "[filtre] le juge du dictionnaire du filtre d'identite dit $etatRelance : je le refais une fois, par l'installateur Linux comme a l'installation." 'ATTENTION'
    Dans-Distro ('rm -f ~/.fitra/linux-' + $versionCode + '.ok') -Delai $DelaiWsl | Out-Null
    Etape-Linux
  }
}

if ($local) {
  Etape-Fitra 'ollama' 'modele' 'Ollama (le petit coeur) dans le dossier Fitra' -Deja {
    return ((Test-Path (Chemin-Ollama)) -and ((Lire-Etat).parametres.ContainsKey('ollama_zip')) -and ((Lire-Etat).parametres.ollama_zip -eq $pOllama.sha256))
  } -Faire {
    $zip = Telecharger-Paquet $pOllama
    Extraire-Zip $zip (Join-Path $Racine $pOllama.dest.Replace('/', '\')) $pOllama.verifie
    Remove-Item -LiteralPath $zip -Force
    $e = Lire-Etat
    $e.parametres['ollama_zip'] = $pOllama.sha256
    Ecrire-Etat $e
    if ($Machine.reseau -eq 'nat') {
      Get-NetFirewallRule -DisplayName $RegleFeu -ErrorAction SilentlyContinue | Remove-NetFirewallRule
      New-NetFirewallRule -DisplayName $RegleFeu -Direction Inbound -Action Allow -Protocol TCP -LocalPort $Ports.ollama -Program (Chemin-Ollama) -InterfaceAlias 'vEthernet (WSL*)' -RemoteAddress LocalSubnet -Profile Any | Out-Null
      Journal "Pare-feu : le port $($Ports.ollama) n'est ouvert que sur l'interface de WSL, a son sous-reseau."
    }
  }
} else {
  Saute 'ollama' 'coeur heberge : pas de modele sur ce PC'
}

Etape-Fitra 'taches' 'programmes' "Taches planifiees a l'ouverture de session" -Deja {
  $ok = (Tache-Existe $TachesNoms.Garder) -and (Test-Path (Join-Path $D.Installateur 'garder-wsl.vbs'))
  if ($local) { $ok = $ok -and (Tache-Existe $TachesNoms.Ollama) -and (Test-Path (Join-Path $D.Installateur 'ollama.vbs')) }
  if ($local -and $Machine.reseau -eq 'nat') { $ok = $ok -and (Test-Path (Join-Path $D.Installateur 'lancer-ollama.ps1')) }
  return $ok
} -Faire {
  $vGarder = Join-Path $D.Installateur 'garder-wsl.vbs'
  Ecrire-Vbs $vGarder @('Set sh = CreateObject("WScript.Shell")', ('sh.Run "wsl.exe -d ' + $NomDistro + ' --exec /bin/sleep infinity", 0, False'))
  Enregistrer-Tache-Au-Logon $TachesNoms.Garder 'wscript.exe' ('"' + $vGarder + '"')
  Start-ScheduledTask -TaskName $TachesNoms.Garder
  Assurer-Garde
  if ($local) {
    $vOllama = Join-Path $D.Installateur 'ollama.vbs'
    if ($Machine.reseau -eq 'nat') {
      $lanceur = @'
# Ecrit par l'installateur Fitra : Ollama n'ecoute que sur l'adresse de Windows dans le reseau de WSL (vEthernet), relue a chaque session.
$ErrorActionPreference = 'Stop'
$ip = $null
for ($i = 0; $i -lt 90 -and -not $ip; $i++) {
  $ip = (Get-NetIPAddress -AddressFamily IPv4 -InterfaceAlias 'vEthernet (WSL*)' -ErrorAction SilentlyContinue | Select-Object -First 1).IPAddress
  if (-not $ip) { Start-Sleep -Seconds 2 }
}
if (-not $ip) { exit 1 }
$env:OLLAMA_HOST = $ip + ':{port}'
$env:OLLAMA_MODELS = '{modeles}'
& '{ollama}' serve
'@
      $fLanceur = Join-Path $D.Installateur 'lancer-ollama.ps1'
      $texteLanceur = $lanceur.Replace('{port}', [string]$Ports.ollama).Replace('{modeles}', $D.Modeles.Replace("'", "''")).Replace('{ollama}', (Chemin-Ollama).Replace("'", "''"))
      [IO.File]::WriteAllText($fLanceur, $texteLanceur, (New-Object System.Text.UTF8Encoding($true)))
      Ecrire-Vbs $vOllama @('Set sh = CreateObject("WScript.Shell")', ('sh.Run "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""' + $fLanceur + '""", 0, False'))
    } else {
      Ecrire-Vbs $vOllama @(
        'Set sh = CreateObject("WScript.Shell")',
        'Set env = sh.Environment("Process")',
        ('env("OLLAMA_HOST") = "127.0.0.1:' + $Ports.ollama + '"'),
        ('env("OLLAMA_MODELS") = "' + $D.Modeles + '"'),
        ('sh.Run """' + (Chemin-Ollama) + '"" serve", 0, False')
      )
    }
    Enregistrer-Tache-Au-Logon $TachesNoms.Ollama 'wscript.exe' ('"' + $vOllama + '"')
    Start-ScheduledTask -TaskName $TachesNoms.Ollama
    if (-not (Attendre-Http ($Table.adresses.ollama_depuis_wsl.Replace('{hote}', (Hote-Ollama $Machine.reseau)).Replace('{port}', [string]$Ports.ollama)) 90)) { throw 'Ollama ne repond pas apres 90 secondes.' }
  }
}

if ($local -and -not $SansModele) {
  $M = $Table.modele
  Etape-Fitra 'modele' 'modele' "Le modele $($M.nom):$($M.tag)" -Deja {
    $liste = Avec-Env-Ollama -Port ([int]$Ports.ollama) -Hote (Hote-Ollama $Machine.reseau) -Bloc { Executer (Chemin-Ollama) @('list') }
    return (($liste.Code -eq 0) -and ($liste.Sortie -match ('(?m)^' + [regex]::Escape($M.nom + ':' + $M.tag) + '\s')))
  } -Faire {
    foreach ($b in @($M.blobs)) { Telecharger-Fichier $b.url $b.sha256 ([int64]$b.taille) (Join-Path $D.Modeles ('blobs\sha256-' + $b.sha256)) ('modele ' + $b.sha256.Substring(0, 12)) }
    $dossierManifeste = Join-Path $D.Modeles ('manifests\registry.ollama.ai\library\' + $M.nom)
    New-Item -ItemType Directory -Force -Path $dossierManifeste | Out-Null
    $fichierManifeste = Join-Path $dossierManifeste $M.tag
    [IO.File]::WriteAllText($fichierManifeste, [string]$M.manifeste_texte, (New-Object System.Text.UTF8Encoding($false)))
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $fichierManifeste).Hash.ToLower() -ne [string]$M.manifeste_sha256) { Remove-Item -LiteralPath $fichierManifeste -Force; Sortir $Code.Somme 'Le manifeste du modele ecrit n a pas la somme de sources.json : refuse.' }
  }
} elseif ($local) {
  Saute 'modele' 'essai : -SansModele'
} else {
  Saute 'modele' 'coeur heberge : pas de modele sur ce PC'
}

Verifier-Installation $Table $Machine $Ports

Retirer-Tache $TachesNoms.Reprise
$fin = Lire-Etat
$fin['termine'] = (Date-Texte)
Ecrire-Etat $fin
Write-Host ''
Write-Host ('Le cockpit : ' + $Table.adresses.cockpit.Replace('{port}', [string]$Ports.cockpit).Replace('127.0.0.1', 'localhost') + ' dans ton navigateur.') -ForegroundColor Green
Sortir $Code.Ok 'Installation terminee.'
} finally { Rendre-Verrou }
