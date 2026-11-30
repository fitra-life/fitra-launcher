param([string]$Sortie, [string]$Arret)
$env:WSL_UTF8 = '1'
'date,memoire_libre_mo,disque_libre_go,vm_wsl,distributions_en_marche,hote_github_443' | Out-File -Encoding ascii $Sortie
$lecteur = (Split-Path -Qualifier $env:LOCALAPPDATA).TrimEnd(':')
while (-not (Test-Path $Arret)) {
  try {
    $mem = [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)
    $disque = [math]::Round((Get-PSDrive -Name $lecteur).Free / 1GB, 2)
    $vm = @(Get-Process -Name 'vmmem*' -ErrorAction SilentlyContinue).Count -gt 0
    $distros = (((& wsl.exe --list --running --quiet 2>$null) -join ' ') -replace "`0", '' -replace '[\s,]+', ' ').Trim()
    $net = [bool](Test-NetConnection -ComputerName github.com -Port 443 -InformationLevel Quiet -WarningAction SilentlyContinue)
    ('{0},{1},{2},{3},{4},{5}' -f (Get-Date -Format o), $mem, $disque, $vm, $distros, $net) | Out-File -Encoding ascii -Append $Sortie
  } catch {
    ('{0},erreur,{1}' -f (Get-Date -Format o), ($_.Exception.Message -replace ',', ' ')) | Out-File -Encoding ascii -Append $Sortie
  }
  Start-Sleep -Seconds 15
}
