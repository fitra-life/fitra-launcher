//! Le branchement de l'installateur .exe dans l'appli, sous Windows seulement.
//!
//! La logique est dans `exe.rs` (testee sur le Mac par `rustc --test`) ; ce fichier n'en fait que les appels au systeme et a Tauri.
//! RIEN ici n'a tourne sur le Mac qui l'a ecrit : sa compilation est prouvee par la CI windows-2025 (job `tauri`), ou pas du tout.
//!
//! Trois entrees, chacune appelee par UNE ligne de lib.rs, cockpit.rs ou installation.rs, en suffixe `#[cfg(windows)]` ou dans leur
//! moitie Windows (fin de fichier) : le code du Mac ne bouge pas d'une ligne.
//!  - `cli` (en tete de `cli` de lib.rs) : `--installer [-- <arguments du ps1>]` installe SANS fenetre et sort avec le code mappe du
//!    script (la CI) ; `--reprise` (pose dans RunOnce par un code 10) note la reprise et laisse la fenetre s'ouvrir.
//!  - `fenetre` (en tete de `setup` de lib.rs) : la page d'installation existante (ui/installateur.html, inchangee), avec un script
//!    d'initialisation qui remplace l'examen du Mac (le script de Windows examine le PC lui-meme) et fait passer l'installation par
//!    deux evenements (`fitra-windows-installer`, `fitra-windows-demarrer`) : les commandes `installer_lancer` et `cockpit_demarrer`
//!    du Mac lisent une table des telechargements du Mac, qui n'existe pas sous Windows.
//!  - `installer` et `demarrer` (a la place des refus d'installation.rs et de cockpit.rs) : le lanceur `lancer-en-admin.ps1`, et le
//!    cockpit de WSL a l'adresse `http://127.0.0.1:<ports.cockpit>/` lue dans installation.json.
//!  - `ouvrir_page` et `arret_refuse` (en suffixe `#[cfg(windows)]` dans `charte_ouvrir_en_ligne` et `installation_arreter` de lib.rs) :
//!    « Lire en ligne » par l'Explorateur de `%SystemRoot%`, et « Retour » qui dit que l'installation de Windows continue.

use super::exe::{self, Action, Aiguillage, Cible, Lecture, Pas, Progression};
use super::logique;
use crate::cockpit::{Dossiers, ErreurDemarrage, Lance};
use crate::installation::{ErreurInstall, Evenement as EvenementPage, Installe};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Listener, Manager, WebviewUrl, WebviewWindowBuilder};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// `--reprise` : vu par `cli`, lu par `fenetre`.
static REPRISE: AtomicBool = AtomicBool::new(false);
/// Une installation lancee depuis la fenetre tourne : un second clic ne relance rien.
static EN_COURS: AtomicBool = AtomicBool::new(false);
/// L'appli suit une reprise apres redemarrage (le script tourne, lance par sa tache) : « Retour » ne l'arrete pas non plus.
static SUIT_REPRISE: AtomicBool = AtomicBool::new(false);
/// Le rythme de lecture d'installation.json et de journal.log.
const PAUSE: Duration = Duration::from_millis(500);
/// L'attente du cockpit apres une installation, ou au clic « demarrer ».
const ATTENTE_COCKPIT: Duration = Duration::from_secs(60);

fn systeme(nom: &str) -> String {
    logique::outil_systeme(std::env::var("SystemRoot").ok().as_deref(), nom)
}
fn powershell() -> String {
    systeme(r"WindowsPowerShell\v1.0\powershell.exe")
}
fn reg() -> String {
    systeme("reg.exe")
}

