//! Fitra : l'enveloppe Tauri (Mac arm64, non signee). Preuve 1 : fenetre, processus surveilles, barre de menus, mise a jour
//! signee. Tache MAC-1 : l'installateur d'un cousin (telechargements verifies, vrai cockpit, desinstallation).
pub mod acceptation;
pub mod charte;
#[cfg_attr(windows, allow(unused_imports))] pub mod cockpit;
#[cfg_attr(windows, allow(unused_imports))] pub mod demarrage;
#[cfg_attr(windows, allow(dead_code, unused_imports))] pub mod desinstaller;
pub mod essai;
pub mod espace;
pub mod examen;
pub mod extraire;
#[cfg_attr(windows, allow(dead_code, unused_imports))] pub mod installation;
pub mod maj;
pub mod processus;
pub mod sources;
pub mod telecharger;
#[cfg_attr(windows, allow(dead_code, unused_imports))] pub mod trousseau;

#[cfg(all(test, unix))]
mod sondes;

use cockpit::{Dossiers, Lance};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};

/// Les ports du cockpit deja installe sur la machine de developpement : cette preuve n'y touche JAMAIS.
pub const PORTS_INTERDITS: [u16; 2] = [4317, 4399];
pub const PORT_DEFAUT: u16 = 4871;

/// Garde : l'adresse de la fenetre du cockpit doit etre la boucle locale, hors des ports interdits.
pub fn url_cockpit_permise(url: &str) -> Result<u16, String> {
    let reste = url.strip_prefix("http://").ok_or("seul http://127.0.0.1:<port> est permis")?;
    let hote_port = reste.split('/').next().unwrap_or("");
    let (hote, port) = hote_port.rsplit_once(':').ok_or("il faut un port")?;
    if !maj::est_boucle_locale(hote) {
        return Err(format!("hote refuse : {hote}"));
    }
    let port: u16 = port.parse().map_err(|_| "port illisible".to_string())?;
    if PORTS_INTERDITS.contains(&port) {
        return Err(format!("le port {port} est celui du vrai cockpit : refuse"));
    }
    Ok(port)
}

static SIGNAL: AtomicBool = AtomicBool::new(false);
extern "C" fn signal_recu(_: libc::c_int) {
    SIGNAL.store(true, Ordering::SeqCst);
}
#[cfg(unix)] fn armer_signaux() {
    unsafe {
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(s, signal_recu as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
}

fn ms(t: &Instant) -> u128 {
    t.elapsed().as_millis()
}

#[cfg(unix)] fn racine() -> PathBuf {
    if let Some(r) = essai::var("FITRA_RACINE") {
        return PathBuf::from(r);
    }
    // dans le paquet : Fitra.app/Contents/MacOS/<exe> -> Contents/Resources
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().and_then(|p| p.parent()).map(|p| p.join("Resources")).unwrap_or_default()
}

/// Le dossier d'installation : `~/Library/Application Support/Fitra` (un autre, pour les essais seulement : compilation « essai »).
#[cfg(unix)] pub fn support_par_defaut() -> PathBuf {
    if let Some(s) = essai::var("FITRA_SUPPORT") {
        return PathBuf::from(s);
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/Fitra")
}

/// La table des telechargements : celle de l'appli (Resources/sources.json) ou, pour les essais seulement, une autre.
pub fn table_sources() -> Result<sources::Table, String> {
    let f = essai::var("FITRA_SOURCES").map(PathBuf::from).unwrap_or_else(|| racine().join("sources.json"));
    sources::Table::depuis_fichier(&f).map_err(|e| format!("table des telechargements ({}) : {e}", f.display()))
}

/// Le dossier personnel de l'utilisateur (vide si HOME manque : les gardes refusent alors d'agir).
/// L'outil `security` de la production (le vrai) ou, dans l'appli d'essai, celui de `FITRA_SECURITY` (un faux) ; rien dans les tests. Le
/// trousseau de la maison et l'element « Fitra » passent par lui ; `None` : aucun `security` n'est lance.
pub fn avec_securite<R>(f: impl FnOnce(Option<&trousseau::Securite>) -> R) -> R {
    match trousseau::outil_securite() {
        Some(outil) => {
            let home = home_utilisateur();
            f(Some(&trousseau::Securite { outil: &outil, home: &home }))
        }
        None => f(None),
    }
}

#[cfg(unix)] pub fn home_utilisateur() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn plus_proche_existant(p: &Path) -> PathBuf {
    let mut c = p.to_path_buf();
    while !c.exists() {
        match c.parent() {
            Some(x) => c = x.to_path_buf(),
            None => break,
        }
    }
    c
}
pub fn disque_libre(support: &Path) -> Option<f64> {
    examen::disque_libre_go(&plus_proche_existant(support).to_string_lossy())
}

fn trouver_node() -> PathBuf {
    if let Some(n) = essai::var("FITRA_NODE") {
        return PathBuf::from(n);
    }
    // le Node verifie de l'installation d'abord ; a defaut seulement, celui de la machine
    if let Ok(t) = table_sources() {
        let n = Dossiers::nouveau(&support_par_defaut()).programme(&t, "node").join("bin/node");
        if n.exists() {
            return n;
        }
    }
    for c in ["/opt/homebrew/bin/node", "/usr/local/bin/node"] {
        if Path::new(c).exists() {
            return PathBuf::from(c);
        }
    }
    PathBuf::from("node")
}

