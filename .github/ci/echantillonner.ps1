param([string]$Sortie, [string]$Arret, [int]$Intervalle = 15, [switch]$Wsl, [string]$Fil = '', [Alias('Etat')][string]$CheminEtat = '', [int]$EnvoiToutes = 150, [switch]$Bilan)
$Titre = 'Fil de la memoire des runners Windows (CI privee)'
$env:WSL_UTF8 = '1'
try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 } catch { }

function Lire-Etat {
  if ($CheminEtat -and (Test-Path $CheminEtat)) { try { return (Get-Content $CheminEtat -Raw | ConvertFrom-Json) } catch { } }
  return $null
}

if ($Bilan) {
  if ($Arret) {
    New-Item -ItemType File -Force -Path $Arret | Out-Null
    for ($i = 0; $i -lt 60; $i++) { $e = Lire-Etat; if ($e -and $e.fini) { break }; Start-Sleep -Seconds 1 }
  }
  $e = Lire-Etat
  if (-not $e) { $ligne = "P-MEMOIRE-FIL : information : aucun etat de l'echantillonneur ($CheminEtat)" }
  else {
    if ($e.dernier_envoi) { $envoi = "dernier envoi au fil a $($e.dernier_envoi) ($($e.envois) envois)" } else { $envoi = "aucun envoi au fil ($($e.raison_envoi))" }
    $ligne = "P-MEMOIRE-FIL : information : $($e.echantillons) echantillons ; minimum libre vu cote Windows $($e.min_libre_mo) Mo (a $($e.min_libre_a)), dans WSL $($e.min_wsl_mo) Mo ; $envoi"
  }
  Write-Host $ligne
  if ($CheminEtat) { [IO.File]::WriteAllText(($CheminEtat + '.bilan.txt'), $ligne + "`n", (New-Object System.Text.UTF8Encoding($false))) }
  exit 0
}

$entete = 'date,memoire_libre_mo,disque_libre_go,vm_wsl,distributions_en_marche,hote_github_443,echange_utilise_mo,vmmem_mo,wslservice_mo,wsl_memavailable_mo,wsl_swapfree_mo,wsl_psi_some_avg10,wsl_psi_full_avg10'
$entete | Out-File -Encoding ascii $Sortie
$lecteur = (Split-Path -Qualifier $env:LOCALAPPDATA).TrimEnd(':')
$etat = [ordered]@{ job = $Fil; echantillons = 0; min_libre_mo = $null; min_libre_a = ''; min_wsl_mo = $null; dernier_envoi = ''; envois = 0; raison_envoi = ''; fini = $false }
$dernieres = New-Object System.Collections.ArrayList
$script:issue = $null
$script:commentaire = $null
$prochainEnvoi = (Get-Date).AddSeconds(20)

function Ecrire-Etat { if ($CheminEtat) { [IO.File]::WriteAllText($CheminEtat, ($etat | ConvertTo-Json), (New-Object System.Text.UTF8Encoding($false))) } }

function Lire-Wsl([string]$distros) {
  $r = @{ dispo = ''; swap = ''; some = ''; full = '' }
  if (-not $Wsl -or (' ' + $distros + ' ') -notmatch ' Fitra ') { return $r }
  $t = ''
  try {
    $psi = New-Object System.Diagnostics.ProcessStartInfo('wsl.exe', '-d Fitra --exec cat /proc/meminfo /proc/pressure/memory')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.EnvironmentVariables['WSL_UTF8'] = '1'
    $p = [System.Diagnostics.Process]::Start($psi)
    $lu = $p.StandardOutput.ReadToEndAsync()
    if ($p.WaitForExit(10000)) { $t = [string]$lu.Result } else { try { $p.Kill() } catch { } }
  } catch { }
  if ($t -match '(?m)^MemAvailable:\s+(\d+) kB') { $r.dispo = [math]::Round([double]$Matches[1] / 1024) }
  if ($t -match '(?m)^SwapFree:\s+(\d+) kB') { $r.swap = [math]::Round([double]$Matches[1] / 1024) }
  if ($t -match '(?m)^some avg10=([0-9.]+)') { $r.some = $Matches[1] }
  if ($t -match '(?m)^full avg10=([0-9.]+)') { $r.full = $Matches[1] }
  return $r
}

