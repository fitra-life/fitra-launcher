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
pub mod maj_auto;
#[cfg(unix)] pub mod pose;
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
    /// La mise a jour : une verification en cours, une version prete (verifiee, copiee a cote de l'appli), la derniere phrase.
    pub maj: Mutex<EtatMaj>,
}

#[derive(Default, Clone, serde::Serialize)]
pub struct EtatMaj {
    pub en_cours: bool,
    /// La version prete a poser (deja verifiee : manifeste, DMG, appli sortie du DMG) et la copie a cote de l'appli.
    pub prete: Option<String>,
    #[serde(skip)]
    #[cfg(unix)] pub noms: Option<pose::Noms>,
    /// La cle de la derniere phrase (maj_auto::TEXTES) et sa version.
    pub cle: Option<String>,
    pub version: String,
    pub version_avant: String,
    /// Vrai quand la personne doit passer par la page de telechargement (emplacement non remplacable).
    pub telecharger: bool,
    /// Une pose est en cours (deux « Maintenant » ne posent pas deux fois).
    pub pose_en_cours: bool,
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
        Appli { support, lance: Mutex::new(None), installation_en_cours: AtomicBool::new(false), annuler: AtomicBool::new(false), travaux: AtomicUsize::new(0), installation_finie: AtomicBool::new(false), desinstalle: AtomicBool::new(false), derniere_erreur: Mutex::new(None), charte_vue: Mutex::new(None), maj: Mutex::new(EtatMaj::default()) }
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
    // FITRA_ESSAI_DISQUE_GO : pour l'essai graphique seulement (ce Mac a moins de 15 Go libres) ; jamais fixe dans l'appli
    let disque = essai::var("FITRA_ESSAI_DISQUE_GO").and_then(|v| v.parse::<f64>().ok()).or_else(|| examen::disque_libre_go(&plus_proche_existant(&support_par_defaut()).to_string_lossy()));
    let v = examen::verdict(&e, disque);
    Ok(serde_json::json!({"examen": e, "disque_libre_go": disque, "verdict": v, "duree_ms": debut.elapsed().as_millis() as u64}))
}

/// La version de CETTE appli.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// La page de telechargement pour une mise a jour a la main (A CONFIRMER par la session 1).
pub const PAGE_TELECHARGEMENT: &str = "https://fitra.life/";

/// La langue de la personne pour les phrases de la mise a jour : celle de son acceptation, sinon fr.
fn langue_maj(appli: &Appli) -> String {
    acceptation::lire(&Dossiers::nouveau(&appli.support)).map(|a| a.langue).filter(|l| maj_auto::LANGUES.contains(&l.as_str())).unwrap_or_else(|| "fr".into())
}
/// Le libelle du menu « Chercher les mises a jour automatiquement », dans la langue de la personne (la meme que la fenetre de la mise a jour).
fn libelle_maj_auto(appli: &Appli) -> String {
    maj_auto::texte("auto", &langue_maj(appli), "", "")
}
/// Apres une acceptation (la langue vient d'etre choisie), le menu suit tout de suite, sans attendre le prochain lancement.
fn rafraichir_libelle_maj_auto(appli: &Appli) {
    if let Some(c) = MENU_MAJ_AUTO.get() {
        let _ = c.set_text(libelle_maj_auto(appli));
    }
}
fn maintenant_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
#[cfg(unix)] fn dossier_maj() -> PathBuf {
    maj_auto::dossier(&home_utilisateur())
}
/// L'appli en cours : son paquet (pour la remplacer) ; en essai, `FITRA_MAJ_APP` nomme un faux paquet (jamais dans la Release).
#[cfg(unix)] fn exe_en_cours() -> PathBuf {
    match essai::var("FITRA_MAJ_APP") {
        Some(app) => PathBuf::from(app).join("Contents/MacOS/fitra-logiciel"),
        None => std::env::current_exe().unwrap_or_default(),
    }
}
#[cfg(unix)] fn identifiant_de(app: &Path) -> Option<String> {
    pose::info_de(&pose::OutilsSysteme, app, "CFBundleIdentifier")
}
/// L'equipe et l'identifiant attendus : ceux de Fitra ; en essai seulement, `FITRA_MAJ_EQUIPE` / `FITRA_MAJ_IDENTIFIANT` (pour prouver le
/// chemin « accepte » sur une vraie appli notarisee d'un autre editeur, sans le certificat du projet).
#[cfg(unix)] fn attendus() -> (String, String) {
    (essai::var("FITRA_MAJ_EQUIPE").unwrap_or_else(|| pose::EQUIPE.into()), essai::var("FITRA_MAJ_IDENTIFIANT").unwrap_or_else(|| pose::IDENTIFIANT.into()))
}

/// Chercher, verifier, sortir l'appli du DMG et la verifier : tout ce qui precede la question « Installer et relancer ? ».
/// Rend le resultat pour la planification et la cle de la phrase. Rien n'est pose ici.
#[cfg(unix)] pub fn preparer_maj(appli: &Appli, automatique: bool) -> (maj_auto::Resultat, String) {
    use maj_auto::Resultat;
    let dossier = dossier_maj();
    let reglages = maj_auto::lire(&dossier);
    // essai : un faux serveur local (http, boucle locale) et une cle de test ; sinon (Release) : fitra.life en https avec la cle de
    // cette construction, et des reessais espaces si le fichier de versions et sa signature sont en cours de remplacement
    let r = match essai::var("FITRA_MAJ_URL").zip(essai::var("FITRA_MAJ_CLE")) {
        Some((base, fichier)) => std::fs::read_to_string(&fichier).map_err(|e| maj::ErreurMaj::ManifesteIllisible(e.to_string())).and_then(|cle| maj::chercher(&base, &cle, VERSION, maj::Gardes::default())),
        None => maj::chercher_production(VERSION),
    };
    let t = match r {
        Ok(t) => t,
        Err(maj::ErreurMaj::VersionNonPlusRecente { .. }) => return (Resultat::AJour, "a_jour".into()),
        Err(maj::ErreurMaj::Reseau(e)) => {
            eprintln!("FITRA maj : reseau : {e}");
            return (Resultat::Reseau, "reseau".into());
        }
        Err(e) => {
            eprintln!("FITRA maj : refusee : {e}");
            return (Resultat::Refusee, "refusee".into());
        }
    };
    if !maj_auto::a_proposer(&t.version, &reglages, automatique) {
        return (Resultat::AJour, "a_jour".into());
    }
    appli.maj.lock().unwrap().version = t.version.clone();
    let emplacement = match pose::emplacement_de(&exe_en_cours(), &pose::DisqueSysteme, &identifiant_de) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("FITRA maj : {} ne peut pas etre remplacee ici : {e:?}", t.version);
            appli.maj.lock().unwrap().telecharger = true;
            return (Resultat::Trouvee, "emplacement".into());
        }
    };
    let dmg = dossier.join(format!("Fitra-{}.dmg", t.version));
    if let Err(e) = std::fs::create_dir_all(&dossier).and_then(|_| std::fs::write(&dmg, &t.artefact)) {
        eprintln!("FITRA maj : {} : {e}", dmg.display());
        return (Resultat::Refusee, "refusee".into());
    }
    let n = pose::noms(&emplacement.app, &t.version, VERSION);
    let (equipe, identifiant) = attendus();
    // l'appli EN COURS satisfait-elle l'exigence de Fitra (Developer ID, equipe, identifiant) ? une preuve, pas le texte de codesign -dvv
    let en_cours = pose::satisfait(&pose::OutilsSysteme, &emplacement.app, pose::EQUIPE, pose::IDENTIFIANT, false).then(|| pose::EQUIPE.to_string());
    let en_cours = if essai::ACTIF && essai::var("FITRA_MAJ_EQUIPE").is_some() { Some(equipe.clone()) } else { en_cours };
    let a = pose::Attendu { equipe: &equipe, equipe_en_cours: en_cours.as_deref(), identifiant: &identifiant, version: &t.version };
    let r = pose::preparer(&pose::OutilsSysteme, &dmg, &dossier.join(format!("montage-{}", std::process::id())), &n.neuve, &a, pose::GardesApp::default());
    let _ = std::fs::remove_file(&dmg);
    match r {
        Ok(()) => {
            let mut m = appli.maj.lock().unwrap();
            m.prete = Some(t.version.clone());
            m.noms = Some(n);
            m.telecharger = false;
            (Resultat::Trouvee, "prete".into())
        }
        Err(e) => {
            eprintln!("FITRA maj : {} refusee a la verification de l'appli : {e}", t.version);
            (Resultat::Refusee, "refusee".into())
        }
    }
}

