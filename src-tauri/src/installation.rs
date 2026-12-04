//! L'installation d'un cousin sur Mac : des etapes idempotentes, reprenables, qui ne marquent « fait » qu'apres verification.
//! Tout vit dans `~/Library/Application Support/Fitra/` ; rien n'est ecrit ailleurs. Le port de `installer.sh` (Linux) :
//! la meme suite d'idees (outils, code, profil, naissance, memoire), sans sudo, sans apt, sans systemd.
//!
//! Gardes (chacune a son temoin) : espace ecrivable ; espace disque ; sauvegarde AVANT toute reinstallation ; somme et taille
//! de chaque telechargement ; extraction sans chemin dangereux ; profil JAMAIS ecrase et refuse s'il n'existe pas dans le code ;
//! memoire JAMAIS touchee ; dictionnaire du filtre ecrit avant tout demarrage.
use crate::cockpit::{dictionnaire_present, environnement, Dossiers};
use crate::espace;
use crate::extraire::{self, ErreurExtraction};
use crate::sources::{Modele, Paquet, Table};
use crate::telecharger::{self, ErreurTel};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Evenement {
    pub etape: String,
    /// "debut" | "progres" | "fait" | "saute" | "erreur" | "arretee" (la personne a demande l'arret : ce n'est pas un echec)
    pub etat: String,
    pub texte: String,
    pub fraction: f64,
}

#[derive(Debug, PartialEq)]
pub enum ErreurInstall {
    Espace(String),
    Disque { libre_go: String, requis_go: String },
    Createur(String),
    Telechargement { id: String, erreur: String },
    Extraction { id: String, erreur: String },
    Code(String),
    Profil(String),
    Naissance(String),
    Memoire(String),
    /// La table des telechargements est refusee (elle est revalidee a chaque installation, pas seulement a la lecture du fichier).
    Sources(String),
    /// Les deux gestes du premier lancement (18 ans, charte) n'ont pas ete faits pour la version courante de la charte.
    AcceptationAbsente,
    Annule,
    /// Une autre installation (une autre fenetre, une autre ligne de commande) tient deja le verrou.
    DejaEnCours, #[cfg(windows)] PasSousWindows(String), #[cfg(windows)] Lanceur(String),
}
impl std::fmt::Display for ErreurInstall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

pub struct Entree<'a> {
    pub dossiers: &'a Dossiers,
    pub table: &'a Table,
    /// Le prenom de l'utilisateur (« elle t'appellera comme tu voudras »). Ignore a la reinstallation : `nom.json` fait foi.
    pub createur: &'a str,
    /// Le nom que l'IA a choisi (vide : elle naît sans nom et le choisira).
    pub nom_ia: &'a str,
    /// Espace libre mesure par l'appelant ; `None` = non mesure = refus (echec ferme).
    pub disque_libre_go: Option<f64>,
    pub annuler: &'a AtomicBool,
    /// Le dossier personnel de l'utilisateur (sert a refuser un lien dans le chemin du dossier Fitra).
    pub home: &'a Path,
}

#[derive(Debug, Default, PartialEq)]
pub struct Installe {
    pub sauvegarde: Option<PathBuf>,
    pub profil_garde: bool,
    pub memoire_gardee: bool,
    /// Une desinstallation « Garder ma memoire » l'avait marquee et cette installation l'a reprise (la marque est alors retiree).
    pub memoire_reprise: bool,
    pub nom_ia: String,
    pub createur: String,
}

// ---------- le temps (UTC, sans dependance) ----------
pub fn horodatage(secondes: u64) -> String {
    let jours = (secondes / 86400) as i64;
    let reste = secondes % 86400;
    // jours depuis 1970-01-01 -> date civile (algorithme de Howard Hinnant)
    let z = jours + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let jour = doy - (153 * mp + 2) / 5 + 1;
    let mois = if mp < 10 { mp + 3 } else { mp - 9 };
    let an = if mois <= 2 { y + 1 } else { y };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", an, mois, jour, reste / 3600, (reste % 3600) / 60, reste % 60)
}
fn maintenant() -> String {
    horodatage(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

// ---------- ecritures atomiques et journal ----------
pub fn ecrire_atomique(chemin: &Path, contenu: &str) -> std::io::Result<()> {
    if let Some(p) = chemin.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = chemin.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(contenu.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, chemin)
}

/// On n'ecrit (journal, etat) que dans un dossier qui est a nous : marque, et ni lien ni dossier d'un autre. Sinon un simple
/// « espace debut » creerait le dossier d'un autre ou ecrirait dans la cible d'un lien avant que la garde ait parle.
fn ecriture_permise(d: &Dossiers) -> bool {
    espace::porte_notre_marqueur(&d.support) && fs::symlink_metadata(&d.support).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false)
}

fn noter_etat(d: &Dossiers, etape: &str, etat: &str) {
    if !ecriture_permise(d) {
        return;
    }
    let mut v: serde_json::Value = fs::read_to_string(d.etat()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({"version": 1, "etapes": {}}));
    v["etapes"][etape] = serde_json::Value::String(etat.to_string());
    v["mis_a_jour"] = serde_json::Value::String(maintenant());
    let _ = ecrire_atomique(&d.etat(), &serde_json::to_string_pretty(&v).unwrap_or_default());
}
pub fn lire_etat(d: &Dossiers) -> serde_json::Value {
    fs::read_to_string(d.etat()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}))
}
pub fn est_installe(d: &Dossiers) -> bool {
    lire_etat(d)["installe"].as_bool().unwrap_or(false) && d.cockpit().join("server.js").exists()
}
pub fn marquer(d: &Dossiers, cle: &str, valeur: serde_json::Value) {
    if !ecriture_permise(d) {
        return;
    }
    let mut v = lire_etat(d);
    if !v.is_object() {
        v = serde_json::json!({"version": 1});
    }
    v[cle] = valeur;
    let _ = ecrire_atomique(&d.etat(), &serde_json::to_string_pretty(&v).unwrap_or_default());
}
fn journaliser(d: &Dossiers, ligne: &str) {
    if !ecriture_permise(d) {
        return;
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(d.journal()) {
        let _ = writeln!(f, "{} {}", maintenant(), ligne);
    }
}

// ---------- outils ----------
fn nom_valide(s: &str) -> bool {
    // comme nommer.py : une lettre, puis des lettres/chiffres/espaces/tirets, 40 caracteres au plus
    let n = s.chars().count();
    let mut c = s.chars();
    n >= 1 && n <= 40 && c.next().map(|x| x.is_alphabetic()).unwrap_or(false) && s.chars().all(|x| x.is_alphanumeric() || x == ' ' || x == '-' || x == '_')
}

fn copier_arbre(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        for e in fs::read_dir(src)? {
            let e = e?;
            copier_arbre(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(src, dst).map(|_| ())
    }
}

fn rsync(src: &Path, dst: &Path, exclusions: &[&str], effacer: bool) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut c = Command::new("/usr/bin/rsync");
    c.arg("-a");
    if effacer {
        c.arg("--delete");
    }
    for x in exclusions {
        c.arg("--exclude").arg(x);
    }
    c.arg(format!("{}/", src.display())).arg(format!("{}/", dst.display()));
    let s = c.stdin(Stdio::null()).output().map_err(|e| format!("rsync : {e}"))?;
    if s.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&s.stderr).trim().to_string())
    }
}

fn python_avec(d: &Dossiers, table: &Table, interprete: &Path, args: &[&str], cwd: &Path) -> Result<String, String> {
    let s = Command::new(interprete)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(environnement(d, table, &[]))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{} : {e}", interprete.display()))?;
    let sortie = String::from_utf8_lossy(&s.stdout).to_string();
    if s.status.success() {
        Ok(sortie)
    } else {
        Err(format!("{} {}", sortie.trim(), String::from_utf8_lossy(&s.stderr).trim()).trim().to_string())
    }
}
fn python(d: &Dossiers, table: &Table, args: &[&str], cwd: &Path) -> Result<String, String> {
    python_avec(d, table, &d.programme(table, "python").join("bin/python3"), args, cwd)
}

// ---------- les etapes ----------

/// Un seul installateur a la fois : un verrou (flock) sur un fichier du dossier Fitra, relache a la fermeture du fichier, donc
/// aussi si le processus meurt.
pub struct Verrou(#[allow(dead_code)] fs::File);
#[cfg(unix)] pub fn verrouiller(d: &Dossiers) -> Result<Verrou, ErreurInstall> {
    use std::os::unix::io::AsRawFd;
    let f = fs::OpenOptions::new().create(true).write(true).truncate(false).open(d.support.join(".installation.verrou")).map_err(|x| ErreurInstall::Espace(format!("Je ne peux pas ecrire dans {} : {x}", d.support.display())))?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(ErreurInstall::DejaEnCours);
    }
    Ok(Verrou(f))
}

fn etape_espace(e: &Entree) -> Result<(), ErreurInstall> {
    let d = e.dossiers;
    // le dossier est a nous (cree par nous, ni lien, ni parent lien, ni dossier d'un autre) ou on s'arrete
    espace::prendre_le_dossier(d, e.home).map_err(ErreurInstall::Espace)?;
    let Some(libre) = e.disque_libre_go else {
        return Err(ErreurInstall::Disque { libre_go: "inconnu".into(), requis_go: "?".into() });
    };
    // seulement ce qui MANQUE (une mise a niveau du code ne demande pas la place du modele deja pose) : archive + extraction
    let d = e.dossiers;
    let manquants: Vec<u64> = e.table.paquets.iter().filter(|p| !extraire::deja_extrait(&d.support.join(&p.dest), &p.sha256, p.verifie.as_deref())).map(|p| p.taille)
        .chain(e.table.modele.iter().flat_map(|m| m.blobs.iter()).filter(|b| !fs::metadata(d.modeles().join("blobs").join(format!("sha256-{}", b.sha256))).map(|x| x.len() == b.taille).unwrap_or(false)).map(|b| b.taille))
        .collect();
    let total = manquants.iter().sum::<u64>() as f64;
    let plus_gros = manquants.iter().copied().max().unwrap_or(0) as f64;
    let requis = (total + plus_gros) * 1.1 / 1e9;
    if libre < requis {
        return Err(ErreurInstall::Disque { libre_go: format!("{libre:.2}"), requis_go: format!("{requis:.2}") });
    }
    Ok(())
}

