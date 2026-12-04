# Mise à jour automatique de Fitra sous Windows (0.1.6) : design court

Branche `s5-maj-auto-win` (depuis `s5-maj-015` ccef35a, avec la fusion de `maj-auto` 50c546b). Base du vérificateur Mac : `632d3db`
(fc26575 + la même fusion de maj-auto ; `scripts/verifier-mac-inchange.js 632d3db` doit rendre 0).

## 0. Ce qui existe et ce qui manque

- Le Mac (maj-auto) : `maj_auto.rs` (quand chercher, réglage, phrases), `maj.rs` (manifeste signé, version d'abord, somme, minisign de
  l'artefact, l'une des deux clés), `pose.rs` (DMG, codesign, échange atomique, garde), le câblage dans `lib.rs`.
- Sous Windows, `pose.rs` ne compile pas (libc::renamex_np, flock, statfs…), `maj::executer_curl` appelle `/usr/bin/curl`, et
  `maj_auto::dossier` vise `~/Library/…`. Aucun latest.json Windows n'existe.

## 1. Ce qui est COMMUN (rien n'est dupliqué)

- `maj_auto.rs` entier : `prochaine`/`est_due`/`noter` (2 min après l'ouverture, puis 24 h, 1 h après une erreur de réseau),
  `lire`/`ecrire` (absent = allumé, illisible = éteint), `a_proposer` (version écartée), `TEXTES` et `texte`.
- `lib.rs` : `tour_de_boucle` (C1 de la relecture : une annonce par période après « Plus tard »), `boucle_maj`, `verifier_maintenant`,
  `annoncer_prete`, `maj_chercher`, `maj_etat`, `maj_auto_regler`, `maj_plus_tard`, le menu, `ui/maj.html`.
- `maj.rs` : `verifier` (le cœur : manifeste signé par l'une des deux clés, version strictement plus récente, sha256, minisign du setup),
  `arguments_curl_https`, `base_valide`, `cle_de_construction`.

## 2. Ce qui est propre à Windows (sous `src-tauri/src/windows/`)

- `maj_logique.rs` : PUR (sans `crate::`), testé sur le Mac par `rustc --test`. Adresse du setup, taille, jugement de la signature
  Authenticode, calme, états de la marque, pas de la garde, chemins, phrases propres à Windows.
- `maj.rs` : les appels au système. WinVerifyTrust et la lecture du signataire (déclarations à nous, contrôlées contre windows-sys 0.61.2),
  curl.exe de System32, la lecture du cockpit de WSL par une connexion PROUVÉE avec le jeton, la garde, la sauvegarde.
- `lib.rs` : `#[cfg(unix)]` en PRÉFIXE sur les lignes du Mac qui touchent `pose` ou macOS, et les jumelles Windows en FIN de fichier.
  `maj_auto.rs` : AUCUNE ligne changée.

## 3. Chercher

- `https://fitra.life/telechargements/windows/latest.json` et `latest.json.sig` (À CONFIRMER par le propriétaire du projet), même format que
  le Mac plus `taille` : `{version, notes, url, sha256, taille, signature}` ; `url` = `<base>/<version>/<fichier>.exe`.
- Ordre : manifeste + signature (l'une des deux clés) → version strictement plus récente et non écartée → SEULEMENT alors le setup, avec
  `--max-filesize` = la taille annoncée → taille exacte, sha256, minisign du setup → Authenticode (ci-dessous). Tout échec : rien n'est
  gardé, « refusee » (24 h) ; un échec de réseau ou de révocation injoignable : « reseau » (1 h).

## 4. La signature Authenticode (décision à faire valider)

- WinVerifyTrust (WINTRUST_ACTION_GENERIC_VERIFY_V2, sans interface, révocation de toute la chaîne sauf la racine) doit rendre 0 : chaîne
  vers une racine de confiance, usage « signature de code », non révoqué.
- Le signataire : le CN du sujet du certificat du setup doit être ÉGAL au CN du sujet du certificat qui signe l'appli EN COURS (lu par la
  même voie sur son propre exe), et le CN de l'émetteur doit commencer par « Certum ». Une appli en cours non signée refuse tout.
- Un horodatage (contre-signature RFC 3161 vérifiée, sans erreur) est exigé.
- Pourquoi pas l'empreinte figée : le certificat expire en décembre 2027 ; une empreinte figée dans la 0.1.6 refuserait toute version
  signée après le renouvellement, et la mise à jour automatique mourrait sans bruit. Le CN de la personne survit au renouvellement,
  et aucun nom n'est écrit dans le code (la porte de la copie publique le refuse). La première ligne de défense reste minisign.
- Jamais un texte d'outil : les noms sont lus dans les structures de WinVerifyTrust (CertGetNameStringW), jamais dans une sortie de PowerShell.

## 5. Demander

La fenêtre commune (`maj.html`) : « Fitra X est prête. Installer et relancer ? » (Maintenant / Plus tard), une annonce par période après
« Plus tard » (le même `tour_de_boucle`). Deux phrases propres à Windows remplacent celles du Mac (`emplacement`, `revenue`) : À VALIDER.

## 6. Poser (seulement au calme)

1. Calme : aucune installation de l'appli (ni de la fenêtre, ni d'une reprise), installation.json sans script en cours, et si Fitra
   est installé : le cockpit de WSL dit `en_cours: false` sur une connexion prouvée (avec le jeton, la leçon d (d) de la relecture), et
   `travail-en-cours.js` rend 0 dans la distribution. Un cockpit muet compte occupé. 10 min d'attente au plus, puis « occupée ».
2. Le setup est revérifié (somme, Authenticode, signataire) en le tenant ouvert sans partage d'écriture.
3. La marque `maj\pose.json` (dossier `%LOCALAPPDATA%\life.fitra.logiciel\maj`) : versions, somme, dossier de l'appli, état `posee`.
4. L'exe en cours est copié en `maj\garde.exe` et lancé détaché : `--garde-maj <pid>` ; l'appli quitte.
5. La garde : revérifie le dossier de l'appli lu dans la marque (mêmes gardes qu'à la pose), attend la fin du pid (60 s), prend le
   verrou d'instance (une Fitra ouverte à la main pendant la pose quitte aussitôt ; le verrou est rendu avant chaque lancement), revérifie le setup (avec SON exe comme référence du signataire), copie le dossier de
   l'appli dans `maj\ancienne`, lance `setup /S` (10 min au plus), état `lancee`, lance la nouvelle appli et attend `demarree` 180 s.
   La nouvelle écrit `demarree` au tout début de `run()` si sa version est celle annoncée.