/// Une verification (automatique ou demandee) : une seule a la fois ; le resultat est note pour la planification.
fn verifier_maintenant(appli: &Appli, automatique: bool) -> String {
    {
        let mut m = appli.maj.lock().unwrap();
        if m.en_cours {
            return "en_cours".into();
        }
        if m.prete.is_some() {
            return "prete".into();
        }
        m.en_cours = true;
    }
    let (resultat, cle) = preparer_maj(appli, automatique);
    let dossier = dossier_maj();
    let mut r = maj_auto::lire(&dossier);
    maj_auto::noter(&mut r, maintenant_s(), resultat);
    let _ = maj_auto::ecrire(&dossier, &r);
    let mut m = appli.maj.lock().unwrap();
    m.en_cours = false;
    m.cle = Some(cle.clone());
    cle
}

#[cfg(unix)] fn etat_maj_json(appli: &Appli) -> serde_json::Value {
    let langue = langue_maj(appli);
    let m = appli.maj.lock().unwrap().clone();
    let r = maj_auto::lire(&dossier_maj());
    let textes: serde_json::Map<String, serde_json::Value> = maj_auto::TEXTES.iter().map(|(k, _)| (k.to_string(), serde_json::Value::String(maj_auto::texte(k, &langue, &m.version, &m.version_avant)))).collect();
    serde_json::json!({"langue": langue, "dir": if langue == "ar" { "rtl" } else { "ltr" }, "auto": r.auto, "version_courante": VERSION, "etat": m, "textes": textes})
}

#[tauri::command]
async fn maj_chercher(app: AppHandle, appli: State<'_, Arc<Appli>>) -> Result<serde_json::Value, String> {
    let appli = appli.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if verifier_maintenant(&appli, false) == "prete" {
            annoncer_prete(&app, &appli, false);
        }
        etat_maj_json(&appli)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn maj_etat(appli: State<'_, Arc<Appli>>) -> serde_json::Value {
    etat_maj_json(&appli)
}

#[tauri::command]
fn maj_auto_regler(app: AppHandle, actif: bool) -> Result<bool, String> {
    regler_maj_auto(&app, actif)
}

fn regler_maj_auto(app: &AppHandle, actif: bool) -> Result<bool, String> {
    let d = dossier_maj();
    let mut r = maj_auto::lire(&d);
    r.auto = actif;
    maj_auto::ecrire(&d, &r).map_err(|e| e.to_string())?;
    if let Some(c) = MENU_MAJ_AUTO.get() {
        let _ = c.set_checked(actif);
    }
    let _ = app.emit("fitra-maj", ());
    Ok(actif)
}

#[tauri::command]
fn maj_plus_tard(app: AppHandle) {
    // la version prete reste prete (le menu la propose) ; la fenetre se ferme, on redemandera a la prochaine verification
    if let Some(f) = app.get_webview_window("outils-maj") {
        let _ = f.close();
    }
}

#[tauri::command]
fn maj_telecharger() -> Result<(), String> { #[cfg(windows)] return windows::installateur::ouvrir_page(PAGE_TELECHARGEMENT);
    std::process::Command::new("/usr/bin/open").arg(PAGE_TELECHARGEMENT).stdin(std::process::Stdio::null()).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Les signaux du moment (pose::calme) : l'appli, la reponse du cockpit (`GET /api/jarvis/etat`), et `travail-en-cours.js`.
#[cfg(unix)] fn signaux(appli: &Appli) -> pose::Signaux {
    let lance = appli.lance.lock().unwrap().clone();
    let d = Dossiers::nouveau(&appli.support);
    let mut s = pose::Signaux { installation_en_cours: appli.installation_en_cours.load(Ordering::SeqCst), travaux: appli.travaux.load(Ordering::SeqCst), ..Default::default() };
    if let Some(l) = lance.filter(|l| !l.en_pause()) {
        s.cockpit_lance = true;
        s.reponse_en_cours = reponse_en_cours(l.port, jeton_de_la_fenetre());
        if let Ok(table) = table_sources() {
            let script = d.cockpit().join("travail-en-cours.js");
            if script.exists() {
                let node = d.programme(&table, "node").join("bin/node");
                let mut c = std::process::Command::new(node);
                c.arg(&script).current_dir(d.cockpit()).env_clear().stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
                for (k, v) in cockpit::environnement(&d, &table, &[]) {
                    c.env(k, v);
                }
                // 10 s au plus : un script bloque ne bloque pas la pose (il compte comme « occupe »), et il est arrete par SON pid
                s.travail = Some(match c.spawn() {
                    Err(_) => 1,
                    Ok(mut enfant) => {
                        let debut = Instant::now();
                        loop {
                            match enfant.try_wait() {
                                Ok(Some(st)) => break st.code().unwrap_or(1),
                                Ok(None) if debut.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(50)),
                                _ => {
                                    let _ = enfant.kill();
                                    let _ = enfant.wait();
                                    break 1;
                                }
                            }
                        }
                    }
                });
            }
        }
    }
    s
}

