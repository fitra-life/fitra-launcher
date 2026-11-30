//! La desinstallation propre : on arrete par PID, on retire le demarrage a la session, puis, selon le choix de la personne :
//!  - `Garder` (le choix par defaut) : le code, les programmes, les modeles et les secrets (cles d'API, jetons : a redonner) partent ; TOUT
//!    L'ETAT de l'IA (memoire, conversation, promesses, profil, nom, atelier, sauvegardes...) RESTE dans le dossier Fitra, marque
//!    (`memoire-gardee.json`) pour qu'une reinstallation le reprenne ;
//!  - `ToutEffacer` : tout part, memoire comprise, mais seulement apres que la personne a TAPE le nom de l'IA.
//!
//! Apres un `ToutEffacer`, il ne reste QUE l'appli elle-meme (que l'utilisateur glisse a la corbeille). Rien n'est installe hors du
//! dossier d'Application Support : ni service, ni element de demarrage permanent, ni cle, ni fichier de preferences.
//!
//! Gardes :
//!  1. on ne supprime qu'un dossier qui porte notre marqueur `.fitra-support` (de la bonne forme) ;
//!  2. jamais un dossier qui contient le HOME de l'utilisateur, ni la racine, ni le HOME lui-meme ; un HOME vide, relatif ou egal a `/`
//!     est refuse (sinon la garde 2 ne verrait rien) ;
//!  3. jamais un lien (ni un parent-lien sous le HOME) ;
//!  4. dans le dossier, on n'efface qu'une LISTE FERMEE d'entrees portant nos noms ; le dossier lui-meme n'est retire que s'il est
//!     vide ensuite. Ce qui n'est pas a nous reste et est rapporte ;
//!  5. `Garder` ne retire qu'une liste fermee de CODE et de ce qui se regenere (`DOSSIERS_DE_CODE` elagues, `.venv*`, `node_modules`, caches, marques
//!     d'installation) plus les SECRETS nommes (`SECRETS_A_RETIRER`) ; TOUT LE RESTE de `maison/` reste : on connait le code, pas tout l'etat de l'IA ;
//!  6. `ToutEffacer` sans le nom de l'IA tape tel quel est REFUSE avant tout geste (pas meme un processus arrete).
use crate::cockpit::{arreter_anciens, Dossiers};
use crate::demarrage;
use crate::espace;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Ce que la personne a choisi. Le choix par defaut garde la memoire.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// Le code et les programmes partent ; la memoire, le profil, le nom et les sauvegardes restent, marques.
    Garder,
    /// Tout part, memoire comprise. N'agit qu'avec le nom de l'IA tape par la personne.
    ToutEffacer { nom_tape: String },
}
impl Default for Mode {
    fn default() -> Mode {
        Mode::Garder
    }
}

/// Ce qu'on demande de taper quand l'IA n'a pas (encore) de nom.
pub const MOT_SANS_NOM: &str = "effacer";

#[derive(Debug, PartialEq)]
pub enum ErreurDes {
    PasUnDossierFitra(String),
    TropLarge(String),
    HomeInvalide(String),
    Lien(String),
    Disque(String),
    /// « Tout effacer » sans le nom de l'IA tape : rien n'a ete fait. Porte ce qu'il faut taper.
    Confirmation(String),
    /// Le texte du choix n'est ni « garder » ni « tout » (une page ou un script qui se trompe ne devient jamais « tout effacer »).
    ModeInconnu(String),
    /// « Exporter d'abord » n'existe pas encore (la section Sauvegarde n'est pas la) : on refuse au lieu de faire semblant.
    ExportIndisponible, #[cfg(windows)] PasSousWindows(String),
}
impl std::fmt::Display for ErreurDes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ErreurDes::Confirmation(attendu) => write!(f, "Pour tout effacer, tape le nom de l'IA : « {attendu} ». Rien n'a ete efface."),
            ErreurDes::ExportIndisponible => write!(f, "L'export de la memoire n'existe pas encore dans cette version (la section Sauvegarde). Choisis « Garder ma memoire » : elle reste sur ce Mac. Rien n'a ete efface."),
            ErreurDes::ModeInconnu(m) => write!(f, "Choix inconnu : « {m} ». Rien n'a ete efface."),
            autre => write!(f, "{:?}", autre),
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Rapport {
    pub processus_arretes: Vec<i32>,
    pub demarrage_retire: bool,
    pub dossier_supprime: bool,
    /// `Garder` : de la memoire a ete laissee (et marquee) sur ce Mac.
    pub memoire_gardee: bool,
    /// Ce qui a ete laisse, premier niveau de `maison/`.
    pub gardes: Vec<String>,
    /// Les fichiers de secrets (cles d'API, jetons) retires meme par `Garder` : a redonner apres une reinstallation. Chemins relatifs a `maison/`.
    pub secrets_retires: Vec<String>,
    /// L'element « Fitra » (le mot de passe du trousseau de la maison) a ete retire du trousseau de la personne.
    pub element_retire: bool,
    /// Les caches et donnees de navigateur que macOS et WebKit ecrivent POUR l'appli (hors du dossier Fitra), retires.
    pub restes_systeme_retires: Vec<String>,
    /// Ce qui existe encore apres et ne devrait pas (doit etre vide). La memoire gardee n'en fait pas partie.
    pub restes: Vec<String>,
}

/// La marque laissee par `Garder` : « une memoire t'attend ». Lue par la reinstallation, qui la reprend puis la retire.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct MemoireGardee {
    pub version: u32,
    pub nom_ia: String,
    pub date: String,
    pub gardes: Vec<String>,
    #[serde(default)]
    pub secrets_retires: Vec<String>,
}

/// Traduit le choix de la page ou de la ligne de commande. Un choix inconnu est refuse : jamais « tout effacer » par defaut.
pub fn mode_depuis_texte(mode: &str, nom_tape: &str) -> Result<Mode, ErreurDes> {
    match mode {
        "garder" => Ok(Mode::Garder),
        "tout" => Ok(Mode::ToutEffacer { nom_tape: nom_tape.to_string() }),
        "exporter" => Err(ErreurDes::ExportIndisponible),
        autre => Err(ErreurDes::ModeInconnu(autre.to_string())),
    }
}

/// Le nom que l'IA s'est choisi (`nom.json`), vide si elle n'en a pas encore.
pub fn nom_de_l_ia(support: &Path) -> String {
    let d = Dossiers::nouveau(support);
    std::fs::read_to_string(d.jarvis().join("nom.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["nom"].as_str().map(|s| s.trim().to_string()))
        .unwrap_or_default()
}

/// Le choix de la ligne de commande : `--desinstaller` garde la memoire ; `--tout-effacer <nom>` efface tout si le nom est le bon.
/// `--tout-effacer` sans nom n'est PAS « garder » en silence : c'est une confirmation vide, donc refusee.
pub fn mode_depuis_args(args: &[String]) -> Mode {
    match args.iter().position(|a| a == "--tout-effacer") {
        Some(i) => Mode::ToutEffacer { nom_tape: args.get(i + 1).filter(|n| !n.starts_with("--")).cloned().unwrap_or_default() },
        None => Mode::Garder,
    }
}

/// Ce que la personne doit taper pour tout effacer : le nom de l'IA, ou `MOT_SANS_NOM` si elle n'en a pas.
pub fn nom_de_confirmation(support: &Path) -> String {
    Some(nom_de_l_ia(support)).filter(|n| !n.is_empty()).unwrap_or_else(|| MOT_SANS_NOM.to_string())
}

/// Garde 6 : « Tout effacer » demande le nom de l'IA tape (espaces autour et majuscules ne comptent pas : c'est un geste, pas un mot de passe).
pub fn verifier_mode(support: &Path, mode: &Mode) -> Result<(), ErreurDes> {
    if let Mode::ToutEffacer { nom_tape } = mode {
        let attendu = nom_de_confirmation(support);
        if nom_tape.trim().to_lowercase() != attendu.to_lowercase() {
            return Err(ErreurDes::Confirmation(attendu));
        }
    }
    Ok(())
}

pub fn chemin_marque(support: &Path) -> PathBuf {
    support.join(espace::MARQUE_MEMOIRE)
}

/// La marque d'une memoire gardee, si elle est dans un dossier a nous et lisible.
pub fn lire_marque(d: &Dossiers) -> Option<MemoireGardee> {
    let chez_nous = espace::porte_notre_marqueur(&d.support) && std::fs::symlink_metadata(&d.support).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false);
    if !chez_nous {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(chemin_marque(&d.support)).ok()?).ok()
}

/// Ce que macOS et WebKit ecrivent pour l'appli, hors du dossier Fitra : caches, donnees du navigateur integre (les reglages de
/// la page du cockpit y vivent), etat de fenetre, preferences. Des chemins EXACTS construits sur l'identifiant de l'appli, jamais
/// un motif.
pub fn restes_systeme(home: &Path) -> Vec<PathBuf> {
    let id = demarrage::ETIQUETTE;
    vec![
        home.join(format!("Library/Caches/{id}")),
        home.join(format!("Library/WebKit/{id}")),
        home.join(format!("Library/HTTPStorages/{id}")),
        home.join(format!("Library/Saved Application State/{id}.savedState")),
        home.join(format!("Library/Preferences/{id}.plist")),
        home.join(format!("Library/Application Support/{id}")),
        home.join(format!("Library/Logs/{id}")),
    ]
}

/// Retire ces restes (un lien est retire sans etre suivi). Rend ce qui a ete retire.
#[cfg(unix)] pub fn retirer_restes_systeme(home: &Path) -> Vec<String> {
    let mut retires = vec![];
    for p in restes_systeme(home) {
        if let Ok(m) = std::fs::symlink_metadata(&p) {
            let ok = if m.is_dir() { std::fs::remove_dir_all(&p).is_ok() } else { std::fs::remove_file(&p).is_ok() };
            if ok {
                retires.push(p.display().to_string());
            }
        }
    }
    retires
}

