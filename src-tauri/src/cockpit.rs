//! Le vrai cockpit (celui de la copie neutre) : son dossier, son environnement ISOLE, un port libre, son demarrage
//! surveille. Le cockpit a `~/AIOS/cockpit` en dur : il tourne donc avec un HOME virtuel, `Fitra/maison/`.
//!
//! Gardes :
//!  1. le port n'est JAMAIS 4317 ni 4399 (le cockpit deja installe sur la machine de developpement), ni 11434 (Ollama de quelqu'un d'autre), meme s'il est libre ;
//!  2. le cockpit ne demarre pas tant que le dictionnaire du filtre d'identite n'est pas ecrit (echec ferme : sinon un
//!     cockpit neuf ecrirait son propre dictionnaire par defaut et laisserait partir des noms en clair) ;
//!  3. le processus ne herite d'aucune variable de l'appli (HOME, JARVIS_DIR... d'un autre) : environnement isole ;
//!  4. un processus d'une precedente session n'est arrete par son PID QUE si sa ligne de commande porte notre dossier.
use crate::processus::{Config, Gardes as GardesProc, Superviseur};
use crate::sources::Table;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PORTS_REFUSES: [u16; 3] = [4317, 4399, 11434];
pub const PORT_DEPART: u16 = 4871;

#[derive(Clone, Debug)]
pub struct Dossiers {
    pub support: PathBuf,
}
impl Dossiers {
    pub fn nouveau(support: &Path) -> Dossiers {
        Dossiers { support: support.to_path_buf() }
    }
    pub fn marqueur(&self) -> PathBuf {
        self.support.join(".fitra-support")
    }
    pub fn etat(&self) -> PathBuf {
        self.support.join("installation.json")
    }
    pub fn journal(&self) -> PathBuf {
        self.support.join("journal.log")
    }
    pub fn telechargements(&self) -> PathBuf {
        self.support.join("telechargements")
    }
    pub fn sauvegardes(&self) -> PathBuf {
        self.support.join("sauvegardes")
    }
    pub fn modeles(&self) -> PathBuf {
        self.support.join("modeles")
    }
    pub fn pid(&self) -> PathBuf {
        self.support.join("pid")
    }
    pub fn maison(&self) -> PathBuf {
        self.support.join("maison")
    }
    pub fn anamnese(&self) -> PathBuf {
        self.maison().join("Desktop/anamnese")
    }
    pub fn cockpit(&self) -> PathBuf {
        self.maison().join("AIOS/cockpit")
    }
    pub fn jarvis(&self) -> PathBuf {
        self.maison().join("AIOS/jarvis")
    }
    pub fn journaux(&self) -> PathBuf {
        self.maison().join("AIOS/journaux")
    }
    pub fn programme(&self, table: &Table, id: &str) -> PathBuf {
        self.support.join(table.paquet(id).map(|p| p.dest.as_str()).unwrap_or(id))
    }
}

/// Garde 2 : le dictionnaire du filtre d'identite doit avoir ete ecrit par la naissance (cle `renommer` non vide).
pub fn dictionnaire_present(jarvis: &Path) -> bool {
    let Ok(t) = std::fs::read_to_string(jarvis.join("filtre-identite.json")) else { return false };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else { return false };
    v.get("renommer").and_then(|r| r.as_array()).map(|a| !a.is_empty()).unwrap_or(false) && jarvis.join("nom.json").exists()
}

/// Garde 5 (a CHAQUE demarrage, pas seulement a l'installation) : le profil choisi existe, n'est pas « complet » et est connu du
/// `profils.json` du code installe. Sinon `plateforme.js` (42-43) et `plateforme/__init__.py` retombent sur « complet » en silence.
/// Rend le nom du profil.
pub fn profil_valide(d: &Dossiers) -> Result<String, String> {
    let f = d.jarvis().join("profil-modules.json");
    let texte = std::fs::read_to_string(&f).map_err(|_| "Le profil de cette IA (profil-modules.json) est absent ou illisible.".to_string())?;
    let v: serde_json::Value = serde_json::from_str(&texte).map_err(|_| "Le profil de cette IA (profil-modules.json) est abime.".to_string())?;
    let nom = v.get("profil").and_then(|n| n.as_str()).filter(|n| !n.is_empty()).ok_or_else(|| "Le profil de cette IA ne dit pas son nom.".to_string())?;
    if nom == "complet" {
        return Err("Le profil « complet » n'est pas fait pour une IA née d'une copie.".to_string());
    }
    let tous: serde_json::Value = std::fs::read_to_string(d.anamnese().join("plateforme/profils.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if tous["profils"].get(nom).is_none() {
        return Err(format!("Le profil « {nom} » n'existe plus dans le code installe (plateforme/profils.json) : le cockpit prendrait « complet »."));
    }
    Ok(nom.to_string())
}

/// Garde 3 : un environnement minimal, jamais celui de l'appli.
pub fn environnement(d: &Dossiers, table: &Table, extra: &[(&str, String)]) -> Vec<(String, String)> {
    let node = d.programme(table, "node").join("bin");
    let python = d.programme(table, "python").join("bin");
    let mut e = vec![
        ("HOME".to_string(), d.maison().to_string_lossy().to_string()),
        ("PATH".to_string(), format!("{}:{}:/usr/bin:/bin:/usr/sbin:/sbin", node.display(), python.display())),
        ("LANG".to_string(), "fr_FR.UTF-8".to_string()),
        ("TMPDIR".to_string(), std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into())),
        ("OLLAMA_MODELS".to_string(), d.modeles().to_string_lossy().to_string()),
        ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
    ];
    for (k, v) in extra {
        e.push((k.to_string(), v.clone()));
    }
    e
}

/// (page « Façonner mon IA ») Le VRAI dossier personnel de la personne, pour le cockpit SEUL (JARVIS_HOME_PERSONNE : jamais un nom FITRA_*,
/// que verifier-release refuse dans le binaire). Le cockpit ne s'en sert que pour chercher et lancer le claude que la personne a installé elle-meme.
/// `None` si ce n'est pas un dossier sain, canonique, a l'utilisateur courant, ou si c'est la maison.
/// (relecture I5) Unix seulement : sous Windows, le cockpit est lance par systemd dans WSL et ne recoit rien (la page le dit).
#[cfg(unix)]
pub fn home_personne(home: &Path, maison: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    if !crate::espace::home_sain(home) {
        return None;
    }
    let vrai = std::fs::canonicalize(home).ok()?;
    let m = std::fs::metadata(&vrai).ok()?;
    // SAFETY: getuid() ne peut pas echouer et ne touche a aucune memoire
    if !m.is_dir() || m.uid() != unsafe { libc::getuid() } {
        return None;
    }
    if std::fs::canonicalize(maison).map(|x| x == vrai).unwrap_or(false) || vrai == maison {
        return None;
    }
    let s = vrai.to_str()?.to_string();
    if s.contains('\n') || s.contains('\0') {
        return None;
    }
    Some(s)
}

/// L'environnement du cockpit : l'environnement minimal (garde 3), plus le dossier de la personne s'il est sain. Le demon, Ollama et le trousseau
/// gardent `environnement` : ils ne le recoivent jamais.
/// Le jeton n'y est JAMAIS : les outils de l'IA tournent sous le meme compte et liraient l'environnement initial du cockpit (ps -E).
/// Il passe par un fichier anonyme herite (fichier_du_jeton, avec_le_jeton).
pub fn environnement_du_cockpit(d: &Dossiers, table: &Table, extra: &[(&str, String)], home: &Path) -> Vec<(String, String)> {
    let mut e = environnement(d, table, extra);
    if let Some(h) = home_pour_le_cockpit(home, &d.maison()) {
        e.push(("JARVIS_HOME_PERSONNE".to_string(), h));
    }
    e
}

#[cfg(unix)]
fn home_pour_le_cockpit(home: &Path, maison: &Path) -> Option<String> {
    home_personne(home, maison)
}

/// Hors Unix : rien n'est transmis (aucun uid a verifier ; le cockpit de Windows tourne dans WSL, lance par systemd).
#[cfg(not(unix))]
fn home_pour_le_cockpit(_home: &Path, _maison: &Path) -> Option<String> {
    None
}

/// Garde 1 : un port libre, jamais un port refuse. `prefere` (le port de la derniere fois) d'abord : l'adresse reste la meme,
/// donc les reglages du navigateur (par adresse) restent aussi.
pub fn port_libre(prefere: Option<u16>, depart: u16, exclus: &[u16]) -> Option<u16> {
    port_libre_selon(prefere, depart, exclus, &|p| TcpListener::bind(("127.0.0.1", p)).is_ok() && ipv6_libre(p))
}

/// Le meme choix, avec la mesure de « ce port est libre » en parametre : un test peut dire « tout est libre » et verifier que
/// les ports refuses ne sont quand meme jamais rendus (sur la machine de developpement, 4317 et 4399 sont pris : la garde y serait invisible).
pub fn port_libre_selon(prefere: Option<u16>, depart: u16, exclus: &[u16], est_libre: &dyn Fn(u16) -> bool) -> Option<u16> {
    let libre = |p: u16| !PORTS_REFUSES.contains(&p) && !exclus.contains(&p) && est_libre(p);
    if let Some(p) = prefere {
        if libre(p) {
            return Some(p);
        }
    }
    (depart..depart.saturating_add(200)).find(|&p| libre(p))
}