/// `GET http://127.0.0.1:<port>/api/jarvis/etat` → `en_cours` ; `None` si la lecture echoue. Avec le jeton de la fenetre (X-Jeton)
/// quand l'appli en a un : un cockpit a jeton fixe ferme les lectures /api/ sans lui (server.js:17925).
pub fn reponse_en_cours(port: u16, jeton: Option<&str>) -> Option<bool> {
    use std::io::{Read, Write};
    let adr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let mut s = TcpStream::connect_timeout(&adr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let jeton = jeton.filter(|j| !j.is_empty() && j.bytes().all(|b| b.is_ascii_alphanumeric())).map(|j| format!("X-Jeton: {j}\r\n")).unwrap_or_default();
    s.write_all(format!("GET /api/jarvis/etat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{jeton}Connection: close\r\n\r\n").as_bytes()).ok()?;
    let mut tout = Vec::new();
    s.take(1 << 20).read_to_end(&mut tout).ok()?;
    let sep = tout.windows(4).position(|w| w == b"\r\n\r\n")?;
    if !tout.starts_with(b"HTTP/1.1 200") {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(&tout[sep + 4..]).ok()?.get("en_cours")?.as_bool()
}

/// Le jeton de la fenetre du cockpit : celui que l'appli tire pour sa vie et passe au cockpit par COCKPIT_JETON_FD (cockpit::jeton_de_l_appli).
/// Le cockpit de l'appli a donc TOUJOURS un jeton fixe, et il ferme les lectures /api/ sans lui (server.js, jetonLecture) : sans ce jeton,
/// la lecture du calme serait refusee (403), le cockpit compterait comme muet, et la pose ne se ferait jamais (I3 de la relecture de Dounia).
#[cfg(unix)]
fn jeton_de_la_fenetre() -> Option<&'static str> {
    Some(cockpit::jeton_de_l_appli())
}

/// Hors Unix : la mise a jour du Mac ne tourne pas (Windows a la sienne, et son jeton vient de windows::jeton).
#[cfg(not(unix))]
fn jeton_de_la_fenetre() -> Option<&'static str> {
    None
}

/// « Maintenant » : attendre le calme (10 min au plus), arreter le cockpit, echanger, lancer la garde, quitter.
#[tauri::command]
async fn maj_installer(app: AppHandle, appli: State<'_, Arc<Appli>>) -> Result<serde_json::Value, String> {
    let appli = appli.inner().clone();
    tauri::async_runtime::spawn_blocking(move || installer_maj(&app, &appli)).await.map_err(|e| e.to_string())?
}

#[cfg(unix)] fn installer_maj(app: &AppHandle, appli: &Arc<Appli>) -> Result<serde_json::Value, String> {
    let (version, n) = {
        let m = appli.maj.lock().unwrap();
        match (m.prete.clone(), m.noms.clone()) {
            (Some(v), Some(n)) => (v, n),
            _ => return Err("aucune mise a jour prete".into()),
        }
    };
    {
        let mut m = appli.maj.lock().unwrap();
        if m.pose_en_cours {
            return Err("une pose est deja en cours".into());
        }
        m.pose_en_cours = true;
    }
    let r = installer_maj_seul(app, appli, &version, &n);
    appli.maj.lock().unwrap().pose_en_cours = false;
    r
}

#[cfg(unix)] fn installer_maj_seul(app: &AppHandle, appli: &Arc<Appli>, version: &str, n: &pose::Noms) -> Result<serde_json::Value, String> {
    let version = version.to_string();
    let n = n.clone();
    // la copie prete a pu rester des jours : elle est REVERIFIEE juste avant la pose (un vrai dossier, et toutes les gardes de l'appli)
    let (equipe, identifiant) = attendus();
    let en_cours = pose::satisfait(&pose::OutilsSysteme, &n.app, pose::EQUIPE, pose::IDENTIFIANT, false).then(|| pose::EQUIPE.to_string());
    let en_cours = if essai::ACTIF && essai::var("FITRA_MAJ_EQUIPE").is_some() { Some(equipe.clone()) } else { en_cours };
    let a = pose::Attendu { equipe: &equipe, equipe_en_cours: en_cours.as_deref(), identifiant: &identifiant, version: &version };
    let vrai_dossier = std::fs::symlink_metadata(&n.neuve).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false);
    if !vrai_dossier || pose::verifier_app(&pose::OutilsSysteme, &n.neuve, &a, pose::GardesApp::default()).is_err() {
        appli.maj.lock().unwrap().prete = None;
        if let Some(dossier) = n.neuve.parent() {
            let _ = pose::retirer_paquet(&n.neuve, dossier, pose::PREFIXE_NEUVE, None);
        }
        return Err("la copie de la nouvelle version a change ou disparu : rien n'est pose, cherche a nouveau".into());
    }
    let debut = Instant::now();
    loop {
        match pose::calme(&signaux(appli)) {
            Ok(()) => break,
            Err(o) => {
                if debut.elapsed() >= Duration::from_secs(600) {
                    appli.maj.lock().unwrap().cle = Some("occupee".into());
                    let _ = app.emit("fitra-maj", ());
                    return Ok(serde_json::json!({"pose": false, "occupe": format!("{o:?}")}));
                }
                appli.maj.lock().unwrap().cle = Some("attente".into());
                let _ = app.emit("fitra-maj", ());
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }
    appli.arreter();
    if let Err(e) = pose::poser(&n) {
        eprintln!("FITRA maj : la pose a echoue : {e}");
        appli.maj.lock().unwrap().cle = Some("refusee".into());
        let _ = demarrer_cockpit(app, appli);
        return Err(format!("la pose a echoue : {e}"));
    }
    let f = pose::fichier_marque(&dossier_maj());
    let m = pose::Marque { version_neuve: version, version_ancienne: VERSION.into(), app: n.app.clone(), ancienne: n.ancienne.clone(), neuve: n.neuve.clone(), etat: "posee".into(), raison: None };
    let exe = std::env::current_exe().ok().and_then(|e| e.file_name().map(|x| x.to_os_string())).unwrap_or_else(|| "fitra-logiciel".into());
    let garde = n.ancienne.join("Contents/MacOS").join(&exe);
    let lancee = pose::ecrire_marque(&f, &m).and_then(|_| {
        use std::os::unix::process::CommandExt;
        std::process::Command::new(&garde).arg("--garde-maj").arg(std::process::id().to_string()).process_group(0).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()
    });
    if let Err(e) = lancee {
        // sans garde, personne ne relancerait : on revient tout de suite
        eprintln!("FITRA maj : la garde ne demarre pas : {e}");
        let _ = pose::revenir(&n, &m.version_neuve);
        let _ = std::fs::remove_file(&f);
        appli.maj.lock().unwrap().prete = None;
        let _ = demarrer_cockpit(app, appli);
        return Err(format!("la garde ne demarre pas : {e}"));
    }
    app.exit(0);
    Ok(serde_json::json!({"pose": true}))
}

/// Au demarrage, AU TOUT DEBUT de run() (avant le cockpit, ses 60 s et le trousseau) : ce que la marque de pose raconte.
/// - « posee » et c'est moi : sans mise a niveau, je confirme tout de suite (le binaire neuf tourne et a verifie sa version) ; avec une
///   mise a niveau (code, deps), je passe a « mise_a_niveau » : la garde attend alors le delai long, et je confirmerai apres la mise a
///   niveau REUSSIE (fin_de_mise_a_niveau), sinon « echec » et la garde revient en arriere ;
/// - « revenue », ou une pose restee en plan, et je suis l'ancienne : je le dis et la version est ecartee ;
/// - sans marque : le menage des restes d'une pose coupee, a cote de l'appli.
#[cfg(unix)] fn suite_de_pose(appli: &Arc<Appli>, mise_a_niveau: bool) {
    let f = pose::fichier_marque(&dossier_maj());
    let Some(m) = pose::lire_marque(&f) else {
        if let Ok(e) = pose::emplacement_de(&exe_en_cours(), &pose::DisqueSysteme, &identifiant_de) {
            let retires = pose::nettoyer_restes(&e.dossier, &identifiant_de);
            if !retires.is_empty() {
                eprintln!("FITRA maj : restes retires : {retires:?}");
            }
        }
        return;
    };
    match m.etat.as_str() {
        "posee" if m.version_neuve == VERSION && mise_a_niveau => {
            pose::marquer(&f, VERSION, &["posee"], "mise_a_niveau", None);
            eprintln!("FITRA maj : {VERSION} demarre ; la mise a niveau du code passe avant la confirmation");
        }
        "posee" | "confirmee" | "garde_finie" if m.version_neuve == VERSION => {
            pose::confirmer(&f, VERSION);
            nettoyer_apres_confirmation(f);
            let mut e = appli.maj.lock().unwrap();
            e.cle = Some("installee".into());
            e.version = VERSION.into();
        }
        "revenue" | "posee" | "mise_a_niveau" | "echec" if m.version_ancienne == VERSION => {
            let d = dossier_maj();
            let mut r = maj_auto::lire(&d);
            r.version_ecartee = Some(m.version_neuve.clone());
            let _ = maj_auto::ecrire(&d, &r);
            let mut e = appli.maj.lock().unwrap();
            e.cle = Some("revenue".into());
            e.version = m.version_neuve.clone();
            e.version_avant = m.version_ancienne.clone();
            eprintln!("FITRA maj : retour a {} ({}, {})", VERSION, m.etat, m.raison.clone().unwrap_or_default());
            let _ = std::fs::remove_file(&f);
        }
        _ => {}
    }
}

