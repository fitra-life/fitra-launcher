; Fitra : les crochets NSIS de l'installateur de l'appli Tauri (bundle > windows > nsis > installerHooks). Inclus tel quel en tete du
; modele (src-tauri/windows/installer.nsi). ASCII seulement : la CLI lance makensis avec -INPUTCHARSET UTF8, l'ASCII y est sur partout.
;
; L'appli s'installe pour l'utilisateur seul (currentUser, sans UAC) dans %LOCALAPPDATA%\Programs\Fitra (le modele, une ligne changee).
; %LOCALAPPDATA%\Fitra est le dossier des DONNEES (la Racine de fitra-commun.ps1), que desinstaller-fitra.ps1 supprime : l'appli n'y
; va jamais (garde a l'installation ci-dessous), et NSIS n'y supprime jamais rien (seul le script le fait).
;
; A la desinstallation, AVANT que NSIS retire les fichiers de l'appli, le crochet lance le vrai desinstallateur de Fitra
; (desinstaller-fitra.ps1) par le lanceur (lancer-en-admin.ps1 desinstaller) : une seule demande de Windows (UAC). Si le script echoue
; (UAC refusee 4, compte standard 5, deja en cours 13, autre echec), la desinstallation s'arrete et les fichiers de l'appli restent,
; pour pouvoir la relancer.

; ----- DECISION DU PROPRIETAIRE (tranchee) : on GARDE l'export de la memoire a la desinstallation. -----
; Le comportement du script, garde tel quel : desinstaller-fitra.ps1 EXPORTE la memoire et le profil dans
; Documents\Fitra-sauvegarde avant de rien supprimer (un export qui echoue arrete tout, sans rien supprimer).
; Le crochet ne passe que -Oui : la page de confirmation de NSIS a deja demande "desinstaller ?". Sans -Oui, le script redemanderait
; "Tape OUI" dans sa fenetre, et une autre reponse rendrait 0 ("annulee") : NSIS retirerait alors l'appli en laissant la memoire,
; la distribution et ses taches, sans plus rien pour les retirer.
; En silencieux (/S), -SansExport n'est ajoute QUE si la variable FITRA_DESINSTALL_SANS_EXPORT vaut 1 (la CI la pose expres).
; Pour trancher : changer la valeur ci-dessous (-Oui -SansExport, ou -Oui -ExporterVers <dossier>), et son test (exe-nsis.test.js).
!ifndef FITRA_ARGS_DESINSTALL
  !define FITRA_ARGS_DESINSTALL "-Oui"
!endif

!macro NSIS_HOOK_PREINSTALL
  ; GARDE : jamais l'appli dans le dossier des donnees ni dessous (un /D= ou un dossier choisi a la main). StrCmp ignore la casse.
  ; Ce crochet tourne apres SetOutPath $INSTDIR (installer.nsi, Section Install) mais avant toute copie de fichier.
  StrCpy $R0 "$LOCALAPPDATA\Fitra"
  StrLen $R1 $R0
  StrCpy $R2 $INSTDIR $R1
  StrCpy $R3 $INSTDIR 1 $R1
  ${If} $R2 == $R0
    ${If} $R3 == ""
    ${OrIf} $R3 == "\"
      MessageBox MB_OK|MB_ICONSTOP "Fitra ne peut pas etre installe dans $R0 : c'est le dossier de ses donnees. Choisis un autre dossier (par defaut : $LOCALAPPDATA\Programs\Fitra)." /SD IDOK
      SetErrorLevel 2
      Abort "Dossier refuse : $INSTDIR (le dossier des donnees de Fitra)."
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $R9 "oui"
  ${If} $UpdateMode = 1
    StrCpy $R9 "non"
  ${EndIf}
  ${IfNot} ${Silent}
    ${If} $EXEDIR == $INSTDIR
      StrCpy $R9 "non"
    ${EndIf}
  ${EndIf}
  ; Ci-dessus, la decision "retirer Fitra, ou seulement l'appli" :
  ; - /UPDATE (mise a jour) : seulement l'appli ;
  ; - le desinstalleur lance SUR PLACE et sans /S : c'est le setup qui "desinstalle avant de reinstaller" (installer.nsi,
  ;   PageLeaveReinstall : ExecWait '<UninstallString> _?=<dossier>', sans /S) ; une desinstallation normale (Parametres, Applications)
  ;   se copie d'abord dans un dossier temporaire et s'y relance : $EXEDIR n'y est pas $INSTDIR. La memoire et la distribution restent.

  ${If} $R9 == "oui"
    StrCpy $R1 "${FITRA_ARGS_DESINSTALL}"
    ${If} ${Silent}
      StrCpy $R1 "-Oui"
      ReadEnvStr $R2 "FITRA_DESINSTALL_SANS_EXPORT"
      ${If} $R2 == "1"
        StrCpy $R1 "-Oui -SansExport"
      ${EndIf}
      System::Call 'Kernel32::SetEnvironmentVariable(t "FITRA_LANCEUR_CI", t "1")i'
    ${EndIf}
    DetailPrint "Desinstallation de Fitra : une fenetre PowerShell s'ouvre (une seule demande de Windows)."
    ; la vraie powershell.exe (64 bits), pas celle de SysWOW64 que cet .exe de 32 bits verrait sinon
    ${DisableX64FSRedirection}
    ClearErrors
    ExecWait '"$WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\windows\lancer-en-admin.ps1" desinstaller $R1' $0
    ${If} ${Errors}
      StrCpy $0 "1"
    ${EndIf}
    ${EnableX64FSRedirection}
    ${If} $0 <> 0
      DetailPrint "La desinstallation de Fitra a rendu le code $0 : les fichiers de l'appli restent, pour pouvoir la relancer."
      SetErrorLevel $0
      Abort "La desinstallation de Fitra n'a pas abouti (code $0)."
    ${EndIf}
    ; le retour de l'appli apres un redemarrage (exe.rs : CLE_RUNONCE, VALEUR_APPLI) n'a plus lieu d'etre
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\RunOnce" "Fitra - appli"
    DetailPrint "Il reste sur cet ordinateur la fonction Windows WSL (Sous-systeme Windows pour Linux et Plateforme de machine virtuelle) : Fitra ne la retire pas, d'autres programmes peuvent s'en servir."
    ${IfNot} ${Silent}
      MessageBox MB_OK|MB_ICONINFORMATION "Fitra est retire.$\r$\n$\r$\nIl reste la fonction Windows WSL (Sous-systeme Windows pour Linux). Fitra ne la retire pas : d'autres programmes peuvent s'en servir. Tu peux la retirer dans Parametres, Applications, Fonctionnalites facultatives."
    ${EndIf}
  ${Else}
    DetailPrint "Mise a jour ou reinstallation : la memoire et la distribution de Fitra ne sont pas touchees."
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
!macroend