function Envoyer-Fil {
  if (-not $Fil) { $etat.raison_envoi = 'pas de -Fil'; return }
  if (-not $env:FITRA_FIL_JETON -or -not $env:GITHUB_API_URL -or -not $env:GITHUB_REPOSITORY) { $etat.raison_envoi = 'pas de jeton du job ou pas de depot'; return }
  $base = $env:GITHUB_API_URL + '/repos/' + $env:GITHUB_REPOSITORY
  $h = @{ Authorization = ('Bearer ' + $env:FITRA_FIL_JETON); Accept = 'application/vnd.github+json'; 'X-GitHub-Api-Version' = '2022-11-28'; 'User-Agent' = 'fitra-ci-fil' }
  try {
    if (-not $script:issue) {
      $l = @(Invoke-RestMethod -Headers $h -Uri ($base + '/issues?state=open&per_page=100') -TimeoutSec 20)
      $i = @($l | Where-Object { $_.title -eq $Titre -and -not $_.pull_request })
      if ($i.Count -ne 1) { $etat.raison_envoi = "issue « $Titre » trouvee $($i.Count) fois"; return }
      $script:issue = $i[0].number
    }
    $corps = ('**{0}** : run {1}, essai {2} ; {3} echantillons ; minimum libre Windows {4} Mo (a {5}), WSL {6} Mo ; envoi a {7}' -f $Fil, $env:GITHUB_RUN_ID, $env:GITHUB_RUN_ATTEMPT, $etat.echantillons, $etat.min_libre_mo, $etat.min_libre_a, $etat.min_wsl_mo, (Get-Date -Format 'HH:mm:ss')) + "`n`n" + '```' + "`n" + $entete + "`n" + (($dernieres | Select-Object -Last 20) -join "`n") + "`n" + '```' + "`n"
    $octets = [Text.Encoding]::UTF8.GetBytes((@{ body = $corps } | ConvertTo-Json -Compress))
    if ($script:commentaire) { Invoke-RestMethod -Method Patch -Headers $h -Uri ($base + '/issues/comments/' + $script:commentaire) -Body $octets -ContentType 'application/json; charset=utf-8' -TimeoutSec 20 | Out-Null }
    else { $c = Invoke-RestMethod -Method Post -Headers $h -Uri ($base + '/issues/' + $script:issue + '/comments') -Body $octets -ContentType 'application/json; charset=utf-8' -TimeoutSec 20; $script:commentaire = $c.id }
    $etat.dernier_envoi = (Get-Date -Format 'HH:mm:ss')
    $etat.envois = [int]$etat.envois + 1
    $etat.raison_envoi = ''
  } catch {
    $m = 'envoi refuse : ' + ($_.Exception.Message -replace '[\r\n]', ' ')
    if ($m.Length -gt 200) { $m = $m.Substring(0, 200) }
    $etat.raison_envoi = $m
  }
}

while ($true) {
  $fin = Test-Path $Arret
  try {
    $mem = [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)
    $disque = [math]::Round((Get-PSDrive -Name $lecteur).Free / 1GB, 2)
    $vm = @(Get-Process -Name 'vmmem*' -ErrorAction SilentlyContinue).Count -gt 0
    $distros = (((& wsl.exe --list --running --quiet 2>$null) -join ' ') -replace "`0", '' -replace '[\s,]+', ' ').Trim()
    $net = [bool](Test-NetConnection -ComputerName github.com -Port 443 -InformationLevel Quiet -WarningAction SilentlyContinue)
    $echange = [int64](Get-CimInstance Win32_PageFileUsage -ErrorAction SilentlyContinue | Measure-Object -Property CurrentUsage -Sum).Sum
    $vmmem = [math]::Round((Get-Process -Name 'vmmem*' -ErrorAction SilentlyContinue | Measure-Object WorkingSet64 -Sum).Sum / 1MB)
    $wslsvc = [math]::Round((Get-Process -Name 'wslservice' -ErrorAction SilentlyContinue | Measure-Object WorkingSet64 -Sum).Sum / 1MB)
    $w = Lire-Wsl $distros
    $ligne = ('{0},{1},{2},{3},{4},{5},{6},{7},{8},{9},{10},{11},{12}' -f (Get-Date -Format o), $mem, $disque, $vm, $distros, $net, $echange, $vmmem, $wslsvc, $w.dispo, $w.swap, $w.some, $w.full)
    $etat.echantillons = [int]$etat.echantillons + 1
    if ($null -eq $etat.min_libre_mo -or $mem -lt $etat.min_libre_mo) { $etat.min_libre_mo = $mem; $etat.min_libre_a = (Get-Date -Format 'HH:mm:ss') }
    if ($w.dispo -ne '' -and ($null -eq $etat.min_wsl_mo -or [double]$w.dispo -lt [double]$etat.min_wsl_mo)) { $etat.min_wsl_mo = $w.dispo }
  } catch {
    $ligne = ('{0},erreur,{1}' -f (Get-Date -Format o), ($_.Exception.Message -replace ',', ' '))
  }
  $ligne | Out-File -Encoding ascii -Append $Sortie
  [void]$dernieres.Add($ligne)
  if ($dernieres.Count -gt 40) { $dernieres.RemoveAt(0) }
  if ($fin -or (Get-Date) -ge $prochainEnvoi) { Envoyer-Fil; $prochainEnvoi = (Get-Date).AddSeconds($EnvoiToutes) }
  if ($fin) { $etat.fini = $true; Ecrire-Etat; break }
  Ecrire-Etat
  Start-Sleep -Seconds $Intervalle
}