/// Apres la confirmation : la garde ecrit « garde_finie » des qu'elle la voit ; puis l'ancienne est retiree (gardes de retirer_paquet).
#[cfg(unix)] fn nettoyer_apres_confirmation(f: PathBuf) {
    std::thread::spawn(move || {
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(60) {
            if pose::lire_marque(&f).map(|m| m.etat == "garde_finie").unwrap_or(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if let Some(m) = pose::lire_marque(&f) {
            if let Some(dossier) = m.app.parent() {
                let lire: &dyn Fn(&Path) -> Option<String> = &identifiant_de;
                let r = pose::retirer_paquet(&m.ancienne, dossier, pose::PREFIXE_ANCIENNE, Some((pose::IDENTIFIANT, lire)));
                eprintln!("FITRA maj : passee a {VERSION} ; ancienne retiree : {r:?}");
            }
            let _ = std::fs::remove_file(&f);
        }
    });
}

/// La fin d'une mise a niveau (code, deps) pendant une pose : reussie, la nouvelle version se confirme ; ratee (ou arretee), elle
/// le dit (« echec ») et quitte : la garde la remet a l'ancienne, qui est relancee. Hors pose : rien. Rend vrai s'il faut quitter.
#[cfg(unix)] pub fn fin_de_mise_a_niveau(f: &Path, reussie: bool, raison: &str) -> bool {
    if reussie {
        if pose::confirmer(f, VERSION).is_some() {
            nettoyer_apres_confirmation(f.to_path_buf());
        }
        false
    } else {
        pose::marquer(f, VERSION, &["mise_a_niveau"], "echec", Some(raison.chars().take(300).collect())).is_some()
    }
}

/// La boucle de la mise a jour automatique : toutes les 60 s, une verification si elle est due (maj_auto::est_due) ; reglage eteint,
/// aucune connexion. Une version prete ouvre la fenetre de la question et active l'element du menu.
fn boucle_maj(app: AppHandle, appli: Arc<Appli>, ouverture: u64) {
    loop {
        std::thread::sleep(Duration::from_secs(60));
        if tour_de_boucle(&appli, &dossier_maj(), ouverture, maintenant_s(), &|a, auto| verifier_maintenant(a, auto)).is_some() {
            annoncer_prete(&app, &appli, true);
        }
    }
}

/// Un tour de la boucle automatique, sans fenetre : `Some(cle)` quand il faut ANNONCER (ouvrir la fenetre de la question), `None` sinon.
/// Une annonce compte comme la verification de la periode : apres « Plus tard », la fenetre ne revient qu'a la periode suivante (24 h).
pub fn tour_de_boucle(appli: &Appli, dossier: &Path, ouverture: u64, maintenant: u64, verifier: &dyn Fn(&Appli, bool) -> String) -> Option<String> {
    let mut r = maj_auto::lire(dossier);
    if !maj_auto::est_due(&r, ouverture, maintenant) {
        return None;
    }
    // une version deja prete (la personne a dit « Plus tard ») : on la rappelle UNE fois, et ce rappel compte comme la verification de
    // la periode (sinon est_due resterait vrai et la fenetre reviendrait chaque minute)
    let deja = appli.maj.lock().unwrap().prete.is_some();
    if deja {
        maj_auto::noter(&mut r, maintenant, maj_auto::Resultat::Trouvee);
        let _ = maj_auto::ecrire(dossier, &r);
        return Some("prete".into());
    }
    let cle = verifier(appli, true);
    (cle == "prete" || cle == "emplacement").then_some(cle)
}

fn annoncer_prete(app: &AppHandle, appli: &Appli, ouvrir: bool) {
    let v = appli.maj.lock().unwrap().prete.clone();
    if let (Some(v), Some(item)) = (v, MENU_MAJ_INSTALLER.get()) {
        let _ = item.set_text(format!("Installer Fitra {v} et relancer…"));
        let _ = item.set_enabled(true);
    }
    if ouvrir {
        let h = app.clone();
        let _ = app.run_on_main_thread(move || ouvrir_local(&h, "outils-maj", "maj.html", "Mise à jour de Fitra", 520.0, 380.0));
    }
    let _ = app.emit("fitra-maj", ());
}

static MENU_MAJ_AUTO: std::sync::OnceLock<CheckMenuItem<tauri::Wry>> = std::sync::OnceLock::new();
static MENU_MAJ_INSTALLER: std::sync::OnceLock<MenuItem<tauri::Wry>> = std::sync::OnceLock::new();