pub fn attendre_http(port: u16, delai: Duration) -> Option<u16> {
    let adr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let debut = Instant::now();
    while debut.elapsed() < delai {
        if let Ok(mut s) = TcpStream::connect_timeout(&adr, Duration::from_millis(300)) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            // l'en-tete Host porte le port, comme un navigateur : le cockpit refuse (403) un Host sans port
            let _ = s.write_all(format!("GET / HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes());
            let mut tete = [0u8; 16];
            if let Ok(n) = s.read(&mut tete) {
                if n >= 12 && tete.starts_with(b"HTTP/") {
                    if let Ok(code) = std::str::from_utf8(&tete[9..12]).unwrap_or("0").parse::<u16>() {
                        if code < 500 {
                            return Some(code);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// L'adresse d'Ollama telle que la lisent le cockpit et le Python d'Anamnese : avec son schema.
pub fn adresse_ollama_client(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub struct Lance {
    pub cockpit: Superviseur,
    pub ollama: Option<Superviseur>,
    /// Le demon de sa memoire (Anamnese : daemon.py, dans son venv), comme le service « naissance-demon » de Linux.
    pub demon: Option<Superviseur>,
    pub port: u16,
    pub port_ollama: Option<u16>,
    pub code_http: u16,
    /// L'etat du trousseau de la maison (« prêt » ou « n'est pas prêt : … »). Un trousseau pas pret ne bloque pas le cockpit.
    pub trousseau: crate::trousseau::EtatTrousseau,
}
impl Lance {
    pub fn pause(&self) {
        self.cockpit.pause();
        for o in self.ollama.iter().chain(self.demon.iter()) {
            o.pause();
        }
    }
    pub fn reprendre(&self) {
        self.cockpit.reprendre();
        for o in self.ollama.iter().chain(self.demon.iter()) {
            o.reprendre();
        }
    }
    pub fn en_pause(&self) -> bool {
        self.cockpit.en_pause()
    }
    pub fn arreter(&self) {
        self.cockpit.arreter();
        for o in self.ollama.iter().chain(self.demon.iter()) {
            o.arreter();
        }
    }
}

/// Le python et le script du demon de la memoire : `<anamnese>/.venv/bin/python daemon.py` (le service « naissance-demon » de Linux).
pub fn demon_de_la_memoire(d: &Dossiers) -> (PathBuf, PathBuf) {
    (d.anamnese().join(".venv/bin/python"), d.anamnese().join("daemon.py"))
}

/// La video (jarvis/.venv-video) n'est pas dans la v0.1.0 (pas de verrou) : tant que son venv manque, l'atelier video est ETEINT
/// (le cockpit le dit : 409 « l'atelier video est eteint ici ») au lieu de retomber sur un Python sans ses bibliotheques.
pub fn video_eteinte(d: &Dossiers) -> bool {
    !d.anamnese().join("jarvis/.venv-video/bin/python").exists()
}

#[derive(Debug, PartialEq)]
pub enum ErreurDemarrage {
    /// Les deux gestes du premier lancement (18 ans, charte) manquent : le logiciel ne demarre pas.
    AcceptationAbsente,
    DictionnaireAbsent,
    /// Le profil du cousin est absent, illisible, « complet », ou inconnu du code installe : le code retomberait sur « complet »
    /// (le profil de l'IA d'origine). Le cockpit ne demarre pas.
    ProfilInvalide(String),
    ProgrammeAbsent(String),
    PasDePort,
    NeRepondPas { port: u16, journal: String },
    Lancement(String), #[cfg(windows)] PasSousWindows(String),
}
impl std::fmt::Display for ErreurDemarrage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// Demarre Ollama (si le programme est la) puis le cockpit, chacun surveille, sur des ports libres.
///
/// `securite` : l'outil `security` (et le HOME de la personne) pour le trousseau de la maison ; `None` = aucun trousseau prepare (les tests
/// et l'appli d'essai sans `FITRA_SECURITY` : jamais le vrai `security`).
#[cfg(unix)] pub fn demarrer(d: &Dossiers, table: &Table, port_prefere: Option<u16>, delai: Duration, securite: Option<&crate::trousseau::Securite>) -> Result<Lance, ErreurDemarrage> {
    // sans « 18 ans » et sans la charte (pour la version courante), le logiciel ne demarre pas : une installation existante aussi
    if !crate::acceptation::valide(d) {
        return Err(ErreurDemarrage::AcceptationAbsente);
    }
    if !dictionnaire_present(&d.jarvis()) {
        return Err(ErreurDemarrage::DictionnaireAbsent);
    }
    let profil = profil_valide(d).map_err(ErreurDemarrage::ProfilInvalide)?;
    let node = d.programme(table, "node").join("bin/node");
    let serveur = d.cockpit().join("server.js");
    let ollama_bin = d.programme(table, "ollama").join("ollama");
    let (python_demon, script_demon) = demon_de_la_memoire(d);
    // sans Ollama a nous, server.js viserait http://127.0.0.1:11434 : celui de l'utilisateur ou d'une autre IA : on ne demarre pas ;
    // sans le demon, sa memoire ne vivrait pas (ni pensees, ni consolidation, ni sommeil) : on ne demarre pas non plus
    for p in [&node, &serveur, &ollama_bin, &python_demon, &script_demon] {
        if !p.exists() {
            return Err(ErreurDemarrage::ProgrammeAbsent(p.display().to_string()));
        }
    }
    arreter_anciens(d);
    // le trousseau de la maison, AVANT le cockpit et avec SON environnement (le cockpit le trouve deja pret quand il en a besoin)
    let trousseau = match securite {
        Some(s) => crate::trousseau::preparer(d, s, &environnement(d, table, &[])),
        None => crate::trousseau::EtatTrousseau::non_prepare("aucun outil security fourni"),
    };
    let ecoute = tenir_port(port_prefere, PORT_DEPART, &[]).ok_or(ErreurDemarrage::PasDePort)?; // (0.1.3) tenu par l'appli pour toute sa vie
    let jeton = fichier_du_jeton(d).map_err(|e| ErreurDemarrage::Lancement(format!("le fichier du jeton : {e}")))?; // (0.1.3) le jeton par un fd, jamais par l'environnement
    let port = ecoute.port;
    let po = port_libre(None, 11500, &[port]).ok_or(ErreurDemarrage::PasDePort)?;
    // `ollama serve` veut « hote:port » ; le cockpit et ses enfants Python (config.py, daemon.py, engine.py :
    // f"{OLLAMA_HOST}/api/...") veulent une ADRESSE avec son schema. Deux formes pour deux lecteurs.
    let ollama = Superviseur::demarrer(Config {
        programme: ollama_bin,
        args: vec!["serve".into()],
        env: environnement(d, table, &[("OLLAMA_HOST", format!("127.0.0.1:{po}"))]),
        max_relances: 5,
        fenetre: Duration::from_secs(60),
        delai_relance: Duration::from_millis(500),
        gardes: GardesProc::default(),
        cwd: Some(d.maison()),
        journal: Some(d.journaux().join("ollama.log")),
        isole: true,
        pid_fichier: Some(d.pid().join("ollama.pid")),
        herite: vec![],
    })
    .map_err(|e| ErreurDemarrage::Lancement(e.to_string()))?;
    let (ollama, port_ollama) = (Some(ollama), Some(po));
    let adresse = adresse_ollama_client(po);
    let mut extra = vec![("COCKPIT_PORT", port.to_string()), ("OLLAMA_HOST", adresse.clone()), ("OLLAMA_URL", adresse), ("JARVIS_PROFIL", profil)];
    if video_eteinte(d) {
        extra.push(("JARVIS_ATELIER_VIDEO", "0".to_string()));
    }
    // (tour 8) la maison n'a pas de trousseau par defaut sur le vrai macOS : le cockpit recoit le CHEMIN du sien, quand il est pret,
    // et le donne a chaque commande `security` (plateforme.js). Pas pret : rien, et le cockpit refuse au lieu d'ouvrir une fenetre.
    if trousseau.pret {
        extra.push(("JARVIS_TROUSSEAU", crate::trousseau::chemin_du_trousseau(d).to_string_lossy().to_string()));
    }
    let demon = Superviseur::demarrer(Config {
        programme: python_demon,
        args: vec!["daemon.py".into()],
        env: environnement(d, table, &extra),
        max_relances: 5,
        fenetre: Duration::from_secs(60),
        delai_relance: Duration::from_secs(2),
        gardes: GardesProc::default(),
        cwd: Some(d.anamnese()),
        journal: Some(d.journaux().join("demon.log")),
        isole: true,
        pid_fichier: Some(d.pid().join("demon.pid")),
        herite: vec![],
    })
    .map_err(|e| ErreurDemarrage::Lancement(e.to_string()))?;
    let cockpit = Superviseur::demarrer(Config {
        programme: node,
        args: vec!["server.js".into()],
        // (page « Façonner mon IA ») le cockpit SEUL recoit le dossier de la personne ; le demon, Ollama et le trousseau, jamais.
        // (0.1.3) puis les sockets tenues par l'appli et le NUMERO du fichier du jeton (jamais le jeton)
        env: avec_le_jeton(avec_les_sockets(environnement_du_cockpit(d, table, &extra, &crate::home_utilisateur()), &ecoute), &jeton),
        max_relances: 5,
        fenetre: Duration::from_secs(60),
        delai_relance: Duration::from_millis(500),
        gardes: GardesProc::default(),
        cwd: Some(d.cockpit()),
        journal: Some(d.journaux().join("cockpit.log")),
        isole: true,
        pid_fichier: Some(d.pid().join("cockpit.pid")),
        herite: ecoute.sockets().into_iter().map(crate::processus::Herite::Socket).chain([crate::processus::Herite::Fichier(jeton.clone())]).collect(), // (0.1.3) les sockets de l'appli (le port n'est jamais libre) et le fichier du jeton
    })
    .map_err(|e| ErreurDemarrage::Lancement(e.to_string()))?;
    match attendre_preuve(port, jeton_de_l_appli(), delai) { // (0.1.3) la preuve du cockpit (HMAC d'un nonce par le jeton), pas un simple code < 500
        Some(code_http) => Ok(Lance { cockpit, ollama, demon: Some(demon), port, port_ollama, code_http, trousseau }),
        None => {
            let fin = std::fs::read_to_string(d.journaux().join("cockpit.log")).unwrap_or_default();
            let fin: String = fin.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
            cockpit.arreter();
            demon.arreter();
            if let Some(o) = &ollama {
                o.arreter();
            }
            Err(ErreurDemarrage::NeRepondPas { port, journal: fin })
        }
    }
}

/// La ligne de commande d'un processus, lue par le noyau (sysctl KERN_PROCARGS2) : ni `ps` (qui ne s'execute meme pas dans un
/// bac), ni motif de nom. `None` si le processus n'existe pas ou n'est pas lisible : on ne touche alors a rien.
/// Le noyau refuse la lecture une fois sur cinquante environ (mesure : 37 refus sur 2000 lectures d'un processus stable) :
/// on reessaie quelques fois tant que le processus existe.
pub fn ligne_de_commande(pid: i32) -> Option<String> {
    arguments_du_processus(pid).map(|(chemin, mots)| std::iter::once(chemin).chain(mots).collect::<Vec<_>>().join(" "))
}

/// Le chemin de l'EXECUTABLE (tel qu'il a ete lance) et ses arguments.
#[cfg(unix)] pub fn arguments_du_processus(pid: i32) -> Option<(String, Vec<String>)> {
    for _ in 0..8 {
        if let Some(l) = lire_arguments(pid) {
            return Some(l);
        }
        if unsafe { libc::kill(pid, 0) } != 0 {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

#[cfg(unix)] fn lire_arguments(pid: i32) -> Option<(String, Vec<String>)> {
    const KERN_PROCARGS2: libc::c_int = 49;
    let mut mib = [libc::CTL_KERN, KERN_PROCARGS2, pid];
    let mut taille: libc::size_t = 0;
    let rien = std::ptr::null_mut();
    unsafe {
        if libc::sysctl(mib.as_mut_ptr(), 3, rien, &mut taille, rien, 0) != 0 || taille < 8 {
            return None;
        }
    }
    let mut buf = vec![0u8; taille];
    unsafe {
        if libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr() as *mut libc::c_void, &mut taille, rien, 0) != 0 {
            return None;
        }
    }
    buf.truncate(taille);
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?).max(0) as usize;
    let reste = &buf[4..];
    let fin_chemin = reste.iter().position(|&b| b == 0)?;
    let chemin = String::from_utf8_lossy(&reste[..fin_chemin]).to_string();
    let mut i = fin_chemin;
    while i < reste.len() && reste[i] == 0 {
        i += 1;
    }
    let mut mots = vec![];
    let mut debut = i;
    let mut n = 0;
    while n < argc && debut < reste.len() {
        let fin = reste[debut..].iter().position(|&b| b == 0).map(|p| debut + p).unwrap_or(reste.len());
        mots.push(String::from_utf8_lossy(&reste[debut..fin]).to_string());
        debut = fin + 1;
        n += 1;
    }
    Some((chemin, mots))
}

/// Garde 4 : arrete par PID un cockpit ou un Ollama laisse par une session precedente (arret brutal de l'appli), SEULEMENT si
/// l'EXECUTABLE du PID est un de nos programmes (`<dossier Fitra>/programmes/...`). Un PID reutilise par un autre programme, ou un
/// processus d'un dossier voisin au nom qui commence pareil (`Fitra-ancien`), n'est jamais touche.
#[cfg(unix)] pub fn arreter_anciens(d: &Dossiers) -> Vec<i32> {
    let mut arretes = vec![];
    for nom in ["cockpit", "ollama", "demon"] {
        let f = d.pid().join(format!("{nom}.pid"));
        if let Ok(t) = std::fs::read_to_string(&f) {
            if let Ok(pid) = t.trim().parse::<i32>() {
                let nos_programmes = format!("{}/programmes/", d.support.to_string_lossy());
                // le demon tourne par le python de SON venv (dans la maison), pas par celui de programmes/
                let notre_venv = format!("{}/", demon_de_la_memoire(d).0.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default());
                let est_a_nous = arguments_du_processus(pid).map(|(chemin, _)| chemin.starts_with(&nos_programmes) || chemin.starts_with(&notre_venv)).unwrap_or(false);
                if est_a_nous {
                    unsafe {
                        libc::kill(pid, libc::SIGTERM);
                    }
                    let debut = Instant::now();
                    while debut.elapsed() < Duration::from_secs(3) && unsafe { libc::kill(pid, 0) } == 0 {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    if unsafe { libc::kill(pid, 0) } == 0 {
                        unsafe {
                            libc::kill(pid, libc::SIGKILL);
                        }
                    }
                    unsafe {
                        libc::kill(-pid, libc::SIGTERM);
                    }
                    arretes.push(pid);
                }
            }
        }
        let _ = std::fs::remove_file(&f);
    }
    arretes
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::process::Command;

    fn vivant(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// Les tests qui lancent un VRAI faux cockpit choisissent un port libre : deux a la fois prendraient le meme. Un a la fois.
    static UN_COCKPIT_A_LA_FOIS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn un_port_refuse_n_est_jamais_rendu_meme_libre_et_temoin() {
        // « tout est libre » : seuls les ports refuses doivent etre ecartes
        let tout_libre = |_: u16| true;
        assert_eq!(port_libre_selon(None, 4317, &[], &tout_libre), Some(4318));
        assert_eq!(port_libre_selon(Some(4399), 4399, &[], &tout_libre), Some(4400), "le port prefere refuse est ecarte");
        assert_eq!(port_libre_selon(Some(11434), 11434, &[], &tout_libre), Some(11435));
        assert_eq!(port_libre_selon(None, 4871, &[], &tout_libre), Some(4871), "temoin : un port permis et libre est rendu");
        // et avec la vraie mesure
        let p = port_libre(None, 4317, &[]).unwrap();
        assert!(!PORTS_REFUSES.contains(&p), "{p}");
    }

    #[test]
    fn un_port_occupe_est_saute_et_le_prefere_libre_est_rendu() {
        let occupe = TcpListener::bind("127.0.0.1:0").unwrap();
        let po = occupe.local_addr().unwrap().port();
        let p = port_libre(Some(po), po, &[]).unwrap();
        assert_ne!(p, po, "le port prefere est pris : un autre est choisi");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let libre = l.local_addr().unwrap().port();
        drop(l);
        assert_eq!(port_libre(Some(libre), PORT_DEPART, &[]), Some(libre), "temoin : le prefere libre est garde");
        assert_ne!(port_libre(None, libre, &[libre]), Some(libre), "un port exclu n'est pas rendu");
    }

    #[test]
    fn le_dictionnaire_absent_vide_ou_sans_nom_ferme_la_porte_et_temoin() {
        let d = tempfile::tempdir().unwrap();
        assert!(!dictionnaire_present(d.path()), "rien du tout");
        std::fs::write(d.path().join("filtre-identite.json"), r#"{"paires":[["a","b"]],"renommer":[]}"#).unwrap();
        std::fs::write(d.path().join("nom.json"), "{}").unwrap();
        assert!(!dictionnaire_present(d.path()), "renommer vide : la naissance n'a pas ecrit son dictionnaire");
        std::fs::write(d.path().join("filtre-identite.json"), "pas du json").unwrap();
        assert!(!dictionnaire_present(d.path()), "illisible");
        std::fs::write(d.path().join("filtre-identite.json"), r#"{"paires":[],"renommer":[["Origine","Lumen"]]}"#).unwrap();
        assert!(dictionnaire_present(d.path()), "temoin : un dictionnaire ecrit par la naissance passe");
    }

    #[test]
    fn le_cockpit_ne_demarre_pas_sans_dictionnaire() {
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(s.path());
        std::fs::write(d.marqueur(), crate::espace::CONTENU_MARQUEUR).unwrap();
        crate::installation::tests::accepter_pour_essai(&d, s.path());
        std::fs::create_dir_all(d.cockpit()).unwrap();
        std::fs::write(d.cockpit().join("server.js"), "console.log('ne doit pas tourner')").unwrap();
        let t = crate::sources::tests::table();
        let r = demarrer(&d, &t, None, Duration::from_millis(300), None);
        assert!(matches!(r, Err(ErreurDemarrage::DictionnaireAbsent)), "{:?}", r.err());
        assert!(!d.journaux().join("cockpit.log").exists(), "aucun processus n'a ete lance");
    }

    #[test]
    fn l_environnement_est_minimal_et_pointe_la_maison_virtuelle() {
        let d = Dossiers::nouveau(Path::new("/tmp/Fitra"));
        let e = environnement(&d, &crate::sources::tests::table(), &[("COCKPIT_PORT", "4871".into())]);
        let get = |k: &str| e.iter().find(|(c, _)| c == k).map(|(_, v)| v.clone());
        assert_eq!(get("HOME").unwrap(), "/tmp/Fitra/maison");
        assert!(get("PATH").unwrap().starts_with("/tmp/Fitra/programmes/node/bin:"));
        assert_eq!(get("COCKPIT_PORT").unwrap(), "4871");
        assert!(get("JARVIS_DIR").is_none() && get("ANAMNESE_DIR").is_none());
    }

    /// Un `perl -e 'sleep 600'` (un seul processus, son argument reste dans sa ligne de commande) lance en fond par un shell qui s'en va : il est orphelin (aucun zombie chez nous), comme apres un arret brutal.
    pub(crate) fn orphelin(argument: &str) -> i32 {
        let o = Command::new("/bin/sh").args(["-c", &format!("/usr/bin/perl -e 'sleep 600' '{argument}' >/dev/null 2>&1 & echo $!")]).output().unwrap();
        let pid: i32 = String::from_utf8_lossy(&o.stdout).trim().parse().unwrap();
        attendre_perl(pid);
        pid
    }
    /// Un processus orphelin dont l'EXECUTABLE (tel qu'il est lance) est `exe` : un lien vers perl, pour pouvoir le ranger sous
    /// `<dossier Fitra>/programmes/...` ou sous un dossier voisin sans rien copier.
    pub(crate) fn orphelin_via(exe: &Path) -> i32 {
        if let Some(p) = exe.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        let _ = std::fs::remove_file(exe);
        std::os::unix::fs::symlink("/usr/bin/perl", exe).unwrap();
        let o = Command::new("/bin/sh").args(["-c", &format!("'{}' -e 'sleep 600' >/dev/null 2>&1 & echo $!", exe.display())]).output().unwrap();
        let pid: i32 = String::from_utf8_lossy(&o.stdout).trim().parse().unwrap();
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(5) && arguments_du_processus(pid).map(|(c, _)| c != exe.to_string_lossy()).unwrap_or(true) {
            std::thread::sleep(Duration::from_millis(20));
        }
        pid
    }

    /// Juste apres le fork, le noyau montre encore la ligne du shell (ou refuse de la lire) : on attend l'exec de perl.
    pub(crate) fn attendre_perl(pid: i32) {
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(5) && !ligne_de_commande(pid).map(|l| l.contains("perl")).unwrap_or(false) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn la_ligne_de_commande_est_lue_par_le_noyau() {
        let pid = orphelin("un-argument-reconnaissable");
        let l = ligne_de_commande(pid).expect("lisible");
        assert!(l.contains("perl") && l.contains("un-argument-reconnaissable"), "{l}");
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(ligne_de_commande(pid), None, "un processus disparu n'a pas de ligne");
        assert_eq!(ligne_de_commande(99_999_999), None);
    }

    #[test]
    fn un_ancien_processus_n_est_arrete_que_si_son_executable_est_un_de_nos_programmes_et_temoin() {
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(&s.path().join("Fitra"));
        std::fs::create_dir_all(d.pid()).unwrap();
        // un processus A NOUS (son executable est <dossier Fitra>/programmes/...), un ETRANGER, et un dossier VOISIN au nom qui
        // commence pareil (« Fitra-ancien ») : les deux derniers ne sont jamais touches
        let nous = orphelin_via(&d.support.join("programmes/node/bin/node"));
        let etranger = orphelin("autre-chose");
        let voisin = orphelin_via(&s.path().join("Fitra-ancien/programmes/node/bin/node"));
        std::fs::write(d.pid().join("cockpit.pid"), format!("{nous}\n")).unwrap();
        std::fs::write(d.pid().join("ollama.pid"), format!("{etranger}\n")).unwrap();
        let arretes = arreter_anciens(&d);
        assert_eq!(arretes, vec![nous]);
        assert!(!vivant(nous), "le notre est arrete");
        assert!(vivant(etranger), "un PID etranger (reutilise) n'est jamais touche");
        std::fs::write(d.pid().join("cockpit.pid"), format!("{voisin}\n")).unwrap();
        assert!(arreter_anciens(&d).is_empty());
        assert!(vivant(voisin), "un processus d'un dossier voisin au prefixe commun n'est jamais touche");
        assert!(!d.pid().join("cockpit.pid").exists() && !d.pid().join("ollama.pid").exists());
        unsafe {
            libc::kill(etranger, libc::SIGKILL);
            libc::kill(voisin, libc::SIGKILL);
        }
    }

    #[test]
    fn un_ancien_demon_de_la_memoire_est_arrete_par_son_python_de_venv_mais_un_venv_voisin_jamais() {
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(&s.path().join("Fitra"));
        std::fs::create_dir_all(d.pid()).unwrap();
        let nous = orphelin_via(&demon_de_la_memoire(&d).0);
        let voisin = orphelin_via(&s.path().join("Fitra-ancien/maison/Desktop/anamnese/.venv/bin/python"));
        std::fs::write(d.pid().join("demon.pid"), format!("{nous}\n")).unwrap();
        assert_eq!(arreter_anciens(&d), vec![nous]);
        assert!(!vivant(nous), "l'ancien demon est arrete");
        std::fs::write(d.pid().join("demon.pid"), format!("{voisin}\n")).unwrap();
        assert!(arreter_anciens(&d).is_empty());
        assert!(vivant(voisin), "le demon d'un dossier voisin n'est jamais touche");
        unsafe {
            libc::kill(voisin, libc::SIGKILL);
        }
    }

    #[test]
    fn demarrer_lance_le_demon_de_la_memoire_avec_l_environnement_du_cockpit_et_l_arrete_avec_lui() {
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(&s.path().join("Fitra"));
        let l = demarrer(&d, &crate::sources::tests::table(), None, Duration::from_secs(10), None).unwrap();
        let pid = l.demon.as_ref().expect("le demon").pid().unwrap() as i32;
        assert_eq!(std::fs::read_to_string(d.pid().join("demon.pid")).unwrap().trim(), pid.to_string());
        let f = d.maison().join("env-demon.txt");
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(5) && !std::fs::read_to_string(&f).map(|t| t.contains("JARVIS_PROFIL=")).unwrap_or(false) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let env = std::fs::read_to_string(&f).unwrap();
        for attendu in [format!("HOME={}", d.maison().display()), format!("COCKPIT_PORT={}", l.port), "OLLAMA_HOST=http://127.0.0.1:".into(), "JARVIS_PROFIL=cousin".into(), "JARVIS_ATELIER_VIDEO=0".into()] {
            assert!(env.lines().any(|x| x.starts_with(&attendu)), "{attendu} manque au demon : {env}");
        }
        let cockpit = std::fs::read_to_string(d.maison().join("env.txt")).unwrap();
        assert!(cockpit.lines().any(|x| x == "JARVIS_ATELIER_VIDEO=0"), "sans son venv, l'atelier video est eteint au cockpit : {cockpit}");
        l.arreter();
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(5) && vivant(pid) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!vivant(pid), "le demon s'arrete avec le cockpit");
    }

    // (page « Façonner mon IA ») le vrai dossier personnel, au cockpit SEUL : canonique, a l'utilisateur courant, jamais la maison
    #[cfg(unix)]
    #[test]
    fn le_home_de_la_personne_est_canonique_et_a_l_utilisateur_courant_et_temoins() {
        let s = tempfile::tempdir().unwrap();
        let vrai = std::fs::canonicalize(s.path()).unwrap().join("personne");
        std::fs::create_dir_all(&vrai).unwrap();
        let lien = s.path().join("lien-vers-personne");
        std::os::unix::fs::symlink(&vrai, &lien).unwrap();
        let maison = vrai.join("Library/Application Support/Fitra/maison");
        std::fs::create_dir_all(&maison).unwrap();
        assert_eq!(home_personne(&vrai, &maison), Some(vrai.to_string_lossy().to_string()), "temoin : son propre dossier passe");
        assert_eq!(home_personne(&lien, &maison), Some(vrai.to_string_lossy().to_string()), "un lien est rendu sous sa forme canonique");
        assert_eq!(home_personne(Path::new("/usr"), &maison), None, "un dossier d'un autre proprietaire (root) est refuse");
        assert_eq!(home_personne(Path::new("/"), &maison), None, "la racine n'est le dossier de personne");
        assert_eq!(home_personne(Path::new("relatif/x"), &maison), None, "un chemin relatif est refuse");
        assert_eq!(home_personne(&vrai.join("absent"), &maison), None, "un dossier absent est refuse");
        assert_eq!(home_personne(&maison, &maison), None, "la maison n'est jamais le dossier de la personne");
        let f = vrai.join("un-fichier");
        std::fs::write(&f, "x").unwrap();
        assert_eq!(home_personne(&f, &maison), None, "un fichier n'est pas un dossier personnel");
    }

    #[cfg(unix)]
    #[test]
    fn l_environnement_du_cockpit_porte_le_home_de_la_personne_et_celui_des_autres_jamais() {
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(&s.path().join("Fitra"));
        let t = crate::sources::tests::table();
        let perso = std::fs::canonicalize(s.path()).unwrap();
        let e = environnement_du_cockpit(&d, &t, &[("COCKPIT_PORT", "4900".to_string())], &perso);
        let get = |k: &str| e.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone());
        assert_eq!(get("JARVIS_HOME_PERSONNE"), Some(perso.to_string_lossy().to_string()));
        assert_eq!(get("HOME").unwrap(), d.maison().to_string_lossy(), "le cockpit garde la maison pour HOME");
        assert_eq!(get("COCKPIT_PORT").as_deref(), Some("4900"));
        let sans = environnement_du_cockpit(&d, &t, &[], Path::new("/usr"));
        assert!(!sans.iter().any(|(k, _)| k == "JARVIS_HOME_PERSONNE"), "temoin : un dossier refuse n'est pas transmis : {sans:?}");
        assert!(!environnement(&d, &t, &[]).iter().any(|(k, _)| k == "JARVIS_HOME_PERSONNE"), "l'environnement commun (demon, ollama, trousseau) ne le porte jamais");
    }

    #[cfg(unix)]
    #[test]
    fn demarrer_donne_le_home_de_la_personne_au_cockpit_et_ni_au_demon_ni_a_ollama() {
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(&s.path().join("Fitra"));
        let l = demarrer(&d, &crate::sources::tests::table(), None, Duration::from_secs(10), None).unwrap();
        let attendre = |f: &Path| {
            let debut = Instant::now();
            while debut.elapsed() < Duration::from_secs(5) && !std::fs::read_to_string(f).map(|t| t.contains("PATH=")).unwrap_or(false) {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::fs::read_to_string(f).unwrap_or_default()
        };
        let attendu = home_personne(&crate::home_utilisateur(), &d.maison()).expect("le HOME du test est celui de l'utilisateur courant");
        let cockpit = attendre(&d.maison().join("env.txt"));
        assert!(cockpit.lines().any(|x| x == format!("JARVIS_HOME_PERSONNE={attendu}")), "le cockpit le recoit : {cockpit}");
        for f in ["env-demon.txt", "env-ollama.txt"] {
            let e = attendre(&d.maison().join(f));
            assert!(!e.is_empty() && !e.contains("JARVIS_HOME_PERSONNE"), "{f} ne le recoit jamais : {e}");
        }
        l.arreter();
    }

    #[test]
    fn sans_le_demon_de_la_memoire_rien_ne_demarre() {
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(&s.path().join("Fitra"));
        let (python, script) = demon_de_la_memoire(&d);
        std::fs::remove_file(&script).unwrap();
        assert_eq!(demarrer(&d, &crate::sources::tests::table(), None, Duration::from_secs(2), None).err(), Some(ErreurDemarrage::ProgrammeAbsent(script.display().to_string())));
        std::fs::write(&script, "# factice\n").unwrap();
        std::fs::remove_file(&python).unwrap();
        assert_eq!(demarrer(&d, &crate::sources::tests::table(), None, Duration::from_secs(2), None).err(), Some(ErreurDemarrage::ProgrammeAbsent(python.display().to_string())));
    }

    #[test]
    fn la_video_n_est_eteinte_que_tant_que_son_venv_manque() {
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(&s.path().join("Fitra"));
        assert!(video_eteinte(&d), "la v0.1.0 n'a pas le venv de la video");
        executable(&d.anamnese().join("jarvis/.venv-video/bin/python"), "#!/bin/sh\n");
        assert!(!video_eteinte(&d), "une mise a jour qui l'apporte la rallume");
    }

    #[test]
    fn attendre_http_accepte_une_redirection_et_refuse_une_erreur_serveur() {
        let repondre = |ligne: &'static str| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for f in l.incoming() {
                    if let Ok(mut s) = f {
                        let mut tampon = [0u8; 512];
                        let _ = s.read(&mut tampon);
                        let _ = s.write_all(format!("{ligne}\r\nContent-Length: 0\r\n\r\n").as_bytes());
                    }
                }
            });
            port
        };
        assert_eq!(attendre_http(repondre("HTTP/1.1 302 Found"), Duration::from_secs(2)), Some(302));
        assert_eq!(attendre_http(repondre("HTTP/1.1 503 Service Unavailable"), Duration::from_millis(500)), None, "une erreur serveur n'est pas « pret »");
        assert_eq!(attendre_http(1, Duration::from_millis(300)), None, "personne n'ecoute");
    }

    fn executable(chemin: &Path, texte: &str) {
        std::fs::create_dir_all(chemin.parent().unwrap()).unwrap();
        std::fs::write(chemin, texte).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(chemin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Une installation factice COMPLETE (de quoi passer toutes les gardes du demarrage) : un « node » qui ignore server.js, note son
    /// environnement et sert HTTP sur COCKPIT_PORT ; un « ollama » qui note le sien et dort ; un dictionnaire, un nom, un profil
    /// `cousin` connu du code, et l'acceptation du premier lancement.
    pub(crate) fn installation_factice(racine: &Path) -> Dossiers {
        let d = Dossiers::nouveau(racine);
        let reel = ["/usr/local/bin/python3", "/usr/bin/python3"].iter().find(|p| Path::new(p).exists()).copied().unwrap();
        executable(&racine.join("programmes/node/bin/node"), &format!("#!/bin/sh\nenv > \"$HOME/env.txt\"\nexec {reel} \"$HOME/../faux-cockpit.py\"\n"));
        std::fs::write(racine.join("faux-cockpit.py"), crate::cockpit::tests_jeton::FAUX_COCKPIT_PY).unwrap(); // (0.1.3) il ecoute sur la socket heritee et repond a la preuve
        executable(&racine.join("programmes/ollama/ollama"), "#!/bin/sh\nenv > \"$HOME/env-ollama.txt\"\nexec /bin/sleep 600\n");
        // le demon de la memoire : un « python » de venv qui note son environnement et dort ; daemon.py factice
        executable(&d.anamnese().join(".venv/bin/python"), "#!/bin/sh\nenv > \"$HOME/env-demon.txt\"\nexec /bin/sleep 600\n");
        std::fs::write(d.anamnese().join("daemon.py"), "# factice\n").unwrap_or_else(|_| {
            std::fs::create_dir_all(d.anamnese()).unwrap();
            std::fs::write(d.anamnese().join("daemon.py"), "# factice\n").unwrap()
        });
        std::fs::create_dir_all(d.cockpit()).unwrap();
        std::fs::write(d.cockpit().join("server.js"), "// factice").unwrap();
        std::fs::create_dir_all(d.jarvis()).unwrap();
        std::fs::write(d.jarvis().join("filtre-identite.json"), r#"{"renommer":[["Origine","Lumen"]]}"#).unwrap();
        std::fs::write(d.jarvis().join("nom.json"), "{}").unwrap();
        std::fs::write(d.jarvis().join("profil-modules.json"), r#"{"profil": "cousin"}"#).unwrap();
        std::fs::create_dir_all(d.anamnese().join("plateforme")).unwrap();
        std::fs::write(d.anamnese().join("plateforme/profils.json"), r#"{"profils":{"complet":{},"cousin":{}}}"#).unwrap();
        // le dossier est a nous (marque) et les deux gestes du premier lancement ont ete faits
        std::fs::write(d.marqueur(), crate::espace::CONTENU_MARQUEUR).unwrap();
        crate::installation::tests::accepter_pour_essai(&d, racine);
        d
    }

    #[test]
    fn demarrer_prepare_le_trousseau_avant_de_lancer_le_cockpit_avec_son_environnement_et_le_dit() {
        use crate::trousseau::tests::{ecrire_avec_le_chemin, ecrire_comme_le_cockpit, Cadre};
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let c = Cadre::new();
        let d = installation_factice(&c.d.support);
        let reel = ["/usr/local/bin/python3", "/usr/bin/python3"].iter().find(|p| Path::new(p).exists()).copied().unwrap();
        // un « node » qui note son demarrage dans le journal d'ordre commun, a cote des appels a security
        executable(&d.programme(&crate::sources::tests::table(), "node").join("bin/node"), &format!("#!/bin/sh\nREEL=\"${{HOME%/Library/Application Support/Fitra/maison}}\"\necho \"[maison] node demarre\" >> \"$REEL/Library/.faux-securite-reel/ordre.log\"\nenv > \"$HOME/env.txt\"\nexec {reel} \"$HOME/../faux-cockpit.py\"\n"));
        let t = crate::sources::tests::table();
        std::env::set_var("FITRA_SECRET_ESSAI", "ne-doit-pas-passer");
        let l = demarrer(&d, &t, None, Duration::from_secs(10), Some(&c.s())).unwrap();
        std::env::remove_var("FITRA_SECRET_ESSAI");
        assert!(l.trousseau.pret && l.trousseau.cree, "{:?}", l.trousseau);
        let ordre = c.ordre().join("\n");
        let (i_deverrouille, i_node) = (ordre.find("[maison] -i unlock-keychain").expect(&ordre), ordre.find("[maison] node demarre").expect(&ordre));
        assert!(i_deverrouille < i_node, "le trousseau est deverrouille AVANT le cockpit : {ordre}");
        // l'environnement du trousseau de la maison : celui du cockpit, ni plus ni moins (aucune variable de l'appli)
        let vu = std::fs::read_to_string(c.etat_maison().join("env.last")).unwrap();
        for k in ["HOME", "PATH", "LANG", "TMPDIR", "OLLAMA_MODELS", "PYTHONDONTWRITEBYTECODE"] {
            assert!(vu.split(' ').any(|x| x == k), "{k} manque a security : {vu}");
        }
        assert!(!vu.contains("FITRA_SECRET_ESSAI"), "security de la maison n'herite d'aucune variable de l'appli : {vu}");
        // le cockpit recoit le CHEMIN du trousseau (la maison n'a pas de trousseau par defaut) : une cle se range PAR LE CHEMIN, et sans
        // chemin (le cockpit d'aujourd'hui) elle echoue (tour 8)
        let env_cockpit = std::fs::read_to_string(d.maison().join("env.txt")).unwrap();
        let attendu = format!("JARVIS_TROUSSEAU={}", crate::trousseau::chemin_du_trousseau(&d).display());
        assert!(env_cockpit.lines().any(|x| x == attendu), "{attendu} manque au cockpit : {env_cockpit}");
        assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton-factice"));
        assert!(!ecrire_comme_le_cockpit(&c, "fitra-openrouter", "cle", "cle-factice"), "sans chemin : echoue");
        l.arreter();
    }

    #[test]
    fn un_trousseau_qui_echoue_ne_bloque_pas_le_cockpit_mais_l_etat_dit_qu_il_n_est_pas_pret() {
        use crate::trousseau::tests::Cadre;
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let c = Cadre::new();
        c.echec(false, "create-keychain");
        let d = installation_factice(&c.d.support);
        let l = demarrer(&d, &crate::sources::tests::table(), None, Duration::from_secs(10), Some(&c.s())).expect("le cockpit demarre quand meme");
        assert!(!l.trousseau.pret && l.trousseau.detail.starts_with("le trousseau n'est pas prêt"), "{:?}", l.trousseau);
        assert!(l.code_http < 500);
        // pas pret : le cockpit ne recoit PAS de chemin (il refusera au lieu de viser un trousseau qui n'existe pas : une fenetre)
        let env = std::fs::read_to_string(d.maison().join("env.txt")).unwrap();
        assert!(!env.contains("JARVIS_TROUSSEAU"), "{env}");
        l.arreter();
    }

    #[test]
    fn sans_outil_security_demarrer_ne_lance_aucun_security_et_dit_que_le_trousseau_n_est_pas_pret() {
        use crate::trousseau::tests::Cadre;
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let c = Cadre::new();
        let d = installation_factice(&c.d.support);
        let l = demarrer(&d, &crate::sources::tests::table(), None, Duration::from_secs(10), None).unwrap();
        assert!(!l.trousseau.pret && l.trousseau.detail.contains("pas prêt"), "{:?}", l.trousseau);
        assert!(!c.etat_reel().exists() && !c.etat_maison().exists(), "aucun security n'a ete lance");
        l.arreter();
    }

    #[test]
    fn demarrer_lance_le_cockpit_sur_un_port_libre_ecrit_son_pid_et_s_arrete_proprement() {
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(s.path());
        let t = crate::sources::tests::table();
        std::env::set_var("FITRA_SECRET_ESSAI", "ne-doit-pas-passer");
        let occupe = TcpListener::bind(("127.0.0.1", PORT_DEPART)).ok(); // si 4871 est pris, un autre port sera choisi : c'est le but
        let l = demarrer(&d, &t, None, Duration::from_secs(10), None).unwrap();
        std::env::remove_var("FITRA_SECRET_ESSAI");
        let env = std::fs::read_to_string(d.maison().join("env.txt")).unwrap();
        assert!(env.contains(&format!("HOME={}", d.maison().display())) && env.contains(&format!("COCKPIT_PORT={}", l.port)), "{env}");
        assert!(!env.contains("FITRA_SECRET_ESSAI"), "le cockpit n'herite d'aucune variable de l'appli : {env}");
        assert!(env.contains("JARVIS_PROFIL=cousin"), "le profil valide est impose au cockpit : {env}");
        // l'adresse d'Ollama : AVEC son schema pour le cockpit et le Python d'Anamnese, sans pour `ollama serve`
        let po = l.port_ollama.unwrap();
        assert!(env.contains(&format!("OLLAMA_HOST=http://127.0.0.1:{po}\n")) && env.contains(&format!("OLLAMA_URL=http://127.0.0.1:{po}\n")), "{env}");
        let attendu = Instant::now();
        while !d.maison().join("env-ollama.txt").exists() && attendu.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let env_o = std::fs::read_to_string(d.maison().join("env-ollama.txt")).unwrap();
        assert!(env_o.contains(&format!("OLLAMA_HOST=127.0.0.1:{po}\n")), "`ollama serve` recoit hote:port : {env_o}");
        assert!(!PORTS_REFUSES.contains(&l.port));
        if occupe.is_some() {
            assert_eq!(l.port, PORT_DEPART + 1, "4871 est occupe (par nous) : le suivant est pris");
        }
        assert!(l.code_http < 500);
        let pid = l.cockpit.pid().unwrap() as i32;
        assert_eq!(std::fs::read_to_string(d.pid().join("cockpit.pid")).unwrap().trim(), pid.to_string());
        assert!(vivant(pid));
        l.arreter();
        assert!(!vivant(pid), "le cockpit est arrete par son PID");
    }

    #[test]
    fn le_profil_est_controle_a_chaque_demarrage_et_temoin() {
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(s.path());
        let f = d.jarvis().join("profil-modules.json");
        assert_eq!(profil_valide(&d), Ok("cousin".to_string()), "temoin : un profil connu du code passe");
        std::fs::remove_file(&f).unwrap();
        assert!(profil_valide(&d).is_err(), "absent");
        std::fs::write(&f, "pas du json").unwrap();
        assert!(profil_valide(&d).is_err(), "abime");
        std::fs::write(&f, r#"{"modules":{}}"#).unwrap();
        assert!(profil_valide(&d).is_err(), "sans nom");
        std::fs::write(&f, r#"{"profil": "complet"}"#).unwrap();
        assert!(profil_valide(&d).unwrap_err().contains("née d'une copie"), "complet est le profil de l'IA d'origine");
        std::fs::write(&f, r#"{"profil": "cousin-mac"}"#).unwrap();
        assert!(profil_valide(&d).unwrap_err().contains("n'existe plus"), "renomme par une mise a jour du code");
        std::fs::write(&f, r#"{"profil": "cousin"}"#).unwrap();
        std::fs::write(d.anamnese().join("plateforme/profils.json"), "illisible").unwrap();
        assert!(profil_valide(&d).is_err(), "profils.json du code illisible : on ne devine pas");
    }

    #[test]
    fn le_cockpit_ne_demarre_pas_sans_les_deux_gestes_du_premier_lancement_et_temoin() {
        let _serie = UN_COCKPIT_A_LA_FOIS.lock().unwrap_or_else(|e| e.into_inner());
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(s.path());
        let t = crate::sources::tests::table();
        let f = d.support.join(crate::acceptation::FICHIER);
        let bon = std::fs::read_to_string(&f).unwrap();
        for (nom, contenu) in [("absente", None), ("ancienne charte", Some(bon.replace(&crate::acceptation::version_charte(), "provisoire-ancienne"))), ("sans 18 ans", Some(bon.replace("\"majeur\": true", "\"majeur\": false"))), ("sans engagement", Some(bon.replace("\"charte\": true", "\"charte\": false")))] {
            match contenu {
                None => std::fs::remove_file(&f).unwrap(),
                Some(c) => std::fs::write(&f, c).unwrap(),
            }
            let r = demarrer(&d, &t, None, Duration::from_millis(300), None);
            assert!(matches!(r, Err(ErreurDemarrage::AcceptationAbsente)), "{nom} : {:?}", r.err());
            assert!(!d.journaux().join("cockpit.log").exists(), "{nom} : aucun processus lance");
        }
        std::fs::write(&f, bon).unwrap();
        let l = demarrer(&d, &t, None, Duration::from_secs(10), None).expect("temoin : avec les deux gestes il demarre");
        l.arreter();
    }

    #[test]
    fn sans_le_binaire_d_ollama_le_cockpit_ne_demarre_pas() {
        let s = tempfile::tempdir().unwrap();
        let d = installation_factice(s.path());
        std::fs::remove_file(s.path().join("programmes/ollama/ollama")).unwrap();
        let r = demarrer(&d, &crate::sources::tests::table(), None, Duration::from_millis(300), None);
        assert!(matches!(r, Err(ErreurDemarrage::ProgrammeAbsent(_))), "{:?}", r.err());
        assert!(!d.journaux().join("cockpit.log").exists(), "aucun processus n'a ete lance (sinon il prendrait le 11434 d'un autre)");
    }
}

// ---------- Le jeton de la fenetre (0.1.3) ----------
//
// La boucle locale ne distingue pas les comptes du Mac : un AUTRE compte qui lisait une page du cockpit y prenait le jeton (la meta
// `cockpit-jeton`) et commandait l'IA de la personne. Desormais l'appli tire le jeton elle-meme, le donne au cockpit par un fichier anonyme herite (COCKPIT_JETON_FD :
// jamais par l'environnement, que les outils de l'IA, sous le meme compte, liraient ; le cockpit ne met alors plus la meta dans ses pages) et le pose SEULE dans sa fenetre, par un script d'initialisation limite a
// l'origine du cockpit. Sous Windows, le cockpit de WSL est lance par systemd avec SON jeton, en fichier ouvert (OpenFile=...:cockpit-jeton, lu par le cockpit dans son fd) :
// le code de windows/ le lit dans WSL, demande la PREUVE (preuve_avec_nonce, plus bas) avant d'ouvrir la fenetre, et lui donne
// script_du_jeton_pour(port, jeton, false) : 127.0.0.1 seul (hors macOS, le cockpit de l'appli ne renvoie pas vers localhost).

/// Le jeton du cockpit : 32 octets de `getentropy` (l'alea du noyau), en hexadecimal minuscule (64 caracteres). Tire au premier besoin
/// puis garde en memoire pour toute la vie de l'appli (jamais ecrit sur le disque) : une relance du cockpit, par son superviseur ou par
/// un nouveau `demarrer`, reprend le MEME, et la fenetre deja ouverte reste juste.
#[cfg(unix)]
static JETON_DE_L_APPLI: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[cfg(unix)]
pub fn jeton_de_l_appli() -> &'static str {
    JETON_DE_L_APPLI.get_or_init(|| {
        let mut o = [0u8; 32];
        // getentropy ne refuse que plus de 256 octets ou une adresse fausse : un refus ici est impossible, pas un cas a rattraper
        let r = unsafe { libc::getentropy(o.as_mut_ptr() as *mut libc::c_void, o.len()) };
        assert_eq!(r, 0, "getentropy a refuse 32 octets");
        o.iter().map(|b| format!("{b:02x}")).collect()
    })
}

/// Le jeton dans un fichier ANONYME : cree en 0600 (create_new) dans le dossier de Fitra, ecrit, rouvert en lecture seule, puis DELIE aussitot. Le cockpit
/// le lit a l'offset 0 (pread) et ferme sa copie ; l'appli garde la sienne : chaque relance du superviseur le relit.
#[cfg(unix)]
pub fn fichier_du_jeton(d: &Dossiers) -> std::io::Result<std::sync::Arc<std::fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut n = [0u8; 8];
    if unsafe { libc::getentropy(n.as_mut_ptr() as *mut libc::c_void, n.len()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let chemin = d.support.join(format!(".jeton-{}", n.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    let lecture = {
        let mut w = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&chemin)?;
        let r = (|| {
            w.write_all(jeton_de_l_appli().as_bytes())?;
            std::fs::File::open(&chemin)
        })();
        let _ = std::fs::remove_file(&chemin);
        r?
    };
    Ok(std::sync::Arc::new(lecture))
}

/// L'environnement du cockpit, plus COCKPIT_JETON_FD : le NUMERO du fichier du jeton (jamais le jeton).
#[cfg(unix)]
pub fn avec_le_jeton(mut e: Vec<(String, String)>, jeton: &std::sync::Arc<std::fs::File>) -> Vec<(String, String)> {
    use std::os::fd::AsRawFd;
    e.push(("COCKPIT_JETON_FD".to_string(), jeton.as_raw_fd().to_string()));
    e
}

/// [::1]:p libre aussi (garde 1) : le cockpit refuse de demarrer si un autre programme tient deja [::1] sur son port (la fenetre ouvre
/// http://localhost:<port>, qui peut aller a ::1, et y donnerait le jeton). Un IPv6 absent (autre erreur que « deja pris ») ne compte pas.
pub fn ipv6_libre(p: u16) -> bool {
    match TcpListener::bind(("::1", p)) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::AddrInUse,
    }
}

/// Le script d'initialisation de la fenetre du cockpit (Tauri 2 : il tourne a CHAQUE navigation du cadre principal, avant l'analyse du
/// document et avant tout script de la page). Il ne fait rien hors des deux origines du cockpit : http://127.0.0.1:<port> (l'adresse
/// ouverte) et http://localhost:<port> (ou le cockpit renvoie ses pages, pour Touch ID). Il pose `<meta name="cockpit-jeton">`, que les
/// lecteurs des pages (nav.js, badges.js, brancher*.js, jeton.js...) trouvent comme avant. `None` si le jeton n'est pas de l'hexadecimal.
#[cfg(unix)]
pub fn script_du_jeton(port: u16, jeton: &str) -> Option<String> {
    script_du_jeton_pour(port, jeton, true)
}

/// Le meme script, pour toute plateforme : `avec_localhost` faux, il ne vise que http://127.0.0.1:<port> (Windows : le cockpit de WSL, lance avec son
/// jeton, ne renvoie pas ses pages vers localhost, et le [::1] de Windows peut etre a un autre compte).
pub fn script_du_jeton_pour(port: u16, jeton: &str, avec_localhost: bool) -> Option<String> {
    if jeton.len() < 64 || !jeton.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    let origines = if avec_localhost { format!("[\"http://127.0.0.1:{port}\", \"http://localhost:{port}\"]") } else { format!("[\"http://127.0.0.1:{port}\"]") };
    Some(SCRIPT_DU_JETON.replace("__ORIGINES__", &origines).replace("__JETON__", jeton))
}

const SCRIPT_DU_JETON: &str = r#"(function () {
  var origines = __ORIGINES__;
  if (origines.indexOf(window.location.origin) === -1) return;
  var jeton = "__JETON__";
  // les LECTURES d'API et les flux SSE (un EventSource ne pose pas d'en-tete) : un cookie de cette origine seulement, que le cockpit vaut comme le jeton pour un GET
  document.cookie = "fitra-jeton=" + jeton + "; Path=/; SameSite=Strict";
  var poser = function () {
    var m = document.querySelector('meta[name="cockpit-jeton"]');
    if (!m) {
      m = document.createElement('meta');
      m.setAttribute('name', 'cockpit-jeton');
      (document.head || document.documentElement).appendChild(m);
    }
    m.setAttribute('content', jeton);
  };
  if (document.documentElement) { poser(); return; }
  var o = new MutationObserver(function () { if (document.documentElement) { o.disconnect(); poser(); } });
  o.observe(document, { childList: true });
})();"#;

// ---------- Les sockets de l'appli et la preuve du cockpit (0.1.3) ----------
//
// Le jeton vit autant que l'appli, et la fenetre le donne a quiconque tient l'origine http://localhost:<port>. Donc (a) l'appli TIENT elle-meme 127.0.0.1:<port>
// et [::1]:<port> pour toute la vie du cockpit (superviseur compris) et les passe au cockpit en descripteurs herites (COCKPIT_FDS) : ni une pause, ni une
// panne, ni une relance ne liberent le port ; et (b) avant d'ouvrir la fenetre ou de la rendre apres une pause, l'appli exige la PREUVE : le cockpit repond
// HMAC-SHA256(jeton, « fitra-preuve:<port>:<nonce> ») a un nonce neuf ; le jeton ne voyage jamais.

/// Les sockets d'ecoute du cockpit, tenues par l'appli. `v6` : None si la machine n'a pas d'IPv6.
#[cfg(unix)]
pub struct Ecoute {
    pub port: u16,
    pub v4: std::sync::Arc<TcpListener>,
    pub v6: Option<std::sync::Arc<TcpListener>>,
}
#[cfg(unix)]
impl Ecoute {
    pub fn sockets(&self) -> Vec<std::sync::Arc<TcpListener>> {
        let mut v = vec![self.v4.clone()];
        v.extend(self.v6.clone());
        v
    }
    /// COCKPIT_FDS : « <fd IPv4>,<fd IPv6> » (ou l'IPv4 seul), les numeros que l'enfant herite (processus::heriter).
    pub fn descripteurs(&self) -> String {
        use std::os::fd::AsRawFd;
        self.sockets().iter().map(|s| s.as_raw_fd().to_string()).collect::<Vec<_>>().join(",")
    }
}

/// Garde 1 bis : le port est PRIS (127.0.0.1 et [::1]) au lieu d'etre seulement trouve libre : aucune course entre le choix et le cockpit. Le prefere d'abord,
/// puis `depart`.. ; jamais un port refuse ou exclu ; un port dont [::1] est deja tenu par un autre est saute.
#[cfg(unix)]
pub fn tenir_port(prefere: Option<u16>, depart: u16, exclus: &[u16]) -> Option<Ecoute> {
    for p in prefere.into_iter().chain(depart..depart.saturating_add(200)) {
        if PORTS_REFUSES.contains(&p) || exclus.contains(&p) {
            continue;
        }
        let Ok(v4) = TcpListener::bind(("127.0.0.1", p)) else { continue };
        match TcpListener::bind(("::1", p)) {
            Ok(v6) => return Some(Ecoute { port: p, v4: std::sync::Arc::new(v4), v6: Some(std::sync::Arc::new(v6)) }),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(_) => return Some(Ecoute { port: p, v4: std::sync::Arc::new(v4), v6: None }),
        }
    }
    None
}

/// L'environnement du cockpit, plus COCKPIT_FDS (les numeros des sockets herites).
#[cfg(unix)]
pub fn avec_les_sockets(mut e: Vec<(String, String)>, ecoute: &Ecoute) -> Vec<(String, String)> {
    e.push(("COCKPIT_FDS".to_string(), ecoute.descripteurs()));
    e
}

/// HMAC-SHA256 (RFC 2104), par sha2 (deja une dependance).
pub fn hmac_sha256(cle: &[u8], message: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if cle.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(cle));
    } else {
        k[..cle.len()].copy_from_slice(cle);
    }
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let interne = Sha256::new().chain_update(ipad).chain_update(message).finalize();
    Sha256::new().chain_update(opad).chain_update(interne).finalize().into()
}

/// La preuve attendue du cockpit pour ce port et ce nonce (le meme calcul que preuveDuJeton de server.js, partie FERME jeton).
pub fn preuve_attendue(jeton: &str, port: u16, nonce: &str) -> String {
    hmac_sha256(jeton.as_bytes(), format!("fitra-preuve:{port}:{nonce}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// La preuve sous macOS : un nonce NEUF (16 octets de getentropy), puis preuve_avec_nonce.
#[cfg(unix)]
pub fn preuve_du_cockpit(port: u16, jeton: &str, attente: Duration) -> bool {
    let mut n = [0u8; 16];
    if unsafe { libc::getentropy(n.as_mut_ptr() as *mut libc::c_void, n.len()) } != 0 {
        return false;
    }
    let nonce: String = n.iter().map(|b| format!("{b:02x}")).collect();
    preuve_avec_nonce(port, jeton, &nonce, attente)
}

/// LE DEFI, pour toute plateforme (Windows : le code de windows/ l'appelle avant ouvrir_cockpit, avec un nonce NEUF de 32 a 128 hexadecimaux minuscules tire par
/// l'alea du systeme). Une requete ordinaire a 127.0.0.1:<port> (GET /theme.css, en-tete X-Fitra-Nonce) ; la reponse doit porter l'en-tete X-Fitra-Preuve =
/// HMAC-SHA256(jeton, « fitra-preuve:<port>:<nonce> ») en hexadecimal (server.js, partie FERME jeton : preuveDuJeton). Vrai seulement si c'est elle (comparee en
/// temps constant) ; un silence, une autre reponse ou une fausse preuve : faux. Le jeton n'est jamais envoye ; le port dans le message empeche le relais.
pub fn preuve_avec_nonce(port: u16, jeton: &str, nonce: &str, attente: Duration) -> bool {
    let Ok(adr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else { return false };
    let Ok(mut s) = TcpStream::connect_timeout(&adr, attente) else { return false };
    let _ = s.set_read_timeout(Some(attente));
    let _ = s.set_write_timeout(Some(attente));
    if s.write_all(format!("GET /theme.css HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nX-Fitra-Nonce: {nonce}\r\nConnection: close\r\n\r\n").as_bytes()).is_err() {
        return false;
    }
    let mut r = Vec::new();
    let _ = s.take(8192).read_to_end(&mut r);
    let t = String::from_utf8_lossy(&r);
    if !(t.starts_with("HTTP/1.1 200 ") || t.starts_with("HTTP/1.0 200 ")) {
        return false;
    }
    // l'en-tete X-Fitra-Preuve de la reponse (le nom sans casse ; seulement dans la tete, avant la ligne vide)
    let tete = t.split("\r\n\r\n").next().unwrap_or("");
    let Some(ligne) = tete.lines().find(|l| l.to_ascii_lowercase().starts_with("x-fitra-preuve:")) else { return false };
    let recue = ligne["x-fitra-preuve:".len()..].trim().to_string();
    let attendue = preuve_attendue(jeton, port, &nonce);
    recue.len() == attendue.len() && recue.bytes().zip(attendue.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

/// Attendre que le cockpit de ce port PROUVE qu'il a le jeton (a la place d'attendre_http : un squatteur repond aussi « 200 »). Some(200), ou None.
#[cfg(unix)]
pub fn attendre_preuve(port: u16, jeton: &str, delai: Duration) -> Option<u16> {
    let debut = Instant::now();
    while debut.elapsed() < delai {
        if preuve_du_cockpit(port, jeton, Duration::from_secs(3)) {
            return Some(200);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

#[cfg(all(test, unix))]
mod tests_jeton {
    use super::*;

    /// (0.1.3) Le faux cockpit des tests : il ecoute sur la socket heritee (COCKPIT_FDS) ou, sans elle, sur COCKPIT_PORT, et repond a la preuve comme server.js.
    pub(crate) const FAUX_COCKPIT_PY: &str = r#"import os, socket, hmac, hashlib, http.server
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        b = b'faux cockpit'
        self.send_response(200)
        n = self.headers.get('X-Fitra-Nonce')
        if n:
            self.send_header('X-Fitra-Preuve', hmac.new(JETON.encode(), ('fitra-preuve:%s:%s' % (os.environ['COCKPIT_PORT'], n)).encode(), hashlib.sha256).hexdigest())
        self.send_header('Content-Length', str(len(b))); self.end_headers(); self.wfile.write(b)
    def log_message(self, *a):
        pass
# le jeton : lu dans son fd (pread a l'offset 0, comme server.js), puis le fd ferme
fdj = int(os.environ['COCKPIT_JETON_FD'])
JETON = os.pread(fdj, 256, 0).decode().strip()
os.close(fdj)
fds = os.environ.get('COCKPIT_FDS')
if fds:
    s = http.server.HTTPServer(('127.0.0.1', 0), H, bind_and_activate=False)
    s.socket = socket.socket(fileno=int(fds.split(',')[0]))
else:
    s = http.server.HTTPServer(('127.0.0.1', int(os.environ['COCKPIT_PORT'])), H)
s.serve_forever()
"#;

    fn hexa(o: &[u8]) -> String {
        o.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn hmac_sha256_suit_la_rfc_4231() {
        assert_eq!(hexa(&hmac_sha256(&[0x0b; 20], b"Hi There")), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
        assert_eq!(hexa(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        assert_eq!(hexa(&hmac_sha256(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First")), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54", "une cle plus longue que le bloc");
    }

    /// La preuve de Rust est celle de server.js : le meme calcul, fait par node (crypto.createHmac, comme preuveDuJeton).
    #[test]
    fn la_preuve_de_l_appli_est_celle_du_cockpit_node() {
        let node = ["node", "/opt/homebrew/bin/node", "/usr/local/bin/node"].iter().find(|n| std::process::Command::new(n).arg("-v").output().map(|o| o.status.success()).unwrap_or(false)).expect("node");
        let (j, n) = (jeton_de_l_appli(), "0123456789abcdef0123456789abcdef");
        let o = std::process::Command::new(node).args(["-e", "process.stdout.write(require('crypto').createHmac('sha256', process.argv[1]).update(`fitra-preuve:${process.argv[2]}:${process.argv[3]}`).digest('hex'))", j, "4871", n]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), preuve_attendue(j, 4871, n));
        assert_ne!(preuve_attendue(j, 4872, n), preuve_attendue(j, 4871, n), "le port est dans la preuve");
    }

    #[test]
    fn tenir_port_prend_127_0_0_1_et_ipv6_et_personne_d_autre_ne_peut_s_y_asseoir() {
        let e = tenir_port(Some(5301), 5301, &[]).expect("un port"); // hors de 4871..5071, ou les tests de demarrer cherchent leur port en parallele
        assert!(e.v6.is_some(), "::1 tenu aussi");
        for adr in ["127.0.0.1", "::1"] {
            let r = TcpListener::bind((adr, e.port));
            assert_eq!(r.err().map(|x| x.kind()), Some(std::io::ErrorKind::AddrInUse), "{adr}:{} est tenu", e.port);
        }
        let d = e.descripteurs();
        assert_eq!(d.split(',').count(), 2, "{d}");
        // un [::1] deja tenu par un autre : ce port est saute ; un port refuse n'est jamais pris
        let autre = TcpListener::bind(("::1", 0)).unwrap(); // un port que tient un autre (sur ::1 seulement)
        let q = autre.local_addr().unwrap().port();
        let f = tenir_port(Some(q), q, &[]).unwrap();
        assert_ne!(f.port, q);
        drop(autre);
        assert!(tenir_port(Some(4317), 4317, &[]).map(|x| x.port != 4317).unwrap_or(true));
        let p = e.port;
        drop(e);
        assert!(TcpListener::bind(("127.0.0.1", p)).is_ok(), "temoin : rendu, il est libre");
    }

    /// Un faux serveur d'un seul coup : il lit la question et repond `reponse(nonce)`.
    fn repondre_une_fois(reponse: impl Fn(&str) -> String + Send + 'static) -> (u16, std::thread::JoinHandle<()>) {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut b = [0u8; 2048];
                let n = s.read(&mut b).unwrap_or(0);
                let q = String::from_utf8_lossy(&b[..n]).to_string();
                let nonce = q.lines().find_map(|l| l.strip_prefix("X-Fitra-Nonce: ")).unwrap_or("").trim().to_string();
                let _ = s.write_all(reponse(&nonce).as_bytes());
            }
        });
        (port, h)
    }

    #[test]
    fn la_preuve_n_est_vraie_que_pour_qui_a_le_jeton() {
        let j = jeton_de_l_appli().to_string();
        let corps = |p: &str| format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {p}\r\n\r\nsquat");
        // le vrai : il connait le jeton (le port est celui qu'il ecoute)
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let j2 = j.clone();
        let h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut b = [0u8; 2048];
                let n = s.read(&mut b).unwrap_or(0);
                let q = String::from_utf8_lossy(&b[..n]).to_string();
                let nonce = q.lines().find_map(|l| l.strip_prefix("X-Fitra-Nonce: ")).unwrap().trim().to_string();
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\n\r\nfaux cockpit", preuve_attendue(&j2, port, &nonce)).as_bytes());
            }
        });
        assert!(preuve_du_cockpit(port, &j, Duration::from_secs(2)), "le vrai cockpit prouve");
        h.join().unwrap();
        // les squatteurs : un 200 sans preuve, une preuve d'un autre jeton, une preuve relayee d'un autre port, un 401, et le silence
        let faux: Vec<Box<dyn Fn(&str) -> String + Send>> = vec![
            Box::new(|_| "HTTP/1.1 200 OK\r\n\r\n<html><head></head><body>squat</body></html>".into()),
            Box::new(move |n| corps(&preuve_attendue(&"b".repeat(64), 0, n))),
            Box::new(|_| "HTTP/1.1 401 Unauthorized\r\nX-Verrou: 1\r\n\r\n{}".into()),
            Box::new(move |n| format!("HTTP/1.1 200 OK\r\n\r\nX-Fitra-Preuve: {}", preuve_attendue(&"b".repeat(64), 0, n))),
        ];
        for f in faux {
            let (port, h) = repondre_une_fois(f);
            assert!(!preuve_du_cockpit(port, &j, Duration::from_secs(2)), "un squatteur ne prouve rien");
            h.join().unwrap();
        }
        let j3 = j.clone();
        let (port, h) = repondre_une_fois(move |n| format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\n\r\n", preuve_attendue(&j3, 4999, n)));
        assert!(!preuve_du_cockpit(port, &j, Duration::from_secs(2)), "une preuve relayee depuis un autre port ne vaut pas");
        h.join().unwrap();
        let muet = TcpListener::bind(("127.0.0.1", 0)).unwrap(); // une socket tenue, personne n'accepte : la pause
        let debut = Instant::now();
        assert!(!preuve_du_cockpit(muet.local_addr().unwrap().port(), &j, Duration::from_millis(500)));
        assert!(debut.elapsed() < Duration::from_secs(3), "le silence ne bloque pas");
    }

    /// demarrer exige la PREUVE, plus un simple code < 500 : un « cockpit » qui repond 200 a tout sans connaitre le jeton (un squatteur) est refuse.
    #[test]
    fn demarrer_refuse_un_cockpit_qui_repond_sans_prouver() {
        let s = tempfile::tempdir().unwrap();
        let d = tests::installation_factice(s.path());
        std::fs::write(s.path().join("faux-cockpit.py"), FAUX_COCKPIT_PY.replace("if n:", "if False:")).unwrap();
        assert!(std::fs::read_to_string(s.path().join("faux-cockpit.py")).unwrap().contains("if False:"));
        let r = demarrer(&d, &crate::sources::tests::table(), Some(4991), Duration::from_secs(3), None);
        assert!(matches!(r, Err(ErreurDemarrage::NeRepondPas { .. })), "un 200 sans preuve n'est pas notre cockpit : {:?}", r.as_ref().err());
    }

    /// I1 de bout en bout : le VRAI `demarrer` (faux cockpit qui ecoute sur la socket heritee et prouve). Pendant une PAUSE, personne ne peut prendre le port
    /// (127.0.0.1 ni ::1) et la preuve echoue (la fenetre ne revient pas) ; apres « Reprendre », le meme port, la meme socket, et la preuve revient.
    #[test]
    fn en_pause_le_port_reste_a_l_appli_et_la_reprise_doit_prouver() {
        let s = tempfile::tempdir().unwrap();
        let d = tests::installation_factice(s.path());
        let l = demarrer(&d, &crate::sources::tests::table(), Some(4981), Duration::from_secs(10), None).unwrap();
        let env = std::fs::read_to_string(d.maison().join("env.txt")).unwrap();
        assert!(env.lines().any(|x| x.starts_with("COCKPIT_FDS=") && x.contains(',')), "{env}");
        assert_eq!(l.code_http, 200, "demarrer a eu la preuve");
        let j = jeton_de_l_appli();
        assert!(preuve_du_cockpit(l.port, j, Duration::from_secs(2)));
        l.pause();
        for adr in ["127.0.0.1", "::1"] {
            assert_eq!(TcpListener::bind((adr, l.port)).err().map(|x| x.kind()), Some(std::io::ErrorKind::AddrInUse), "en pause, {adr}:{} reste a l'appli", l.port);
        }
        assert!(!preuve_du_cockpit(l.port, j, Duration::from_millis(500)), "en pause : pas de preuve, la fenetre reste a l'abri");
        l.reprendre();
        assert_eq!(attendre_preuve(l.port, j, Duration::from_secs(10)), Some(200), "la reprise prouve, sur le meme port");
        let p = l.port;
        l.arreter();
        drop(l);
        assert!(TcpListener::bind(("127.0.0.1", p)).is_ok(), "temoin : l'appli arretee, le port est rendu");
    }

    fn est_hexa_64(j: &str) -> bool {
        j.len() == 64 && j.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    #[test]
    fn le_jeton_fait_64_hexadecimaux_et_reste_le_meme_pour_la_vie_de_l_appli() {
        let a = jeton_de_l_appli();
        assert!(est_hexa_64(a), "{a}");
        let fils: Vec<String> = (0..8).map(|_| std::thread::spawn(|| jeton_de_l_appli().to_string())).map(|t| t.join().unwrap()).collect();
        assert!(fils.iter().all(|j| j == a), "le meme jeton depuis chaque fil : {fils:?}");
        assert_eq!(jeton_de_l_appli(), a, "stable");
        assert_ne!(a, &"0".repeat(64), "temoin : pas un jeton nul");
    }

    #[test]
    fn le_jeton_passe_par_un_fichier_anonyme_et_jamais_par_l_environnement() {
        use std::os::fd::AsRawFd;
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(s.path());
        let t = crate::sources::tests::table();
        let f = fichier_du_jeton(&d).unwrap();
        let mut lu = String::new();
        use std::io::Read as _;
        (&*f).read_to_string(&mut lu).unwrap();
        assert_eq!(lu, jeton_de_l_appli(), "le fichier porte le jeton");
        assert_eq!(std::fs::read_dir(s.path()).unwrap().count(), 0, "et il est delie : rien sur le disque");
        let e = avec_le_jeton(environnement_du_cockpit(&d, &t, &[("COCKPIT_PORT", "4871".into())], Path::new("/usr")), &f);
        assert!(e.iter().all(|(k, v)| k != "COCKPIT_JETON" && !v.contains(jeton_de_l_appli())), "le jeton n'est nulle part dans l'environnement : {e:?}");
        assert_eq!(e.iter().filter(|(k, _)| k == "COCKPIT_JETON_FD").map(|(_, v)| v.clone()).collect::<Vec<_>>(), vec![f.as_raw_fd().to_string()], "seulement son numero");
    }

    /// Le VRAI `demarrer` (installation factice : le « node » note son environnement) : le cockpit recoit COCKPIT_JETON, le meme que la
    /// fenetre ; le demon et Ollama, non ; un second demarrage (une relance) donne le meme. Port prefere a part (4955) : les autres tests
    /// qui lancent un faux cockpit partent de 4871 sous leur propre verrou.
    #[test]
    fn demarrer_donne_le_jeton_au_cockpit_seul_et_le_meme_a_la_relance() {
        let mut vus = vec![];
        for _ in 0..2 {
            let s = tempfile::tempdir().unwrap();
            let d = tests::installation_factice(s.path());
            let l = demarrer(&d, &crate::sources::tests::table(), Some(4955), Duration::from_secs(10), None).unwrap();
            let debut = Instant::now();
            while debut.elapsed() < Duration::from_secs(5) && !(d.maison().join("env-demon.txt").exists() && d.maison().join("env-ollama.txt").exists()) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let lire = |f: &str| std::fs::read_to_string(d.maison().join(f)).unwrap();
            let (cockpit, demon, ollama) = (lire("env.txt"), lire("env-demon.txt"), lire("env-ollama.txt"));
            l.arreter();
            // le cockpit recoit le NUMERO du fichier du jeton, jamais le jeton (son environnement initial, note par le faux « node ») ; il a pourtant prouve
            // (demarrer exige la preuve) : il a lu le bon jeton dans le fd
            assert!(!cockpit.contains(jeton_de_l_appli()) && !cockpit.lines().any(|x| x.starts_with("COCKPIT_JETON=")), "le jeton n'est pas dans l'environnement : {cockpit}");
            assert!(cockpit.lines().any(|x| x.strip_prefix("COCKPIT_JETON_FD=").map(|n| n.parse::<i32>().is_ok()).unwrap_or(false)), "{cockpit}");
            assert_eq!(l.code_http, 200, "la preuve : le faux cockpit a lu le jeton dans son fd");
            assert!(!demon.contains("COCKPIT_JETON") && !ollama.contains("COCKPIT_JETON"), "ni le demon ni Ollama : {demon}\n{ollama}");
            assert_eq!(std::fs::read_dir(s.path()).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with(".jeton-")).count(), 0, "aucun fichier du jeton laisse sur le disque");
            vus.push(jeton_de_l_appli().to_string());
        }
        assert_eq!(vus[0], vus[1], "une relance reprend le meme jeton");
    }

    #[test]
    fn un_port_dont_ipv6_est_pris_n_est_pas_libre() {
        let Ok(tenu) = TcpListener::bind(("::1", 0)) else { panic!("pas d'IPv6 sur cette machine : la garde n'y est pas mesurable") };
        let p = tenu.local_addr().unwrap().port();
        assert!(!ipv6_libre(p), "[::1]:{p} est tenu");
        drop(tenu);
        assert!(ipv6_libre(p), "temoin : rendu, il est libre");
    }

    #[test]
    fn le_script_pour_windows_ne_vise_que_127_0_0_1() {
        let j = jeton_de_l_appli();
        let w = script_du_jeton_pour(4871, j, false).unwrap();
        assert!(w.contains("var origines = [\"http://127.0.0.1:4871\"];") && !w.contains("localhost"), "{w}");
        assert_eq!(script_du_jeton_pour(4871, j, true), script_du_jeton(4871, j), "temoin : le Mac garde les deux origines");
        assert!(script_du_jeton_pour(4871, "abc", false).is_none());
    }

    #[test]
    fn le_script_refuse_un_jeton_qui_n_est_pas_de_l_hexadecimal() {
        assert!(script_du_jeton(4871, &"a".repeat(64)).is_some());
        for faux in ["", "abc", &"A".repeat(64), &format!("{}\"; alert(1); \"", "a".repeat(64)), &"g".repeat(64)] {
            assert!(script_du_jeton(4871, faux).is_none(), "{faux}");
        }
    }

    /// Le script JOUE par node dans un faux document : la meta n'est posee que sur les deux origines du cockpit (son port), jamais
    /// ailleurs ; et aussi quand le document n'a pas encore d'element racine (WebView2 : le script passe avant tout).
    #[test]
    fn le_script_ne_pose_la_meta_que_sur_l_origine_du_cockpit() {
        let jeton = jeton_de_l_appli();
        let script = script_du_jeton(4871, jeton).unwrap();
        let banc = r#"
const vm = require('node:vm');
const script = require('node:fs').readFileSync(process.argv[2], 'utf8');
const jouer = (origine, racine) => {
  const metas = [];
  let obs = null;
  const el = (tag) => ({ tag, attrs: {}, setAttribute(k, v) { this.attrs[k] = v; }, appendChild(c) { metas.push(c); } });
  const cookies = [];
  const document = { head: null, documentElement: racine ? el('html') : null,
    querySelector: (s) => metas.find((m) => s === 'meta[name="cockpit-jeton"]' && m.attrs.name === 'cockpit-jeton') || null,
    createElement: el, set cookie(v) { cookies.push(v); } };
  const ctx = { window: { location: { origin: origine } }, document, MutationObserver: function (f) { this.observe = () => { obs = f; }; this.disconnect = () => { obs = null; }; } };
  vm.runInNewContext(script, ctx);
  if (!racine && obs) { document.documentElement = el('html'); obs(); }
  return metas.map((m) => m.attrs.content || '').join(',') + (cookies.length ? ' | ' + cookies.join(' ; ') : '');
};
const r = {};
for (const [o, racine] of [['http://127.0.0.1:4871', true], ['http://localhost:4871', true], ['http://127.0.0.1:4871', false],
  ['http://localhost:4872', true], ['http://127.0.0.1:48710', true], ['https://localhost:4871', true], ['https://exemple.org', true], ['null', true], ['http://[::1]:4871', true]]) r[o + (racine ? '' : ' sans racine')] = jouer(o, racine);
process.stdout.write(JSON.stringify(r));
"#;
        let dir = tempfile::tempdir().unwrap();
        let (fb, fs_) = (dir.path().join("banc.js"), dir.path().join("script.js"));
        std::fs::write(&fb, banc).unwrap();
        std::fs::write(&fs_, &script).unwrap();
        let node = ["node", "/opt/homebrew/bin/node", "/usr/local/bin/node"].iter().find(|n| std::process::Command::new(n).arg("-v").output().map(|o| o.status.success()).unwrap_or(false)).expect("node est necessaire a ce test");
        let o = std::process::Command::new(node).arg(&fb).arg(&fs_).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        for k in ["http://127.0.0.1:4871", "http://localhost:4871", "http://127.0.0.1:4871 sans racine"] {
            assert_eq!(r[k], format!("{jeton} | fitra-jeton={jeton}; Path=/; SameSite=Strict"), "{k} : la meta et le cookie des lectures : {r}");
        }
        for k in ["http://localhost:4872", "http://127.0.0.1:48710", "https://localhost:4871", "https://exemple.org", "null", "http://[::1]:4871"] {
            assert_eq!(r[k], "", "{k} ne recoit rien : {r}");
        }
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------

/// Sous Windows, le cockpit tourne dans WSL (la distribution `Fitra`), demarre par sa tache planifiee et systemd : l'appli ne le lance
/// pas, elle lit son port (`ports.cockpit` d'installation.json) et attend qu'il reponde (crate::windows::installateur). La porte des
/// deux gestes (18 ans, charte) passe d'abord, comme sur Mac.
#[cfg(windows)]
pub fn demarrer(d: &Dossiers, _table: &Table, _port_prefere: Option<u16>, delai: Duration, _securite: Option<&crate::trousseau::Securite>) -> Result<Lance, ErreurDemarrage> {
    if !crate::acceptation::valide(d) {
        return Err(ErreurDemarrage::AcceptationAbsente);
    }
    crate::windows::installateur::demarrer(d, delai)
}

/// Sous Windows, seul le chemin de l'EXECUTABLE est lu (QueryFullProcessImageNameW) : c'est lui qui decide de la garde 4. Les
/// arguments ne sont pas lus (rendus vides) ; `ligne_de_commande` rend donc le chemin seul.
#[cfg(windows)]
pub fn arguments_du_processus(pid: i32) -> Option<(String, Vec<String>)> {
    let p = crate::windows::ouvrir_processus(u32::try_from(pid).ok()?, windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION)?;
    crate::windows::chemin_executable(&p).map(|c| (c, vec![]))
}

/// Garde 4 sous Windows, meme contrat que sous Unix : par PID, et SEULEMENT si l'executable est sous `<dossier Fitra>\programmes\` ;
/// l'arret est force, par la meme poignee qui a lu le chemin (crate::windows::arreter_si_a_nous).
#[cfg(windows)]
pub fn arreter_anciens(d: &Dossiers) -> Vec<i32> {
    let mut arretes = vec![];
    for nom in ["cockpit", "ollama"] {
        let f = d.pid().join(format!("{nom}.pid"));
        if let Ok(t) = std::fs::read_to_string(&f) {
            if let Ok(pid) = t.trim().parse::<u32>() {
                if crate::windows::arreter_si_a_nous(pid, &d.support) {
                    arretes.push(pid as i32);
                }
            }
        }
        let _ = std::fs::remove_file(&f);
    }
    arretes
}