fn vrai_dossier(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false)
}

/// Vrai si `rel` existe sous `base` SANS passer par un lien (un lien au milieu du chemin n'est pas « notre » memoire).
fn existe_sans_lien(base: &Path, rel: &str) -> bool {
    let mut p = base.to_path_buf();
    let composants: Vec<&str> = rel.split('/').collect();
    for (i, c) in composants.iter().enumerate() {
        p.push(c);
        match std::fs::symlink_metadata(&p) {
            Err(_) => return false,
            Ok(m) => {
                if i + 1 < composants.len() && !(m.is_dir() && !m.file_type().is_symlink()) {
                    return false;
                }
            }
        }
    }
    true
}

/// Dans un dossier de code, ce qui se regenere (retire en entier).
fn est_regenerable(nom: &str) -> bool {
    espace::REGENERABLE.contains(&nom) || nom.starts_with(espace::PREFIXE_ENVIRONNEMENT)
}

/// Elague un dossier de CODE : rend (ce qui part, vrai si quelque chose reste). Reste : les dossiers `data` (a toute profondeur) et les
/// fichiers d'etat (`*.jsonl`, `*.db`...) ; part : tout le reste, les environnements et caches en entier. Un lien n'est jamais suivi :
/// il part lui seul. Un dossier qui ne garde rien part en entier.
fn plan_code(dir: &Path) -> (Vec<PathBuf>, bool) {
    let mut retirer = vec![];
    let mut reste = false;
    let Ok(entrees) = std::fs::read_dir(dir) else { return (retirer, false) };
    for e in entrees.flatten() {
        let nom = e.file_name().to_string_lossy().to_string();
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        // (symlink_metadata : un lien n'est PAS un dossier ici ; il tombe dans la branche des fichiers et part, lui seul, sans etre suivi)
        if est_regenerable(&nom) {
            retirer.push(p);
        } else if m.is_dir() {
            if nom == espace::DOSSIER_D_ETAT {
                reste = true;
            } else {
                let (mut sous, garde) = plan_code(&p);
                if garde {
                    retirer.append(&mut sous);
                    reste = true;
                } else {
                    retirer.push(p);
                }
            }
        } else if espace::SUFFIXES_D_ETAT.iter().any(|s| nom.ends_with(s)) {
            reste = true;
        } else {
            retirer.push(p);
        }
    }
    (retirer, reste)
}

/// Vrai s'il reste quelque chose sous `p` une fois `retire` retire (un lien n'est jamais « notre » etat).
fn reste_apres(p: &Path, retire: &std::collections::HashSet<PathBuf>) -> bool {
    if retire.contains(p) {
        return false;
    }
    match std::fs::symlink_metadata(p) {
        Err(_) => false,
        Ok(m) if m.file_type().is_symlink() => false,
        Ok(m) if m.is_dir() => std::fs::read_dir(p).map(|es| es.flatten().any(|e| reste_apres(&e.path(), retire))).unwrap_or(false),
        Ok(_) => true,
    }
}

/// Ce que `Garder` fait de `maison/`.
#[derive(Debug, Default)]
struct Plan {
    /// Ce qui part : le code (elague), les environnements, les caches, les marques d'installation, les secrets.
    retirer: Vec<PathBuf>,
    /// Les secrets qui partent (chemins relatifs a `maison/`).
    secrets: Vec<String>,
    /// Ce qui reste, au premier niveau de `maison/` (hors liens).
    gardes: Vec<String>,
}