#[tauri::command]
fn installation_etat(appli: State<'_, Arc<Appli>>) -> serde_json::Value {
    let d = Dossiers::nouveau(&appli.support);
    let port = appli.lance.lock().unwrap().as_ref().map(|l| l.port);
    let mise_a_niveau = installation::est_installe(&d) && table_sources().map(|t| installation::mise_a_niveau_requise(&d, &t)).unwrap_or(false);
    serde_json::json!({"installe": installation::est_installe(&d), "mise_a_niveau": mise_a_niveau, "support": appli.support.display().to_string(), "port": port, "trousseau": appli.lance.lock().unwrap().as_ref().map(|l| serde_json::to_value(&l.trousseau).unwrap_or_default()), "en_cours": appli.installation_en_cours.load(Ordering::SeqCst), "erreur": appli.derniere_erreur.lock().unwrap().clone(),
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
    let r = acceptation::enregistrer(&d, &home_utilisateur(), &decl).map_err(|e| e.message());
    if r.is_ok() {
        rafraichir_libelle_maj_auto(&appli);
    }
    r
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
            let r = installation::installer(&e, &|ev| {
                let _ = app.emit("fitra-etape", &ev);
            })
            .map_err(|e| (e == installation::ErreurInstall::Annule, e.to_string()));
            // pendant une pose : la confirmation vient APRES une mise a niveau reussie ; ratee, la garde revient a l'ancienne
            #[cfg(unix)] let raison = r.as_ref().err().map(|(_, t)| t.clone()).unwrap_or_default();
            #[cfg(unix)] if fin_de_mise_a_niveau(&pose::fichier_marque(&dossier_maj()), r.is_ok(), &raison) {
                eprintln!("FITRA maj : mise a niveau ratee ({raison}) : retour a la version d'avant");
                app.exit(1);
            }
            r?;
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
        #[cfg(unix)] "--preparer-maj" if essai::ACTIF => Some(cli_preparer_maj()),
        #[cfg(unix)] "--garde-maj" => Some(cli_garde(args)),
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

#[cfg(unix)] /// La garde de la pose (lancee par l'appli qui vient d'echanger les paquets, depuis l'ANCIEN binaire) : `--garde-maj <pid de l'appli>`.
/// La marque est TOUJOURS celle du dossier de la mise a jour (jamais un chemin donne en argument).
fn cli_garde(args: &[String]) -> i32 {
    let Some(pid) = args.get(2).and_then(|p| p.parse::<u32>().ok()) else {
        eprintln!("usage : --garde-maj <pid>");
        return 2;
    };
    let exe = std::env::current_exe().ok().and_then(|e| e.file_name().map(|x| x.to_string_lossy().to_string())).unwrap_or_else(|| "fitra-logiciel".into());
    let l = pose::LanceurSysteme::nouveau();
    let issue = pose::garder(&pose::fichier_marque(&dossier_maj()), pid, &exe, &l, Duration::from_secs(180), Duration::from_secs(3600), Duration::from_millis(250));
    dire(serde_json::json!({"garde": format!("{issue:?}")}));
    match issue {
        pose::IssueGarde::Confirmee => 0,
        _ => 1,
    }
}

/// Essai seulement : chercher + verifier + sortir l'appli du DMG + la verifier (`FITRA_MAJ_URL`, `FITRA_MAJ_CLE`, `FITRA_MAJ_APP`, et
/// pour le cas « accepte » sans le certificat du projet, `FITRA_MAJ_EQUIPE` / `FITRA_MAJ_IDENTIFIANT`). Ne pose rien.
#[cfg(unix)] fn cli_preparer_maj() -> i32 {
    let appli = Appli::nouveau(support_par_defaut());
    let (resultat, cle) = preparer_maj(&appli, false);
    let m = appli.maj.lock().unwrap().clone();
    dire(serde_json::json!({"resultat": resultat.nom(), "cle": cle, "prete": m.prete, "neuve": m.noms.as_ref().map(|n| n.neuve.display().to_string())}));
    if m.prete.is_some() { 0 } else { 1 }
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
        herite: vec![],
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
    // une mise a jour du logiciel a apporte une table neuve (code, deps) : l'installateur la met a niveau avant le cockpit
    let mise_a_niveau = installe && acceptation::valide(&d) && table_sources().map(|t| installation::mise_a_niveau_requise(&d, &t)).unwrap_or(false);
    let ouverture = maintenant_s();
    // une seule instance (la garde peut lancer la neuve pendant qu'une autre tourne encore) ; le verrou vit autant que le processus
    #[cfg(unix)] match pose::verrou_instance(&dossier_maj()) {
        Some(v) => std::mem::forget(v),
        None => {
            eprintln!("FITRA : une autre instance de Fitra tourne deja");
            std::process::exit(0);
        }
    }
    // la suite d'une pose, AVANT le cockpit (qui peut attendre 60 s et ouvrir le trousseau) : la neuve confirme des qu'elle tourne
    suite_de_pose(&appli, mise_a_niveau);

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
    } else if installe && !mise_a_niveau {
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
        .invoke_handler(tauri::generate_handler![examen_lancer, maj_chercher, maj_etat, maj_auto_regler, maj_plus_tard, maj_installer, maj_telecharger, installation_etat, desinstaller_etat, mesure_preparer, installer_lancer, desinstaller_lancer, fermer_installateur, accepter_premier_lancement, charte_lire, charte_ouvrir_en_ligne, cockpit_demarrer, quitter_fitra, installation_arreter])
        .setup(move |app| { #[cfg(windows)] windows::installateur::fenetre(app.handle(), &appli);
            let h = app.handle().clone();
            let dossier = demarrage::dossier_par_defaut();
            let ouvrir = MenuItem::with_id(app, "ouvrir", "Ouvrir Fitra", true, None::<&str>)?;
            let exam = MenuItem::with_id(app, "examen", "Examen de la machine…", true, None::<&str>)?;
            let micro = MenuItem::with_id(app, "micro", "Test du micro…", true, None::<&str>)?;
            let majm = MenuItem::with_id(app, "maj", "Chercher une mise à jour…", true, None::<&str>)?;
            let appli_menu = app.state::<Arc<Appli>>().inner().clone();
            let maj_auto_c = CheckMenuItem::with_id(app, "maj_auto", libelle_maj_auto(&appli_menu), true, maj_auto::lire(&dossier_maj()).auto, None::<&str>)?;
            let maj_inst = MenuItem::with_id(app, "maj_installer", "Installer la mise à jour…", false, None::<&str>)?;
            let _ = MENU_MAJ_AUTO.set(maj_auto_c.clone());
            let _ = MENU_MAJ_INSTALLER.set(maj_inst.clone());
            let pause = MenuItem::with_id(app, "pause", "Mettre en pause", true, None::<&str>)?;
            let demar = CheckMenuItem::with_id(app, "demarrage", "Démarrer à l'ouverture de session", true, demarrage::actif(&dossier), None::<&str>)?;
            let desinst = MenuItem::with_id(app, "desinstaller", "Désinstaller Fitra…", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quitter", "Quitter", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&ouvrir, &exam, &micro, &majm, &maj_auto_c, &maj_inst, &sep, &pause, &demar, &desinst, &sep2, &quit])?;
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
                    "maj" | "maj_installer" => ouvrir_local(app, "outils-maj", "maj.html", "Mise à jour de Fitra", 520.0, 380.0),
                    "maj_auto" => {
                        let actif = !maj_auto::lire(&dossier_maj()).auto;
                        let _ = regler_maj_auto(app, actif);
                    }
                    "desinstaller" => ouvrir_local(app, "installateur", "installateur.html?mode=desinstaller", "Désinstaller Fitra", 680.0, 720.0),
                    "pause" => {
                        if let Some(l) = appli_menu.lance.lock().unwrap().as_ref() {
                            if l.en_pause() {
                                l.reprendre();
                                rendre_apres_preuve(app, l.port); // (0.1.3) la fenetre ne revient au cockpit qu'apres sa preuve
                                let _ = pause_c.set_text("Mettre en pause");
                            } else {
                                l.pause();
                                mettre_a_l_abri(app); // (0.1.3) pendant la pause, la fenetre quitte l'origine du cockpit (about:blank : aucun jeton)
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

            // la mise a jour : la phrase d'un retour (la suite de la pose est jouee au debut de run), puis la boucle automatique
            if appli.maj.lock().unwrap().cle.as_deref() == Some("revenue") {
                let h3 = app.handle().clone();
                let _ = app.handle().run_on_main_thread(move || ouvrir_local(&h3, "outils-maj", "maj.html", "Mise à jour de Fitra", 520.0, 380.0));
            }
            {
                let (h4, a4) = (app.handle().clone(), appli.clone());
                std::thread::spawn(move || boucle_maj(h4, a4, ouverture));
            }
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
        ouvrir_local(h, "outils-maj", "maj.html", "Mise à jour de Fitra", 520.0, 380.0);
    }
}

fn ouvrir_cockpit(app: &AppHandle, url: &str) {
    if url_cockpit_permise(url).is_err() {
        return;
    } #[cfg(windows)] if !windows::jeton::fenetre_permise(app, url) { return; }
    if !cockpit_prouve(url) {
        return; // (0.1.3) personne n'a prouve qu'il est NOTRE cockpit (pause, panne, squat) : aucune fenetre ne va a cette origine
    }
    if let Some(f) = app.get_webview_window("cockpit") {
        ramener(&f, url);
        let _ = f.show();
        let _ = f.set_focus();
        return;
    }
    let u: tauri::Url = url.parse().unwrap();
    let _ = fenetre_du_cockpit(WebviewWindowBuilder::new(app, "cockpit", WebviewUrl::External(u)).title("Fitra").inner_size(900.0, 640.0), url).build();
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

    // ---------- C1 (relecture de Dounia) : apres « Plus tard », la fenetre ne revient qu'une fois par periode

    #[test]
    fn apres_plus_tard_la_fenetre_ne_revient_qu_une_fois_par_periode_et_temoin() {
        let t = tempfile::tempdir().unwrap();
        let dossier = t.path().join("maj");
        let appli = appli_d_essai();
        let appels = std::cell::Cell::new(0);
        let verifier = |a: &Appli, _auto: bool| -> String {
            appels.set(appels.get() + 1);
            a.maj.lock().unwrap().prete = Some("0.1.6".into());
            "prete".into()
        };
        // une version prete trouvee ; la personne a dit « Plus tard » ; la derniere verification date de plus de 24 h
        let mut r = maj_auto::Reglages::default();
        let t0 = 1_800_000_000u64;
        maj_auto::noter(&mut r, t0, maj_auto::Resultat::Trouvee);
        maj_auto::ecrire(&dossier, &r).unwrap();
        appli.maj.lock().unwrap().prete = Some("0.1.6".into());
        let ouverture = t0 - 3600;
        let un_jour = t0 + 24 * 3600;
        assert_eq!(tour_de_boucle(&appli, &dossier, ouverture, un_jour, &verifier).as_deref(), Some("prete"), "une annonce a la periode");
        for minute in 1..=30u64 {
            assert_eq!(tour_de_boucle(&appli, &dossier, ouverture, un_jour + 60 * minute, &verifier), None, "pas de nouvelle annonce la minute {minute}");
        }
        assert_eq!(tour_de_boucle(&appli, &dossier, ouverture, un_jour + 24 * 3600, &verifier).as_deref(), Some("prete"), "temoin : la periode suivante, une annonce");
        assert_eq!(appels.get(), 0, "une version deja prete n'est pas recherchee a nouveau");
    }

    // ---------- le menu de la maj-auto dans la langue de la personne

    /// Le menu « Chercher les mises a jour automatiquement » suit la langue de la personne : celle de son acceptation, comme la fenetre
    /// de la mise a jour ; le francais sans acceptation.
    #[test]
    fn le_menu_de_la_maj_auto_suit_la_langue_de_la_personne_et_temoin() {
        let sans = tempfile::tempdir().unwrap();
        assert_eq!(libelle_maj_auto(&Appli::nouveau(sans.path().join("Fitra"))), "Chercher les mises à jour automatiquement", "temoin : sans acceptation, le francais");
        for (langue, texte) in [("en", "Check for updates automatically"), ("ar", "البحث عن التحديثات تلقائيًا"), ("fr", "Chercher les mises à jour automatiquement")] {
            let home = tempfile::tempdir().unwrap();
            let support = home.path().join("Library/Application Support/Fitra");
            let v = acceptation::version_charte();
            let decl = acceptation::Declaration { majeur: true, charte: true, langue, via: "ligne-de-commande", version_acceptee: Some(&v), sha256_vu: None };
            acceptation::enregistrer(&Dossiers::nouveau(&support), home.path(), &decl).unwrap();
            let appli = Appli::nouveau(support);
            assert_eq!(langue_maj(&appli), langue, "la langue de la fenetre de la mise a jour");
            assert_eq!(libelle_maj_auto(&appli), texte, "le menu en {langue}");
            assert_eq!(texte, maj_auto::texte("auto", langue, "", ""), "le texte de maj_auto.rs (cle « auto »)");
        }
    }

    /// Le menu est construit avec libelle_maj_auto, jamais avec un libelle ecrit en dur.
    #[test]
    fn le_menu_de_la_maj_auto_n_a_pas_de_libelle_ecrit_en_dur() {
        let source = include_str!("lib.rs");
        assert!(!source.contains(&format!("\"maj_auto\", \"{}", "Chercher")), "un libelle francais en dur dans le menu");
        assert!(source.contains(&format!("\"maj_auto\", {}(&appli_menu)", "libelle_maj_auto")), "le menu passe par libelle_maj_auto");
        assert!(source.contains(&format!("let _ = c.set_text({}(appli));", "libelle_maj_auto")), "le libelle suit une acceptation faite pendant la vie de l'appli");
    }

    // ---------- I3 : la lecture du cockpit porte le jeton de la fenetre

    /// Un faux cockpit a jeton fixe : 403 sans le bon X-Jeton, sinon `{"en_cours": <occupe>}`. Rend le port.
    fn faux_cockpit(jeton: &'static str, occupe: bool) -> u16 {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in l.incoming().take(4) {
                let Ok(mut c) = c else { continue };
                // la requete entiere (jusqu'a la fin des en-tetes), meme si elle arrive en plusieurs morceaux
                let mut tout = Vec::new();
                let mut b = [0u8; 4096];
                while !tout.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => tout.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&tout).to_string();
                let ok = req.lines().any(|l| l.eq_ignore_ascii_case(&format!("x-jeton: {jeton}")));
                let corps = format!("{{\"en_cours\": {occupe}}}");
                let rep = if ok { format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{corps}", corps.len()) } else { "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_string() };
                let _ = c.write_all(rep.as_bytes());
            }
        });
        port
    }

    #[test]
    fn la_lecture_du_cockpit_porte_le_jeton_quand_il_existe_et_temoin() {
        let p = faux_cockpit("abc123", true);
        assert_eq!(reponse_en_cours(p, Some("abc123")), Some(true), "avec le jeton : la reponse en cours est lue");
        assert_eq!(reponse_en_cours(p, None), None, "temoin : sans jeton, un cockpit a jeton fixe refuse (403) : muet, donc occupe");
        let q = faux_cockpit("abc123", false);
        assert_eq!(reponse_en_cours(q, Some("abc123")), Some(false));
    }

    /// (0.1.6, fusion de jeton-fenetre et de maj-auto) Le VRAI chemin de la pose : `signaux` lit le cockpit lance (ici le faux cockpit a jeton fixe,
    /// sur le port d'un `Lance`) avec le jeton de l'appli, puis `pose::calme` decide. Le cockpit de l'appli a toujours ce jeton (COCKPIT_JETON_FD).
    #[cfg(unix)]
    #[test]
    fn la_pose_lit_le_cockpit_a_jeton_fixe_avec_le_jeton_de_l_appli_et_temoins() {
        let j = cockpit::jeton_de_l_appli();
        assert_eq!(jeton_de_la_fenetre(), Some(j), "le jeton de la lecture est celui que l'appli donne au cockpit");
        let lire = |port: u16| {
            let appli = appli_d_essai();
            let sup = processus::Superviseur::demarrer(processus::Config {
                programme: PathBuf::from("/bin/sleep"),
                args: vec!["60".into()],
                env: vec![],
                max_relances: 0,
                fenetre: Duration::from_secs(60),
                delai_relance: Duration::from_millis(500),
                gardes: Default::default(),
                cwd: None,
                journal: None,
                isole: true,
                pid_fichier: None,
                herite: vec![],
            })
            .unwrap();
            let l = Arc::new(cockpit::Lance { cockpit: sup, ollama: None, demon: None, port, port_ollama: None, code_http: 200, trousseau: trousseau::EtatTrousseau::non_prepare("essai") });
            *appli.lance.lock().unwrap() = Some(l.clone());
            let sg = signaux(&appli);
            l.arreter();
            (sg.cockpit_lance, sg.reponse_en_cours, pose::calme(&sg))
        };
        assert_eq!(lire(faux_cockpit(j, false)), (true, Some(false), Ok(())), "cockpit calme, lu avec le jeton de l'appli : la pose peut se faire");
        assert_eq!(lire(faux_cockpit(j, true)), (true, Some(true), Err(pose::Occupation::Reponse)), "une reponse en cours : on attend");
        let autre: &'static str = Box::leak("f".repeat(64).into_boxed_str());
        assert_eq!(lire(faux_cockpit(autre, false)), (true, None, Err(pose::Occupation::CockpitMuet)), "temoin : un cockpit a un AUTRE jeton refuse la lecture (403) : muet, donc pas de pose");
    }

    /// L'equipe, l'identifiant et le paquet attendus par la mise a jour : ceux de Fitra ; les variables d'essai n'existent pas dans la Release.
    #[test]
    #[cfg(not(feature = "essai"))]
    #[cfg(unix)] fn hors_du_mode_essai_la_mise_a_jour_attend_l_equipe_et_l_identifiant_de_fitra() {
        std::env::set_var("FITRA_MAJ_EQUIPE", "ABCDE12345");
        std::env::set_var("FITRA_MAJ_IDENTIFIANT", "com.autre");
        std::env::set_var("FITRA_MAJ_APP", "/tmp/doit-etre-ignore.app");
        assert_eq!(attendus(), (pose::EQUIPE.to_string(), pose::IDENTIFIANT.to_string()));
        assert_eq!(exe_en_cours(), std::env::current_exe().unwrap());
        assert_eq!(pose::EQUIPE, "H93UUK3RTP");
        assert_eq!(pose::IDENTIFIANT, demarrage::ETIQUETTE, "l'identifiant du paquet est celui de tauri.conf.json");
        for v in ["FITRA_MAJ_EQUIPE", "FITRA_MAJ_IDENTIFIANT", "FITRA_MAJ_APP"] {
            std::env::remove_var(v);
        }
    }

    /// La garde de la pose existe dans la Release (c'est elle qui relance ou revient en arriere) ; sans pid, elle refuse. (Sans marque, elle
    /// ne lance rien : pose::tests et l'essai de bout en bout, qui changent HOME dans un processus a part.)
    #[test]
    fn la_garde_de_la_pose_est_dans_toutes_les_versions() {
        let args: Vec<String> = ["fitra", "--garde-maj"].iter().map(|s| s.to_string()).collect();
        assert_eq!(cli(&args), Some(2), "sans pid : usage");
        let args: Vec<String> = ["fitra", "--garde-maj", "pas-un-pid"].iter().map(|s| s.to_string()).collect();
        assert_eq!(cli(&args), Some(2));
    }

    #[test]
    fn la_page_et_le_menu_de_la_mise_a_jour_ne_parlent_plus_d_essai_local() {
        let page = include_str!("../../ui/maj.html");
        assert!(!page.contains("127.0.0.1") && !page.contains("essai local") && !page.contains("serveur local"), "maj.html");
        let source = include_str!("lib.rs");
        let ligne = |motif: &str| source.lines().filter(|l| !l.trim_start().starts_with("//") && !l.contains("assert") && !l.contains("let ligne")).any(|l| l.contains(motif));
        assert!(!ligne("(essai local)"), "plus de libelle « (essai local) » dans le menu ou les fenetres");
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

/// (0.1.3) La fenetre du cockpit recoit le jeton de l'appli par un script d'initialisation (cockpit::script_du_jeton : seulement

/// (0.1.3) La fenetre du cockpit recoit le jeton de l'appli par un script d'initialisation (cockpit::script_du_jeton : seulement
/// sur l'origine du cockpit, http://127.0.0.1:<port> et http://localhost:<port>) : le cockpit, qui recoit le jeton par COCKPIT_JETON_FD, ne le met plus
/// dans ses pages, et un autre compte du Mac qui les lit n'y trouve rien.
#[cfg(unix)]
fn fenetre_du_cockpit<'a, R: tauri::Runtime, M: Manager<R>>(b: WebviewWindowBuilder<'a, R, M>, url: &str) -> WebviewWindowBuilder<'a, R, M> {
    match script_de_la_fenetre(url) {
        Some(s) => b.initialization_script(s),
        None => b,
    }
}