pub struct Appli {
    pub support: PathBuf,
    pub lance: Mutex<Option<Arc<Lance>>>,
    pub installation_en_cours: AtomicBool,
    pub annuler: AtomicBool,
    /// Le nombre de travaux qui lisent `annuler` en ce moment (la mise en place de l'outil de mesure, l'installation) : « Retour »
    /// pose le drapeau, puis attend que ce nombre retombe a zero, donc que le travail se soit arrete a un point sur.
    pub travaux: AtomicUsize,
    /// Vrai si la derniere installation est allee jusqu'au bout (un « Retour » arrive trop tard ne doit pas la defaire).
    pub installation_finie: AtomicBool,
    /// Vrai apres une desinstallation : a la sortie, on retire encore les caches que WebKit recree en fermant.
    pub desinstalle: AtomicBool,
    pub derniere_erreur: Mutex<Option<String>>,
    /// La derniere charte lue ET verifiee dans cette session (langue, SHA-256) : la seule que la fenetre peut accepter.
    pub charte_vue: Mutex<Option<(String, String)>>,
}
/// Un travail que « Retour » peut arreter. Vit tant que le travail tourne ; a sa fin, le nombre de travaux baisse.
pub struct Travail(Arc<Appli>);
impl Travail {
    pub fn debut(appli: &Arc<Appli>) -> Travail {
        // le premier travail repart d'un drapeau propre (un arret precedent ne doit pas annuler le lancement suivant)
        if appli.travaux.fetch_add(1, Ordering::SeqCst) == 0 {
            appli.annuler.store(false, Ordering::SeqCst);
            appli.installation_finie.store(false, Ordering::SeqCst);
        }
        Travail(appli.clone())
    }
}
impl Drop for Travail {
    fn drop(&mut self) {
        self.0.travaux.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Appli {
    pub fn nouveau(support: PathBuf) -> Appli {
        Appli { support, lance: Mutex::new(None), installation_en_cours: AtomicBool::new(false), annuler: AtomicBool::new(false), travaux: AtomicUsize::new(0), installation_finie: AtomicBool::new(false), desinstalle: AtomicBool::new(false), derniere_erreur: Mutex::new(None), charte_vue: Mutex::new(None) }
    }
    fn arreter(&self) {
        if let Some(l) = self.lance.lock().unwrap().take() {
            l.arreter();
        }
    }
}

fn ouvrir_local(app: &AppHandle, label: &str, page: &str, titre: &str, w: f64, h: f64) {
    if let Some(f) = app.get_webview_window(label) {
        let _ = f.show();
        let _ = f.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into())).title(titre).inner_size(w, h).build();
}

#[tauri::command]
async fn examen_lancer() -> Result<serde_json::Value, String> {
    let debut = Instant::now();
    let script = racine().join("vendor/examen.js");
    let node = trouver_node();
    let e = tauri::async_runtime::spawn_blocking(move || examen::lancer(&node, &script)).await.map_err(|e| e.to_string())??;
    // FITRA_ESSAI_DISQUE_GO : pour l'essai graphique seulement (une machine d'essai qui a peu de place libre) ; jamais fixe dans l'appli
    let disque = essai::var("FITRA_ESSAI_DISQUE_GO").and_then(|v| v.parse::<f64>().ok()).or_else(|| examen::disque_libre_go(&plus_proche_existant(&support_par_defaut()).to_string_lossy()));
    let v = examen::verdict(&e, disque);
    Ok(serde_json::json!({"examen": e, "disque_libre_go": disque, "verdict": v, "duree_ms": debut.elapsed().as_millis() as u64}))
}

#[tauri::command]
async fn maj_chercher() -> Result<serde_json::Value, String> {
    // essai : un faux serveur local (http, boucle locale) et une cle de test ; sinon (Release) : fitra.life en https avec la cle de
    // cette construction, et des reessais espaces si le fichier de versions et sa signature sont en cours de remplacement
    let essai_local = essai::var("FITRA_MAJ_URL").zip(essai::var("FITRA_MAJ_CLE"));
    let r = tauri::async_runtime::spawn_blocking(move || match essai_local {
        Some((base, fichier)) => {
            let cle = std::fs::read_to_string(&fichier).map_err(|e| maj::ErreurMaj::ManifesteIllisible(e.to_string()))?;
            maj::chercher(&base, &cle, env!("CARGO_PKG_VERSION"), maj::Gardes::default())
        }
        None => maj::chercher_production(env!("CARGO_PKG_VERSION")),
    })
    .await
    .map_err(|e| e.to_string())?;
    match r {
        Ok(t) => Ok(serde_json::json!({"ok": true, "version": t.version, "notes": t.notes, "octets": t.octets, "texte": format!("Version {} trouvee, signature verifiee. (Installation : pas dans cette preuve.)", t.version)})),
        Err(e) => Ok(serde_json::json!({"ok": false, "erreur": e.to_string(), "texte": "Mise a jour REFUSEE : rien n'est installe."})),
    }
}

#[tauri::command]
fn installation_etat(appli: State<'_, Arc<Appli>>) -> serde_json::Value {
    let d = Dossiers::nouveau(&appli.support);
    let port = appli.lance.lock().unwrap().as_ref().map(|l| l.port);
    serde_json::json!({"installe": installation::est_installe(&d), "support": appli.support.display().to_string(), "port": port, "trousseau": appli.lance.lock().unwrap().as_ref().map(|l| serde_json::to_value(&l.trousseau).unwrap_or_default()), "en_cours": appli.installation_en_cours.load(Ordering::SeqCst), "erreur": appli.derniere_erreur.lock().unwrap().clone(),
        "acceptation": acceptation::valide(&d), "version_charte": acceptation::version_charte(),
        "memoire_gardee": desinstaller::lire_marque(&d).map(|m| serde_json::json!({"nom_ia": m.nom_ia, "date": m.date, "secrets_retires": m.secrets_retires}))})
}

/// L'ecran de desinstallation : ce que la personne doit taper pour tout effacer (le nom de l'IA, depuis le dossier lui-meme) et si
/// l'export existe (pas encore : la section Sauvegarde n'existe pas).
#[tauri::command]
fn desinstaller_etat(appli: State<'_, Arc<Appli>>) -> serde_json::Value {
    let d = Dossiers::nouveau(&appli.support);
    let chez_nous = espace::porte_notre_marqueur(&appli.support);
    serde_json::json!({"installe": chez_nous, "nom_a_taper": if chez_nous { desinstaller::nom_de_confirmation(&d.support) } else { desinstaller::MOT_SANS_NOM.to_string() },
        "nom_de_l_ia": if chez_nous { desinstaller::nom_de_l_ia(&d.support) } else { String::new() }, "export_disponible": false})
}

/// Les deux gestes du premier lancement : « J'ai 18 ans ou plus » (`majeur`) et « Je m'engage » (`charte`). Les deux cases facultatives de la charte (IA hebergee) ne sont plus ici : elles sont demandees a l'inscription du compte heberge.
/// Sans les deux, rien n'est ecrit. C'est le SEUL chemin qui enregistre l'acceptation depuis la fenetre.
#[tauri::command]
fn accepter_premier_lancement(appli: State<'_, Arc<Appli>>, majeur: bool, charte: bool, langue: String) -> Result<(), String> {
    let d = Dossiers::nouveau(&appli.support);
    // le texte accepte est celui que le Rust a lu et verifie (charte_lire), dans CETTE langue ; sinon : refus (CharteNonLue)
    let vue = appli.charte_vue.lock().unwrap().clone().filter(|(l, _)| *l == langue).map(|(_, s)| s);
    let decl = acceptation::Declaration { majeur, charte, langue: &langue, via: "fenetre", version_acceptee: None, sha256_vu: vue.as_deref() };
    acceptation::enregistrer(&d, &home_utilisateur(), &decl).map_err(|e| e.message())
}

/// Lit la charte de cette langue sur fitra.life et la verifie (charte.rs) : le texte pour l'ecran, ou la raison du refus
/// (« hors_ligne » : on peut reessayer ; « changee » : il faut mettre Fitra a jour). Rien n'est affiche d'un texte non verifie.
#[tauri::command]
async fn charte_lire(appli: State<'_, Arc<Appli>>, langue: String) -> Result<serde_json::Value, String> {
    let l = langue.clone();
    let r = tauri::async_runtime::spawn_blocking(move || charte::lire(&l)).await.map_err(|e| e.to_string())?;
    match r {
        Ok(lue) => {
            *appli.charte_vue.lock().unwrap() = Some((lue.langue.clone(), lue.sha256.clone()));
            Ok(serde_json::json!({"ok": true, "version": lue.version, "langue": lue.langue, "sha256": lue.sha256, "texte": lue.texte, "page": lue.page}))
        }
        Err(e) => {
            *appli.charte_vue.lock().unwrap() = None;
            Ok(serde_json::json!({"ok": false, "raison": if e.hors_ligne() { "hors_ligne" } else { "changee" }, "message": e.message(), "detail": e.to_string()}))
        }
    }
}

/// Ouvre la page de la charte de cette langue dans le navigateur de la personne : seulement une page de la table (fitra.life).
#[tauri::command]
fn charte_ouvrir_en_ligne(langue: String) -> Result<(), String> {
    let page = charte::meta().and_then(|m| m.langues.get(&langue).map(|l| l.page.clone())).ok_or("langue inconnue")?;
    if !page.starts_with("https://fitra.life/") {
        return Err("adresse refusee".into());
    } #[cfg(windows)] return windows::installateur::ouvrir_page(&page);
    std::process::Command::new("/usr/bin/open").arg(&page).stdin(std::process::Stdio::null()).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Une installation existe deja et les deux gestes viennent d'etre faits (ou refaits pour une nouvelle charte) : on demarre le cockpit.
#[tauri::command]
async fn cockpit_demarrer(app: AppHandle, appli: State<'_, Arc<Appli>>) -> Result<String, String> {
    let appli = appli.inner().clone();
    tauri::async_runtime::spawn_blocking(move || demarrer_cockpit(&app, &appli)).await.map_err(|e| e.to_string())?
}

/// « Je ne m'engage pas » / « Quitter » : rien n'a ete ecrit, on s'en va.
#[tauri::command]
fn quitter_fitra(app: AppHandle, appli: State<'_, Arc<Appli>>) {
    appli.arreter();
    app.exit(0);
}

/// Avant l'examen : le Node verifie (l'examen est un script Node).
#[tauri::command]
async fn mesure_preparer(app: AppHandle, appli: State<'_, Arc<Appli>>) -> Result<(), String> {
    let appli = appli.inner().clone();
    let travail = Travail::debut(&appli); // compte AVANT de partir : un « Retour » tout de suite apres doit attendre ce travail
    tauri::async_runtime::spawn_blocking(move || {
        let _travail = travail;
        let table = table_sources()?;
        let d = Dossiers::nouveau(&appli.support);
        let home = home_utilisateur();
        let e = installation::Entree { dossiers: &d, table: &table, createur: "", nom_ia: "", disque_libre_go: disque_libre(&appli.support), annuler: &appli.annuler, home: &home };
        installation::preparer_outil_de_mesure(&e, &|ev| {
            let _ = app.emit("fitra-etape", &ev);
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn demarrer_cockpit(app: &AppHandle, appli: &Arc<Appli>) -> Result<String, String> {
    let table = table_sources()?;
    let d = Dossiers::nouveau(&appli.support);
    let prefere = installation::lire_etat(&d)["port_cockpit"].as_u64().map(|p| p as u16);
    let l = avec_securite(|s| cockpit::demarrer(&d, &table, prefere, Duration::from_secs(60), s)).map_err(|e| e.to_string())?;
    installation::marquer(&d, "port_cockpit", serde_json::json!(l.port));
    eprintln!("FITRA cockpit demarre, port {}, pid {:?}", l.port, l.cockpit.pid());
    let url = format!("http://127.0.0.1:{}/", l.port);
    *appli.lance.lock().unwrap() = Some(Arc::new(l));
    let (h, u) = (app.clone(), url.clone());
    let _ = app.run_on_main_thread(move || ouvrir_cockpit(&h, &u));
    Ok(url)
}

#[tauri::command]
fn installer_lancer(app: AppHandle, appli: State<'_, Arc<Appli>>, createur: String, nom: String) -> Result<(), String> {
    if appli.installation_en_cours.swap(true, Ordering::SeqCst) {
        return Err("une installation est deja en cours".into());
    }
    let appli = appli.inner().clone();
    let travail = Travail::debut(&appli); // compte AVANT de partir (voir mesure_preparer)
    std::thread::spawn(move || {
        // (arretee, texte) : « arretee » vaut pour l'arret demande par la personne, qui n'est pas une erreur
        let r = (|| -> Result<String, (bool, String)> {
            let table = table_sources().map_err(|e| (false, e))?;
            let d = Dossiers::nouveau(&appli.support);
            let home = home_utilisateur();
            let e = installation::Entree { dossiers: &d, table: &table, createur: &createur, nom_ia: &nom, disque_libre_go: disque_libre(&appli.support), annuler: &appli.annuler, home: &home };
            installation::installer(&e, &|ev| {
                let _ = app.emit("fitra-etape", &ev);
            })
            .map_err(|e| (e == installation::ErreurInstall::Annule, e.to_string()))?;
            demarrer_cockpit(&app, &appli).map_err(|e| (false, e))
        })();
        appli.installation_en_cours.store(false, Ordering::SeqCst);
        appli.installation_finie.store(r.is_ok(), Ordering::SeqCst);
        drop(travail); // le travail est fini AVANT l'evenement : « Retour » qui attendait peut repondre
        match r {
            Ok(url) => {
                let _ = app.emit("fitra-pret", url);
                // le cockpit est ouvert : l'installateur se retire apres avoir dit « pret »
                std::thread::sleep(Duration::from_secs(3));
                let h = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if let Some(f) = h.get_webview_window("installateur") {
                        let _ = f.close();
                    }
                });
            }
            Err((true, _)) => {
                let _ = app.emit("fitra-arretee", ());
            }
            Err((false, e)) => {
                let _ = app.emit("fitra-erreur", e);
            }
        }
    });
    Ok(())
}

/// « Retour » pendant un travail : pose le drapeau d'annulation, puis ATTEND que le travail se soit arrete a un point sur (entre deux
/// etapes, entre le telechargement et l'extraction, ou dans la boucle de telechargement : curl est alors arrete par son PID et son
/// .part reste pour la reprise). Rien n'est tue en pleine ecriture. Rend `{"arretee": vrai}` ; faux si l'installation etait deja
/// allee au bout (trop tard : rien n'est defait). Le drapeau est ensuite remis a zero.
pub fn arreter_travail(appli: &Appli, attente: Duration, pas: Duration) -> Result<serde_json::Value, String> {
    appli.annuler.store(true, Ordering::SeqCst);
    let fin = Instant::now() + attente;
    while appli.travaux.load(Ordering::SeqCst) > 0 {
        if Instant::now() >= fin {
            return Err("L'arret prend plus de temps que prevu : le travail s'arrete des qu'il atteint un point sur.".into());
        }
        std::thread::sleep(pas);
    }
    appli.annuler.store(false, Ordering::SeqCst);
    Ok(serde_json::json!({"arretee": !appli.installation_finie.load(Ordering::SeqCst)}))
}

#[tauri::command]
async fn installation_arreter(appli: State<'_, Arc<Appli>>) -> Result<serde_json::Value, String> {
    let appli = appli.inner().clone(); #[cfg(windows)] if let Some(r) = windows::installateur::arret_refuse() { return Ok(r); }
    tauri::async_runtime::spawn_blocking(move || arreter_travail(&appli, Duration::from_secs(600), Duration::from_millis(100))).await.map_err(|e| e.to_string())?
}

/// Ferme la fenetre de l'installateur (un `window.close()` de la page ne ferme pas une fenetre WebKit).
#[tauri::command]
fn fermer_installateur(app: AppHandle) {
    if let Some(f) = app.get_webview_window("installateur") {
        let _ = f.close();
    }
}

/// Le choix de la page (`mode` : « garder » ou « tout », avec `nom_tape` pour « tout ») est verifie ICI, avant d'arreter le cockpit.
#[tauri::command]
fn desinstaller_lancer(app: AppHandle, appli: State<'_, Arc<Appli>>, mode: String, nom_tape: String) -> Result<serde_json::Value, String> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let r = avec_securite(|s| desinstaller::depuis_la_page(&appli.support, &demarrage::dossier_par_defaut(), &home, &mode, &nom_tape, &|| appli.arreter(), s)).map_err(|e| e.to_string())?;
    appli.desinstalle.store(true, Ordering::SeqCst);
    let _ = app.emit("fitra-desinstalle", &r.restes);
    Ok(serde_json::json!({"supprime": r.dossier_supprime, "memoire_gardee": r.memoire_gardee, "secrets_retires": r.secrets_retires, "demarrage_retire": r.demarrage_retire, "restes": r.restes}))
}

fn arg(args: &[String], nom: &str) -> Option<String> {
    args.iter().position(|a| a == nom).and_then(|i| args.get(i + 1)).cloned()
}

fn dire(v: serde_json::Value) {
    println!("{v}");
}

/// Modes sans fenetre pour les essais de bout en bout (et l'usage en ligne de commande).
///   --verifier-maj <url> <cle.pub> <version>       (preuve 1)
///   --installer [--support D] [--sources F] --createur P [--nom N] [--sans-examen] [--demarrer]
///   --cockpit [--support D] [--sources F]           demarre le cockpit installe et attend un signal
///   --etat [--support D]  |  --desinstaller [--tout-effacer <nom de l'IA>] [--support D]
pub fn cli(args: &[String]) -> Option<i32> { #[cfg(windows)] if let Some(code) = windows::installateur::cli(args) { return Some(code); }
    let mode = args.get(1).map(|s| s.as_str())?;
    // --support et --sources sont des crochets d'ESSAI : la Release les ignore (voir essai.rs)
    if essai::ACTIF {
        if let Some(s) = arg(args, "--support") {
            std::env::set_var("FITRA_SUPPORT", s);
        }
        if let Some(s) = arg(args, "--sources") {
            std::env::set_var("FITRA_SOURCES", s);
        }
    }
    match mode {
        "--verifier-maj" if essai::ACTIF => Some(cli_maj(args)),
        "--installer" => Some(cli_installer(args)),
        "--cockpit" => Some(cli_cockpit()),
        "--trousseau" => Some(cli_trousseau(args)),
        "--demarrage" => {
            // active ou retire le demarrage a l'ouverture de session (le meme geste que l'element du menu)
            let d = demarrage::dossier_par_defaut();
            let exe = std::env::current_exe().unwrap_or_default();
            let r = match args.get(2).map(|s| s.as_str()) {
                Some("on") => demarrage::activer(&d, &exe),
                Some("off") => demarrage::desactiver(&d),
                _ => {
                    eprintln!("usage : --demarrage on|off");
                    return Some(2);
                }
            };
            dire(serde_json::json!({"ok": r.is_ok(), "actif": demarrage::actif(&d)}));
            Some(if r.is_ok() { 0 } else { 1 })
        }
        "--etat" => {
            let d = Dossiers::nouveau(&support_par_defaut());
            dire(serde_json::json!({"installe": installation::est_installe(&d), "etat": installation::lire_etat(&d)}));
            Some(0)
        }
        "--desinstaller" => {
            let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
            // sans option : « garder ma memoire » ; « --tout-effacer <nom de l'IA> » efface tout, seulement si le nom est le bon
            match avec_securite(|s| desinstaller::desinstaller_avec(&support_par_defaut(), &demarrage::dossier_par_defaut(), &home, &desinstaller::mode_depuis_args(args), s)) {
                Ok(r) => {
                    dire(serde_json::json!({"ok": true, "processus_arretes": r.processus_arretes, "demarrage_retire": r.demarrage_retire, "dossier_supprime": r.dossier_supprime, "memoire_gardee": r.memoire_gardee, "gardes": r.gardes, "secrets_retires": r.secrets_retires, "element_retire": r.element_retire, "restes_systeme_retires": r.restes_systeme_retires, "restes": r.restes}));
                    Some(if r.restes.is_empty() { 0 } else { 1 })
                }
                Err(e) => {
                    dire(serde_json::json!({"ok": false, "erreur": e.to_string()}));
                    Some(1)
                }
            }
        }
        _ => None,
    }
}

fn cli_maj(args: &[String]) -> i32 {
    let (Some(base), Some(cle), Some(v)) = (args.get(2), args.get(3), args.get(4)) else {
        eprintln!("usage : --verifier-maj <url> <cle-publique> <version-courante>");
        return 2;
    };
    let cle = match std::fs::read_to_string(cle) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    match maj::chercher(base, &cle, v, maj::Gardes::default()) {
        Ok(t) => {
            println!("{}", serde_json::json!({"ok": true, "version": t.version}));
            0
        }
        Err(e) => {
            println!("{}", serde_json::json!({"ok": false, "erreur": e.to_string()}));
            1
        }
    }
}

fn cli_installer(args: &[String]) -> i32 {
    let table = match table_sources() {
        Ok(t) => t,
        Err(e) => {
            dire(serde_json::json!({"ok": false, "erreur": e}));
            return 2;
        }
    };
    let support = support_par_defaut();
    let d = Dossiers::nouveau(&support);
    let non = AtomicBool::new(false);
    let createur = arg(args, "--createur").unwrap_or_default();
    let nom = arg(args, "--nom").unwrap_or_default();
    let ev = |e: installation::Evenement| {
        if e.etat != "progres" {
            dire(serde_json::json!({"evenement": e}));
        }
    };
    let home = home_utilisateur();
    // « 18 ans » et la charte : la ligne de commande passe par la MEME porte que la fenetre. L'option --accepter est la declaration
    // de la personne qui lance la commande (« j'ai 18 ans ou plus, je m'engage »), consignee comme telle ; sans elle, et sans
    // acceptation deja enregistree pour la version courante, l'installation refuse.
    if let Some(pos) = args.iter().position(|a| a == "--accepter") {
        // --accepter DOIT nommer la version de la charte acceptee (la courante) : sinon un script accepterait en silence toute charte future
        let Some(version) = args.get(pos + 1).filter(|v| !v.starts_with("--")) else {
            dire(serde_json::json!({"ok": false, "erreur": format!("--accepter doit nommer la version de la charte acceptee : --accepter {}", acceptation::version_charte())}));
            return 1;
        };
        let langue = arg(args, "--langue").unwrap_or_else(|| "fr".into());
        let decl = acceptation::Declaration { majeur: true, charte: true, langue: &langue, via: "ligne-de-commande", version_acceptee: Some(version), sha256_vu: None };
        if let Err(e) = acceptation::enregistrer(&d, &home, &decl) {
            dire(serde_json::json!({"ok": false, "erreur": e.message()}));
            return 1;
        }
    }
    let entree = installation::Entree { dossiers: &d, table: &table, createur: &createur, nom_ia: &nom, disque_libre_go: disque_libre(&support), annuler: &non, home: &home };
    // --sans-examen est un crochet d'ESSAI : dans la Release, l'examen garde toujours la porte
    if !(essai::ACTIF && args.iter().any(|a| a == "--sans-examen")) {
        // l'examen existe deja (preuve 1) : Node verifie d'abord, puis la mesure, puis le verdict. Seul « local » continue.
        if let Err(e) = installation::preparer_outil_de_mesure(&entree, &ev) {
            dire(serde_json::json!({"ok": false, "erreur": e.to_string()}));
            return 1;
        }
        let script = racine().join("vendor/examen.js");
        let node = d.programme(&table, "node").join("bin/node");
        match examen::lancer(&node, &script) {
            Ok(m) => {
                let v = examen::verdict(&m, disque_libre(&support));
                dire(serde_json::json!({"examen": {"issue": v.issue, "titre": v.titre}}));
                if v.issue != "local" {
                    dire(serde_json::json!({"ok": false, "erreur": format!("verdict {} : {}", v.issue, v.texte)}));
                    return 3;
                }
            }
            Err(e) => {
                dire(serde_json::json!({"ok": false, "erreur": format!("examen : {e}")}));
                return 1;
            }
        }
    }
    match installation::installer(&entree, &ev) {
        Ok(r) => {
            dire(serde_json::json!({"ok": true, "sauvegarde": r.sauvegarde.map(|p| p.display().to_string()), "profil_garde": r.profil_garde, "memoire_gardee": r.memoire_gardee, "memoire_reprise": r.memoire_reprise, "createur": r.createur, "nom_ia": r.nom_ia}));
            if args.iter().any(|a| a == "--demarrer") {
                return cli_cockpit();
            }
            0
        }
        Err(e) => {
            dire(serde_json::json!({"ok": false, "erreur": e.to_string()}));
            1
        }
    }
}

/// `--trousseau preparer` : prepare le trousseau de la maison (comme au demarrage du cockpit) et dit son etat ; `--trousseau retirer` :
/// retire l'element « Fitra » du trousseau de la personne. Pour l'ESSAI REEL sous un second compte macOS (scripts/essai-trousseau-reel.sh) ;
/// dans l'appli d'essai, sans `FITRA_SECURITY`, rien n'est lance.
fn cli_trousseau(args: &[String]) -> i32 {
    let d = Dossiers::nouveau(&support_par_defaut());
    if !espace::porte_notre_marqueur(&d.support) {
        dire(serde_json::json!({"ok": false, "erreur": "le dossier Fitra n'existe pas ou n'est pas a nous : installe d'abord"}));
        return 1;
    }
    match args.get(2).map(|s| s.as_str()) {
        Some("preparer") => {
            let table = match table_sources() {
                Ok(t) => t,
                Err(e) => {
                    dire(serde_json::json!({"ok": false, "erreur": e}));
                    return 2;
                }
            };
            avec_securite(|s| match s {
                Some(s) => {
                    let e = trousseau::preparer(&d, s, &cockpit::environnement(&d, &table, &[]));
                    dire(serde_json::json!({"ok": e.pret, "trousseau": e}));
                    if e.pret { 0 } else { 1 }
                }
                None => {
                    dire(serde_json::json!({"ok": false, "erreur": "aucun outil security (appli d'essai sans outil de substitution)"}));
                    2
                }
            })
        }
        Some("retirer") => avec_securite(|s| match s {
            Some(s) => match trousseau::retirer_element(s) {
                Ok(retire) => {
                    dire(serde_json::json!({"ok": true, "element_retire": retire}));
                    0
                }
                Err(e) => {
                    dire(serde_json::json!({"ok": false, "erreur": e}));
                    1
                }
            },
            None => {
                dire(serde_json::json!({"ok": false, "erreur": "aucun outil security (appli d'essai sans outil de substitution)"}));
                2
            }
        }),
        _ => {
            eprintln!("usage : --trousseau preparer|retirer");
            2
        }
    }
}

fn cli_cockpit() -> i32 {
    let table = match table_sources() {
        Ok(t) => t,
        Err(e) => {
            dire(serde_json::json!({"ok": false, "erreur": e}));
            return 2;
        }
    };
    let d = Dossiers::nouveau(&support_par_defaut());
    let prefere = installation::lire_etat(&d)["port_cockpit"].as_u64().map(|p| p as u16);
    armer_signaux();
    match avec_securite(|s| cockpit::demarrer(&d, &table, prefere, Duration::from_secs(60), s)) {
        Ok(l) => {
            installation::marquer(&d, "port_cockpit", serde_json::json!(l.port));
            dire(serde_json::json!({"cockpit": {"port": l.port, "port_ollama": l.port_ollama, "pid": l.cockpit.pid(), "pid_ollama": l.ollama.as_ref().and_then(|o| o.pid()), "pid_demon": l.demon.as_ref().and_then(|o| o.pid()), "http": l.code_http}, "trousseau": l.trousseau}));
            while !SIGNAL.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
            }
            l.arreter();
            dire(serde_json::json!({"cockpit": "arrete"}));
            0
        }
        Err(e) => {
            dire(serde_json::json!({"ok": false, "erreur": e.to_string()}));
            1
        }
    }
}

/// Le mode « maquette » de la preuve 1 : un faux cockpit (page blanche), pour les essais seulement.
#[cfg(not(feature = "essai"))]
fn lancer_faux(_port: u16) -> Result<Lance, String> {
    Err("pas de faux cockpit dans cette version".into())
}

#[cfg(feature = "essai")]
fn lancer_faux(port: u16) -> Result<Lance, String> {
    let url = format!("http://127.0.0.1:{port}/");
    url_cockpit_permise(&url)?;
    let sup = processus::Superviseur::demarrer(processus::Config {
        programme: trouver_node(),
        args: vec![racine().join("faux-cockpit/serveur.js").to_string_lossy().into()],
        env: vec![("FITRA_PORT".into(), port.to_string())],
        max_relances: 5,
        fenetre: Duration::from_secs(60),
        delai_relance: Duration::from_millis(500),
        gardes: processus::Gardes::default(),
        cwd: None,
        journal: None,
        isole: false,
        pid_fichier: None,
    })
    .map_err(|e| format!("le faux serveur n'a pas demarre : {e}"))?;
    Ok(Lance { cockpit: sup, ollama: None, demon: None, port, port_ollama: None, code_http: 0, trousseau: trousseau::EtatTrousseau::non_prepare("faux cockpit (essai)") })
}

pub fn run() {
    let t0 = Instant::now();
    let faux = essai::var("FITRA_FAUX").map(|v| v == "1").unwrap_or(false);
    let support = support_par_defaut();
    let appli = Arc::new(Appli::nouveau(support.clone()));
    let d = Dossiers::nouveau(&support);
    let installe = !faux && installation::est_installe(&d);

    // le mode maquette garde les gardes de la preuve 1
    if faux {
        let port: u16 = essai::var("FITRA_PORT").and_then(|p| p.parse().ok()).unwrap_or(PORT_DEFAUT);
        match lancer_faux(port) {
            Ok(l) => {
                eprintln!("FITRA t={}ms serveur de fond lance, pid {:?}", ms(&t0), l.cockpit.pid());
                *appli.lance.lock().unwrap() = Some(Arc::new(l));
            }
            Err(e) => {
                eprintln!("FITRA refus : {e}");
                std::process::exit(3);
            }
        }
    } else if installe {
        // une installation existe : le vrai cockpit, sur un port libre (le meme que la derniere fois s'il l'est encore)
        let prefere = installation::lire_etat(&d)["port_cockpit"].as_u64().map(|p| p as u16);
        match table_sources().and_then(|t| avec_securite(|s| cockpit::demarrer(&d, &t, prefere, Duration::from_secs(60), s)).map_err(|e| e.to_string())) {
            Ok(l) => {
                installation::marquer(&d, "port_cockpit", serde_json::json!(l.port));
                eprintln!("FITRA t={}ms cockpit demarre, port {}, pid {:?}", ms(&t0), l.port, l.cockpit.pid());
                *appli.lance.lock().unwrap() = Some(Arc::new(l));
            }
            Err(e) => {
                eprintln!("FITRA : le cockpit n'a pas demarre : {e}");
                *appli.derniere_erreur.lock().unwrap() = Some(e);
            }
        }
    }
    let appli_run = appli.clone();

    let app = tauri::Builder::default()
        .manage(appli.clone())
        .on_window_event(|w, ev| {
            // fermer la fenetre du cockpit la CACHE (l'icone reste) ; Cmd-Q et « Quitter » quittent vraiment
            if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
                if w.label() == "cockpit" {
                    api.prevent_close();
                    let _ = w.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![examen_lancer, maj_chercher, installation_etat, desinstaller_etat, mesure_preparer, installer_lancer, desinstaller_lancer, fermer_installateur, accepter_premier_lancement, charte_lire, charte_ouvrir_en_ligne, cockpit_demarrer, quitter_fitra, installation_arreter])
        .setup(move |app| { #[cfg(windows)] windows::installateur::fenetre(app.handle(), &appli);
            let h = app.handle().clone();
            let dossier = demarrage::dossier_par_defaut();
            let ouvrir = MenuItem::with_id(app, "ouvrir", "Ouvrir Fitra", true, None::<&str>)?;
            let exam = MenuItem::with_id(app, "examen", "Examen de la machine…", true, None::<&str>)?;
            let micro = MenuItem::with_id(app, "micro", "Test du micro…", true, None::<&str>)?;
            let majm = MenuItem::with_id(app, "maj", "Chercher une mise à jour (essai local)…", true, None::<&str>)?;
            let pause = MenuItem::with_id(app, "pause", "Mettre en pause", true, None::<&str>)?;
            let demar = CheckMenuItem::with_id(app, "demarrage", "Démarrer à l'ouverture de session", true, demarrage::actif(&dossier), None::<&str>)?;
            let desinst = MenuItem::with_id(app, "desinstaller", "Désinstaller Fitra…", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quitter", "Quitter", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&ouvrir, &exam, &micro, &majm, &sep, &pause, &demar, &desinst, &sep2, &quit])?;
            let icone = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
            let appli_menu = appli.clone();
            let pause_c = pause.clone();
            TrayIconBuilder::with_id("fitra")
                .icon(icone)
                .icon_as_template(true)
                .tooltip("Fitra")
                .menu(&menu)
                .on_menu_event(move |app, ev| match ev.id().as_ref() {
                    "ouvrir" => {
                        let port = appli_menu.lance.lock().unwrap().as_ref().map(|l| l.port);
                        match port {
                            Some(p) => ouvrir_cockpit(app, &format!("http://127.0.0.1:{p}/")),
                            None => ouvrir_local(app, "installateur", "installateur.html", "Installer Fitra", 680.0, 780.0),
                        }
                    }
                    "examen" => ouvrir_local(app, "outils-examen", "examen.html", "Examen de la machine", 560.0, 520.0),
                    "micro" => ouvrir_local(app, "outils-micro", "micro.html", "Test du micro", 520.0, 460.0),
                    "maj" => ouvrir_local(app, "outils-maj", "maj.html", "Mise à jour (essai local)", 520.0, 360.0),
                    "desinstaller" => ouvrir_local(app, "installateur", "installateur.html?mode=desinstaller", "Désinstaller Fitra", 680.0, 720.0),
                    "pause" => {
                        if let Some(l) = appli_menu.lance.lock().unwrap().as_ref() {
                            if l.en_pause() {
                                l.reprendre();
                                let _ = pause_c.set_text("Mettre en pause");
                            } else {
                                l.pause();
                                let _ = pause_c.set_text("Reprendre");
                            }
                        }
                    }
                    "demarrage" => {
                        let d = demarrage::dossier_par_defaut();
                        let exe = std::env::current_exe().unwrap_or_default();
                        let _ = if demarrage::actif(&d) { demarrage::desactiver(&d) } else { demarrage::activer(&d, &exe) };
                        let _ = demar.set_checked(demarrage::actif(&d));
                    }
                    "quitter" => {
                        appli_menu.arreter();
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            // la premiere fenetre : le cockpit s'il tourne, sinon l'installateur
            let appli2 = appli.clone();
            let t1 = t0;
            std::thread::spawn(move || {
                let port = appli2.lance.lock().unwrap().as_ref().map(|l| l.port);
                let h2 = h.clone();
                match port {
                    Some(port) => {
                        let adr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
                        let debut = Instant::now();
                        while debut.elapsed() < Duration::from_secs(15) {
                            if TcpStream::connect_timeout(&adr, Duration::from_millis(200)).is_ok() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        eprintln!("FITRA t={}ms le serveur ecoute", ms(&t1));
                        let url2 = format!("http://127.0.0.1:{port}/");
                        let _ = h.run_on_main_thread(move || {
                            ouvrir_cockpit(&h2, &url2);
                            eprintln!("FITRA t={}ms fenetre du cockpit construite", ms(&t1));
                            auto_pages(&h2);
                        });
                    }
                    None => {
                        // pour les essais sans clic : FITRA_AUTO_INSTALL=<prenom> enchaine les gestes dans la page ; FITRA_ECRAN=majeur|charte et
                        // FITRA_LANGUE=fr|en|ar montrent un ecran (affichage seulement : rien n'est enregistre, la porte reste celle du Rust)
                        let mut q: Vec<String> = vec![];
                        if let Some(p) = essai::var("FITRA_AUTO_INSTALL") {
                            if !p.is_empty() {
                                q.push(format!("auto={p}"));
                            }
                        }
                        if let Some(e) = essai::var("FITRA_ECRAN") {
                            if e == "majeur" || e == "charte" {
                                q.push(format!("ecran={e}"));
                            } else if e == "charte-fin" {
                                q.push("ecran=charte&fin=1".to_string()); // la charte, defilee jusqu'aux cases et aux deux boutons
                            } else if e == "desinstaller" || e == "desinstaller-tout" {
                                q.push("mode=desinstaller".to_string()); // l'ecran de desinstallation (affichage seulement : rien ne s'efface sans un clic)
                                if e == "desinstaller-tout" {
                                    q.push("choix=tout".to_string()); // avec « tout effacer » deja choisi, pour la capture : le nom reste a taper
                                }
                            }
                        }
                        if let Some(l) = essai::var("FITRA_LANGUE") {
                            if ["fr", "en", "ar"].contains(&l.as_str()) {
                                q.push(format!("langue={l}"));
                            }
                        }
                        let page = if q.is_empty() { "installateur.html".to_string() } else { format!("installateur.html?{}", q.join("&")) };
                        let _ = h.run_on_main_thread(move || {
                            ouvrir_local(&h2, "installateur", &page, "Installer Fitra", 680.0, 780.0);
                            eprintln!("FITRA t={}ms fenetre de l'installateur construite", ms(&t1));
                            auto_pages(&h2);
                        });
                    }
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("construction de l'appli");

    // SIGTERM / SIGINT / SIGHUP : sortie propre (donc arret des processus de fond par leur PID), pas de processus orphelin
    armer_signaux();
    let h_sig = app.handle().clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        if SIGNAL.load(Ordering::SeqCst) {
            h_sig.exit(0);
            break;
        }
    });
    app.run(move |_app, ev| {
        if let RunEvent::Exit = ev {
            appli_run.arreter();
            if appli_run.desinstalle.load(Ordering::SeqCst) {
                // WebKit recree ses caches en fermant : on les retire une derniere fois, juste avant de partir
                desinstaller::retirer_restes_systeme(&PathBuf::from(std::env::var("HOME").unwrap_or_default()));
            }
        }
    });
}

/// Pour les essais sans clic : FITRA_AUTO=examen,micro,maj ouvre ces pages locales.
fn auto_pages(h: &AppHandle) {
    let auto = essai::var("FITRA_AUTO").unwrap_or_default();
    if auto.contains("examen") {
        ouvrir_local(h, "outils-examen", "examen.html", "Examen de la machine", 560.0, 520.0);
    }
    if auto.contains("micro") {
        ouvrir_local(h, "outils-micro", "micro.html?auto=1", "Test du micro", 520.0, 460.0);
    }
    if auto.contains("maj") {
        ouvrir_local(h, "outils-maj", "maj.html", "Mise à jour (essai local)", 520.0, 360.0);
    }
}

fn ouvrir_cockpit(app: &AppHandle, url: &str) {
    if url_cockpit_permise(url).is_err() {
        return;
    }
    if let Some(f) = app.get_webview_window("cockpit") {
        let _ = f.show();
        let _ = f.set_focus();
        return;
    }
    let u: tauri::Url = url.parse().unwrap();
    let _ = WebviewWindowBuilder::new(app, "cockpit", WebviewUrl::External(u)).title("Fitra").inner_size(900.0, 640.0).build();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn appli_d_essai() -> Arc<Appli> {
        Arc::new(Appli::nouveau(PathBuf::from("/nulle/part/fitra-essai")))
    }

    /// Un faux travail : il tourne jusqu'a ce qu'il voie le drapeau (5 s au plus), met `delai` a s'arreter, puis rend sa place.
    fn faux_travail(appli: &Arc<Appli>, delai: Duration, fini_normalement: bool) -> std::thread::JoinHandle<bool> {
        let travail = Travail::debut(appli);
        let a = appli.clone();
        std::thread::spawn(move || {
            let debut = Instant::now();
            while !a.annuler.load(Ordering::SeqCst) && debut.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let vu = a.annuler.load(Ordering::SeqCst);
            std::thread::sleep(delai);
            a.installation_finie.store(fini_normalement, Ordering::SeqCst);
            drop(travail);
            vu
        })
    }

    #[test]
    fn retour_pose_le_drapeau_attend_que_le_travail_s_arrete_puis_remet_le_drapeau_a_zero() {
        let appli = appli_d_essai();
        let t = faux_travail(&appli, Duration::from_millis(300), false);
        let debut = Instant::now();
        let r = arreter_travail(&appli, Duration::from_secs(10), Duration::from_millis(10)).unwrap();
        assert!(debut.elapsed() >= Duration::from_millis(300), "il attend la fin du travail : {:?}", debut.elapsed());
        assert_eq!(appli.travaux.load(Ordering::SeqCst), 0, "au retour, plus aucun travail ne tourne");
        assert!(t.join().unwrap(), "le travail a bien vu le drapeau pose par « Retour »");
        assert_eq!(r["arretee"], true);
        assert!(!appli.annuler.load(Ordering::SeqCst), "le drapeau est remis a zero : le lancement suivant repart");
    }

    #[test]
    fn retour_trop_tard_ne_dit_pas_arretee_quand_l_installation_est_deja_finie() {
        let appli = appli_d_essai();
        let t = faux_travail(&appli, Duration::from_millis(50), true);
        let r = arreter_travail(&appli, Duration::from_secs(10), Duration::from_millis(10)).unwrap();
        t.join().unwrap();
        assert_eq!(r["arretee"], false, "l'installation est allee au bout : rien n'est defait, la page doit montrer la fin");
    }

    #[test]
    fn retour_sans_aucun_travail_rend_tout_de_suite_et_un_travail_qui_ne_s_arrete_pas_est_dit() {
        let appli = appli_d_essai();
        assert_eq!(arreter_travail(&appli, Duration::from_secs(1), Duration::from_millis(5)).unwrap()["arretee"], true);
        // un travail qui ignore le drapeau : l'attente a une borne et le dit, elle ne bloque pas la fenetre pour toujours
        let _bloque = Travail::debut(&appli);
        let r = arreter_travail(&appli, Duration::from_millis(100), Duration::from_millis(5));
        assert!(r.is_err(), "{r:?}");
        assert!(appli.annuler.load(Ordering::SeqCst), "l'arret reste demande : le travail s'arretera des qu'il lit le drapeau");
    }

    #[test]
    fn un_nouveau_lancement_repart_d_un_drapeau_propre() {
        let appli = appli_d_essai();
        appli.annuler.store(true, Ordering::SeqCst); // un arret precedent, jamais remis a zero (attente trop longue)
        let _t = Travail::debut(&appli);
        assert!(!appli.annuler.load(Ordering::SeqCst), "sinon la relance s'arreterait aussitot");
    }

    #[test]
    fn les_ports_du_vrai_cockpit_sont_refuses() {
        for p in [4317, 4399] {
            assert!(url_cockpit_permise(&format!("http://127.0.0.1:{p}/")).is_err(), "{p}");
        }
        assert_eq!(url_cockpit_permise("http://127.0.0.1:4871/"), Ok(4871));
        assert!(url_cockpit_permise("http://example.com:4871/").is_err());
        assert!(url_cockpit_permise("https://127.0.0.1:4871/").is_err());
        assert!(url_cockpit_permise("http://127.0.0.1.evil.com:4871/").is_err());
    }

    /// Les crochets d'essai (variables FITRA_*) n'existent que dans une compilation « essai » ; la Release les ignore.
    #[cfg(unix)] #[test]
    #[cfg(not(feature = "essai"))]
    fn hors_du_mode_essai_les_variables_fitra_sont_ignorees() {
        std::env::set_var("FITRA_SUPPORT", "/tmp/doit-etre-ignore-support");
        std::env::set_var("FITRA_SOURCES", "/tmp/doit-etre-ignore-sources.json");
        std::env::set_var("FITRA_RACINE", "/tmp/doit-etre-ignore-racine");
        std::env::set_var("FITRA_NODE", "/tmp/doit-etre-ignore-node");
        std::env::set_var("FITRA_LAUNCHAGENTS", "/tmp/doit-etre-ignore-agents");
        std::env::set_var("FITRA_ESSAI_DISQUE_GO", "1000");
        let support = support_par_defaut();
        assert!(support.ends_with("Library/Application Support/Fitra"), "{support:?}");
        assert_ne!(racine(), PathBuf::from("/tmp/doit-etre-ignore-racine"));
        let t = table_sources();
        assert!(t.as_ref().err().map(|e| !e.contains("doit-etre-ignore")).unwrap_or(true), "{t:?}");
        assert_ne!(trouver_node(), PathBuf::from("/tmp/doit-etre-ignore-node"));
        assert!(!demarrage::dossier_par_defaut().starts_with("/tmp/doit-etre-ignore-agents"));
        assert!(essai::var("FITRA_ESSAI_DISQUE_GO").is_none());
        for v in ["FITRA_SUPPORT", "FITRA_SOURCES", "FITRA_RACINE", "FITRA_NODE", "FITRA_LAUNCHAGENTS", "FITRA_ESSAI_DISQUE_GO"] {
            std::env::remove_var(v);
        }
    }

    /// Les options --support et --sources sont des crochets d'essai : hors essai, la ligne de commande ne pose aucune variable.
    #[test]
    #[cfg(not(feature = "essai"))]
    fn hors_du_mode_essai_les_options_support_et_sources_ne_posent_rien() {
        let args: Vec<String> = ["fitra", "--etat", "--support", "/tmp/doit-etre-ignore-support-cli", "--sources", "/tmp/doit-etre-ignore-sources-cli.json"].iter().map(|s| s.to_string()).collect();
        assert_eq!(cli(&args), Some(0), "--etat repond");
        assert!(std::env::var("FITRA_SUPPORT").is_err() && std::env::var("FITRA_SOURCES").is_err(), "--support / --sources ne posent aucune variable dans la Release");
        assert!(!support_par_defaut().starts_with("/tmp/doit-etre-ignore"));
    }

    #[test]
    #[cfg(feature = "essai")]
    fn en_mode_essai_les_variables_fitra_sont_lues() {
        std::env::set_var("FITRA_SUPPORT", "/tmp/essai-support-lu");
        assert_eq!(support_par_defaut(), PathBuf::from("/tmp/essai-support-lu"));
        std::env::remove_var("FITRA_SUPPORT");
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------

/// La moitie Windows : les appels au systeme (objets Job, poignees de processus, taches planifiees) et la logique pure (testee sur
/// le Mac par `rustc --test`). Compilee seulement pour Windows.
#[cfg(windows)]
pub mod windows;

/// Sous Windows, le C de Microsoft ne connait que SIGINT (Ctrl+C), SIGBREAK (Ctrl+Pause) et SIGTERM (que le systeme n'envoie jamais) :
/// la ligne de commande `--cockpit` s'arrete proprement sur les deux premiers.
#[cfg(windows)]
fn armer_signaux() {
    const SIGBREAK: libc::c_int = 21;
    unsafe {
        for s in [libc::SIGTERM, libc::SIGINT, SIGBREAK] {
            libc::signal(s, signal_recu as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
}

/// Sous Windows, les fichiers de l'appli (sources.json, vendor/, faux-cockpit/) sont a cote de l'executable.
#[cfg(windows)]
fn racine() -> PathBuf {
    if let Some(r) = essai::var("FITRA_RACINE") {
        return PathBuf::from(r);
    }
    std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default()
}

/// Sous Windows : `%LOCALAPPDATA%\Fitra`, le dossier du script d'installation. Jamais un dossier relatif : rien d'absolu donne un chemin
/// vide, et les gardes refusent alors d'agir.
#[cfg(windows)]
pub fn support_par_defaut() -> PathBuf {
    if let Some(s) = essai::var("FITRA_SUPPORT") {
        return PathBuf::from(s);
    }
    PathBuf::from(windows::logique::dossier_fitra(std::env::var("LOCALAPPDATA").ok().as_deref(), std::env::var("USERPROFILE").ok().as_deref()))
}

/// Sous Windows, le dossier personnel est `%USERPROFILE%` (HOME n'y existe pas d'ordinaire).
#[cfg(windows)]
pub fn home_utilisateur() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default())
}