fn plan_garder(maison: &Path) -> Plan {
    let mut plan = Plan::default();
    if !vrai_dossier(maison) {
        return plan;
    }
    for marque in espace::MARQUES_ET_CACHES {
        if existe_sans_lien(maison, marque) {
            plan.retirer.push(maison.join(marque));
        }
    }
    for code in espace::DOSSIERS_DE_CODE {
        if !existe_sans_lien(maison, code) {
            continue;
        }
        let p = maison.join(code);
        if !vrai_dossier(&p) {
            plan.retirer.push(p); // un lien ou un fichier a la place du dossier de code : il part, lui seul
            continue;
        }
        let (mut sous, reste) = plan_code(&p);
        if reste {
            plan.retirer.append(&mut sous);
        } else {
            plan.retirer.push(p);
        }
    }
    for secret in espace::SECRETS_A_RETIRER {
        // jamais a travers un lien : une cle derriere `.config` -> la vraie configuration de la personne n'est pas a nous
        if existe_sans_lien(maison, secret) {
            plan.retirer.push(maison.join(secret));
            plan.secrets.push(secret.to_string());
        }
    }
    let retire: std::collections::HashSet<PathBuf> = plan.retirer.iter().cloned().collect();
    if let Ok(entrees) = std::fs::read_dir(maison) {
        for e in entrees.flatten() {
            if reste_apres(&e.path(), &retire) {
                plan.gardes.push(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    plan.gardes.sort();
    plan
}

/// Apres le retrait : les dossiers laisses vides par ce qu'on a retire (et seulement eux), puis `maison/` si elle est vide.
fn nettoyer_vides(maison: &Path, retire: &[PathBuf]) {
    for p in retire {
        let mut parent = p.parent();
        while let Some(d) = parent {
            if d == maison || !d.starts_with(maison) || std::fs::remove_dir(d).is_err() {
                break;
            }
            parent = d.parent();
        }
    }
    let _ = std::fs::remove_dir(maison);
}

fn retirer(p: &Path) -> Result<(), ErreurDes> {
    let ok = if vrai_dossier(p) { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    match ok {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        autre => autre.map_err(|e| ErreurDes::Disque(format!("{} : {e}", p.display()))),
    }
}

/// Sans trousseau : l'element « Fitra » du trousseau de la personne n'est pas touche. Reserve aux tests ; la production passe par
/// `desinstaller_avec` avec l'outil `security`.
#[cfg(unix)] pub fn desinstaller(support: &Path, launch_agents: &Path, home: &Path, mode: &Mode) -> Result<Rapport, ErreurDes> {
    desinstaller_avec(support, launch_agents, home, mode, None)
}

/// `securite` : l'outil `security` et le HOME de la personne, pour retirer l'element « Fitra » de SON trousseau (le mot de passe du
/// trousseau de la maison) ; `None` : rien n'est lance.
#[cfg(unix)] pub fn desinstaller_avec(support: &Path, launch_agents: &Path, home: &Path, mode: &Mode, securite: Option<&crate::trousseau::Securite>) -> Result<Rapport, ErreurDes> {
    // garde 2 (d'abord : sans HOME sain, rien d'autre ne veut dire quoi que ce soit)
    if !espace::home_sain(home) {
        return Err(ErreurDes::HomeInvalide(home.display().to_string()));
    }
    let d = Dossiers::nouveau(support);
    // garde 3
    if let Some(lien) = espace::lien_dans_le_chemin(support, home) {
        return Err(ErreurDes::Lien(lien.display().to_string()));
    }
    // garde 1 : seul un dossier marque est un dossier Fitra
    if !espace::porte_notre_marqueur(support) {
        return Err(ErreurDes::PasUnDossierFitra(support.display().to_string()));
    }
    // garde 2 : jamais le HOME, un de ses parents, ni la racine
    let reel = support.canonicalize().map_err(|e| ErreurDes::Disque(e.to_string()))?;
    let home_reel = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    if reel.parent().is_none() || home_reel.starts_with(&reel) {
        return Err(ErreurDes::TropLarge(reel.display().to_string()));
    }
    // garde 6 : avant tout geste (pas meme un processus arrete)
    verifier_mode(&reel, mode)?;
    let garder = matches!(mode, Mode::Garder);
    let mut r = Rapport::default();
    r.processus_arretes = arreter_anciens(&d);
    let avait = demarrage::actif(launch_agents);
    demarrage::desactiver(launch_agents).map_err(|e| ErreurDes::Disque(e.to_string()))?;
    r.demarrage_retire = avait;
    let maison = reel.join("maison");
    if garder {
        // la marque d'abord : si la suite est interrompue, la memoire est deja annoncee ; elle n'est ecrite que s'il y a quelque chose a garder
        let plan = plan_garder(&maison);
        if !plan.gardes.is_empty() {
            let marque = MemoireGardee { version: 1, nom_ia: nom_de_l_ia(&reel), date: crate::installation::horodatage(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs()).unwrap_or(0)), gardes: plan.gardes.clone(), secrets_retires: plan.secrets.clone() };
            crate::installation::ecrire_atomique(&chemin_marque(&reel), &serde_json::to_string_pretty(&marque).unwrap_or_default()).map_err(|e| ErreurDes::Disque(format!("la marque de la memoire gardee : {e}")))?;
            r.memoire_gardee = true;
            r.gardes = plan.gardes.clone();
            r.secrets_retires = plan.secrets.clone();
        }
    }
    // garde 4 : une liste fermee, le marqueur en dernier (tant qu'il est la, on peut relancer la desinstallation)
    for nom in espace::LISTE_FERMEE {
        // garde 5 : ce que `Garder` laisse (la maison est elaguee plus bas, pas supprimee)
        if garder && espace::GARDE_EN_MODE_GARDER.contains(nom) {
            continue;
        }
        let p = reel.join(nom);
        if let Ok(m) = std::fs::symlink_metadata(&p) {
            let ok = if m.is_dir() && !m.file_type().is_symlink() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            ok.map_err(|e| ErreurDes::Disque(format!("{} : {e}", p.display())))?;
        }
    }
    if garder {
        // `maison/` : seuls le code, ce qui se regenere et les secrets partent (un lien est retire sans etre suivi)
        if std::fs::symlink_metadata(&maison).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            retirer(&maison)?;
        } else {
            let plan = plan_garder(&maison);
            for p in &plan.retirer {
                retirer(p)?;
            }
            nettoyer_vides(&maison, &plan.retirer);
        }
    }
    // les metadonnees du Finder (premier niveau, fichiers seulement) : sans elles le dossier ne se vide jamais et la reinstallation
    // le prendrait pour le dossier d'un autre
    if let Ok(entrees) = std::fs::read_dir(&reel) {
        for e in entrees.flatten() {
            let p = e.path();
            let est_fichier = std::fs::symlink_metadata(&p).map(|m| !m.is_dir() || m.file_type().is_symlink()).unwrap_or(false);
            if est_fichier && espace::est_metadonnee_finder(&e.file_name().to_string_lossy()) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    if garder {
        // le dossier reste (il porte la memoire) : ce qui devrait etre parti et ne l'est pas est rapporte
        r.dossier_supprime = false;
        if let Ok(entrees) = std::fs::read_dir(&reel) {
            for e in entrees.flatten() {
                let nom = e.file_name().to_string_lossy().to_string();
                if !espace::GARDE_EN_MODE_GARDER.contains(&nom.as_str()) {
                    r.restes.push(e.path().display().to_string());
                }
            }
        }
        r.restes.extend(plan_garder(&maison).retirer.iter().map(|p| p.display().to_string()));
    } else {
        let _ = std::fs::remove_dir(&reel); // seulement s'il est vide : jamais le contenu d'un autre
        r.dossier_supprime = !reel.exists();
        if let Ok(entrees) = std::fs::read_dir(&reel) {
            for e in entrees.flatten() {
                r.restes.push(e.path().display().to_string());
            }
        }
    }
    // l'element « Fitra » (le mot de passe du trousseau de la maison) dans le trousseau de la PERSONNE : retire dans les deux modes, apres
    // le trousseau de la maison (s'il ne part pas, la desinstallation peut etre relancee : tant que le marqueur est la)
    if let Some(sec) = securite {
        match crate::trousseau::retirer_element(sec) {
            Ok(retire) => r.element_retire = retire,
            Err(e) => r.restes.push(format!("l'element « Fitra » du trousseau de la personne n'a pas pu etre retire ({e}) : a supprimer a la main dans « Trousseaux d'acces »")),
        }
    }
    r.restes_systeme_retires = retirer_restes_systeme(home);
    for p in restes_systeme(home) {
        if p.exists() {
            r.restes.push(p.display().to_string());
        }
    }
    if demarrage::actif(launch_agents) {
        r.restes.push(demarrage::chemin(launch_agents).display().to_string());
    }
    Ok(r)
}

/// Ce que fait la commande de la fenetre : le choix de la page est verifie ICI (une page se contourne), AVANT d'arreter quoi que ce
/// soit (`avant` arrete le cockpit), puis la desinstallation.
#[cfg(unix)] pub fn depuis_la_page(support: &Path, launch_agents: &Path, home: &Path, mode: &str, nom_tape: &str, avant: &dyn Fn(), securite: Option<&crate::trousseau::Securite>) -> Result<Rapport, ErreurDes> {
    let mode = mode_depuis_texte(mode, nom_tape)?;
    verifier_mode(support, &mode)?;
    avant();
    desinstaller_avec(support, launch_agents, home, &mode, securite)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    fn faux_support(racine: &Path) -> std::path::PathBuf {
        let s = racine.join("Library/Application Support/Fitra");
        fs::create_dir_all(s.join("maison/AIOS/jarvis")).unwrap();
        fs::write(s.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        fs::write(s.join("maison/AIOS/jarvis/nom.json"), "{}").unwrap();
        s
    }

    #[test]
    fn supprime_le_dossier_et_le_demarrage_et_ne_laisse_rien() {
        let home = tempfile::tempdir().unwrap();
        let s = faux_support(home.path());
        let agents = home.path().join("Library/LaunchAgents");
        demarrage::activer(&agents, Path::new("/Applications/Fitra.app/Contents/MacOS/fitra-logiciel")).unwrap();
        fs::write(home.path().join("autre-fichier-de-l-utilisateur.txt"), "a lui").unwrap();
        let r = tout(&s, &agents, home.path()).unwrap();
        assert!(r.dossier_supprime && r.demarrage_retire && r.restes.is_empty(), "{r:?}");
        assert!(!s.exists() && !demarrage::actif(&agents));
        assert!(home.path().join("autre-fichier-de-l-utilisateur.txt").exists(), "rien d'autre n'est touche");
    }

    #[test]
    fn les_caches_et_donnees_du_navigateur_de_l_appli_sont_retires_et_pas_ceux_des_autres() {
        let home = tempfile::tempdir().unwrap();
        let s = faux_support(home.path());
        for p in restes_systeme(home.path()) {
            if p.extension().map(|e| e == "plist").unwrap_or(false) {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, "x").unwrap();
            } else {
                fs::create_dir_all(p.join("WebsiteData")).unwrap();
                fs::write(p.join("WebsiteData/localstorage"), "reglages du cockpit").unwrap();
            }
        }
        let autre = home.path().join("Library/Caches/com.autre.appli");
        fs::create_dir_all(&autre).unwrap();
        fs::write(autre.join("cache"), "a eux").unwrap();
        let r = tout(&s, &home.path().join("agents"), home.path()).unwrap();
        assert_eq!(r.restes_systeme_retires.len(), restes_systeme(home.path()).len(), "{r:?}");
        assert!(r.restes.is_empty());
        assert!(restes_systeme(home.path()).iter().all(|p| !p.exists()));
        assert!(autre.join("cache").exists(), "le cache d'une autre appli n'est jamais touche");
    }

    #[test]
    fn un_lien_est_retire_sans_etre_suivi() {
        let home = tempfile::tempdir().unwrap();
        let cible = home.path().join("Documents");
        fs::create_dir_all(&cible).unwrap();
        fs::write(cible.join("important.txt"), "a garder").unwrap();
        let lien = home.path().join(format!("Library/Caches/{}", demarrage::ETIQUETTE));
        fs::create_dir_all(lien.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&cible, &lien).unwrap();
        retirer_restes_systeme(home.path());
        assert!(std::fs::symlink_metadata(&lien).is_err(), "le lien est parti");
        assert!(cible.join("important.txt").exists(), "ce vers quoi il pointait est intact");
    }

    #[test]
    fn un_dossier_sans_marqueur_n_est_jamais_supprime_et_temoin() {
        let home = tempfile::tempdir().unwrap();
        let autre = home.path().join("Documents");
        fs::create_dir_all(&autre).unwrap();
        fs::write(autre.join("important.txt"), "a garder").unwrap();
        let r = tout(&autre, &home.path().join("agents"), home.path());
        assert!(matches!(r, Err(ErreurDes::PasUnDossierFitra(_))), "{r:?}");
        assert!(autre.join("important.txt").exists());
        // temoin : meme dossier, mais marque => la desinstallation passe (le test ci-dessus prouve donc le marqueur) ; et meme marque,
        // elle n'efface QUE nos noms : le fichier de l'utilisateur reste et est rapporte
        fs::write(autre.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        let r = tout(&autre, &home.path().join("agents"), home.path()).unwrap();
        assert!(autre.join("important.txt").exists(), "ce qui n'est pas a Fitra n'est jamais efface");
        assert!(!r.dossier_supprime && r.restes.iter().any(|x| x.ends_with("important.txt")), "{r:?}");
        assert!(!autre.join(".fitra-support").exists(), "le marqueur est retire en dernier");
    }

    #[test]
    fn un_dossier_marque_mais_habite_par_un_autre_ne_perd_que_nos_entrees_et_le_voisinage_est_intact() {
        let home = tempfile::tempdir().unwrap();
        let s = faux_support(home.path());
        fs::write(s.join("donnees-d-une-autre-appli.txt"), "a eux").unwrap();
        fs::create_dir_all(s.join("programmes/node")).unwrap();
        let voisin = home.path().join("Library/Application Support/Autre-appli");
        fs::create_dir_all(&voisin).unwrap();
        fs::write(voisin.join("f"), "a eux").unwrap();
        let r = tout(&s, &home.path().join("agents"), home.path()).unwrap();
        assert!(s.join("donnees-d-une-autre-appli.txt").exists() && voisin.join("f").exists());
        assert!(!s.join("programmes").exists() && !s.join("maison").exists(), "nos entrees sont parties");
        assert!(!r.dossier_supprime && !r.restes.is_empty());
    }

    #[test]
    fn un_home_vide_relatif_ou_racine_est_refuse_sans_rien_supprimer_et_temoin() {
        let racine = tempfile::tempdir().unwrap();
        let home = racine.path().join("Users/exemple");
        let s = faux_support(&home);
        for mauvais in [Path::new(""), Path::new("relatif"), Path::new("/")] {
            let r = tout(&s, &racine.path().join("agents"), mauvais);
            assert!(matches!(r, Err(ErreurDes::HomeInvalide(_))), "{mauvais:?} : {r:?}");
            assert!(s.join(".fitra-support").exists() && s.join("maison").exists(), "rien n'est supprime avec un HOME invalide");
        }
        assert!(tout(&s, &racine.path().join("agents"), &home).is_ok(), "temoin : avec le bon HOME ca passe");
    }

    #[test]
    fn un_lien_n_est_jamais_desinstalle_ni_son_parent_et_la_cible_est_intacte() {
        let home = tempfile::tempdir().unwrap();
        let documents = home.path().join("Documents");
        fs::create_dir_all(documents.join("maison")).unwrap();
        fs::write(documents.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        fs::write(documents.join("maison/important.txt"), "a garder").unwrap();
        let lien = home.path().join("Library/Application Support/Fitra");
        fs::create_dir_all(lien.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&documents, &lien).unwrap();
        let r = tout(&lien, &home.path().join("agents"), home.path());
        assert!(matches!(r, Err(ErreurDes::Lien(_))), "{r:?}");
        assert!(documents.join("maison/important.txt").exists() && documents.join(".fitra-support").exists());
        // un parent qui est un lien
        let externe = home.path().join("Disque-externe");
        fs::create_dir_all(externe.join("Fitra/maison")).unwrap();
        fs::write(externe.join("Fitra/.fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        let home2 = tempfile::tempdir().unwrap();
        fs::create_dir_all(home2.path().join("Library")).unwrap();
        std::os::unix::fs::symlink(&externe, home2.path().join("Library/Application Support")).unwrap();
        let r2 = tout(&home2.path().join("Library/Application Support/Fitra"), &home2.path().join("agents"), home2.path());
        assert!(matches!(r2, Err(ErreurDes::Lien(_))), "{r2:?}");
        assert!(externe.join("Fitra/maison").exists());
    }

    #[test]
    fn le_home_ou_un_de_ses_parents_n_est_jamais_supprime_meme_marque_et_temoin() {
        let racine = tempfile::tempdir().unwrap();
        let home = racine.path().join("Users/exemple");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("photo.jpg"), "x").unwrap();
        for dangereux in [home.clone(), racine.path().join("Users"), racine.path().to_path_buf()] {
            fs::write(dangereux.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
            let r = tout(&dangereux, &racine.path().join("agents"), &home);
            assert!(matches!(r, Err(ErreurDes::TropLarge(_))), "{} : {r:?}", dangereux.display());
            assert!(home.join("photo.jpg").exists());
        }
    }

    #[test]
    fn la_desinstallation_arrete_les_processus_marques_a_nous() {
        let home = tempfile::tempdir().unwrap();
        let s = faux_support(home.path());
        let d = Dossiers::nouveau(&s);
        fs::create_dir_all(d.pid()).unwrap();
        let pid = crate::cockpit::tests::orphelin_via(&s.join("programmes/node/bin/node"));
        fs::write(d.pid().join("cockpit.pid"), format!("{pid}\n")).unwrap();
        let r = tout(&s, &home.path().join("agents"), home.path()).unwrap();
        assert_eq!(r.processus_arretes, vec![pid]);
        assert!(unsafe { libc::kill(pid, 0) } != 0, "le processus est arrete");
    }

    // ---------- m-1 : les metadonnees du Finder ne bloquent pas la reinstallation ; m-2 : une vraie installation ne laisse RIEN

    #[test]
    fn les_metadonnees_du_finder_partent_avec_la_desinstallation_mais_pas_les_fichiers_de_l_utilisateur() {
        let home = tempfile::tempdir().unwrap();
        let s = faux_support(home.path());
        fs::write(s.join(".DS_Store"), "finder").unwrap();
        fs::write(s.join("._maison"), "appledouble").unwrap();
        fs::write(s.join("._programmes"), "appledouble").unwrap();
        fs::write(s.join("notes.txt"), "a l'utilisateur").unwrap();
        fs::write(s.join("._notes.txt"), "appledouble de ses notes").unwrap();
        let r = tout(&s, &home.path().join("agents"), home.path()).unwrap();
        assert!(!s.join(".DS_Store").exists() && !s.join("._maison").exists() && !s.join("._programmes").exists(), "metadonnees du Finder retirees");
        assert!(s.join("notes.txt").exists(), "le fichier de l'utilisateur reste");
        assert!(!s.join("._notes.txt").exists(), "meme le ._ d'un fichier a lui est une metadonnee (AppleDouble) : retiree");
        assert!(!r.dossier_supprime && r.restes.iter().any(|x| x.ends_with("notes.txt")) && r.restes.iter().all(|x| !x.contains("DS_Store")), "{r:?}");
        // un .DS_Store qui serait un DOSSIER n'est pas une metadonnee : on n'y touche pas
        let home2 = tempfile::tempdir().unwrap();
        let s2 = faux_support(home2.path());
        fs::create_dir_all(s2.join(".DS_Store/important")).unwrap();
        tout(&s2, &home2.path().join("agents"), home2.path()).unwrap();
        assert!(s2.join(".DS_Store/important").exists(), "un dossier nomme .DS_Store n'est pas efface");
    }

    #[test]
    fn un_finder_qui_a_laisse_un_ds_store_ne_bloque_pas_la_reinstallation_de_bout_en_bout() {
        use crate::installation::tests::{lancer, monde};
        let m = monde(true);
        lancer(&m, "Camille", Some(50.0)).unwrap();
        fs::write(m.support().join(".DS_Store"), "ouvert une fois dans le Finder").unwrap();
        fs::write(m.support().join("._maison"), "appledouble").unwrap();
        let r = tout(&m.support(), &m.racine.path().join("agents"), m.racine.path()).unwrap();
        assert!(r.dossier_supprime && !m.support().exists() && r.restes.is_empty(), "{r:?}");
        let encore = lancer(&m, "Camille", Some(50.0));
        assert!(encore.is_ok(), "reinstallation apres desinstallation : {encore:?}");
    }

    #[test]
    fn une_vraie_installation_puis_une_desinstallation_ne_laissent_rien() {
        use crate::installation::tests::{lancer, monde};
        let m = monde(true);
        assert_eq!(fs::read_dir(m.racine.path()).unwrap().count(), 0, "le HOME de l'essai est vide au depart");
        lancer(&m, "Camille", Some(50.0)).unwrap();
        lancer(&m, "Camille", Some(50.0)).unwrap(); // une reinstallation : cree sauvegardes/
        let s = m.support();
        // ce que la vie du cockpit ajoute : un PID, un reste de telechargement, le verrou
        fs::create_dir_all(s.join("pid")).unwrap();
        fs::write(s.join("pid/cockpit.pid"), "1\n").unwrap();
        fs::create_dir_all(s.join("telechargements")).unwrap();
        fs::write(s.join("telechargements/code.part"), "partiel").unwrap();
        for nom in ["acceptation.json", "installation.json", "journal.log", ".installation.verrou", ".fitra-support"] {
            assert!(s.join(nom).exists(), "{nom} existe apres une vraie installation");
        }
        for nom in ["programmes", "maison", "modeles", "sauvegardes", "pid", "telechargements"] {
            assert!(s.join(nom).exists(), "{nom} existe apres une vraie installation");
        }
        let r = tout(&s, &m.racine.path().join("agents"), m.racine.path()).unwrap();
        assert!(r.dossier_supprime && r.restes.is_empty(), "{r:?}");
        assert!(!s.exists(), "le dossier Fitra n'existe plus");
        assert_eq!(fs::read_dir(m.racine.path()).unwrap().count(), 0, "rien ne reste, nulle part (acceptation.json comprise)");
    }

    // ---------- les trois choix : « Garder ma memoire » (par defaut), « Exporter d'abord » (pas encore), « Tout effacer » (nom tape)

    fn ecrire(p: &Path, contenu: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, contenu).unwrap();
    }

    /// Ce qui est a l'UTILISATEUR dans `maison/` (chemin, contenu) : TOUT l'etat de l'IA, y compris des noms que personne ne connait.
    /// Ecrit en dur ici, pas tire du code. Les noms de `AIOS/jarvis` viennent de la sonde S4b de la relecture (le vrai cockpit y range
    /// sa conversation, son journal, ses promesses : ~200 fichiers) ; `anamnese-backups` est le dossier de sauvegardes d'Anamnese.
    const A_L_UTILISATEUR: &[(&str, &str)] = &[
        ("Desktop/anamnese/data/memory.db", "MA MEMOIRE"),
        ("Desktop/anamnese/data/sous/dossier/souvenir.txt", "un souvenir"),
        ("Desktop/anamnese/jarvis/data/etat-voix.json", "un dossier data plus profond dans l'arbre du code"),
        ("Desktop/anamnese/etat-hors-data.jsonl", "etat d'un fichier .jsonl hors de data"),
        ("Desktop/anamnese/ancienne-base.db", "une base .db hors de data"),
        ("AIOS/cockpit/data/conversation-cockpit.json", "nos echanges"),
        ("AIOS/cockpit/etat-du-coeur.jsonl", "etat .jsonl du cockpit"),
        ("AIOS/jarvis/profil-modules.json", "{\"profil\":\"cousin\"}"),
        ("AIOS/jarvis/nom.json", "{\"nom\":\"Orion\",\"createur\":\"Camille\"}"),
        ("AIOS/jarvis/filtre-identite.json", "{\"renommer\":[[\"Origine\",\"Orion\"]]}"),
        ("AIOS/jarvis/persona.md", "sa personnalite"),
        ("AIOS/jarvis/conversation.json", "la conversation elle-meme"),
        ("AIOS/jarvis/journal.jsonl", "{\"jour\":1}"),
        ("AIOS/jarvis/promesses.json", "[\"je reviens\"]"),
        ("AIOS/jarvis/cerveau-branche.json", "{\"cerveau\":\"local\"}"),
        ("AIOS/jarvis/synapses.json", "{}"),
        ("AIOS/jarvis/hormones.jsonl", "{\"cortisol\":0.1}"),
        ("AIOS/jarvis/modele-choisi.json", "{\"modele\":\"gemma\"}"),
        ("AIOS/jarvis/un-nom-que-personne-ne-connait.bin", "inconnu"),
        ("AIOS/jarvis/sous/dossier/etat.json", "etat range plus bas"),
        ("AIOS/jarvis/cwd/atelier/dessin.txt", "son atelier"),
        ("AIOS/jarvis/cwd/fichiers/note.txt", "ses fichiers"),
        ("AIOS/journaux/jour.log", "son journal"),
        ("anamnese-backups/memory-20261126.db", "sauvegarde d'Anamnese"),
        (".config/jarvis/preferences.json", "des reglages : pas un secret"),
        (".claude/settings.json", "reglages de l'outil, pas un secret"),
        (".claude/projects/p/session.jsonl", "une session"),
        ("Documents/a-lui.txt", "un fichier a la racine de la maison que personne n'a prevu"),
    ];
    /// Ce qui est a NOUS dans `maison/` : le code, les environnements, les marques d'installation, les caches.
    const A_NOUS: &[&str] = &[
        "Desktop/anamnese/memory.py",
        "Desktop/anamnese/jarvis/telephone.py",
        "Desktop/anamnese/.venv/bin/python",
        "Desktop/anamnese/.venv/lib/trace.jsonl",
        "Desktop/anamnese/jarvis/.venv/lib/x.py",
        "Desktop/anamnese/jarvis/.venv-video/lib/y.py",
        "Desktop/anamnese/__pycache__/m.pyc",
        "Desktop/anamnese/.git/HEAD",
        "Desktop/anamnese/.pytest_cache/CACHEDIR.TAG",
        "AIOS/cockpit/server.js",
        "AIOS/cockpit/public/page.html",
        "AIOS/cockpit/node_modules/three/package.json",
        "AIOS/cockpit/node_modules/x/data/fausse-donnee.json",
        ".cache/telechargement",
        ".fitra-code",
        ".fitra-deps",
    ];
    /// Les SECRETS que « Garder » retire quand meme (cles d'API, jetons) : a redonner. Ecrit en dur ici.
    const SECRETS: &[&str] = &[
        ".config/jarvis/cle-api-anthropic",
        ".config/jarvis/espace-api-anthropic",
        ".config/naissance/cles/anthropic",
        ".claude.json",
        ".claude/.credentials.json",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        ".config/gh/hosts.yml",
        ".docker/config.json",
        ".aws/credentials",
    ];

    /// Un dossier Fitra d'une vraie installation : l'etat de l'IA, le code, les secrets, les programmes.
    fn support_riche(home: &Path) -> PathBuf {
        let s = home.join("Library/Application Support/Fitra");
        for (rel, c) in A_L_UTILISATEUR {
            ecrire(&s.join("maison").join(rel), c);
        }
        for rel in A_NOUS {
            ecrire(&s.join("maison").join(rel), "a nous");
        }
        for rel in SECRETS {
            ecrire(&s.join("maison").join(rel), "un secret");
        }
        for (rel, c) in [
            ("programmes/node/bin/node", "x"),
            ("programmes/code/aios/cockpit/server.js", "x"),
            ("modeles/blobs/sha256-abc", "gros"),
            ("telechargements/x.part", "partiel"),
            ("sauvegardes/20261126-100000/AIOS/jarvis/nom.json", "ancienne copie"),
            ("pid/cockpit.pid", "1\n"),
            ("installation.json", "{}"),
            ("acceptation.json", "{}"),
            ("journal.log", "journal"),
            (".installation.verrou", ""),
        ] {
            ecrire(&s.join(rel), c);
        }
        fs::write(s.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        s
    }

    fn tout(s: &Path, agents: &Path, home: &Path) -> Result<Rapport, ErreurDes> {
        desinstaller(s, agents, home, &Mode::ToutEffacer { nom_tape: nom_de_confirmation(s) })
    }

    fn arbre(dir: &Path) -> Vec<String> {
        fn rec(d: &Path, v: &mut Vec<String>) {
            for e in fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                v.push(format!("{} {}", p.display(), if vrai_dossier(&p) { "dossier".to_string() } else { fs::read_to_string(&p).unwrap_or_default() }));
                if vrai_dossier(&p) {
                    rec(&p, v);
                }
            }
        }
        let mut v = vec![];
        rec(dir, &mut v);
        v.sort();
        v
    }

    #[test]
    fn garder_est_le_choix_par_defaut_tout_l_etat_reste_le_code_et_les_secrets_partent() {
        assert_eq!(Mode::default(), Mode::Garder, "sans choix explicite, rien de la memoire n'est efface");
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let agents = home.path().join("agents");
        demarrage::activer(&agents, Path::new("/Applications/Fitra.app/Contents/MacOS/fitra-logiciel")).unwrap();
        let r = desinstaller(&s, &agents, home.path(), &Mode::default()).unwrap();
        for (rel, contenu) in A_L_UTILISATEUR {
            assert_eq!(fs::read_to_string(s.join("maison").join(rel)).unwrap(), *contenu, "{rel} est intact, a l'octet");
        }
        assert_eq!(fs::read_to_string(s.join("sauvegardes/20261126-100000/AIOS/jarvis/nom.json")).unwrap(), "ancienne copie", "les sauvegardes restent");
        assert!(s.join(".fitra-support").exists(), "le marqueur reste : le dossier est encore a nous");
        for rel in A_NOUS {
            assert!(!s.join("maison").join(rel).exists(), "{rel} (a nous) est parti");
        }
        for nom in ["programmes", "modeles", "telechargements", "pid", "installation.json", "acceptation.json", "journal.log", ".installation.verrou"] {
            assert!(!s.join(nom).exists(), "{nom} est parti");
        }
        assert!(!demarrage::actif(&agents), "le demarrage a la session est retire dans tous les cas");
        for rel in SECRETS {
            assert!(fs::symlink_metadata(s.join("maison").join(rel)).is_err(), "{rel} (un secret) est retire : a redonner");
        }
        assert!(r.memoire_gardee && !r.dossier_supprime && r.restes.is_empty(), "{r:?}");
        let marque = lire_marque(&Dossiers::nouveau(&s)).expect("la memoire gardee est marquee");
        assert_eq!(marque.nom_ia, "Orion");
        assert_eq!(r.gardes, marque.gardes);
        for g in ["AIOS", "Desktop", ".config", ".claude", "anamnese-backups", "Documents"] {
            assert!(marque.gardes.iter().any(|x| x == g), "{g} est annonce comme garde : {:?}", marque.gardes);
        }
        for secret in SECRETS {
            assert!(r.secrets_retires.iter().any(|x| x == secret || secret.starts_with(&format!("{x}/"))), "{secret} est annonce comme retire : {:?}", r.secrets_retires);
        }
        assert_eq!(marque.secrets_retires, r.secrets_retires, "la marque le dit aussi : la reinstallation demandera la cle");
        // une seconde fois : rien ne change (idempotent) et rien n'est perdu
        let avant = arbre(&s.join("maison"));
        let r2 = desinstaller(&s, &agents, home.path(), &Mode::Garder).unwrap();
        assert!(r2.memoire_gardee && r2.restes.is_empty(), "{r2:?}");
        assert_eq!(arbre(&s.join("maison")), avant);
    }

    #[test]
    fn tout_effacer_sans_le_nom_de_l_ia_tape_est_refuse_avant_tout_geste_et_temoin() {
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let agents = home.path().join("agents");
        demarrage::activer(&agents, Path::new("/Applications/Fitra.app/Contents/MacOS/fitra-logiciel")).unwrap();
        let d = Dossiers::nouveau(&s);
        fs::create_dir_all(d.pid()).unwrap();
        let pid = crate::cockpit::tests::orphelin_via(&s.join("programmes/node/bin/node"));
        fs::write(d.pid().join("cockpit.pid"), format!("{pid}\n")).unwrap();
        let avant = arbre(&s);
        for mauvais in ["", "   ", "Orio", "Orionn", "le nom de l'IA", "effacer", "Orion Orion", "oui"] {
            let r = desinstaller(&s, &agents, home.path(), &Mode::ToutEffacer { nom_tape: mauvais.into() });
            assert_eq!(r, Err(ErreurDes::Confirmation("Orion".into())), "{mauvais:?}");
            assert_eq!(arbre(&s), avant, "{mauvais:?} : rien n'a ete touche");
            assert!(demarrage::actif(&agents), "{mauvais:?} : le demarrage n'est pas retire");
            assert!(unsafe { libc::kill(pid, 0) } == 0, "{mauvais:?} : meme pas un processus arrete avant la confirmation");
        }
        assert!(ErreurDes::Confirmation("Orion".into()).to_string().contains("Orion"), "le message dit quoi taper");
        // temoin : le nom tape (espaces et majuscules ne comptent pas) efface tout, memoire comprise
        let r = desinstaller(&s, &agents, home.path(), &Mode::ToutEffacer { nom_tape: "  oRION ".into() }).unwrap();
        assert!(r.dossier_supprime && r.restes.is_empty() && !r.memoire_gardee, "{r:?}");
        assert!(!s.exists(), "memoire, profil, nom, sauvegardes : tout est parti");
        assert!(unsafe { libc::kill(pid, 0) } != 0, "le processus est arrete par la vraie desinstallation");
    }

    #[test]
    fn apres_garder_tout_effacer_enleve_aussi_la_marque_et_les_sauvegardes_et_ne_laisse_rien() {
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let agents = home.path().join("agents");
        desinstaller(&s, &agents, home.path(), &Mode::Garder).unwrap();
        assert!(chemin_marque(&s).exists() && s.join("sauvegardes").exists());
        let r = desinstaller(&s, &agents, home.path(), &Mode::ToutEffacer { nom_tape: "Orion".into() }).unwrap();
        assert!(r.dossier_supprime && r.restes.is_empty(), "{r:?}");
        assert!(!s.exists(), "la marque, les sauvegardes et la memoire sont partis avec le dossier (il n'est retire que vide)");
    }

    #[test]
    fn sans_nom_d_ia_le_mot_a_taper_est_effacer_et_un_nom_vide_n_est_pas_un_nom() {
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        assert_eq!(nom_de_confirmation(&s), "Orion");
        for contenu in ["{\"nom\":\"\",\"createur\":\"Camille\"}", "{\"nom\":\"   \"}", "{}", "pas du json"] {
            fs::write(s.join("maison/AIOS/jarvis/nom.json"), contenu).unwrap();
            assert_eq!(nom_de_confirmation(&s), MOT_SANS_NOM, "{contenu:?}");
            let r = desinstaller(&s, &home.path().join("agents"), home.path(), &Mode::ToutEffacer { nom_tape: "".into() });
            assert_eq!(r, Err(ErreurDes::Confirmation(MOT_SANS_NOM.into())), "{contenu:?} : un champ vide ne confirme rien");
            assert!(s.join("maison").exists());
        }
        fs::remove_file(s.join("maison/AIOS/jarvis/nom.json")).unwrap();
        assert_eq!(nom_de_confirmation(&s), MOT_SANS_NOM, "pas de nom.json");
        assert!(desinstaller(&s, &home.path().join("agents"), home.path(), &Mode::ToutEffacer { nom_tape: MOT_SANS_NOM.into() }).is_ok(), "temoin : le mot demande confirme");
    }

    #[test]
    fn le_choix_de_la_page_est_lu_strictement_garder_tout_et_jamais_un_autre_mot() {
        assert_eq!(mode_depuis_texte("garder", ""), Ok(Mode::Garder));
        assert_eq!(mode_depuis_texte("garder", "Orion"), Ok(Mode::Garder), "un nom tape en trop ne change pas « garder »");
        assert_eq!(mode_depuis_texte("tout", "Orion"), Ok(Mode::ToutEffacer { nom_tape: "Orion".into() }));
        assert_eq!(mode_depuis_texte("exporter", "Orion"), Err(ErreurDes::ExportIndisponible), "« exporter » n'existe pas encore : refuse, pas fait semblant");
        for inconnu in ["", "Garder", "TOUT", "tout-effacer", "supprimer", "garder "] {
            assert_eq!(mode_depuis_texte(inconnu, "Orion"), Err(ErreurDes::ModeInconnu(inconnu.into())), "{inconnu:?}");
        }
        assert!(ErreurDes::ExportIndisponible.to_string().contains("Garder ma memoire"), "le message dit quoi faire a la place");
    }

    #[test]
    fn la_ligne_de_commande_garde_par_defaut_et_tout_effacer_sans_nom_est_refuse() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        assert_eq!(mode_depuis_args(&args(&["fitra", "--desinstaller"])), Mode::Garder);
        assert_eq!(mode_depuis_args(&args(&["fitra", "--desinstaller", "--tout-effacer", "Orion"])), Mode::ToutEffacer { nom_tape: "Orion".into() });
        // « --tout-effacer » sans nom : ce n'est PAS « garder » en silence, c'est un refus de la confirmation
        assert_eq!(mode_depuis_args(&args(&["fitra", "--desinstaller", "--tout-effacer"])), Mode::ToutEffacer { nom_tape: "".into() });
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let r = desinstaller(&s, &home.path().join("agents"), home.path(), &mode_depuis_args(&args(&["fitra", "--desinstaller", "--tout-effacer"])));
        assert!(matches!(r, Err(ErreurDes::Confirmation(_))), "{r:?}");
        assert!(s.join("maison/Desktop/anamnese/data/memory.db").exists());
    }

    #[test]
    fn la_commande_de_la_fenetre_verifie_le_choix_avant_d_arreter_le_cockpit() {
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let agents = home.path().join("agents");
        let arrete = std::cell::Cell::new(0);
        let avant = || arrete.set(arrete.get() + 1);
        for (mode, nom) in [("tout", ""), ("tout", "Orio"), ("exporter", "Orion"), ("n'importe quoi", "Orion"), ("", "")] {
            assert!(depuis_la_page(&s, &agents, home.path(), mode, nom, &avant, None).is_err(), "{mode:?} {nom:?}");
            assert_eq!(arrete.get(), 0, "{mode:?} {nom:?} : le cockpit n'est pas arrete pour une desinstallation refusee");
        }
        assert!(s.join("maison/Desktop/anamnese/data/memory.db").exists());
        let r = depuis_la_page(&s, &agents, home.path(), "garder", "", &avant, None).unwrap();
        assert!(r.memoire_gardee);
        assert_eq!(arrete.get(), 1, "temoin : un choix valide arrete le cockpit une fois");
        let r = depuis_la_page(&s, &agents, home.path(), "tout", "Orion", &avant, None).unwrap();
        assert!(r.dossier_supprime);
        assert_eq!(arrete.get(), 2);
    }

    #[test]
    fn garder_ne_suit_jamais_un_lien_et_ne_touche_pas_ce_vers_quoi_il_pointe() {
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let docs = home.path().join("Documents");
        ecrire(&docs.join("important.txt"), "a l'utilisateur");
        let m = s.join("maison");
        // un lien DANS le code, un lien a la place d'un secret, un lien ailleurs (ni code ni secret : laisse tel quel)
        fs::remove_dir_all(m.join("AIOS/cockpit/node_modules")).unwrap();
        std::os::unix::fs::symlink(&docs, m.join("AIOS/cockpit/node_modules")).unwrap();
        fs::remove_file(m.join(".netrc")).unwrap();
        std::os::unix::fs::symlink(docs.join("important.txt"), m.join(".netrc")).unwrap();
        std::os::unix::fs::symlink(&docs, m.join("Autre")).unwrap();
        let r = desinstaller(&s, &home.path().join("agents"), home.path(), &Mode::Garder).unwrap();
        assert_eq!(fs::read_to_string(docs.join("important.txt")).unwrap(), "a l'utilisateur", "la cible d'un lien est intacte");
        assert!(fs::symlink_metadata(m.join("AIOS/cockpit/node_modules")).is_err(), "le lien dans le code est retire sans etre suivi");
        assert!(fs::symlink_metadata(m.join(".netrc")).is_err(), "le lien a la place d'un secret est retire sans etre suivi");
        assert!(fs::symlink_metadata(m.join("Autre")).is_ok(), "un lien qui n'est ni du code ni un secret n'est pas touche");
        assert!(m.join("Desktop/anamnese/data/memory.db").exists() && r.restes.is_empty(), "{r:?}");
        // un ANCETRE du code qui est un lien : on ne le suit pas, ce qui est derriere est intact et n'est pas annonce comme garde
        let home2 = tempfile::tempdir().unwrap();
        let s2 = support_riche(home2.path());
        let docs2 = home2.path().join("Documents");
        ecrire(&docs2.join("cockpit/server.js"), "a lui : un fichier qui ressemble a notre code");
        ecrire(&docs2.join("cockpit/data/etat.json"), "a lui");
        fs::remove_dir_all(s2.join("maison/AIOS")).unwrap();
        std::os::unix::fs::symlink(&docs2, s2.join("maison/AIOS")).unwrap();
        let r2 = desinstaller(&s2, &home2.path().join("agents"), home2.path(), &Mode::Garder).unwrap();
        assert!(!r2.gardes.iter().any(|g| g == "AIOS"), "un lien n'est pas notre etat : il n'est pas annonce comme garde : {:?}", r2.gardes);
        assert_eq!(fs::read_to_string(docs2.join("cockpit/server.js")).unwrap(), "a lui : un fichier qui ressemble a notre code", "derriere un lien, le code n'est pas retire");
        assert!(docs2.join("cockpit/data/etat.json").exists());
        assert!(fs::symlink_metadata(s2.join("maison/AIOS")).is_ok(), "le lien lui-meme n'est pas du code : laisse tel quel");
        // un DOSSIER DE CODE qui est lui-meme un lien : le lien part, sa cible n'est pas elaguee
        let home3 = tempfile::tempdir().unwrap();
        let s3 = support_riche(home3.path());
        let docs3 = home3.path().join("Documents");
        ecrire(&docs3.join("code-a-lui.py"), "a lui");
        ecrire(&docs3.join("data/etat.json"), "a lui");
        fs::remove_dir_all(s3.join("maison/Desktop/anamnese")).unwrap();
        std::os::unix::fs::symlink(&docs3, s3.join("maison/Desktop/anamnese")).unwrap();
        desinstaller(&s3, &home3.path().join("agents"), home3.path(), &Mode::Garder).unwrap();
        assert!(docs3.join("code-a-lui.py").exists() && docs3.join("data/etat.json").exists(), "la cible d'un lien qui tient la place d'un dossier de code n'est jamais elaguee");
        assert!(fs::symlink_metadata(s3.join("maison/Desktop/anamnese")).is_err(), "le lien a la place du dossier de code part, lui seul");
    }

    #[test]
    fn garder_ne_retire_jamais_un_secret_a_travers_un_lien_ni_une_marque_a_travers_un_lien_pendant() {
        // la sonde T3 de la relecture : `maison/.config` est un lien vers la VRAIE configuration de la personne ; sa vraie cle d'API, son
        // `.netrc` et ses identifiants AWS sont a elle, pas a Fitra
        let home = tempfile::tempdir().unwrap();
        let s = support_riche(home.path());
        let m = s.join("maison");
        let vraie = home.path().join("vraie-config");
        for rel in ["jarvis/cle-api-anthropic", "jarvis/espace-api-anthropic", "naissance/cles/anthropic", "gh/hosts.yml", "jarvis/preferences.json"] {
            ecrire(&vraie.join(rel), "a la personne, pas a Fitra");
        }
        fs::remove_dir_all(m.join(".config")).unwrap();
        std::os::unix::fs::symlink(&vraie, m.join(".config")).unwrap();
        // un dossier `.claude` LUI AUSSI lien, vers de vraies informations de connexion
        let vrai_claude = home.path().join("vrai-claude");
        ecrire(&vrai_claude.join(".credentials.json"), "a la personne");
        ecrire(&vrai_claude.join("settings.json"), "a la personne");
        fs::remove_dir_all(m.join(".claude")).unwrap();
        std::os::unix::fs::symlink(&vrai_claude, m.join(".claude")).unwrap();
        let r = desinstaller(&s, &home.path().join("agents"), home.path(), &Mode::Garder).unwrap();
        for rel in ["jarvis/cle-api-anthropic", "jarvis/espace-api-anthropic", "naissance/cles/anthropic", "gh/hosts.yml", "jarvis/preferences.json"] {
            assert!(vraie.join(rel).exists(), "{rel} : la vraie configuration, derriere un lien, n'est JAMAIS retiree");
        }
        assert!(vrai_claude.join(".credentials.json").exists() && vrai_claude.join("settings.json").exists(), "idem derriere `.claude`");
        assert!(fs::symlink_metadata(m.join(".config")).is_ok() && fs::symlink_metadata(m.join(".claude")).is_ok(), "les liens eux-memes ne sont ni du code ni des secrets");
        assert!(!r.secrets_retires.iter().any(|x| x.starts_with(".config/") || x.starts_with(".claude/")), "aucun secret derriere un lien n'est annonce comme retire : {:?}", r.secrets_retires);
        // les autres secrets (hors liens) sont partis comme d'habitude
        for rel in [".claude.json", ".netrc", ".npmrc", ".aws/credentials"] {
            assert!(fs::symlink_metadata(m.join(rel)).is_err(), "{rel} (hors lien) est retire");
        }
        // un lien PENDANT (sa cible n'existe pas) a la place d'une marque ou d'un secret : c'est un lien, il part, lui seul
        let home2 = tempfile::tempdir().unwrap();
        let s2 = support_riche(home2.path());
        let m2 = s2.join("maison");
        fs::remove_dir_all(m2.join(".cache")).unwrap();
        std::os::unix::fs::symlink(home2.path().join("n-existe-pas"), m2.join(".cache")).unwrap();
        fs::remove_file(m2.join(".netrc")).unwrap();
        std::os::unix::fs::symlink(home2.path().join("n-existe-pas-non-plus"), m2.join(".netrc")).unwrap();
        let r2 = desinstaller(&s2, &home2.path().join("agents"), home2.path(), &Mode::Garder).unwrap();
        assert!(fs::symlink_metadata(m2.join(".cache")).is_err() && fs::symlink_metadata(m2.join(".netrc")).is_err(), "un lien pendant a la place d'une marque ou d'un secret est retire");
        assert!(r2.restes.is_empty(), "{r2:?}");
    }

    #[test]
    fn garder_et_tout_effacer_retirent_le_trousseau_de_la_maison_ses_preferences_et_l_element_fitra() {
        use crate::trousseau::tests::{ecrire_avec_le_chemin, Cadre};
        use crate::trousseau::{preparer, FICHIER};
        for mode in [Mode::Garder, Mode::ToutEffacer { nom_tape: "Orion".into() }] {
            let c = Cadre::new();
            let s = support_riche(&c.home); // meme dossier que le cadre : Application Support/Fitra
            assert_eq!(s, c.d.support);
            assert!(preparer(&c.d, &c.s(), &c.env).pret);
            assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton-factice"));
            ecrire(&s.join("maison/Library/Preferences/com.apple.security.plist"), "preferences de trousseau de la maison");
            assert!(c.mot_de_passe_range().is_some() && s.join("maison").join(FICHIER).exists());
            let r = desinstaller_avec(&s, &c.home.join("agents"), &c.home, &mode, Some(&c.s())).unwrap();
            assert!(r.element_retire, "{mode:?} : l'element « Fitra » est retire du trousseau de la personne : {r:?}");
            assert!(c.mot_de_passe_range().is_none(), "{mode:?} : plus de mot de passe dans le vrai trousseau");
            assert!(!s.join("maison").join(FICHIER).exists() && !s.join("maison/Library/Keychains").exists(), "{mode:?} : le trousseau de la maison est parti");
            assert!(!s.join("maison/Library/Preferences/com.apple.security.plist").exists(), "{mode:?} : ses preferences aussi");
            assert!(r.restes.is_empty(), "{mode:?} : {r:?}");
            if mode == Mode::Garder {
                assert!(r.secrets_retires.iter().any(|x| x == "Library/Keychains") && r.secrets_retires.iter().any(|x| x == "Library/Preferences/com.apple.security.plist"), "annonces comme retires : {:?}", r.secrets_retires);
                assert_eq!(fs::read_to_string(s.join("maison/AIOS/jarvis/conversation.json")).unwrap(), "la conversation elle-meme", "le reste de l'etat est garde");
            } else {
                assert!(r.dossier_supprime && !s.exists());
            }
        }
    }

    #[test]
    fn un_echec_du_retrait_de_l_element_est_rapporte_dans_les_restes_et_sans_outil_rien_n_est_lance() {
        use crate::trousseau::tests::Cadre;
        use crate::trousseau::preparer;
        let c = Cadre::new();
        let s = support_riche(&c.home);
        preparer(&c.d, &c.s(), &c.env);
        c.echec(true, "delete-generic-password");
        let r = desinstaller_avec(&s, &c.home.join("agents"), &c.home, &Mode::Garder, Some(&c.s())).unwrap();
        assert!(!r.element_retire && r.restes.iter().any(|x| x.contains("Fitra") && x.contains("trousseau")), "{r:?}");
        assert!(c.mot_de_passe_range().is_some(), "l'element est encore la : on le dit, on ne pretend pas");
        // sans outil (None) : aucun `security` n'est lance, rien dans le trousseau de la personne n'est touche
        let c2 = Cadre::new();
        let s2 = support_riche(&c2.home);
        preparer(&c2.d, &c2.s(), &c2.env);
        let appels = std::fs::read_to_string(c2.etat_reel().join("appels.log")).unwrap().lines().count();
        let r2 = desinstaller(&s2, &c2.home.join("agents"), &c2.home, &Mode::Garder).unwrap();
        assert!(!r2.element_retire && c2.mot_de_passe_range().is_some(), "{r2:?}");
        assert_eq!(std::fs::read_to_string(c2.etat_reel().join("appels.log")).unwrap().lines().count(), appels, "aucun appel de plus a security");
    }

    #[test]
    fn nettoyer_les_dossiers_vides_ne_remonte_jamais_au_dela_de_maison() {
        let racine = tempfile::tempdir().unwrap();
        let maison = racine.path().join("maison");
        fs::create_dir_all(maison.join("Desktop/anamnese")).unwrap();
        fs::create_dir_all(racine.path().join("dehors/sous/dossier")).unwrap();
        // ce qu'on retire est DEJA parti quand on nettoie (`retirer` l'a fait) ; « dehors » n'est pas sous maison : ses dossiers vides restent
        fs::remove_dir(maison.join("Desktop/anamnese")).unwrap();
        nettoyer_vides(&maison, &[maison.join("Desktop/anamnese"), racine.path().join("dehors/sous/dossier/fichier")]);
        assert!(!maison.exists(), "maison est vide : elle part, avec les dossiers vides laisses par ce qu'on a retire");
        assert!(racine.path().join("dehors/sous/dossier").exists(), "hors de maison, rien n'est retire, meme vide");
        // et un dossier qui n'est pas vide reste
        let maison2 = racine.path().join("maison2");
        ecrire(&maison2.join("Desktop/etat.json"), "a lui");
        nettoyer_vides(&maison2, &[maison2.join("Desktop/anamnese")]);
        assert!(maison2.join("Desktop/etat.json").exists(), "un dossier qui n'est pas vide reste");
    }

    #[test]
    fn garder_sans_aucun_etat_n_ecrit_aucune_marque_retire_la_maison_vide_et_rapporte_un_fichier_a_l_utilisateur() {
        let home = tempfile::tempdir().unwrap();
        let s = home.path().join("Library/Application Support/Fitra");
        ecrire(&s.join("maison/Desktop/anamnese/memory.py"), "code");
        ecrire(&s.join("maison/.fitra-code"), "abc\n");
        ecrire(&s.join("maison/.cache/x"), "cache");
        ecrire(&s.join("programmes/node/bin/node"), "x");
        ecrire(&s.join("notes.txt"), "a l'utilisateur");
        fs::write(s.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        let r = desinstaller(&s, &home.path().join("agents"), home.path(), &Mode::Garder).unwrap();
        assert!(!r.memoire_gardee && r.gardes.is_empty(), "{r:?}");
        assert!(r.secrets_retires.is_empty(), "aucun secret n'existait : aucun n'est annonce comme retire : {:?}", r.secrets_retires);
        assert!(!chemin_marque(&s).exists(), "rien a garder : pas de marque qui promettrait une memoire");
        assert!(!s.join("maison").exists() && !s.join("programmes").exists(), "le code est parti, la maison vide aussi");
        assert!(s.join("notes.txt").exists() && r.restes.iter().any(|x| x.ends_with("notes.txt")), "{r:?}");
    }

    #[test]
    fn dans_le_code_seuls_les_dossiers_data_et_les_fichiers_d_etat_restent_et_les_environnements_partent_en_entier() {
        let home = tempfile::tempdir().unwrap();
        let s = home.path().join("Library/Application Support/Fitra");
        let m = s.join("maison");
        for (rel, c) in [
            // reste : l'ETAT dans l'arbre du code (les memes exclusions que l'rsync de l'installation : data/, *.jsonl, *.db)
            ("Desktop/anamnese/a/data/x.txt", "data a n'importe quelle profondeur"),
            ("Desktop/anamnese/e.jsonl", "j"),
            ("Desktop/anamnese/f.db", "d"),
            ("Desktop/anamnese/f.db-wal", "w"),
            ("Desktop/anamnese/f.db-shm", "s"),
            ("AIOS/cockpit/profond/chemin/g.jsonl", "j"),
            ("AIOS/jarvis/un-etat.json", "pour que la maison garde quelque chose"),
        ] {
            ecrire(&m.join(rel), c);
        }
        for rel in [
            // part : le code, et tout ce qui se regenere
            "Desktop/anamnese/a/b/c/code.py",
            "Desktop/anamnese/g.json",
            "Desktop/anamnese/H.JSONL",
            "Desktop/anamnese/.venv/data/k.jsonl",
            "Desktop/anamnese/.venv-video/x",
            "Desktop/anamnese/.venv2/y",
            "Desktop/anamnese/node_modules/data/z",
            "Desktop/anamnese/__pycache__/q.pyc",
            "Desktop/anamnese/__pycache__/trace.jsonl", // ce qui ressemble a de l'etat DANS un dossier qui se regenere part avec lui
            "Desktop/anamnese/.git/HEAD",
            "Desktop/anamnese/.git/info/historique.db",
            "Desktop/anamnese/.pytest_cache/CACHEDIR.TAG",
            "Desktop/anamnese/.pytest_cache/v/cache/data/dernier-echec",
            "Desktop/anamnese/.cache/y",
            "Desktop/anamnese/.cache/base.db",
            "AIOS/cockpit/server.js",
            "AIOS/cockpit/node_modules/three/package.json",
            "AIOS/cockpit/profond/chemin/code.js",
        ] {
            ecrire(&m.join(rel), "a nous");
        }
        fs::write(s.join(".fitra-support"), espace::CONTENU_MARQUEUR).unwrap();
        let r = desinstaller(&s, &home.path().join("agents"), home.path(), &Mode::Garder).unwrap();
        for rel in ["Desktop/anamnese/a/data/x.txt", "Desktop/anamnese/e.jsonl", "Desktop/anamnese/f.db", "Desktop/anamnese/f.db-wal", "Desktop/anamnese/f.db-shm", "AIOS/cockpit/profond/chemin/g.jsonl", "AIOS/jarvis/un-etat.json"] {
            assert!(m.join(rel).exists(), "{rel} est de l'etat : il reste");
        }
        for rel in [
            "Desktop/anamnese/a/b",
            "Desktop/anamnese/g.json",
            "Desktop/anamnese/H.JSONL",
            "Desktop/anamnese/.venv",
            "Desktop/anamnese/.venv-video",
            "Desktop/anamnese/.venv2",
            "Desktop/anamnese/node_modules",
            "Desktop/anamnese/__pycache__",
            "Desktop/anamnese/.git",
            "Desktop/anamnese/.pytest_cache",
            "Desktop/anamnese/.cache",
            "AIOS/cockpit/server.js",
            "AIOS/cockpit/node_modules",
            "AIOS/cockpit/profond/chemin/code.js",
        ] {
            assert!(fs::symlink_metadata(m.join(rel)).is_err(), "{rel} est du code ou se regenere : il part");
        }
        assert!(r.memoire_gardee && r.restes.is_empty(), "{r:?}");
    }

    #[test]
    fn les_listes_de_ce_qu_on_retire_sont_sures() {
        let propre = |g: &str| !g.starts_with('/') && !g.split('/').any(|c| c.is_empty() || c == "." || c == "..");
        for g in espace::DOSSIERS_DE_CODE.iter().chain(espace::SECRETS_A_RETIRER).chain(espace::MARQUES_ET_CACHES) {
            assert!(propre(g), "{g} : un chemin relatif propre, sans « .. »");
        }
        for g in espace::REGENERABLE.iter().chain(&[espace::DOSSIER_D_ETAT, espace::PREFIXE_ENVIRONNEMENT]) {
            assert!(!g.is_empty() && !g.contains('/'), "{g} : un nom, pas un chemin");
        }
        // jamais l'etat : ni un dossier de code qui masquerait de l'etat connu, ni un secret rangé dans le code
        for secret in espace::SECRETS_A_RETIRER {
            for code in espace::DOSSIERS_DE_CODE {
                assert!(!secret.starts_with(&format!("{code}/")), "{secret} est range dans le code {code} : il serait compte deux fois");
            }
        }
        for etat in ["AIOS/jarvis", "AIOS/journaux", "anamnese-backups"] {
            for retire in espace::DOSSIERS_DE_CODE.iter().chain(espace::MARQUES_ET_CACHES).chain(espace::SECRETS_A_RETIRER) {
                assert!(*retire != etat && !etat.starts_with(&format!("{retire}/")) && !retire.starts_with(&format!("{etat}/")), "{etat} (de l'etat) ne doit toucher aucune entree retiree : {retire}");
            }
        }
        assert!(espace::DOSSIERS_DE_CODE.contains(&"Desktop/anamnese") && espace::DOSSIERS_DE_CODE.contains(&"AIOS/cockpit"), "les deux dossiers de code");
        assert_eq!(espace::DOSSIER_D_ETAT, "data");
        assert!(espace::SUFFIXES_D_ETAT.contains(&".jsonl") && espace::SUFFIXES_D_ETAT.contains(&".db"), "les memes etats que l'rsync de l'installation");
        assert!(espace::LISTE_FERMEE.contains(&espace::MARQUE_MEMOIRE), "« tout effacer » enleve la marque");
        assert_eq!(espace::LISTE_FERMEE.last(), Some(&".fitra-support"), "le marqueur en dernier");
        for g in espace::GARDE_EN_MODE_GARDER {
            assert!(espace::LISTE_FERMEE.contains(g), "{g} est dans la liste fermee");
        }
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------

/// Sous Windows, la desinstallation passe par windows/desinstaller-fitra.ps1 (la memoire exportee d'abord) : l'appli ne la fait pas
/// encore. Elle le dit, sans rien arreter ni effacer.
#[cfg(windows)]
pub fn desinstaller(_support: &Path, _launch_agents: &Path, _home: &Path, _mode: &Mode) -> Result<Rapport, ErreurDes> {
    Err(ErreurDes::PasSousWindows(crate::windows::PAS_SOUS_WINDOWS.to_string()))
}

/// Meme signature que sous macOS (le trousseau de la maison n'existe pas sous Windows : `_securite` n'est jamais lu) ; le meme refus.
#[cfg(windows)]
pub fn desinstaller_avec(support: &Path, launch_agents: &Path, home: &Path, mode: &Mode, _securite: Option<&crate::trousseau::Securite>) -> Result<Rapport, ErreurDes> {
    desinstaller(support, launch_agents, home, mode)
}

/// La commande de la fenetre, sous Windows : le meme refus, et `avant` (l'arret du cockpit) n'est jamais appele.
#[cfg(windows)]
pub fn depuis_la_page(support: &Path, launch_agents: &Path, home: &Path, _mode: &str, _nom_tape: &str, _avant: &dyn Fn(), _securite: Option<&crate::trousseau::Securite>) -> Result<Rapport, ErreurDes> {
    desinstaller(support, launch_agents, home, &Mode::Garder)
}

/// Sous Windows, les restes du navigateur integre (WebView2) ne sont pas ceux de macOS : l'appli n'en retire aucun (jamais un chemin
/// construit sur un HOME absent, qui serait relatif au dossier courant).
#[cfg(windows)]
pub fn retirer_restes_systeme(_home: &Path) -> Vec<String> {
    vec![]
}