/// Le script de la fenetre pour cette adresse : celui du port de l'adresse (si elle est permise), avec le jeton de l'appli.
#[cfg(unix)]
fn script_de_la_fenetre(url: &str) -> Option<String> {
    url_cockpit_permise(url).ok().and_then(|port| cockpit::script_du_jeton(port, cockpit::jeton_de_l_appli()))
}

/// (0.1.3) Avant toute ouverture (ou retour) de la fenetre : le cockpit de cette adresse prouve qu'il a le jeton (cockpit::preuve_du_cockpit).
#[cfg(unix)]
fn cockpit_prouve(url: &str) -> bool {
    url_cockpit_permise(url).map(|p| cockpit::preuve_du_cockpit(p, cockpit::jeton_de_l_appli(), Duration::from_millis(1500))).unwrap_or(false)
}

/// La fenetre deja ouverte, mise a l'abri pendant une pause : elle revient a l'adresse du cockpit (127.0.0.1 ou localhost, ou elle etait).
fn ramener<R: tauri::Runtime>(f: &tauri::WebviewWindow<R>, url: &str) {
    let Ok(u) = url.parse::<tauri::Url>() else { return };
    let ici = f.url().map(|x| x.origin().ascii_serialization()).unwrap_or_default();
    let la = u.origin().ascii_serialization();
    if ici != la && ici != la.replace("127.0.0.1", "localhost") {
        let _ = f.navigate(u);
    }
}