/// Le SEUL `Command::new` de ce fichier : le programme vient toujours de `exe::commande_lanceur(&powershell(), ...)` ou de
/// `exe::poser_reprise_appli(&reg(), ...)` / `exe::retirer_reprise_appli(&reg())`, un chemin absolu sous System32.
fn commande(c: &exe::Commande, sans_console: bool) -> Command {
    let mut cmd = Command::new(&c.programme);
    cmd.args(&c.arguments).envs(c.environnement.iter().map(|(k, v)| (k.as_str(), v.as_str()))).stdin(Stdio::null());
    if sans_console {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// `%LOCALAPPDATA%\Fitra` (le `$Racine` du script), en texte.
fn dossier_fitra() -> String {
    crate::support_par_defaut().to_string_lossy().to_string()
}

/// `<ressources>\windows` : sous Windows, le dossier des ressources de Tauri est celui de l'executable (tauri-utils 2.10.4,
/// platform.rs `resource_dir_from`), c'est aussi `crate::racine()`.
fn ressources() -> String {
    exe::ressources_windows(&crate::racine().to_string_lossy())
}

fn lire(dossier: &str) -> Option<Progression> {
    match exe::lire_etat(&std::fs::read(exe::fichier_etat(dossier)).ok()?) {
        Lecture::Lue(p) => Some(p),
        Lecture::EnAttente => None,
    }
}

/// La lecture d'AVANT le lancement : un fichier present mais a moitie ecrit est relu (sa vieille sortie ne doit pas passer pour neuve).
fn lire_avant(dossier: &str) -> Option<Progression> {
    for _ in 0..20 {
        if let Some(p) = lire(dossier) {
            return Some(p);
        }
        if !Path::new(&exe::fichier_etat(dossier)).exists() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn derniere_ligne(dossier: &str) -> Option<String> {
    exe::ligne_neuve(None, &exe::lire_fin_journal(Path::new(&exe::fichier_journal(dossier)), exe::JOURNAL_MAX_OCTETS, exe::JOURNAL_MAX_LIGNES))
}

/// Une lecture : ce qui a change dans installation.json, puis la nouvelle ligne du journal.
fn suivre(dossier: &str, vue: &mut Option<Progression>, ligne: &mut Option<String>, montrer: &dyn Fn(Pas)) {
    if let Some(p) = lire(dossier) {
        for ev in exe::evenements(vue.as_ref(), &p) {
            montrer(exe::pas_de(&ev, &p));
        }
        *vue = Some(p);
    }
    let lignes = exe::lire_fin_journal(Path::new(&exe::fichier_journal(dossier)), exe::JOURNAL_MAX_OCTETS, exe::JOURNAL_MAX_LIGNES);
    if let Some(l) = exe::ligne_neuve(ligne.as_deref(), &lignes) {
        montrer(exe::pas_journal(&l, vue.as_ref().unwrap_or(&Progression::default())));
        *ligne = Some(l);
    }
}

/// La valeur RunOnce « Fitra - appli » : posee sur 10, retiree a toute autre fin, laissee telle quelle sur 13 (`Action`).
fn reprise_appli(a: &Action) {
    let c = if a.poser_reprise_appli() {
        let exe_appli = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        match exe::poser_reprise_appli(&reg(), &exe_appli) {
            Ok(c) => c,
            Err(m) => {
                eprintln!("FITRA RunOnce : {m}");
                return;
            }
        }
    } else if a.retirer_reprise_appli() {
        exe::retirer_reprise_appli(&reg())
    } else {
        return;
    };
    let _ = commande(&c, true).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// Le lanceur, suivi jusqu'a sa fin : chaque changement passe par `montrer`. Rend l'action de son code (et pose ou retire RunOnce).
fn piloter(dossier: &str, cible: Cible, arguments_ps1: &[String], sans_console: bool, montrer: &dyn Fn(Pas)) -> Action {
    let res = ressources();
    if let Err(m) = exe::ressources_permises(&res, dossier) {
        return Action::Echec { code: 1, message: m };
    }
    let avant = lire_avant(dossier);
    let mut ligne = derniere_ligne(dossier);
    let c = exe::commande_lanceur(&powershell(), &res, cible, arguments_ps1);
    let mut enfant = match commande(&c, sans_console).spawn() {
        Ok(e) => e,
        Err(e) => return Action::Echec { code: 1, message: format!("PowerShell ne s'est pas lancé ({}) : {e}", c.programme) },
    };
    let mut vue = avant.clone();
    let code = loop {
        suivre(dossier, &mut vue, &mut ligne, montrer);
        match enfant.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(1),
            Ok(None) => std::thread::sleep(PAUSE),
            Err(_) => break 1,
        }
    };
    suivre(dossier, &mut vue, &mut ligne, montrer);
    let apres = lire(dossier);
    let a = exe::action(code, apres.as_ref().and_then(|p| exe::sortie_nouvelle(avant.as_ref(), p)));
    reprise_appli(&a);
    a
}

// ---------- 1. la ligne de commande ----------

/// En tete de `cli` (lib.rs) : `Some(code)` pour sortir, `None` pour laisser la suite (la ligne de commande du Mac, puis la fenetre).
pub fn cli(args: &[String]) -> Option<i32> {
    // la mise a jour automatique : la garde de la pose (toujours), et ses commandes d'essai (seulement dans une construction d'essai)
    if let Some(code) = super::maj::cli(args) {
        return Some(code);
    }
    match exe::aiguiller(args) {
        Aiguillage::Suite => None,
        Aiguillage::Installer(a) => Some(installer_sans_fenetre(&a)),
        Aiguillage::Reprise => {
            REPRISE.store(true, Ordering::SeqCst);
            None
        }
        Aiguillage::Usage(m) => {
            eprintln!("{m}");
            Some(exe::CODE_USAGE)
        }
    }
}

/// `--installer [-- <arguments du ps1>]` : sans fenetre, sans la porte des deux gestes (c'est la CI, comme le ps1 lance a la main) ;
/// le code de sortie est celui du script (`Action::code_ci`).
fn installer_sans_fenetre(arguments_ps1: &[String]) -> i32 {
    let a = piloter(&dossier_fitra(), Cible::Installer, arguments_ps1, false, &|p| println!("FITRA [{}] {} : {}", p.etat, p.etape, p.texte));
    eprintln!("FITRA fin : {} (code {})", a.message(), a.code_ci());
    a.code_ci()
}

// ---------- 2. installation.rs et cockpit.rs ----------

/// A la place du refus d'`installation::installer` (la porte des deux gestes est passee avant, la-bas).
pub fn installer(d: &Dossiers, createur: &str, rap: &dyn Fn(EvenementPage)) -> Result<Installe, ErreurInstall> {
    let a = piloter(&d.support.to_string_lossy(), Cible::Installer, &exe::arguments_fenetre(createur), true, &|p| rap(page(p)));
    match a {
        Action::Termine => Ok(Installe { sauvegarde: None, profil_garde: false, memoire_gardee: false, memoire_reprise: false, createur: createur.trim().to_string(), nom_ia: String::new() }),
        Action::DejaEnCours => Err(ErreurInstall::DejaEnCours),
        autre => Err(ErreurInstall::Lanceur(autre.message())),
    }
}

fn page(p: Pas) -> EvenementPage {
    EvenementPage { etape: p.etape, etat: p.etat, texte: p.texte, fraction: p.fraction }
}

/// A la place du refus de `cockpit::demarrer` (la porte des deux gestes est passee avant, la-bas). Le cockpit tourne dans WSL, demarre
/// par la tache du script et systemd : « demarrer », c'est lire son port dans installation.json, lire OU le joindre (l'IP de la VM en NAT,
/// la boucle en miroir : super::jeton), attendre qu'il y reponde, puis relire son jeton dans la distribution (super::jeton) : sans lui, sa
/// fenetre ne s'ouvrirait pas, et le cockpit n'est pas dit pret. En NAT, rien n'ecoute pour lui sur la boucle de Windows : y attendre
/// echouerait toujours, ou trouverait le port d'un autre compte.
pub fn demarrer(d: &Dossiers, delai: Duration) -> Result<Lance, ErreurDemarrage> {
    let dossier = d.support.to_string_lossy().to_string();
    let port = lire(&dossier).as_ref().and_then(exe::port_si_installe).ok_or(ErreurDemarrage::PasDePort)?;
    // l'adresse se lit dans la distribution, qui peut encore demarrer : on reessaie jusqu'au delai
    let debut = std::time::Instant::now();
    let adresse = loop {
        match super::jeton::charger().and_then(|()| super::jeton::adresse_amont(port)) {
            Ok(a) => break a,
            Err(m) if debut.elapsed() >= delai => return Err(ErreurDemarrage::Lancement(m)),
            Err(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    };
    if !exe::repond(adresse, delai.saturating_sub(debut.elapsed())) {
        let journal = exe::lire_fin_journal(Path::new(&exe::fichier_journal(&dossier)), 8 * 1024, 20).join("\n");
        return Err(ErreurDemarrage::NeRepondPas { port, journal });
    }
    super::jeton::charger().map_err(ErreurDemarrage::Lancement)?;
    Ok(lance_exterieur(port))
}

/// L'appli ne surveille aucun processus du cockpit sous Windows : un superviseur vide (pas de PID, rien a arreter).
fn lance_exterieur(port: u16) -> Lance {
    // ni demon (la memoire tourne dans WSL), ni trousseau de la maison (il n'existe que sous macOS)
    Lance { cockpit: crate::processus::Superviseur::exterieur(), ollama: None, demon: None, port, port_ollama: None, code_http: 0, trousseau: crate::trousseau::EtatTrousseau::non_prepare("pas de trousseau de la maison sous Windows") }
}

// ---------- 3. la fenetre ----------

/// Le script d'initialisation de la page d'installation (ui/installateur.html reste celle du Mac, avec sa pile d'ecrans et son
/// « Retour ») : les noms des etapes du script, l'examen remplace (le script de Windows examine le PC), l'installation et le demarrage
/// par evenements, la reprise montree. Les ecrans passent par `aller` de la page (la pile de « Retour » reste juste). Les erreurs de
/// Windows arrivent par `fitra-windows-erreur` : l'ecouteur `fitra-erreur` de la page ne montre rien hors d'un travail du Mac. Pendant
/// une installation ou une reprise de Windows, « Retour » ne propose pas d'arreter : il dit que l'installation continue
/// (exe::MESSAGE_PAS_D_ARRET, la meme phrase que rend `installation_arreter`).
const SCRIPT_PAGE: &str = r#"(function () {
  var installe = __INSTALLE__, reprise = __REPRISE__, miseANiveau = __MISE_A_NIVEAU__, noms = __NOMS__, pasDArret = __PAS_D_ARRET__;
  window.addEventListener('DOMContentLoaded', function () {
    var T = window.__TAURI__;
    if (!T || typeof montrer !== 'function' || typeof aller !== 'function') return;
    Object.assign(NOMS, noms);
    var enCours = false;
    var fin = function () {
      enCours = false; $('arret').hidden = true; $('arret-oui').hidden = false;
      if (CHARTE) appliquerLangue();
    };
    var voir = function () {
      phase = 'installation';
      if (courant !== 'installation') { aller('installation'); marque('installation'); }
    };
    var retourDeLaPage = $('retour').onclick;
    $('retour').onclick = function () {
      if (!enCours) return retourDeLaPage();
      $('arret-question').textContent = "L'installation continue";
      $('arret-detail').textContent = pasDArret;
      $('arret-oui').hidden = true; $('arret').hidden = false; $('arret-non').focus();
      marque('installation:continue');
    };
    T.event.listen('fitra-windows-montrer', function () { if (courant === 'fini' || courant === 'erreur') return; enCours = true; voir(); });
    T.event.listen('fitra-windows-erreur', function (e) { fin(); afficherErreur(e.payload); });
    T.event.listen('fitra-pret', function () { fin(); });
    T.event.listen('fitra-etape', function (e) {
      if (phase === 'installation' && e.payload && typeof e.payload.fraction === 'number') $('install-barre').style.width = Math.round(e.payload.fraction * 100) + '%';
    });
    var mettreANiveau = async function () {
      remettreAZero(); enCours = true; voir();
      $('install-texte').textContent = 'Je mets Fitra à jour. Ta mémoire, ton profil et son nom sont gardés.';
      try { await T.event.emit('fitra-windows-installer', { createur: '' }); }
      catch (e) { fin(); afficherErreur(e); }
    };
    commencer = async function () {
      if (miseANiveau) return mettreANiveau();
      if (installe) {
        voir(); $('install-texte').textContent = 'Je démarre le cockpit…';
        await T.event.emit('fitra-windows-demarrer', {});
        return;
      }
      $('verdict-titre').textContent = "Fitra s'installe dans Windows";
      $('verdict-texte').textContent = "L'installation vérifie elle-même ton PC (virtualisation, WSL2, mémoire, disque). Windows te demandera une fois ton accord.";
      $('verdict-carte').dataset.issue = 'local';
      aller('verdict'); marque('verdict:windows');
      $('prenom').hidden = false; $('fermer-verdict').hidden = true;
    };
    $('installer').onclick = async function () {
      var prenom = $('prenom-champ').value.trim();
      if (!prenom) { $('prenom-erreur').textContent = 'Il me faut ton prénom.'; return; }
      $('prenom-erreur').textContent = '';
      remettreAZero(); enCours = true; voir();
      try { await T.event.emit('fitra-windows-installer', { createur: prenom }); }
      catch (e) { fin(); afficherErreur(e); }
    };
    if (reprise) { voir(); $('install-texte').textContent = "Reprise de l'installation après le redémarrage…"; }
    if (miseANiveau && !reprise) { enCours = true; voir(); $('install-texte').textContent = 'Je mets Fitra à jour. Ta mémoire, ton profil et son nom sont gardés.'; }
  });
})();"#;

/// Le script de la page, rempli : `installe`, `reprise`, `mise_a_niveau` (une mise a jour de l'appli a apporte un code neuf : le script
/// se rejoue, sans prenom, memoire gardee) et les noms des etapes (en JSON).
pub fn script_page(installe: bool, reprise: bool, mise_a_niveau: bool) -> String {
    let noms: serde_json::Map<String, serde_json::Value> = exe::ETAPES.iter().zip(exe::NOMS_ETAPES.iter()).map(|(id, n)| (id.to_string(), serde_json::Value::from(*n))).collect();
    SCRIPT_PAGE.replace("__INSTALLE__", if installe { "true" } else { "false" }).replace("__REPRISE__", if reprise { "true" } else { "false" }).replace("__MISE_A_NIVEAU__", if mise_a_niveau { "true" } else { "false" }).replace("__NOMS__", &serde_json::Value::Object(noms).to_string()).replace("__PAS_D_ARRET__", &serde_json::Value::from(exe::MESSAGE_PAS_D_ARRET).to_string())
}

/// En tete de `setup` (lib.rs). Installe et accepte, et son jeton lu dans la distribution : le cockpit (le fil de `setup` l'ouvre des que
/// `appli.lance` a un port). Sinon : la fenetre de l'installateur, ouverte ICI avec son script (le fil de `setup` la trouve ensuite et la
/// montre) ; sans jeton, l'erreur est gardee (derniere_erreur) et « Demarrer » la redira. La lecture du jeton attend wsl.exe (au plus
/// exe::DELAI_JETON_S) : la distribution tourne d'ordinaire deja (la tache « garder WSL »).
pub fn fenetre(app: &AppHandle, appli: &Arc<crate::Appli>) {
    let d = Dossiers::nouveau(&appli.support);
    let dossier = appli.support.to_string_lossy().to_string();
    let reprise = REPRISE.load(Ordering::SeqCst);
    let installe = lire(&dossier).as_ref().and_then(exe::port_si_installe);
    // apres une mise a jour de l'appli, le code installe dans WSL n'est pas celui de sa table : pas de cockpit direct, le script se rejoue
    let mise_a_niveau = !reprise && installe.is_some() && super::maj::mise_a_niveau_requise(&appli.support);
    let port = installe.filter(|_| !mise_a_niveau);
    if !reprise {
        if let (Some(p), true) = (port, crate::acceptation::valide(&d)) {
            match super::jeton::charger() {
                Ok(()) => {
                    *appli.lance.lock().unwrap() = Some(Arc::new(lance_exterieur(p)));
                    return;
                }
                Err(m) => {
                    eprintln!("FITRA {m}");
                    *appli.derniere_erreur.lock().unwrap() = Some(m);
                }
            }
        }
    }
    let script = script_page(installe.is_some(), reprise, mise_a_niveau);
    if let Err(e) = WebviewWindowBuilder::new(app, "installateur", WebviewUrl::App("installateur.html".into())).title("Installer Fitra").inner_size(680.0, 780.0).initialization_script(script).build() {
        eprintln!("FITRA la fenetre de l'installateur : {e}");
    }
    let (h, a) = (app.clone(), appli.clone());
    app.listen("fitra-windows-installer", move |ev| {
        let createur = serde_json::from_str::<serde_json::Value>(ev.payload()).ok().and_then(|v| v["createur"].as_str().map(|s| s.to_string())).unwrap_or_default();
        let (h, a) = (h.clone(), a.clone());
        std::thread::spawn(move || installer_depuis_la_page(&h, &a, &createur));
    });
    let (h, a) = (app.clone(), appli.clone());
    app.listen("fitra-windows-demarrer", move |_| {
        let (h, a) = (h.clone(), a.clone());
        std::thread::spawn(move || match ouvrir_le_cockpit(&h, &a) {
            Ok(()) => fin_heureuse(&h),
            Err(m) => {
                let _ = h.emit("fitra-windows-erreur", m);
            }
        });
    });
    if reprise {
        let (h, a) = (app.clone(), appli.clone());
        std::thread::spawn(move || suivre_la_reprise(&h, &a));
    }
    // la mise a niveau part d'elle-meme si les deux gestes sont deja faits (sinon : apres eux, par « Commencer » de la page)
    if mise_a_niveau && crate::acceptation::valide(&d) {
        let (h, a) = (app.clone(), appli.clone());
        std::thread::spawn(move || {
            // la page se charge : la laisser ecouter avant le premier pas
            std::thread::sleep(Duration::from_secs(2));
            installer_depuis_la_page(&h, &a, "");
        });
    }
}

fn montrer_page(app: &AppHandle, p: Pas) {
    let _ = app.emit("fitra-windows-montrer", ());
    let _ = app.emit("fitra-etape", page(p));
}

fn installer_depuis_la_page(app: &AppHandle, appli: &Arc<crate::Appli>, createur: &str) {
    let d = Dossiers::nouveau(&appli.support);
    if !crate::acceptation::valide(&d) {
        let _ = app.emit("fitra-windows-erreur", ErreurInstall::AcceptationAbsente.to_string());
        return;
    }
    if EN_COURS.swap(true, Ordering::SeqCst) {
        let _ = app.emit("fitra-windows-erreur", "une installation est deja en cours");
        return;
    }
    appli.installation_en_cours.store(true, Ordering::SeqCst);
    let a = piloter(&appli.support.to_string_lossy(), Cible::Installer, &exe::arguments_fenetre(createur), true, &|p| montrer_page(app, p));
    appli.installation_en_cours.store(false, Ordering::SeqCst);
    EN_COURS.store(false, Ordering::SeqCst);
    conclure(app, appli, &a);
}

/// La reprise apres un redemarrage : l'appli ne relance JAMAIS le script (la tache -Reprise du script le fait, avec son UAC deja
/// donnee) ; elle lit installation.json jusqu'a une sortie NOUVELLE (ou deja la si la reprise a fini avant l'ouverture de l'appli).
fn suivre_la_reprise(app: &AppHandle, appli: &Arc<crate::Appli>) {
    let dossier = appli.support.to_string_lossy().to_string();
    SUIT_REPRISE.store(true, Ordering::SeqCst);
    // la page se charge : la laisser ecouter avant le premier pas
    std::thread::sleep(Duration::from_secs(2));
    let _ = app.emit("fitra-windows-montrer", ());
    let debut = lire_avant(&dossier);
    let fin = match debut.as_ref().and_then(exe::fin_deja_connue_en_reprise) {
        Some(s) => s.clone(),
        None => {
            let mut vue = debut.clone();
            let mut ligne = derniere_ligne(&dossier);
            loop {
                suivre(&dossier, &mut vue, &mut ligne, &|p| montrer_page(app, p));
                if let Some(s) = vue.as_ref().and_then(|p| exe::sortie_nouvelle(debut.as_ref(), p)) {
                    break s.clone();
                }
                std::thread::sleep(PAUSE);
            }
        }
    };
    let code = i32::try_from(fin.code).unwrap_or(1);
    let a = exe::action(code, Some(&fin));
    reprise_appli(&a);
    SUIT_REPRISE.store(false, Ordering::SeqCst);
    conclure(app, appli, &a);
}

fn conclure(app: &AppHandle, appli: &Arc<crate::Appli>, a: &Action) {
    match a {
        Action::Termine => match ouvrir_le_cockpit(app, appli) {
            Ok(()) => fin_heureuse(app),
            Err(m) => {
                let _ = app.emit("fitra-windows-erreur", format!("Fitra est installé, mais son cockpit ne répond pas : {m}"));
            }
        },
        autre => {
            let _ = app.emit("fitra-windows-erreur", autre.message());
        }
    }
}

/// Le cockpit de WSL : son port, son attente, puis sa fenetre (la meme garde que sur Mac : `ouvrir_cockpit` refuse les ports du vrai
/// cockpit et tout ce qui n'est pas la boucle locale).
fn ouvrir_le_cockpit(app: &AppHandle, appli: &Arc<crate::Appli>) -> Result<(), String> {
    let d = Dossiers::nouveau(&appli.support);
    if !crate::acceptation::valide(&d) {
        return Err(ErreurDemarrage::AcceptationAbsente.to_string());
    }
    let l = demarrer(&d, ATTENTE_COCKPIT).map_err(|e| match e {
        ErreurDemarrage::Lancement(m) => m,
        autre => autre.to_string(),
    })?;
    let url = format!("http://127.0.0.1:{}/", l.port);
    *appli.lance.lock().unwrap() = Some(Arc::new(l));
    let h = app.clone();
    let _ = app.run_on_main_thread(move || crate::ouvrir_cockpit(&h, &url));
    Ok(())
}

/// Comme sur Mac : « pret », puis l'installateur se retire.
fn fin_heureuse(app: &AppHandle) {
    let _ = app.emit("fitra-pret", ());
    std::thread::sleep(Duration::from_secs(3));
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(f) = h.get_webview_window("installateur") {
            let _ = f.close();
        }
    });
}

// ---------- 4. « Lire en ligne » et « Retour » (lib.rs, en suffixe cfg(windows)) ----------

/// « Lire en ligne » sous Windows (`charte_ouvrir_en_ligne` de lib.rs, apres sa garde `https://fitra.life/`) : l'Explorateur de
/// `%SystemRoot%` ouvre la page dans le navigateur par defaut (exe::commande_navigateur). On n'attend pas sa fin : il rend 1 meme
/// quand il a ouvert la page.
pub fn ouvrir_page(page: &str) -> Result<(), String> {
    let c = exe::commande_navigateur(std::env::var("SystemRoot").ok().as_deref(), page)?;
    commande(&c, false).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ()).map_err(|e| format!("le navigateur ne s'ouvre pas ({}) : {e}", c.programme))
}

/// En tete de `installation_arreter` (lib.rs) : pendant une installation ou une reprise de Windows, « Retour » rend « pas arretee,
/// elle continue » (exe::reponse_arret), sans poser le drapeau d'annulation du Mac (personne ne le lit sous Windows, et le Mac dirait
/// alors « arretee » alors que le script tourne). Hors de ces deux cas : `None`, la reponse du Mac.
pub fn arret_refuse() -> Option<serde_json::Value> {
    exe::reponse_arret(EN_COURS.load(Ordering::SeqCst), SUIT_REPRISE.load(Ordering::SeqCst)).map(|(arretee, message)| serde_json::json!({"arretee": arretee, "continue": true, "message": message}))
}