/// Le nombre de sauvegardes gardees : une mise a niveau qui echoue plusieurs fois (hors ligne) n'empile pas des copies de la memoire.
pub const SAUVEGARDES_GARDEES: usize = 3;

/// L'empreinte d'une table : tous ses paquets et blobs. Une sauvegarde par table suffit (les tentatives d'une meme mise a niveau ne
/// recopient pas la memoire).
pub fn cle_de_table(table: &Table) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for p in &table.paquets {
        h.update(format!("{}:{}\n", p.id, p.sha256));
    }
    for b in table.modele.iter().flat_map(|m| m.blobs.iter()) {
        h.update(format!("blob:{}\n", b.sha256));
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Un nom de sauvegarde datee, tel que `sauvegarder_avant` le pose (`AAAAMMJJ-HHMMSS`, ou `-N`).
fn nom_de_sauvegarde(n: &str) -> bool {
    let (base, suite) = n.split_at(n.len().min(15));
    base.len() == 15 && base.as_bytes()[8] == b'-' && base.bytes().enumerate().all(|(i, b)| i == 8 || b.is_ascii_digit()) && (suite.is_empty() || (suite.starts_with('-') && suite.len() > 1 && suite[1..].bytes().all(|b| b.is_ascii_digit())))
}

/// Les sauvegardes a nous, des plus anciennes aux plus recentes (date de modification ; jamais un lien).
fn sauvegardes_a_nous(d: &Dossiers) -> Vec<PathBuf> {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(d.sauvegardes())
        .map(|it| {
            it.flatten()
                .filter(|e| nom_de_sauvegarde(&e.file_name().to_string_lossy()))
                .filter_map(|e| fs::symlink_metadata(e.path()).ok().filter(|m| m.is_dir() && !m.file_type().is_symlink()).and_then(|m| m.modified().ok()).map(|t| (t, e.path())))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v.into_iter().map(|(_, p)| p).collect()
}

/// Comme `sauvegarder_avant`, au plus UNE fois par table (la plus recente porte la cle : elle est rendue telle quelle), puis seules
/// les `SAUVEGARDES_GARDEES` plus recentes sont gardees. On ne retire que des dossiers de sauvegarde a nous (nom date, jamais un lien).
pub fn sauvegarder_pour(d: &Dossiers, cle: &str) -> Result<Option<PathBuf>, String> {
    if let Some(derniere) = sauvegardes_a_nous(d).pop() {
        if fs::read_to_string(derniere.join(".table")).map(|c| c.trim() == cle).unwrap_or(false) {
            return Ok(Some(derniere));
        }
    }
    let r = sauvegarder_avant(d)?;
    if let Some(s) = &r {
        fs::write(s.join(".table"), format!("{cle}\n")).map_err(|e| e.to_string())?;
        let toutes = sauvegardes_a_nous(d);
        for vieille in toutes.iter().take(toutes.len().saturating_sub(SAUVEGARDES_GARDEES)) {
            if vieille != s && vieille.parent() == Some(d.sauvegardes().as_path()) {
                let _ = fs::remove_dir_all(vieille);
            }
        }
    }
    Ok(r)
}

/// Copie datee de ce qui est irremplacable (profil, nom, dictionnaire, memoire) AVANT toute reinstallation.
pub fn sauvegarder_avant(d: &Dossiers) -> Result<Option<PathBuf>, String> {
    let candidats = [
        d.jarvis().join("profil-modules.json"),
        d.jarvis().join("nom.json"),
        d.jarvis().join("filtre-identite.json"),
        d.jarvis().join("persona.md"),
        d.anamnese().join("data"),
    ];
    if !candidats.iter().any(|c| c.exists()) {
        return Ok(None);
    }
    let dossier = d.sauvegardes().join(maintenant());
    let mut n = 0;
    let mut cible = dossier.clone();
    while cible.exists() {
        n += 1;
        cible = d.sauvegardes().join(format!("{}-{n}", maintenant()));
    }
    for c in candidats.iter().filter(|c| c.exists()) {
        let rel = c.strip_prefix(d.maison()).map_err(|e| e.to_string())?;
        copier_arbre(c, &cible.join(rel)).map_err(|x| format!("{} : {x}", c.display()))?;
    }
    Ok(Some(cible))
}

fn convertir_tel(id: &str, e: ErreurTel) -> ErreurInstall {
    match e {
        ErreurTel::Annule => ErreurInstall::Annule,
        autre => ErreurInstall::Telechargement { id: id.into(), erreur: format!("{autre}") },
    }
}

fn installer_paquet(e: &Entree, p: &Paquet, rap: &dyn Fn(&str, &str, &str, f64)) -> Result<(), ErreurInstall> {
    let d = e.dossiers;
    let dest = d.support.join(&p.dest);
    let etape = format!("paquet:{}", p.id);
    if extraire::deja_extrait(&dest, &p.sha256, p.verifie.as_deref()) {
        rap(&etape, "saute", &format!("{} est deja installe et verifie", p.id), 1.0);
        return Ok(());
    }
    rap(&etape, "debut", &format!("Telechargement de {}", p.id), 0.0);
    let total = p.taille.max(1) as f64;
    let fichier = telecharger::telecharger(&p.url, &p.id, &p.sha256, p.taille, &d.telechargements(), Default::default(), e.annuler, &|n| rap(&etape, "progres", &p.id, (n as f64 / total).min(1.0)))
        .map_err(|x| convertir_tel(&p.id, x))?;
    // point sur : l'archive verifiee est la et elle est gardee (la relance ne la retelecharge pas) ; on n'extrait pas apres l'arret
    if e.annuler.load(Ordering::SeqCst) {
        return Err(ErreurInstall::Annule);
    }
    rap(&etape, "progres", &format!("Extraction de {}", p.id), 1.0);
    extraire::extraire(&fichier, &dest, p.strip, p.verifie.as_deref(), &p.sha256, Default::default()).map_err(|x: ErreurExtraction| ErreurInstall::Extraction { id: p.id.clone(), erreur: format!("{x}") })?;
    let _ = fs::remove_file(&fichier);
    rap(&etape, "fait", &format!("{} installe", p.id), 1.0);
    Ok(())
}

fn installer_modele(e: &Entree, m: &Modele, rap: &dyn Fn(&str, &str, &str, f64)) -> Result<(), ErreurInstall> {
    let d = e.dossiers;
    let dir = d.modeles();
    let etape = "modele";
    rap(etape, "debut", &format!("Modele {}:{}", m.nom, m.tag), 0.0);
    for b in &m.blobs {
        let cible = dir.join("blobs").join(format!("sha256-{}", b.sha256));
        // le nom du blob EST sa somme, et on ne le pose qu'apres verification : s'il est la a la bonne taille, il est bon
        if fs::metadata(&cible).map(|x| x.len() == b.taille).unwrap_or(false) {
            continue;
        }
        let total = b.taille.max(1) as f64;
        let f = telecharger::telecharger(&b.url, &format!("modele-{}", &b.sha256[..12]), &b.sha256, b.taille, &d.telechargements(), Default::default(), e.annuler, &|n| rap(etape, "progres", "modele", (n as f64 / total).min(1.0)))
            .map_err(|x| convertir_tel("modele", x))?;
        fs::create_dir_all(dir.join("blobs")).map_err(|x| ErreurInstall::Extraction { id: "modele".into(), erreur: x.to_string() })?;
        fs::rename(&f, &cible).map_err(|x| ErreurInstall::Extraction { id: "modele".into(), erreur: x.to_string() })?;
    }
    let manifeste = dir.join(format!("manifests/registry.ollama.ai/library/{}/{}", m.nom, m.tag));
    ecrire_atomique(&manifeste, &serde_json::to_string(&m.manifeste).unwrap_or_default()).map_err(|x| ErreurInstall::Extraction { id: "modele".into(), erreur: x.to_string() })?;
    rap(etape, "fait", "modele en place", 1.0);
    Ok(())
}

fn etape_code(e: &Entree) -> Result<bool, ErreurInstall> {
    let d = e.dossiers;
    let p = e.table.paquet("code").expect("table validee");
    let code = d.programme(e.table, "code");
    let (src_cockpit, src_anamnese) = (code.join("aios/cockpit"), code.join("anamnese"));
    if !src_cockpit.join("server.js").exists() || !src_anamnese.join("plateforme").exists() {
        return Err(ErreurInstall::Code("l'archive du code ne contient pas aios/cockpit/server.js et anamnese/plateforme".into()));
    }
    for v in ["Desktop/anamnese/data", "AIOS/cockpit/data", "AIOS/jarvis/cwd/atelier", "AIOS/jarvis/cwd/fichiers", "AIOS/journaux"] {
        fs::create_dir_all(d.maison().join(v)).map_err(|x| ErreurInstall::Code(x.to_string()))?;
    }
    let marque = d.maison().join(".fitra-code");
    if fs::read_to_string(&marque).map(|s| s.trim() == p.sha256).unwrap_or(false) && d.cockpit().join("server.js").exists() {
        return Ok(false);
    }
    // les memes exclusions que le rsync de installer.sh : le code se remplace, les donnees et les environnements restent
    rsync(&src_anamnese, &d.anamnese(), &[".venv*/", "jarvis/.venv*/", "data/", "__pycache__/", ".git/", ".pytest_cache/", "*.jsonl", "*.db"], true).map_err(ErreurInstall::Code)?;
    rsync(&src_cockpit, &d.cockpit(), &["node_modules/", "data/", ".git/", "*.jsonl"], true).map_err(ErreurInstall::Code)?;
    ecrire_atomique(&marque, &format!("{}\n", p.sha256)).map_err(|x| ErreurInstall::Code(x.to_string()))?;
    Ok(true)
}

fn etape_deps(e: &Entree) -> Result<bool, ErreurInstall> {
    let d = e.dossiers;
    let p = e.table.paquet("deps").expect("table validee");
    let deps = d.programme(e.table, "deps");
    let marque = d.maison().join(".fitra-deps");
    let venvs_ok = e.table.venvs.iter().all(|v| d.anamnese().join(v).join("bin/python").exists());
    if fs::read_to_string(&marque).map(|s| s.trim() == p.sha256).unwrap_or(false) && venvs_ok {
        return Ok(false);
    }
    if deps.join("node_modules").exists() {
        rsync(&deps.join("node_modules"), &d.cockpit().join("node_modules"), &[], true).map_err(ErreurInstall::Code)?;
    }
    for v in &e.table.venvs {
        let venv = d.anamnese().join(v);
        if !venv.join("bin/python").exists() {
            python(d, e.table, &["-m", "venv", "--without-pip", &venv.to_string_lossy()], &d.maison()).map_err(|x| ErreurInstall::Code(format!("venv {v} : {x}")))?;
        }
        let site = python_avec(d, e.table, &venv.join("bin/python"), &["-c", "import sysconfig;print(sysconfig.get_paths()['purelib'])"], &venv)
            .map_err(|x| ErreurInstall::Code(format!("venv {v} : {x}")))
            .and_then(|s| {
                let s = s.trim().to_string();
                // un venv ne peut ecrire que dans son propre dossier
                let pour_venv = venv.canonicalize().map_err(|x| ErreurInstall::Code(x.to_string()))?;
                if Path::new(&s).starts_with(&venv) || Path::new(&s).starts_with(&pour_venv) {
                    Ok(PathBuf::from(s))
                } else {
                    Err(ErreurInstall::Code(format!("le dossier des paquets du venv {v} est hors du venv : {s}")))
                }
            })?;
        let src = deps.join("venvs").join(v).join("site-packages");
        if src.exists() {
            rsync(&src, &site, &[], true).map_err(ErreurInstall::Code)?;
        }
    }
    ecrire_atomique(&marque, &format!("{}\n", p.sha256)).map_err(|x| ErreurInstall::Code(x.to_string()))?;
    Ok(true)
}

/// Le profil : JAMAIS ecrase s'il existe ; refuse s'il n'existe pas dans le `profils.json` du code installe (sinon le code
/// retomberait sur « complet », le profil de l'IA d'origine).
fn etape_profil(e: &Entree) -> Result<bool, ErreurInstall> {
    let d = e.dossiers;
    let tous: serde_json::Value = fs::read_to_string(d.anamnese().join("plateforme/profils.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if tous["profils"].get(&e.table.profil).is_none() {
        return Err(ErreurInstall::Profil(format!("le profil « {} » n'existe pas dans le code installe (plateforme/profils.json) : refus, sinon Fitra prendrait le profil « complet »", e.table.profil)));
    }
    let f = d.jarvis().join("profil-modules.json");
    if f.exists() {
        // jamais ecrase, mais il doit etre bon : un profil que le code ne connait plus (renomme par une mise a jour) ou un fichier
        // abime ferait retomber le cockpit sur « complet ». On refuse et on le dit ; migrer est une decision, pas un reflexe.
        crate::cockpit::profil_valide(d).map_err(|x| ErreurInstall::Profil(format!("{x} Je ne le remplace pas sans toi (une copie est dans sauvegardes/).")))?;
        return Ok(true);
    }
    ecrire_atomique(&f, &format!("{{\"profil\": \"{}\"}}\n", e.table.profil)).map_err(|x| ErreurInstall::Profil(x.to_string()))?;
    Ok(false)
}

fn etape_naissance(e: &Entree) -> Result<(String, String), ErreurInstall> {
    let d = e.dossiers;
    let existant: serde_json::Value = fs::read_to_string(d.jarvis().join("nom.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let createur = existant["createur"].as_str().filter(|s| !s.is_empty()).unwrap_or(e.createur).to_string();
    let nom = if existant.get("nom").is_some() { existant["nom"].as_str().unwrap_or("").to_string() } else { e.nom_ia.trim().to_string() };
    if !nom_valide(&createur) {
        return Err(ErreurInstall::Createur(format!("« {createur} » : des lettres, des espaces ou un tiret, 40 caracteres au plus")));
    }
    if !nom.is_empty() && !nom_valide(&nom) {
        return Err(ErreurInstall::Createur(format!("le nom de l'IA « {nom} » est refuse")));
    }
    // toujours relance, meme a l'identique : le code vient d'etre remis et ses pages doivent reprendre le nom de l'IA
    let anam = d.anamnese();
    let script = anam.join("naissance/nommer.py");
    python(d, e.table, &[&script.to_string_lossy(), "--createur", &createur, "--nom", &nom], &anam).map_err(|x| ErreurInstall::Naissance(format!("nommer.py : {x}")))?;
    if !dictionnaire_present(&d.jarvis()) {
        return Err(ErreurInstall::Naissance("le dictionnaire du filtre d'identite n'a pas ete ecrit : le cockpit ne demarrera pas".into()));
    }
    Ok((createur, nom))
}

fn etape_memoire(e: &Entree) -> Result<bool, ErreurInstall> {
    let d = e.dossiers;
    let db = d.anamnese().join("data/memory.db");
    if db.exists() {
        return Ok(true);
    }
    // le python du VENV d'Anamnese (celui du demon, cockpit.rs), pas l'interprete nu : memory.py importe numpy, qui n'est que dans le venv
    // (l'essai reel l'a montre : « No module named 'numpy' » avec l'interprete nu)
    let py = d.anamnese().join(".venv/bin/python");
    if !py.exists() {
        return Err(ErreurInstall::Memoire(format!("le venv d'Anamnese manque ({}) : relance, l'etape des dependances le refait", py.display())));
    }
    python_avec(d, e.table, &py, &["-c", "from memory import Memory; Memory()"], &d.anamnese()).map_err(ErreurInstall::Memoire)?;
    if !db.exists() {
        return Err(ErreurInstall::Memoire("la base de memoire n'a pas ete creee".into()));
    }
    Ok(false)
}

/// Une installation existante doit-elle etre mise a NIVEAU de la table de CETTE appli (une mise a jour du logiciel apporte une table
/// neuve : code, deps, programmes, modele) ? Vrai si un paquet n'est pas extrait a la somme de la table, si le code ou les deps poses
/// dans la maison ne sont pas ceux de la table (`.fitra-code`, `.fitra-deps`), ou si un blob du modele manque. Au demarrage, l'appli
/// rejoue alors `installer` (idempotent : il ne telecharge que ce qui a change) avant de lancer le cockpit.
pub fn mise_a_niveau_requise(d: &Dossiers, table: &Table) -> bool {
    let pose_a_la_table = |marque: &str, id: &str| table.paquet(id).map(|p| fs::read_to_string(d.maison().join(marque)).map(|s| s.trim() == p.sha256).unwrap_or(false)).unwrap_or(false);
    let paquets_a_la_table = table.paquets.iter().all(|p| extraire::deja_extrait(&d.support.join(&p.dest), &p.sha256, p.verifie.as_deref()));
    let modele_a_la_table = table.modele.as_ref().map(|m| m.blobs.iter().all(|b| fs::metadata(d.modeles().join("blobs").join(format!("sha256-{}", b.sha256))).map(|x| x.len() == b.taille).unwrap_or(false))).unwrap_or(true);
    !(paquets_a_la_table && pose_a_la_table(".fitra-code", "code") && pose_a_la_table(".fitra-deps", "deps") && modele_a_la_table)
}

/// Avant l'examen : l'outil de mesure est un script Node, donc on installe d'abord le Node verifie (et seulement lui).
#[cfg(unix)] pub fn preparer_outil_de_mesure(e: &Entree, rap: &dyn Fn(Evenement)) -> Result<(), ErreurInstall> {
    // la mesure ecrit le dossier et telecharge Node : elle n'est pas moins gardee que l'installation
    if !crate::acceptation::valide(e.dossiers) {
        return Err(ErreurInstall::AcceptationAbsente);
    }
    e.table.valider().map_err(|x| ErreurInstall::Sources(x.to_string()))?;
    etape_espace(e)?;
    let p = e.table.paquet("node").expect("table validee");
    installer_paquet(e, p, &|etape, etat, texte, fraction| rap(Evenement { etape: etape.into(), etat: etat.into(), texte: texte.into(), fraction }))
}

/// Toute la chaine. Relancable a tout moment : chaque etape regarde l'etat reel du disque avant d'agir.
#[cfg(unix)] pub fn installer(e: &Entree, rap: &dyn Fn(Evenement)) -> Result<Installe, ErreurInstall> {
    let d = e.dossiers;
    // « 18 ans » et la charte : sans les deux gestes (pour la version courante), rien ne part. Tenu ICI, pas seulement par la page.
    if !crate::acceptation::valide(d) {
        return Err(ErreurInstall::AcceptationAbsente);
    }
    let mut sortie = Installe::default();
    let journal = |etape: &str, etat: &str, texte: &str, fraction: f64| {
        if etat != "progres" {
            journaliser(d, &format!("{etape} {etat} {texte}"));
            noter_etat(d, etape, etat);
        }
        rap(Evenement { etape: etape.into(), etat: etat.into(), texte: texte.into(), fraction });
    };
    // L'arret demande par la personne n'est pas un echec : l'etape est dite « arretee », l'etat porte « arret : personne » (jusqu'a la
    // relance suivante), et rien n'est dit « installe ». Les archives deja verifiees et les .part restent pour la reprise.
    let arret = |etape: &str| {
        journaliser(d, &format!("{etape} arretee par la personne"));
        noter_etat(d, etape, "arretee");
        marquer(d, "arret", serde_json::Value::String("personne".into()));
        rap(Evenement { etape: etape.into(), etat: "arretee".into(), texte: "arretee a la demande de la personne".into(), fraction: 0.0 });
    };
    let controle = |etape: &str| -> Result<(), ErreurInstall> {
        if e.annuler.load(Ordering::SeqCst) {
            arret(etape);
            return Err(ErreurInstall::Annule);
        }
        Ok(())
    };
    let echec = |etape: &str, x: ErreurInstall| -> ErreurInstall {
        if x == ErreurInstall::Annule {
            arret(etape);
        } else {
            journal(etape, "erreur", &format!("{x}"), 0.0);
        }
        x
    };

    e.table.valider().map_err(|x| ErreurInstall::Sources(x.to_string()))?;
    // un prenom refuse ne doit pas coûter des telechargements : on le verifie d'abord (sauf reinstallation : nom.json fait foi)
    if !d.jarvis().join("nom.json").exists() && !nom_valide(e.createur) {
        return Err(echec("espace", ErreurInstall::Createur(format!("« {} » : des lettres, des espaces ou un tiret, 40 caracteres au plus", e.createur))));
    }
    controle("espace")?;
    // d'abord la garde (le dossier est a nous ou on s'arrete), ensuite seulement le journal
    etape_espace(e).map_err(|x| echec("espace", x))?;
    journal("espace", "debut", "Je prepare le dossier de Fitra", 0.0);
    let _verrou = verrouiller(d).map_err(|x| echec("espace", x))?;
    journal("espace", "fait", "dossier pret", 1.0);
    marquer(d, "arret", serde_json::Value::Null); // une relance efface le souvenir de l'arret precedent

    controle("sauvegarde")?;
    sortie.sauvegarde = sauvegarder_pour(d, &cle_de_table(e.table)).map_err(|x| echec("sauvegarde", ErreurInstall::Espace(x)))?;
    match &sortie.sauvegarde {
        Some(s) => journal("sauvegarde", "fait", &format!("copie de ton profil et de ta memoire : {}", s.display()), 1.0),
        None => journal("sauvegarde", "saute", "premiere installation : rien a sauvegarder", 1.0),
    }

    for p in &e.table.paquets {
        controle(&format!("paquet:{}", p.id))?;
        installer_paquet(e, p, &|a, b, c, f| journal(a, b, c, f)).map_err(|x| echec(&format!("paquet:{}", p.id), x))?;
    }
    if let Some(m) = &e.table.modele {
        controle("modele")?;
        installer_modele(e, m, &|a, b, c, f| journal(a, b, c, f)).map_err(|x| echec("modele", x))?;
    }

    controle("code")?;
    journal("code", "debut", "Je mets le code en place (tes donnees ne sont pas touchees)", 0.0);
    let change = etape_code(e).map_err(|x| echec("code", x))?;
    journal("code", if change { "fait" } else { "saute" }, if change { "code en place" } else { "code deja a jour" }, 1.0);

    controle("dependances")?;
    journal("dependances", "debut", "Je range les bibliotheques", 0.0);
    let deps = etape_deps(e).map_err(|x| echec("dependances", x))?;
    journal("dependances", if deps { "fait" } else { "saute" }, "bibliotheques en place", 1.0);

    controle("profil")?;
    sortie.profil_garde = etape_profil(e).map_err(|x| echec("profil", x))?;
    journal("profil", if sortie.profil_garde { "saute" } else { "fait" }, if sortie.profil_garde { "ton profil est garde" } else { "profil ecrit" }, 1.0);

    controle("naissance")?;
    journal("naissance", "debut", "Son nom et le dictionnaire du filtre", 0.0);
    let (createur, nom) = etape_naissance(e).map_err(|x| echec("naissance", x))?;
    sortie.createur = createur;
    sortie.nom_ia = nom;
    journal("naissance", "fait", "dictionnaire du filtre ecrit", 1.0);

    controle("memoire")?;
    sortie.memoire_gardee = etape_memoire(e).map_err(|x| echec("memoire", x))?;
    journal("memoire", if sortie.memoire_gardee { "saute" } else { "fait" }, if sortie.memoire_gardee { "ta memoire est gardee telle quelle" } else { "memoire vide creee" }, 1.0);

    // une desinstallation « Garder ma memoire » avait marque cette memoire : elle est reprise, la marque a servi
    if crate::desinstaller::chemin_marque(&d.support).exists() {
        sortie.memoire_reprise = sortie.memoire_gardee && crate::desinstaller::lire_marque(d).is_some();
        let _ = fs::remove_file(crate::desinstaller::chemin_marque(&d.support));
        journal("memoire", "fait", if sortie.memoire_reprise { "ta memoire gardee est reprise" } else { "la marque d'une memoire gardee est retiree (rien a reprendre)" }, 1.0);
    }
    marquer(d, "installe", serde_json::Value::Bool(true));
    marquer(d, "profil", serde_json::Value::String(e.table.profil.clone()));
    let _ = fs::remove_dir(d.telechargements()); // vide : on le retire (sinon il reste, avec un .part de reprise)
    Ok(sortie)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::extraire::tests::tar_a_la_main;
    use crate::sources::{Blob, Table};
    use crate::telecharger::tests::{serveur, serveur_qui_attend, somme_octets, Serveur};
    use std::sync::atomic::AtomicBool;

    /// Un petit monde d'essai : des faux paquets, servis par un serveur local, et la table qui les decrit.
    pub struct Monde {
        pub serveurs: Vec<Serveur>,
        pub table: Table,
        pub racine: tempfile::TempDir,
    }

    impl Monde {
        /// Le dossier Fitra de l'essai : il N'EXISTE PAS au depart (l'installateur doit le creer lui-meme, jamais adopter un existant).
        pub fn support(&self) -> PathBuf {
            self.racine.path().join("Fitra")
        }
    }

    fn script(texte: &str) -> Vec<u8> {
        texte.as_bytes().to_vec()
    }

    pub fn monde(avec_cousin: bool) -> Monde {
        monde_avec(avec_cousin, None)
    }

    pub fn monde_avec(avec_cousin: bool, nommer_force: Option<&str>) -> Monde {
        let profils = if avec_cousin { r#"{"profils":{"complet":{},"cousin":{}}}"# } else { r#"{"profils":{"complet":{}}}"# };
        // « python » : l'interpreteur de la machine, derriere une enveloppe ; nommer.py et memory.py sont des doublures minuscules
        let nommer = r#"
import argparse, json, os, sys
a = argparse.ArgumentParser(); a.add_argument('--createur'); a.add_argument('--nom', default=''); a.add_argument('--metier', default='')
o = a.parse_args()
j = os.path.join(os.path.expanduser('~'), 'AIOS', 'jarvis'); os.makedirs(j, exist_ok=True)
json.dump({'paires': [], 'renommer': [['Origine', o.nom or 'IA']]}, open(os.path.join(j, 'filtre-identite.json'), 'w'))
json.dump({'nom': o.nom, 'createur': o.createur}, open(os.path.join(j, 'nom.json'), 'w'))
"#;
        let memory = "import numpy  # comme le vrai memory.py : numpy n'est que dans le venv (le faux numpy des deps)\nimport os, sqlite3\nclass Memory:\n    def __init__(self):\n        os.makedirs('data', exist_ok=True)\n        sqlite3.connect('data/memory.db').execute('create table if not exists t(x)').connection.commit()\n";
        let code = tar_a_la_main(&[
            ("aios/cockpit/server.js", &script("// cockpit\n")),
            ("aios/cockpit/public/page.html", b"<p>Origine</p>"),
            ("anamnese/plateforme/profils.json", profils.as_bytes()),
            ("anamnese/naissance/nommer.py", nommer_force.unwrap_or(nommer).as_bytes()),
            ("anamnese/memory.py", memory.as_bytes()),
        ]);
        let node = tar_a_la_main(&[("node-v1/bin/node", &script("#!/bin/sh\nexit 0\n"))]);
        let reel = ["/usr/local/bin/python3", "/usr/bin/python3"].iter().find(|p| Path::new(p).exists()).copied().unwrap();
        let pyw = script(&format!("#!/bin/sh\nexec {} \"$@\"\n", reel));
        let py = tar_a_la_main(&[("python/bin/python3", &pyw)]);
        let ollama = tar_a_la_main(&[("ollama", &script("#!/bin/sh\nexit 0\n"))]);
        let deps = tar_a_la_main(&[("node_modules/three/package.json", b"{}"), ("venvs/.venv/site-packages/numpy/__init__.py", b"float32 = float\n")]);
        let blob = vec![7u8; 4096];
        let mut serveurs = vec![];
        let mut paquet = |id: &str, octets: &Vec<u8>, strip: u32, dest: &str, verifie: Option<&str>| {
            let s = serveur(octets.clone(), None, false);
            let p = Paquet { id: id.into(), url: crate::telecharger::tests::url(&s), sha256: somme_octets(octets), taille: octets.len() as u64, strip, dest: dest.into(), verifie: verifie.map(String::from) };
            serveurs.push(s);
            p
        };
        let paquets = vec![
            paquet("node", &node, 1, "programmes/node", Some("bin/node")),
            paquet("python", &py, 1, "programmes/python", Some("bin/python3")),
            paquet("ollama", &ollama, 0, "programmes/ollama", Some("ollama")),
            paquet("code", &code, 0, "programmes/code", Some("aios/cockpit/server.js")),
            paquet("deps", &deps, 0, "programmes/deps", None),
        ];
        let sb = serveur(blob.clone(), None, false);
        let modele = Modele { nom: "faux".into(), tag: "1b".into(), manifeste: serde_json::json!({"schemaVersion": 2, "layers": [{"digest": format!("sha256:{}", somme_octets(&blob))}]}), blobs: vec![Blob { url: crate::telecharger::tests::url(&sb), sha256: somme_octets(&blob), taille: blob.len() as u64 }] };
        serveurs.push(sb);
        let table = Table { version: 1, plateforme: "mac-arm64".into(), profil: "cousin".into(), venvs: vec![".venv".into()], paquets, modele: Some(modele) };
        table.valider().unwrap();
        Monde { serveurs, table, racine: tempfile::tempdir().unwrap() }
    }

    /// Les deux gestes du premier lancement, faits comme le ferait la ligne de commande (un essai les fait explicitement).
    pub fn accepter_pour_essai(d: &Dossiers, home: &Path) {
        let sha = crate::charte::empreinte_attendue("fr").unwrap();
        let decl = crate::acceptation::Declaration { majeur: true, charte: true, langue: "fr", via: "essai", version_acceptee: None, sha256_vu: Some(&sha) };
        crate::acceptation::enregistrer(d, home, &decl).expect("acceptation de l'essai");
    }

    pub fn lancer(m: &Monde, createur: &str, libre: Option<f64>) -> Result<Installe, ErreurInstall> {
        let d = Dossiers::nouveau(&m.support());
        // comme la fenetre : d'abord les deux gestes, ensuite l'installation. Un dossier d'un autre ou un lien est refuse par
        // les gestes eux-memes (ils creent le dossier Fitra) : le refus est rendu tel quel.
        let sha = crate::charte::empreinte_attendue("fr").unwrap();
        let decl = crate::acceptation::Declaration { majeur: true, charte: true, langue: "fr", via: "essai", version_acceptee: None, sha256_vu: Some(&sha) };
        match crate::acceptation::enregistrer(&d, m.racine.path(), &decl) {
            Ok(()) => {}
            Err(crate::acceptation::ErreurAcc::Espace(t)) => return Err(ErreurInstall::Espace(t)),
            Err(autre) => panic!("acceptation de l'essai : {autre:?}"),
        }
        let non = AtomicBool::new(false);
        installer(&Entree { dossiers: &d, table: &m.table, createur, nom_ia: "", disque_libre_go: libre, annuler: &non, home: m.racine.path() }, &|_| {})
    }

    #[test]
    fn une_table_neuve_demande_une_mise_a_niveau_et_l_installation_la_fait_puis_plus_rien_et_temoin() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        lancer(&m, "Yacine", Some(50.0)).unwrap();
        assert!(!mise_a_niveau_requise(&d, &m.table), "temoin : tout est a la table de l'appli");
        // la nouvelle appli apporte un autre paquet de code (une autre somme) : mise a niveau
        let mut table = m.table.clone();
        table.paquets.iter_mut().find(|p| p.id == "code").unwrap().sha256 = "ab".repeat(32);
        assert!(mise_a_niveau_requise(&d, &table), "un autre code");
        // le paquet extrait est bon mais le code pose dans la maison ne l'est pas (une mise a niveau coupee entre les deux)
        fs::write(d.maison().join(".fitra-code"), "autre\n").unwrap();
        assert!(mise_a_niveau_requise(&d, &m.table), "code de la maison pas a la table");
        fs::write(d.maison().join(".fitra-code"), format!("{}\n", m.table.paquet("code").unwrap().sha256)).unwrap();
        fs::write(d.maison().join(".fitra-deps"), "autre\n").unwrap();
        assert!(mise_a_niveau_requise(&d, &m.table), "deps de la maison pas a la table");
        fs::write(d.maison().join(".fitra-deps"), format!("{}\n", m.table.paquet("deps").unwrap().sha256)).unwrap();
        assert!(!mise_a_niveau_requise(&d, &m.table));
        // un programme dont le marqueur ne dit plus la somme (Node d'une autre version)
        let node = d.programme(&m.table, "node");
        fs::write(node.join(crate::extraire::MARQUEUR), "autre\n").unwrap();
        assert!(mise_a_niveau_requise(&d, &m.table), "node pas a la table");
        // l'installation (rejouee) remet tout a la table : plus de mise a niveau
        lancer(&m, "", Some(50.0)).unwrap();
        assert!(!mise_a_niveau_requise(&d, &m.table));
        // un blob du modele manque
        let blob = d.modeles().join("blobs").join(format!("sha256-{}", m.table.modele.as_ref().unwrap().blobs[0].sha256));
        fs::remove_file(&blob).unwrap();
        assert!(mise_a_niveau_requise(&d, &m.table), "blob du modele absent");
    }

    #[test]
    fn horodatage_connu() {
        assert_eq!(horodatage(0), "19700101-000000");
        assert_eq!(horodatage(1_785_000_000), "20260725-172000");
        assert_eq!(horodatage(951_782_400), "20000229-000000"); // un 29 fevrier
    }

    #[test]
    fn une_installation_complete_pose_tout_et_le_dictionnaire_avant_le_demarrage() {
        let m = monde(true);
        let r = lancer(&m, "Camille", Some(50.0)).unwrap();
        let d = Dossiers::nouveau(&m.support());
        assert!(d.marqueur().exists());
        assert!(d.cockpit().join("server.js").exists() && d.anamnese().join("memory.py").exists());
        assert!(d.cockpit().join("node_modules/three/package.json").exists(), "dependances du cockpit");
        assert!(d.anamnese().join(".venv/bin/python").exists(), "venv cree");
        assert!(dictionnaire_present(&d.jarvis()));
        assert!(d.anamnese().join("data/memory.db").exists());
        assert!(d.modeles().join("manifests/registry.ollama.ai/library/faux/1b").exists());
        assert!(d.jarvis().join("profil-modules.json").exists());
        assert_eq!((r.profil_garde, r.memoire_gardee, r.sauvegarde.is_none()), (false, false, true));
        assert!(est_installe(&d));
        assert!(!d.telechargements().exists() || fs::read_dir(d.telechargements()).unwrap().count() == 0, "les archives sont effacees apres usage");
    }

    #[test]
    fn la_reinstallation_garde_le_profil_et_la_memoire_et_sauvegarde_avant_et_temoin() {
        let m = monde(true);
        lancer(&m, "Camille", Some(50.0)).unwrap();
        let d = Dossiers::nouveau(&m.support());
        // l'utilisateur a vecu : un profil choisi, une memoire remplie
        fs::write(d.jarvis().join("profil-modules.json"), r#"{"profil": "cousin", "modules": {"voix": "mon-choix"}}"#).unwrap();
        fs::write(d.anamnese().join("data/memory.db"), b"MA MEMOIRE D'EXEMPLE").unwrap();
        let r = lancer(&m, "Autre", Some(50.0)).unwrap();
        assert!(r.profil_garde && r.memoire_gardee);
        assert_eq!(fs::read_to_string(d.jarvis().join("profil-modules.json")).unwrap(), r#"{"profil": "cousin", "modules": {"voix": "mon-choix"}}"#, "le profil n'est jamais reecrit");
        assert_eq!(fs::read(d.anamnese().join("data/memory.db")).unwrap(), b"MA MEMOIRE D'EXEMPLE", "la memoire est identique a l'octet");
        let s = r.sauvegarde.expect("une sauvegarde est faite avant la reinstallation");
        assert_eq!(fs::read(s.join("Desktop/anamnese/data/memory.db")).unwrap(), b"MA MEMOIRE D'EXEMPLE");
        assert!(fs::read_to_string(s.join("AIOS/jarvis/profil-modules.json")).unwrap().contains("mon-choix"));
        assert_eq!(r.createur, "Camille", "le prenom du nom.json fait foi : la reinstallation ne renomme personne");
    }

    #[test]
    fn une_reinstallation_apres_garder_ma_memoire_la_reprend_et_retire_la_marque() {
        use crate::desinstaller::{chemin_marque, desinstaller, Mode};
        let m = monde(true);
        let premiere = lancer(&m, "Camille", Some(50.0)).unwrap();
        assert!(!premiere.memoire_reprise, "une premiere installation ne reprend rien");
        let d = Dossiers::nouveau(&m.support());
        fs::write(d.jarvis().join("profil-modules.json"), r#"{"profil": "cousin", "modules": {"voix": "mon-choix"}}"#).unwrap();
        fs::write(d.anamnese().join("data/memory.db"), b"MA MEMOIRE D'EXEMPLE").unwrap();
        fs::write(d.jarvis().join("nom.json"), r#"{"nom": "Orion", "createur": "Camille"}"#).unwrap();
        // tout l'etat que le vrai cockpit range dans AIOS/jarvis (la sonde S4b de la relecture) et les sauvegardes d'Anamnese
        let etat: Vec<(PathBuf, &str)> = vec![
            (d.jarvis().join("conversation.json"), "la conversation"),
            (d.jarvis().join("journal.jsonl"), "{\"jour\":1}"),
            (d.jarvis().join("promesses.json"), "[\"je reviens\"]"),
            (d.jarvis().join("cerveau-branche.json"), "{}"),
            (d.maison().join("anamnese-backups/memory-20261126.db"), "sauvegarde d'Anamnese"),
        ];
        for (p, c) in &etat {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        }
        let secret = d.maison().join(".config/jarvis/cle-api-anthropic");
        fs::create_dir_all(secret.parent().unwrap()).unwrap();
        fs::write(&secret, "sk-secret").unwrap();
        let agents = m.racine.path().join("agents");
        let des = desinstaller(&m.support(), &agents, m.racine.path(), &Mode::default()).unwrap();
        assert!(des.memoire_gardee && chemin_marque(&m.support()).exists());
        assert_eq!(des.secrets_retires, vec![".config/jarvis/cle-api-anthropic".to_string()], "la cle d'API est annoncee comme retiree");
        assert!(!est_installe(&d), "le code et les programmes sont partis : Fitra n'est plus installe");
        assert!(!crate::acceptation::valide(&d), "l'acceptation est a refaire");
        assert!(!d.cockpit().join("server.js").exists() && !d.support.join("programmes").exists());
        // la reinstallation par-dessus (les deux gestes sont refaits par `lancer`)
        let r = lancer(&m, "Autre", Some(50.0)).unwrap();
        assert!(r.memoire_reprise && r.memoire_gardee && r.profil_garde, "{r:?}");
        assert_eq!(r.nom_ia, "Orion", "le nom de l'IA est repris");
        assert_eq!(r.createur, "Camille", "le prenom du nom.json fait foi : personne n'est renomme");
        assert_eq!(fs::read(d.anamnese().join("data/memory.db")).unwrap(), b"MA MEMOIRE D'EXEMPLE", "la memoire est identique a l'octet");
        assert!(fs::read_to_string(d.jarvis().join("profil-modules.json")).unwrap().contains("mon-choix"), "le profil n'est pas reecrit");
        assert!(d.cockpit().join("server.js").exists() && est_installe(&d), "le code est remis");
        for (p, c) in &etat {
            assert_eq!(fs::read_to_string(p).unwrap(), *c, "{} est repris tel quel", p.display());
        }
        assert!(!secret.exists(), "la cle d'API a ete retiree par « Garder » : elle est a redonner");
        assert!(!chemin_marque(&m.support()).exists(), "la memoire est reprise : la marque a servi");
        assert!(!lancer(&m, "Autre", Some(50.0)).unwrap().memoire_reprise, "une installation de plus ne reprend plus rien");
    }

    #[test]
    fn une_marque_illisible_n_annonce_pas_de_reprise_mais_est_retiree_et_la_memoire_reste() {
        use crate::desinstaller::{chemin_marque, desinstaller, Mode};
        let m = monde(true);
        lancer(&m, "Camille", Some(50.0)).unwrap();
        let d = Dossiers::nouveau(&m.support());
        fs::write(d.anamnese().join("data/memory.db"), b"MA MEMOIRE").unwrap();
        desinstaller(&m.support(), &m.racine.path().join("agents"), m.racine.path(), &Mode::Garder).unwrap();
        fs::write(chemin_marque(&m.support()), "pas du json").unwrap(); // la marque a ete abimee
        let r = lancer(&m, "Camille", Some(50.0)).unwrap();
        assert!(r.memoire_gardee && !r.memoire_reprise, "une marque illisible ne promet pas une reprise : {r:?}");
        assert!(!chemin_marque(&m.support()).exists(), "la marque abimee est retiree quand meme");
        assert_eq!(fs::read(d.anamnese().join("data/memory.db")).unwrap(), b"MA MEMOIRE", "la memoire, elle, est reprise telle quelle");
    }

    #[test]
    fn deuxieme_passage_a_l_identique_ne_retelecharge_rien() {
        let m = monde(true);
        lancer(&m, "Camille", Some(50.0)).unwrap();
        let avant: Vec<usize> = m.serveurs.iter().map(|s| s.requetes.load(Ordering::SeqCst)).collect();
        lancer(&m, "Camille", Some(50.0)).unwrap();
        let apres: Vec<usize> = m.serveurs.iter().map(|s| s.requetes.load(Ordering::SeqCst)).collect();
        assert_eq!(avant, apres, "aucune requete de plus : tout est deja la et verifie");
    }

    #[test]
    fn un_profil_absent_du_code_est_refuse_et_rien_n_est_ecrit_et_temoin() {
        let m = monde(false); // le code de la copie neutre n'a pas encore le profil « cousin »
        let r = lancer(&m, "Camille", Some(50.0));
        assert!(matches!(r, Err(ErreurInstall::Profil(_))), "{r:?}");
        let d = Dossiers::nouveau(&m.support());
        assert!(!d.jarvis().join("profil-modules.json").exists(), "jamais le profil « complet » par defaut");
        assert!(!est_installe(&d));
        let m2 = monde(true);
        assert!(lancer(&m2, "Camille", Some(50.0)).is_ok(), "temoin : avec le profil, ca passe");
    }

    #[test]
    fn un_dossier_en_lecture_seule_est_refuse_clairement_sans_rien_ecrire() {
        use std::os::unix::fs::PermissionsExt;
        let m = monde(true);
        let ro = m.racine.path().join("lecture-seule");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        let d = Dossiers::nouveau(&ro.join("Fitra"));
        // les deux gestes creent le dossier Fitra : c'est la que le refus doit etre dit, et clairement
        let sha = crate::charte::empreinte_attendue("fr").unwrap();
        let decl = crate::acceptation::Declaration { majeur: true, charte: true, langue: "fr", via: "essai", version_acceptee: None, sha256_vu: Some(&sha) };
        let geste = crate::acceptation::enregistrer(&d, m.racine.path(), &decl);
        let non = AtomicBool::new(false);
        let r = installer(&Entree { dossiers: &d, table: &m.table, createur: "Camille", nom_ia: "", disque_libre_go: Some(50.0), annuler: &non, home: m.racine.path() }, &|_| {});
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        match geste {
            Err(crate::acceptation::ErreurAcc::Espace(t)) => assert!(t.contains("Je ne peux pas creer"), "{t}"),
            autre => panic!("attendu Espace, recu {autre:?}"),
        }
        assert_eq!(r, Err(ErreurInstall::AcceptationAbsente), "sans les gestes, l'installation ne part pas");
        assert!(!ro.join("Fitra").exists());
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0));
    }

    #[test]
    fn un_dossier_fitra_a_nous_devenu_en_lecture_seule_est_refuse_aussi() {
        use std::os::unix::fs::PermissionsExt;
        let m = monde(true);
        let ro = m.support();
        let d = Dossiers::nouveau(&ro);
        accepter_pour_essai(&d, m.racine.path()); // il est a nous (cree et marque par nous), les deux gestes sont faits
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        let non = AtomicBool::new(false);
        let r = installer(&Entree { dossiers: &d, table: &m.table, createur: "Camille", nom_ia: "", disque_libre_go: Some(50.0), annuler: &non, home: m.racine.path() }, &|_| {});
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        match r {
            Err(ErreurInstall::Espace(t)) => assert!(t.contains("Je ne peux pas ecrire"), "{t}"),
            autre => panic!("attendu Espace, recu {autre:?}"),
        }
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0));
    }

    #[test]
    fn un_dossier_fitra_qui_existe_sans_notre_marqueur_est_refuse_et_rien_n_est_touche() {
        let m = monde(true);
        fs::create_dir_all(m.support()).unwrap();
        fs::write(m.support().join("donnees-d-une-autre-appli.txt"), "a eux").unwrap();
        let r = lancer(&m, "Camille", Some(50.0));
        assert!(matches!(&r, Err(ErreurInstall::Espace(t)) if t.contains("ne vient pas de moi")), "{r:?}");
        assert!(!m.support().join(".fitra-support").exists(), "il n'est jamais marque comme le notre");
        assert_eq!(fs::read_to_string(m.support().join("donnees-d-une-autre-appli.txt")).unwrap(), "a eux");
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0), "rien n'est telecharge");
        // un lien : refuse aussi, et la cible reste vide
        let m2 = monde(true);
        let documents = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(documents.path(), m2.support()).unwrap();
        let r2 = lancer(&m2, "Camille", Some(50.0));
        assert!(matches!(&r2, Err(ErreurInstall::Espace(t)) if t.contains("est un lien")), "{r2:?}");
        assert!(fs::read_dir(documents.path()).unwrap().next().is_none(), "rien n'est ecrit dans la cible du lien");
    }

    fn entree_sans_geste<'a>(m: &'a Monde, d: &'a Dossiers, non: &'a AtomicBool) -> Entree<'a> {
        Entree { dossiers: d, table: &m.table, createur: "Camille", nom_ia: "", disque_libre_go: Some(50.0), annuler: non, home: m.racine.path() }
    }

    #[test]
    fn sans_les_deux_gestes_du_premier_lancement_rien_ne_part_ni_la_mesure_ni_l_installation() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        let non = AtomicBool::new(false);
        let r = installer(&entree_sans_geste(&m, &d, &non), &|_| {});
        assert_eq!(r, Err(ErreurInstall::AcceptationAbsente));
        let r2 = preparer_outil_de_mesure(&entree_sans_geste(&m, &d, &non), &|_| {});
        assert_eq!(r2, Err(ErreurInstall::AcceptationAbsente), "la mesure ecrit le dossier et telecharge Node : elle est gardee aussi");
        assert!(!m.support().exists(), "aucun dossier cree");
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0), "rien n'est telecharge");
        // temoin : une fois les deux gestes faits, la mesure puis l'installation passent
        accepter_pour_essai(&d, m.racine.path());
        assert!(preparer_outil_de_mesure(&entree_sans_geste(&m, &d, &non), &|_| {}).is_ok());
        assert!(installer(&entree_sans_geste(&m, &d, &non), &|_| {}).is_ok());
    }

    #[test]
    fn une_acceptation_d_une_ancienne_charte_ferme_la_porte_a_une_installation_existante() {
        let m = monde(true);
        lancer(&m, "Camille", Some(50.0)).unwrap();
        let d = Dossiers::nouveau(&m.support());
        let f = m.support().join(crate::acceptation::FICHIER);
        let v = crate::acceptation::version_charte();
        fs::write(&f, fs::read_to_string(&f).unwrap().replace(&v, "provisoire-ancienne")).unwrap();
        let non = AtomicBool::new(false);
        assert_eq!(installer(&entree_sans_geste(&m, &d, &non), &|_| {}), Err(ErreurInstall::AcceptationAbsente));
    }

    #[test]
    fn le_journal_et_l_etat_n_ecrivent_jamais_dans_un_dossier_qui_n_est_pas_a_nous() {
        let racine = tempfile::tempdir().unwrap();
        // un dossier d'un autre (sans marqueur) et la cible d'un lien : ni journal, ni etat, ni port memorise
        let autre = Dossiers::nouveau(&racine.path().join("Fitra"));
        fs::create_dir_all(&autre.support).unwrap();
        noter_etat(&autre, "espace", "debut");
        journaliser(&autre, "espace debut");
        marquer(&autre, "installe", serde_json::Value::Bool(true));
        assert!(fs::read_dir(&autre.support).unwrap().next().is_none(), "rien n'est ecrit chez un autre");
        let cible = tempfile::tempdir().unwrap();
        fs::write(cible.path().join(".fitra-support"), crate::espace::CONTENU_MARQUEUR).unwrap(); // meme marque, mais c'est un lien
        let lien = Dossiers::nouveau(&racine.path().join("Lien"));
        std::os::unix::fs::symlink(cible.path(), &lien.support).unwrap();
        noter_etat(&lien, "espace", "debut");
        journaliser(&lien, "x");
        assert!(!cible.path().join("installation.json").exists() && !cible.path().join("journal.log").exists(), "rien a travers un lien");
        // temoin : chez nous, on ecrit
        let chez_nous = Dossiers::nouveau(&racine.path().join("Chez-nous"));
        crate::espace::prendre_le_dossier(&chez_nous, racine.path()).unwrap();
        noter_etat(&chez_nous, "espace", "debut");
        assert!(chez_nous.etat().exists());
    }

    #[test]
    fn un_second_installateur_est_refuse_tant_que_le_premier_tient_le_verrou_et_temoin() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        crate::espace::prendre_le_dossier(&d, m.racine.path()).unwrap();
        let premier = verrouiller(&d).unwrap();
        let r = lancer(&m, "Camille", Some(50.0));
        assert_eq!(r, Err(ErreurInstall::DejaEnCours));
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0), "le second ne telecharge rien");
        drop(premier);
        assert!(lancer(&m, "Camille", Some(50.0)).is_ok(), "temoin : le verrou relache, l'installation passe");
        assert!(lancer(&m, "Camille", Some(50.0)).is_ok(), "et le verrou est relache a la fin de chaque installation");
    }

    #[test]
    fn annuler_entre_deux_etapes_arrete_avant_la_suite() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        accepter_pour_essai(&d, m.racine.path());
        let drapeau = AtomicBool::new(false);
        let r = installer(&Entree { dossiers: &d, table: &m.table, createur: "Camille", nom_ia: "", disque_libre_go: Some(50.0), annuler: &drapeau, home: m.racine.path() }, &|ev| {
            if ev.etape == "modele" && ev.etat == "fait" {
                drapeau.store(true, Ordering::SeqCst); // l'utilisateur annule une fois TOUS les telechargements finis (la suite n'a plus de reseau)
            }
        });
        assert_eq!(r, Err(ErreurInstall::Annule));
        assert!(!est_installe(&d));
        assert!(!d.anamnese().join("data/memory.db").exists() && !d.jarvis().join("nom.json").exists(), "rien apres l'annulation");
    }

    #[test]
    fn peu_d_espace_ou_espace_inconnu_est_refuse_avant_tout_telechargement() {
        let m = monde(true);
        assert!(matches!(lancer(&m, "Camille", Some(0.0)), Err(ErreurInstall::Disque { .. })));
        assert!(matches!(lancer(&m, "Camille", None), Err(ErreurInstall::Disque { .. })), "non mesure = refus");
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0), "rien n'est telecharge");
    }

    #[test]
    fn une_somme_fausse_dans_la_table_arrete_tout_et_ne_laisse_aucun_programme() {
        let mut m = monde(true);
        m.table.paquets[1].sha256 = somme_octets(b"pas le bon python");
        let r = lancer(&m, "Camille", Some(50.0));
        assert!(matches!(&r, Err(ErreurInstall::Telechargement { id, .. }) if id == "python"), "{r:?}");
        let d = Dossiers::nouveau(&m.support());
        assert!(!d.programme(&m.table, "python").exists(), "le programme faux n'est jamais installe");
        assert!(!est_installe(&d));
    }

    #[test]
    fn un_prenom_invalide_est_refuse_avant_tout_telechargement() {
        let m = monde(true);
        for mauvais in ["", "../x", "a;rm -rf", "1abc", "x\ny"] {
            let r = lancer(&m, mauvais, Some(50.0));
            assert!(matches!(r, Err(ErreurInstall::Createur(_))), "{mauvais:?} : {r:?}");
        }
        assert!(m.serveurs.iter().all(|s| s.requetes.load(Ordering::SeqCst) == 0), "un prenom refuse ne coute aucun telechargement");
    }

    #[test]
    fn si_la_naissance_n_ecrit_pas_le_dictionnaire_l_installation_s_arrete_avant_le_demarrage_et_temoin() {
        // une naissance qui ecrit le nom mais PAS le dictionnaire du filtre : le cockpit ne doit jamais pouvoir demarrer
        let sans_dictionnaire = "import argparse, json, os\na = argparse.ArgumentParser(); a.add_argument('--createur'); a.add_argument('--nom', default='')\no = a.parse_args()\nj = os.path.join(os.path.expanduser('~'), 'AIOS', 'jarvis'); os.makedirs(j, exist_ok=True)\njson.dump({'nom': o.nom, 'createur': o.createur}, open(os.path.join(j, 'nom.json'), 'w'))\n";
        let m = monde_avec(true, Some(sans_dictionnaire));
        let r = lancer(&m, "Camille", Some(50.0));
        assert!(matches!(r, Err(ErreurInstall::Naissance(_))), "{r:?}");
        let d = Dossiers::nouveau(&m.support());
        assert!(!est_installe(&d) && !dictionnaire_present(&d.jarvis()));
        let m2 = monde(true);
        assert!(lancer(&m2, "Camille", Some(50.0)).is_ok(), "temoin : avec un vrai dictionnaire ca passe");
    }

    #[test]
    fn annuler_pendant_l_installation_arrete_proprement() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        accepter_pour_essai(&d, m.racine.path());
        let oui = AtomicBool::new(true);
        let r = installer(&Entree { dossiers: &d, table: &m.table, createur: "Camille", nom_ia: "", disque_libre_go: Some(50.0), annuler: &oui, home: m.racine.path() }, &|_| {});
        assert_eq!(r, Err(ErreurInstall::Annule));
        assert!(!est_installe(&d));
    }

    #[test]
    fn la_sauvegarde_n_a_lieu_que_s_il_y_a_quelque_chose_a_sauver() {
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(s.path());
        assert_eq!(sauvegarder_avant(&d), Ok(None));
        fs::create_dir_all(d.jarvis()).unwrap();
        fs::write(d.jarvis().join("nom.json"), "{}").unwrap();
        let sauv = sauvegarder_avant(&d).unwrap().unwrap();
        assert!(sauv.join("AIOS/jarvis/nom.json").exists());
        let sauv2 = sauvegarder_avant(&d).unwrap().unwrap();
        assert_ne!(sauv, sauv2, "deux sauvegardes dans la meme seconde ne s'ecrasent pas");
    }

    #[test]
    fn une_sauvegarde_par_table_et_trois_au_plus_sans_toucher_au_reste_et_temoin() {
        let s = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(s.path());
        fs::create_dir_all(d.jarvis()).unwrap();
        fs::write(d.jarvis().join("nom.json"), "{}").unwrap();
        let a = sauvegarder_pour(&d, "table-1").unwrap().unwrap();
        assert_eq!(sauvegarder_pour(&d, "table-1").unwrap(), Some(a.clone()), "une 2e tentative de la meme mise a niveau ne recopie rien");
        let nombre = || fs::read_dir(d.sauvegardes()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("20")).count();
        assert_eq!(nombre(), 1);
        // a cote : un dossier de la personne et un lien, jamais touches
        fs::create_dir_all(d.sauvegardes().join("a-moi")).unwrap();
        let ailleurs = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(ailleurs.path(), d.sauvegardes().join("20000101-000000")).unwrap();
        for k in ["table-2", "table-3", "table-4", "table-5"] {
            std::thread::sleep(std::time::Duration::from_millis(5));
            sauvegarder_pour(&d, k).unwrap().unwrap();
        }
        assert!(nombre() <= SAUVEGARDES_GARDEES + 1, "trois sauvegardes au plus (plus le lien, jamais suivi ni retire) : {}", nombre());
        // la plus ancienne (celle de table-1) est retiree : son NOM peut revenir (une sauvegarde de la meme seconde le reprend), pas sa cle
        let cles: Vec<String> = fs::read_dir(d.sauvegardes()).unwrap().flatten().filter_map(|e| fs::read_to_string(e.path().join(".table")).ok()).map(|c| c.trim().to_string()).collect();
        assert!(!cles.contains(&"table-1".to_string()), "la plus ancienne est retiree : {cles:?}");
        let _ = &a;
        assert!(d.sauvegardes().join("a-moi").exists() && d.sauvegardes().join("20000101-000000").exists() && ailleurs.path().exists());
        // temoin : sauvegarder_avant (sans cle) en refait une a chaque fois
        let x = sauvegarder_avant(&d).unwrap().unwrap();
        let y = sauvegarder_avant(&d).unwrap().unwrap();
        assert_ne!(x, y);
        assert_ne!(cle_de_table(&monde(true).table), "", "une table a une cle");
    }

    #[test]
    fn une_mise_a_niveau_ne_demande_que_l_espace_de_ce_qui_manque_et_temoin() {
        let m = monde(true);
        lancer(&m, "Yacine", Some(50.0)).unwrap();
        // tout est deja a la table : presque aucun espace libre ne suffit
        assert!(lancer(&m, "", Some(0.000_001)).is_ok(), "rien ne manque : rien a demander");
        // temoin : une installation neuve avec le meme espace est refusee
        let neuve = monde(true);
        assert!(matches!(lancer(&neuve, "Yacine", Some(0.000_001)), Err(ErreurInstall::Disque { .. })));
    }

    #[test]
    fn la_memoire_se_cree_avec_le_python_du_venv_jamais_l_interprete_nu() {
        // (l'essai reel sur un second compte) memory.py importe numpy, qui n'est que dans le venv : l'interprete nu echouait
        // (« No module named 'numpy' »). Temoin : sans le python du venv, l'etape refuse et le dit, au lieu de passer par l'interprete nu.
        let m = monde(true);
        lancer(&m, "Camille", Some(50.0)).unwrap();
        let d = Dossiers::nouveau(&m.support());
        fs::remove_file(d.anamnese().join("data/memory.db")).unwrap();
        fs::remove_file(d.anamnese().join(".venv/bin/python")).unwrap();
        let non = AtomicBool::new(false);
        let e = Entree { dossiers: &d, table: &m.table, createur: "Camille", nom_ia: "", disque_libre_go: Some(50.0), annuler: &non, home: m.racine.path() };
        let r = etape_memoire(&e);
        assert!(matches!(&r, Err(ErreurInstall::Memoire(t)) if t.contains("venv d'Anamnese manque")), "{r:?}");
        assert!(!d.anamnese().join("data/memory.db").exists(), "aucune base creee par l'interprete nu");
    }

    #[test]
    fn la_coupure_en_plein_telechargement_puis_la_relance_terminent() {
        let mut m = monde(true);
        // le paquet « deps » est servi par un serveur qui coupe sa premiere reponse
        let deps_octets = {
            let mut gros = b"# un faux numpy assez gros pour etre coupe en route (300 ko de commentaire : un module Python valide)\n#".to_vec();
            gros.extend(std::iter::repeat(b'x').take(300_000));
            gros.push(b'\n');
            let d = tar_a_la_main(&[("node_modules/three/package.json", b"{}"), ("venvs/.venv/site-packages/numpy/__init__.py", &gros)]);
            d
        };
        let s = serveur(deps_octets.clone(), Some(100_000), false);
        m.table.paquets[4] = Paquet { id: "deps".into(), url: crate::telecharger::tests::url(&s), sha256: somme_octets(&deps_octets), taille: deps_octets.len() as u64, strip: 0, dest: "programmes/deps".into(), verifie: None };
        m.serveurs.push(s);
        let r1 = lancer(&m, "Camille", Some(50.0));
        assert!(matches!(&r1, Err(ErreurInstall::Telechargement { id, .. }) if id == "deps"), "{r1:?}");
        let d = Dossiers::nouveau(&m.support());
        assert!(!est_installe(&d), "une installation coupee n'est jamais dite faite");
        let r2 = lancer(&m, "Camille", Some(50.0));
        assert!(r2.is_ok(), "la relance reprend et termine : {r2:?}");
        assert!(est_installe(&d));
    }

    fn etat_des_etapes(d: &Dossiers) -> Vec<(String, String)> {
        lire_etat(d)["etapes"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect()).unwrap_or_default()
    }

    #[test]
    fn un_arret_entre_deux_paquets_est_dit_arrete_par_la_personne_pas_un_echec_et_la_relance_reprend_sans_rien_retelecharger() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        accepter_pour_essai(&d, m.racine.path());
        let drapeau = AtomicBool::new(false);
        let r = installer(&entree_sans_geste(&m, &d, &drapeau), &|ev| {
            if ev.etape == "paquet:python" && ev.etat == "fait" {
                drapeau.store(true, Ordering::SeqCst); // la personne appuie sur « Retour » apres Python, avant Ollama
            }
        });
        assert_eq!(r, Err(ErreurInstall::Annule));
        assert!(!est_installe(&d), "une installation arretee n'est jamais dite installee");
        let etat = lire_etat(&d);
        assert_eq!(etat["arret"], "personne", "l'etat dit qui a arrete");
        assert_ne!(etat["installe"], true);
        let etapes = etat_des_etapes(&d);
        assert!(etapes.contains(&("paquet:ollama".to_string(), "arretee".to_string())), "l'etape arretee est nommee : {etapes:?}");
        assert!(etapes.iter().all(|(_, e)| e != "erreur"), "un arret n'est PAS un echec : {etapes:?}");
        assert!(fs::read_to_string(d.journal()).unwrap().contains("arretee par la personne"), "le journal le dit aussi");
        assert!(d.programme(&m.table, "python").exists(), "ce qui etait fini reste");
        assert!(!d.programme(&m.table, "ollama").exists() && !d.anamnese().join("data/memory.db").exists(), "rien apres l'arret");
        let python_avant = m.serveurs[1].requetes.load(Ordering::SeqCst);
        // la relance : le drapeau est a zero, elle termine, et ce qui etait en place n'est pas retelecharge
        let non = AtomicBool::new(false);
        assert!(installer(&entree_sans_geste(&m, &d, &non), &|_| {}).is_ok(), "la relance termine");
        assert!(est_installe(&d));
        assert_eq!(lire_etat(&d)["arret"], serde_json::Value::Null, "le souvenir de l'arret est efface a la relance");
        assert_eq!(m.serveurs[1].requetes.load(Ordering::SeqCst), python_avant, "Python, deja installe et verifie, n'est pas retelecharge");
    }

    #[test]
    fn un_arret_apres_le_telechargement_garde_l_archive_et_n_extrait_pas() {
        let m = monde(true);
        let d = Dossiers::nouveau(&m.support());
        accepter_pour_essai(&d, m.racine.path());
        let somme_deps = m.table.paquet("deps").unwrap().sha256.clone();
        let archive = crate::telecharger::chemin_final(&d.telechargements(), "deps", &somme_deps);
        let drapeau = AtomicBool::new(false);
        let r = installer(&entree_sans_geste(&m, &d, &drapeau), &|ev| {
            // le dernier « progres » du telechargement de deps : l'archive verifiee vient d'etre posee, l'extraction n'a pas commence
            if ev.etape == "paquet:deps" && ev.etat == "progres" && archive.exists() {
                drapeau.store(true, Ordering::SeqCst);
            }
        });
        assert_eq!(r, Err(ErreurInstall::Annule));
        assert!(archive.exists(), "l'archive verifiee est gardee pour la relance");
        assert!(!d.programme(&m.table, "deps").exists(), "rien n'est extrait apres la demande d'arret");
        assert_eq!(lire_etat(&d)["arret"], "personne");
        let avant = m.serveurs[4].requetes.load(Ordering::SeqCst);
        let non = AtomicBool::new(false);
        assert!(installer(&entree_sans_geste(&m, &d, &non), &|_| {}).is_ok());
        assert_eq!(m.serveurs[4].requetes.load(Ordering::SeqCst), avant, "l'archive gardee n'est pas retelechargee");
        assert!(est_installe(&d));
    }

    #[test]
    fn un_arret_en_plein_telechargement_laisse_un_part_qui_reprend_a_la_relance() {
        let mut m = monde(true);
        let deps_octets = {
            let mut gros = b"# un faux numpy assez gros pour etre arrete en route (300 ko de commentaire : un module Python valide)\n#".to_vec();
            gros.extend(std::iter::repeat(b'x').take(300_000));
            gros.push(b'\n');
            tar_a_la_main(&[("node_modules/three/package.json", b"{}"), ("venvs/.venv/site-packages/numpy/__init__.py", &gros)])
        };
        let s = serveur_qui_attend(deps_octets.clone(), 100_000);
        m.table.paquets[4] = Paquet { id: "deps".into(), url: crate::telecharger::tests::url(&s), sha256: somme_octets(&deps_octets), taille: deps_octets.len() as u64, strip: 0, dest: "programmes/deps".into(), verifie: None };
        m.serveurs.push(s);
        let d = Dossiers::nouveau(&m.support());
        accepter_pour_essai(&d, m.racine.path());
        let part = crate::telecharger::chemin_final(&d.telechargements(), "deps", &somme_octets(&deps_octets)).with_extension("part");
        let drapeau = AtomicBool::new(false);
        let r = std::thread::scope(|sc| {
            // « Retour » une fois une partie de l'archive recue
            sc.spawn(|| {
                for _ in 0..200 {
                    if fs::metadata(&part).map(|x| x.len() > 0).unwrap_or(false) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                drapeau.store(true, Ordering::SeqCst);
            });
            installer(&entree_sans_geste(&m, &d, &drapeau), &|_| {})
        });
        assert_eq!(r, Err(ErreurInstall::Annule), "l'arret en plein telechargement est « annule », pas une erreur de telechargement");
        let gardes = fs::metadata(&part).map(|x| x.len()).unwrap_or(0);
        assert!(gardes > 0 && gardes < deps_octets.len() as u64, "le .part partiel reste pour la reprise ({gardes} octets)");
        assert!(!est_installe(&d));
        let etat = lire_etat(&d);
        assert_eq!(etat["arret"], "personne");
        assert!(etat_des_etapes(&d).contains(&("paquet:deps".to_string(), "arretee".to_string())), "{:?}", etat_des_etapes(&d));
        // la relance reprend ce qui etait garde (un Range) et termine
        let non = AtomicBool::new(false);
        assert!(installer(&entree_sans_geste(&m, &d, &non), &|_| {}).is_ok(), "la relance reprend et termine");
        assert_eq!(m.serveurs.last().unwrap().avec_range.load(Ordering::SeqCst), 1, "la reprise ne demande que la fin du fichier");
        assert!(est_installe(&d));
        assert_eq!(lire_etat(&d)["arret"], serde_json::Value::Null);
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------

/// Le meme verrou sous Windows : `File::try_lock` (LockFileEx exclusif), relache a la fermeture du fichier, donc aussi si le processus
/// meurt.
#[cfg(windows)]
pub fn verrouiller(d: &Dossiers) -> Result<Verrou, ErreurInstall> {
    let f = fs::OpenOptions::new().create(true).write(true).truncate(false).open(d.support.join(".installation.verrou")).map_err(|x| ErreurInstall::Espace(format!("Je ne peux pas ecrire dans {} : {x}", d.support.display())))?;
    if f.try_lock().is_err() {
        return Err(ErreurInstall::DejaEnCours);
    }
    Ok(Verrou(f))
}

/// Sous Windows, la mesure de la machine est faite par windows/installer-fitra.ps1 lui-meme (WSL2, virtualisation, memoire, disque) :
/// l'outil de mesure du Mac (Node, vendor/examen.js) n'existe pas, l'appli le dit. La porte des deux gestes passe d'abord, comme sur Mac.
#[cfg(windows)]
pub fn preparer_outil_de_mesure(e: &Entree, _rap: &dyn Fn(Evenement)) -> Result<(), ErreurInstall> {
    if !crate::acceptation::valide(e.dossiers) {
        return Err(ErreurInstall::AcceptationAbsente);
    }
    Err(ErreurInstall::PasSousWindows(crate::windows::PAS_SOUS_WINDOWS.to_string()))
}

/// Sous Windows, l'installation passe par le lanceur windows/lancer-en-admin.ps1 (une UAC) puis windows/installer-fitra.ps1 ; la
/// progression vient d'installation.json et de journal.log (crate::windows::installateur). La porte des deux gestes passe d'abord.
#[cfg(windows)]
pub fn installer(e: &Entree, rap: &dyn Fn(Evenement)) -> Result<Installe, ErreurInstall> {
    if !crate::acceptation::valide(e.dossiers) {
        return Err(ErreurInstall::AcceptationAbsente);
    }
    crate::windows::installateur::installer(e.dossiers, e.createur, rap)
}