/// Pause : la fenetre quitte l'origine du cockpit (about:blank : le script du jeton n'y fait rien) ; elle reviendra apres la preuve.
#[cfg(unix)]
fn mettre_a_l_abri(app: &AppHandle) {
    if let Some(f) = app.get_webview_window("cockpit") {
        if let Ok(u) = "about:blank".parse::<tauri::Url>() {
            let _ = f.navigate(u);
        }
    }
}

/// Reprendre : un fil attend la PREUVE du cockpit relance (60 s au plus), puis rend la fenetre. Sans preuve, elle reste a l'abri.
#[cfg(unix)]
fn rendre_apres_preuve(app: &AppHandle, port: u16) {
    let h = app.clone();
    std::thread::spawn(move || {
        if cockpit::attendre_preuve(port, cockpit::jeton_de_l_appli(), Duration::from_secs(60)).is_some() {
            let url = format!("http://127.0.0.1:{port}/");
            let h2 = h.clone();
            let _ = h.run_on_main_thread(move || ouvrir_cockpit(&h2, &url));
        }
    });
}

#[cfg(all(test, unix))]
mod tests_jeton_fenetre {
    use super::*;

    /// La fenetre ne va qu'a un cockpit qui PROUVE : le vrai (il connait le jeton) oui ; un squatteur (200 sans preuve), un muet (pause) ou une adresse refusee, non.
    #[test]
    fn la_fenetre_ne_s_ouvre_que_sur_un_cockpit_qui_prouve() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let servir = |vrai: bool| {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = l.local_addr().unwrap().port();
            // un accept BORNE (3 s) : si la fenetre ne demande rien (un mutant qui saute la preuve), le test echoue au lieu de pendre
            l.set_nonblocking(true).unwrap();
            let h = std::thread::spawn(move || {
                let debut = std::time::Instant::now();
                let mut accepte = None;
                while accepte.is_none() && debut.elapsed() < std::time::Duration::from_secs(3) {
                    match l.accept() {
                        Ok(x) => accepte = Some(x),
                        Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                    }
                }
                if let Some((mut s, _)) = accepte {
                    let _ = s.set_nonblocking(false);
                    let mut b = [0u8; 2048];
                    let n = s.read(&mut b).unwrap_or(0);
                    let q = String::from_utf8_lossy(&b[..n]).to_string();
                    let nonce = q.lines().find_map(|l| l.strip_prefix("X-Fitra-Nonce: ")).unwrap_or("").trim().to_string();
                    let preuve = if vrai { format!("X-Fitra-Preuve: {}\r\n", cockpit::preuve_attendue(cockpit::jeton_de_l_appli(), port, &nonce)) } else { String::new() };
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\n{preuve}\r\n<html>squat</html>").as_bytes());
                }
            });
            (port, h)
        };
        let (p, h) = servir(true);
        assert!(cockpit_prouve(&format!("http://127.0.0.1:{p}/")), "le vrai cockpit");
        h.join().unwrap();
        let (p, h) = servir(false);
        assert!(!cockpit_prouve(&format!("http://127.0.0.1:{p}/")), "un squatteur qui repond 200");
        h.join().unwrap();
        let muet = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert!(!cockpit_prouve(&format!("http://127.0.0.1:{}/", muet.local_addr().unwrap().port())), "en pause : la socket tenue, personne ne repond");
        assert!(!cockpit_prouve("http://127.0.0.1:4317/") && !cockpit_prouve("http://exemple.org:4871/"), "une adresse refusee");
    }

    #[test]
    fn la_fenetre_du_cockpit_recoit_le_script_de_son_port_avec_le_jeton_de_l_appli() {
        let s = script_de_la_fenetre("http://127.0.0.1:4871/").expect("un script pour l'adresse du cockpit");
        assert_eq!(s, cockpit::script_du_jeton(4871, cockpit::jeton_de_l_appli()).unwrap());
        assert!(s.contains("\"http://127.0.0.1:4871\", \"http://localhost:4871\"") && s.contains(cockpit::jeton_de_l_appli()), "{s}");
        for refusee in ["http://127.0.0.1:4317/", "https://127.0.0.1:4871/", "http://exemple.org:4871/", "http://127.0.0.1/"] {
            assert!(script_de_la_fenetre(refusee).is_none(), "{refusee}");
        }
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

/// Sous Windows, le cockpit de WSL est lance par systemd avec son propre jeton, lu dans la distribution par windows::jeton ; la preuve
/// (cockpit::preuve_avec_nonce, un nonce neuf) est exigee en tete de ouvrir_cockpit (windows::jeton::fenetre_permise), puis la fenetre
/// recoit cockpit::script_du_jeton_pour(port, jeton, false) : http://127.0.0.1:<port> seulement.
#[cfg(windows)]
fn fenetre_du_cockpit<'a, R: tauri::Runtime, M: Manager<R>>(b: WebviewWindowBuilder<'a, R, M>, url: &str) -> WebviewWindowBuilder<'a, R, M> {
    match windows::jeton::script_de_la_fenetre(url) { Ok(s) => b.initialization_script(s), Err(_) => b }
}