6. Réussite : la garde efface la sauvegarde, écrit `garde_finie`, sort. Au démarrage suivant, si le code installé dans WSL n'est pas
   celui de la table de la nouvelle appli, la fenêtre de l'installateur s'ouvre en « mise à niveau » et rejoue le script (comme
   `--installer`, idempotent, mémoire gardée : P-MAJ-014 et P-MAJ-015).
7. Échec (setup ≠ 0, appli absente, nouvelle appli morte ou muette 180 s) : la garde arrête la nouvelle par SA poignée, recopie la
   sauvegarde par-dessus le dossier de l'appli (SEULEMENT si le setup a tourné : avant, rien n'a changé, et une sauvegarde restée d'une
   autre pose serait une autre version), l'efface après une recopie réussie, relance l'ancienne, écrit `revenue` ; l'ancienne écarte la
   version et le dit.

## 7. Ce qu'on peut garantir, honnêtement

- NSIS n'a pas d'échange atomique : pendant le setup (quelques secondes), le dossier de l'appli est à moitié remplacé. Le retour est une
  RECOPIE des fichiers de l'ancienne version (sauvegarde faite juste avant), pas un échange : l'entrée « Applications » de Windows peut
  alors afficher la nouvelle version. Une coupure de courant pendant le setup peut laisser le dossier mélangé : au redémarrage, la
  marque restée `posee`/`lancee` est traitée en retour par l'ancienne si elle démarre ; sinon la sauvegarde reste dans `maj\ancienne`
  et le setup vérifié dans `maj\`, à relancer à la main.
- La mémoire et la distribution WSL ne sont jamais touchées par le setup (le désinstalleur lancé sur place pendant une réinstallation
  saute la désinstallation : hooks.nsh, prouvé par P-MAJ-015).
- Une mise à niveau du code ratée laisse la nouvelle appli avec l'ancien code dans WSL ; elle se rejoue au démarrage suivant (le script
  est idempotent). Pas de retour du code.
- La mise à niveau du code demande l'accord de Windows (UAC) une fois : le script tourne en administrateur.

## 8. Les mineurs du design du Mac (§8 de maj-auto), vus pour Windows

- Faits comme sur le Mac : verrou d'instance (un fichier ouvert sans partage, `maj\instance.verrou`), ménage du setup d'une version
  jamais posée au démarrage, pose restée en plan (`posee`) traitée en retour par l'ancienne, setup revérifié juste avant la pose et
  tenu sans partage d'écriture jusqu'au lancement, drapeau « pose en cours », 10 s au plus pour `travail-en-cours.js`.
- M1 (repli HFS+) : sans objet, il n'y a pas d'échange du tout sous Windows (§7).
- M2 (pose non transactionnelle) : vrai aussi, et plus large : NSIS remplace les fichiers un par un. Le retour est une recopie (§7).
- M5 (la garde fait confiance aux chemins de pose.json) : la garde revérifie le dossier de l'appli lu dans la marque avec les gardes de
  la pose ; le setup est toujours `maj\setup-pret.exe`, revérifié (somme, taille, Authenticode, signataire). Le reste vaut ce que vaut
  le compte : même utilisateur, pas d'élévation pour le setup (installation par utilisateur).
- M6 (téléchargé avant la garde d'emplacement) : corrigé sous Windows, l'emplacement est jugé AVANT le téléchargement (« emplacement »
  sans rien télécharger). « Une version prête masque la suivante jusqu'à la relance » : vrai aussi (la boucle commune, C1).
- M11 (Gatekeeper coupé) : l'équivalent est une révocation injoignable (pare-feu, proxy) : la mise à jour reste « reseau » et réessaie
  toutes les heures, sans phrase dédiée. À trancher.
- M13 (rejoué à chaque mise à niveau) : le script ps1 est rejoué en entier à chaque mise à niveau du code (idempotent, P-MAJ-015).
- M14 (Info.plist = Cargo.toml) : sous Windows, `tauri.conf.json`, `Cargo.toml` et le `version` de latest.json doivent être égaux ;
  sinon la neuve ne se dit jamais démarrée et la garde revient (échec sûr, la version est écartée). Un contrôle de Release reste à écrire.
- L'espace n'est pas vérifié avant de proposer : une sauvegarde impossible fait `revenue` avant le setup, sans rien toucher.
- Trouvé en relisant : une sauvegarde `maj\ancienne` restée d'une pose précédente aurait été recopiée par un retour AVANT le setup
  (setup qui ne passe plus les vérifications) : corrigé (recopie seulement après le setup, sauvegarde effacée après une recopie
  réussie ; la CI exige qu'elle ait disparu après le retour).
- À brancher à la fusion de jeton-fenetre : `jeton_de_la_fenetre()` (lib.rs, Mac) devra rendre `cockpit::jeton_de_l_appli()`. Côté
  Windows, la lecture du cockpit passe déjà par la connexion prouvée et le jeton de `windows::jeton`.

## 9. Les modes en ligne de commande

- Toujours : `--garde-maj <pid>` (la garde, lancée depuis `maj\garde.exe`).
- Constructions d'ESSAI seulement (`--features essai`, crochets `FITRA_MAJ_*` lus seulement là) : `--preparer-maj` (chercher et
  préparer, rend un JSON `{cle, …}`), `--poser-maj` (préparer puis poser sans fenêtre, le calme jugé une fois sans attendre, pour la CI),
  `--juger-signature <setup> <exe de référence>` (le jugement Authenticode et signataire, rend un JSON).

## 10. Preuves

- `rustc --test src-tauri/src/windows/maj_logique.rs` : rouge, vert, mutants faits à la main (chacun tué par un test nommé).
- `scripts/verifier-mac-inchange.js 632d3db` : 0.
- `cargo check --lib --target x86_64-pc-windows-msvc --features essai --offline --locked` depuis le Mac : vert. Un faux compilateur
  de ressources (`RC_x86_64_pc_windows_msvc`) remplace llvm-rc, absent du Mac : un check ne lie rien, la vraie construction est
  celle de la CI Windows.
- Les mutants passent par la file, par tranches de 10 min au plus (un journal qui reprend ; bancs gardés hors du dépôt public).
- `tauri.test.js` refusait deux chemins d'utilisateur venus de maj-auto (des données de tests du Mac, dans `maj_auto.rs` et
  `pose.rs`). Les formes permises sont `/Users/Shared` et `/Users/<…>` : corrigé dans maj-auto (`/Users/<personne>`) et refusionné ici.
- Contrôle de types du FFI contre les vraies déclarations de windows-sys 0.61.2, par un contrôle gardé hors du dépôt public (sommes des
  crates contre Cargo.lock, tailles et décalages des structures, constantes, paramètres de chaque fonction ; `--temoin` doit échouer).
- `node --test windows/tests/branchement.test.js`, et des tests de texte du workflow public avec leurs mutants (chaque garde du
  workflow et du serveur d'essai a son témoin), gardés hors du dépôt public.
- CI : un workflow du Lanceur public (`ouvert/.github/workflows/mise-a-jour.yml`), gratuit, déclenché à la main ou par une étiquette :
  la 0.1.5 publiée installée (modèle compris) et un souvenir ; deux constructions d'essai (V et V+1) signées par un certificat
  d'essai jetable ; une clé minisign d'essai tirée en mémoire ; acceptation, refus (signature cassée, autre clé, setup modifié,
  mauvais signataire, sans horodatage, non signé, taille fausse, pas plus récente → aucun téléchargement), la pose réelle, le retour en
  arrière réel, et le souvenir gardé. Le jugement du VRAI setup 0.1.5 Certum (révocation comprise) contre la VRAIE appli 0.1.5.