/// Sous Windows : la preuve est demandee par le code de windows/ (cockpit::preuve_avec_nonce, avec le jeton lu dans WSL) avant d'appeler ouvrir_cockpit.
#[cfg(windows)]
fn cockpit_prouve(_url: &str) -> bool {
    true
}

#[cfg(windows)]
fn mettre_a_l_abri(_app: &AppHandle) {}
#[cfg(windows)]
fn rendre_apres_preuve(_app: &AppHandle, _port: u16) {}

// ---------- Windows : les jumelles de la mise a jour automatique (src/windows/maj.rs ; la partie commune ci-dessus ne bouge pas) ----------

/// Sous Windows : `%LOCALAPPDATA%\life.fitra.logiciel\maj` (le reglage, la marque de la pose, le setup verifie).
#[cfg(windows)]
fn dossier_maj() -> PathBuf {
    windows::maj::dossier()
}

/// Sous Windows : chercher, verifier le manifeste, telecharger le setup, le verifier (somme, minisign, Authenticode et signataire).
#[cfg(windows)]
pub fn preparer_maj(appli: &Appli, automatique: bool) -> (maj_auto::Resultat, String) {
    windows::maj::preparer(appli, automatique)
}

#[cfg(windows)]
fn etat_maj_json(appli: &Appli) -> serde_json::Value {
    windows::maj::etat_json(appli)
}

/// Sous Windows : au calme, la garde pose le setup et relance ; un echec revient a l'ancienne version.
#[cfg(windows)]
fn installer_maj(app: &AppHandle, appli: &Arc<Appli>) -> Result<serde_json::Value, String> {
    windows::maj::installer(app, appli)
}

/// Sous Windows : le verrou d'instance et la suite d'une pose (la neuve confirme, l'ancienne revenue ecarte la version). La mise a
/// niveau du code dans WSL est decidee par la fenetre de l'installateur (windows::maj::mise_a_niveau_requise).
#[cfg(windows)]
fn suite_de_pose(appli: &Arc<Appli>, _mise_a_niveau: bool) {
    windows::maj::au_demarrage(appli)
}
