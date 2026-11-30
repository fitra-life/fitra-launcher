//! Le dossier de Fitra (`~/Library/Application Support/Fitra`) : a qui il appartient, et ce qu'on a le droit d'y supprimer.
//!
//! Un marqueur pose par l'installateur ne prouve PAS « ce dossier est a Fitra » : il prouve seulement « l'installateur est
//! passe par la ». La regle est donc : l'installateur ne marque JAMAIS un dossier qui existait deja, ni un lien, ni un dossier
//! dont un parent (sous le HOME) est un lien. Un dossier n'est a nous que si NOUS l'avons cree (`create_dir`, pas
//! `create_dir_all`) et marque dans la foulee. La desinstallation n'efface qu'une liste FERMEE d'entrees portant nos noms.
//!
//! Gardes (chacune a son temoin) : HOME sain (absolu, non vide, pas `/`) ; ni lien ni parent-lien ; dossier existant sans marqueur
//! refuse ; marqueur de la bonne forme ; ecriture reellement possible ; liste fermee a la suppression.
use crate::cockpit::Dossiers;
use std::fs;
use std::path::Path;

/// La marque que « Garder ma memoire » laisse dans le dossier Fitra : une memoire attend une reinstallation.
pub const MARQUE_MEMOIRE: &str = "memoire-gardee.json";

/// Les seules entrees que la desinstallation retire dans le dossier Fitra. Le marqueur part en dernier.
pub const LISTE_FERMEE: &[&str] = &[
    "programmes",
    "maison",
    "modeles",
    "telechargements",
    "sauvegardes",
    "pid",
    "installation.json",
    "acceptation.json",
    "journal.log",
    ".installation.verrou",
    MARQUE_MEMOIRE,
    ".fitra-support",
];

/// Ce que « Garder ma memoire » laisse dans le dossier Fitra (le reste de la liste fermee part). `maison` n'est pas supprimee : elle
/// est elaguee, voir `DOSSIERS_DE_CODE` et `SECRETS_A_RETIRER`.
pub const GARDE_EN_MODE_GARDER: &[&str] = &["maison", "sauvegardes", MARQUE_MEMOIRE, ".fitra-support"];

/// Ce que « Garder ma memoire » retire dans `maison/` : une liste fermee de ce qui est du CODE ou se REGENERE (on connait le code ; on ne
/// connait pas tout l'etat de l'IA : le vrai cockpit range ~200 fichiers dans `AIOS/jarvis`, Anamnese ses sauvegardes dans
/// `anamnese-backups`). TOUT LE RESTE de `maison/` est garde. Les listes ci-dessous sont le miroir de l'rsync de l'installation
/// (`etape_code` : les memes exclusions `data/`, `*.jsonl`, `*.db`, `.venv*`, `node_modules`, `__pycache__`, `.git`, `.pytest_cache`).
///
/// Les marques d'installation et les caches, a la racine de `maison/`.
pub const MARQUES_ET_CACHES: &[&str] = &[
    ".fitra-code",
    ".fitra-deps",
    ".cache",
];

/// Les dossiers de CODE (chemins relatifs a `maison/`) : « Garder » les elague (voir `REGENERABLE`, `DOSSIER_D_ETAT`, `SUFFIXES_D_ETAT`).
pub const DOSSIERS_DE_CODE: &[&str] = &[
    "Desktop/anamnese",
    "AIOS/cockpit",
];

/// Dans un dossier de code, ce qui se regenere : retire en entier, a toute profondeur (un dossier dont le nom commence par
/// `PREFIXE_ENVIRONNEMENT` aussi : `.venv`, `.venv-video`...).
pub const REGENERABLE: &[&str] = &[
    "node_modules",
    "__pycache__",
    ".git",
    ".pytest_cache",
    ".cache",
];
pub const PREFIXE_ENVIRONNEMENT: &str = ".venv";

/// Dans un dossier de code, l'ETAT qui reste : les dossiers de ce nom (a toute profondeur), et les fichiers de ces suffixes.
pub const DOSSIER_D_ETAT: &str = "data";
pub const SUFFIXES_D_ETAT: &[&str] = &[
    ".jsonl",
    ".db",
    ".db-wal",
    ".db-shm",
];

/// Les SECRETS (cles d'API, jetons) que « Garder » retire quand meme : liste fermee et nommee, facile a changer (decision du proprietaire du projet en
/// attente pour `.config/jarvis` et `.claude`). Chemins relatifs a `maison/`. La personne les redonnera apres la reinstallation.
pub const SECRETS_A_RETIRER: &[&str] = &[
    ".config/jarvis/cle-api-anthropic",
    ".config/jarvis/espace-api-anthropic",
    ".config/naissance/cles",
    ".claude.json",
    ".claude/.credentials.json",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".config/gh/hosts.yml",
    ".docker/config.json",
    ".aws/credentials",
    // le trousseau de la MAISON (les cles ChatGPT, OpenRouter... y vivent, chiffrees) et ses preferences : « Garder » ne garde pas les jetons
    "Library/Keychains",
    "Library/Preferences/com.apple.security.plist",
];

/// Les metadonnees que le Finder pose dans un dossier qu'on a ouvert : `.DS_Store` et les `._*` (AppleDouble). Elles ne sont a personne
/// et ne valent rien : la desinstallation les retire (sinon elles font du dossier « un dossier d'un autre » : la reinstallation
/// refuserait). Seulement des fichiers au premier niveau, jamais un dossier.
pub fn est_metadonnee_finder(nom: &str) -> bool {
    nom == ".DS_Store" || (nom.starts_with("._") && nom.len() > 2)
}

pub const CONTENU_MARQUEUR: &str = "fitra-support v1\n";

/// Un HOME utilisable : absolu, non vide, pas la racine.
pub fn home_sain(home: &Path) -> bool {
    home.is_absolute() && home != Path::new("/") && home.components().count() >= 2
}

/// Un lien (le dossier lui-meme, ou un de ses parents SOUS le HOME) : on n'y installe rien et on n'y supprime rien.
pub fn lien_dans_le_chemin(support: &Path, home: &Path) -> Option<std::path::PathBuf> {
    let mut a = support.to_path_buf();
    loop {
        if a == home || !a.starts_with(home) {
            return None;
        }
        if fs::symlink_metadata(&a).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            return Some(a);
        }
        match a.parent() {
            Some(p) => a = p.to_path_buf(),
            None => return None,
        }
    }
}

pub fn porte_notre_marqueur(support: &Path) -> bool {
    fs::read_to_string(support.join(".fitra-support")).map(|t| t.starts_with("fitra-support v1")).unwrap_or(false)
        && fs::symlink_metadata(support.join(".fitra-support")).map(|m| m.is_file()).unwrap_or(false)
}

/// Rend le dossier utilisable ET a nous, ou refuse avec une phrase claire. Idempotent pour un dossier que nous avons cree.
pub fn prendre_le_dossier(d: &Dossiers, home: &Path) -> Result<(), String> {
    if !home_sain(home) {
        return Err(format!("Je ne connais pas ton dossier personnel (« {} ») : je n'installe rien.", home.display()));
    }
    if let Some(lien) = lien_dans_le_chemin(&d.support, home) {
        return Err(format!("{} est un lien : je n'y installe rien (je ne sais pas ou ca finirait).", lien.display()));
    }
    match fs::symlink_metadata(&d.support) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = d.support.parent() {
                fs::create_dir_all(parent).map_err(|x| format!("Je ne peux pas creer {} : {x}", parent.display()))?;
            }
            // create_dir, pas create_dir_all : si quelqu'un l'a cree entre-temps, on s'arrete au lieu de l'adopter
            fs::create_dir(&d.support).map_err(|x| format!("Je ne peux pas creer {} : {x}", d.support.display()))?;
            crate::installation::ecrire_atomique(&d.marqueur(), CONTENU_MARQUEUR).map_err(|x| format!("Je ne peux pas ecrire dans {} : {x}", d.support.display()))?;
        }
        Err(e) => return Err(format!("Je ne peux pas lire {} : {e}", d.support.display())),
        Ok(m) if m.is_dir() => {
            if !porte_notre_marqueur(&d.support) {
                return Err(format!("Un dossier {} existe deja et ne vient pas de moi : je n'y touche pas. Renomme-le ou deplace-le, puis relance.", d.support.display()));
            }
        }
        Ok(_) => return Err(format!("{} existe et n'est pas un dossier : je n'y installe rien.", d.support.display())),
    }
    // une vraie ecriture d'essai (un dossier a nous peut etre devenu illisible ou en lecture seule)
    let essai = d.support.join(".essai-ecriture");
    fs::write(&essai, b"x").map_err(|x| format!("Je ne peux pas ecrire dans {} : {x}", d.support.display()))?;
    let _ = fs::remove_file(&essai);
    #[cfg(unix)] use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)] let _ = fs::set_permissions(&d.support, fs::Permissions::from_mode(0o700));
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn home_et_support() -> (tempfile::TempDir, Dossiers) {
        let home = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(&home.path().join("Library/Application Support/Fitra"));
        (home, d)
    }

    #[test]
    fn un_home_vide_relatif_ou_racine_n_est_pas_sain_et_temoin() {
        for mauvais in ["", "relatif/home", "/", "."] {
            assert!(!home_sain(Path::new(mauvais)), "{mauvais:?}");
        }
        assert!(home_sain(Path::new("/Users/<nom>")));
        let (_h, d) = home_et_support();
        assert!(prendre_le_dossier(&d, Path::new("")).is_err(), "un HOME vide refuse l'installation");
    }

    #[test]
    fn un_dossier_absent_est_cree_par_nous_et_marque_et_temoin() {
        let (home, d) = home_et_support();
        prendre_le_dossier(&d, home.path()).unwrap();
        assert!(porte_notre_marqueur(&d.support));
        prendre_le_dossier(&d, home.path()).unwrap(); // idempotent pour un dossier qui est a nous
    }

    #[test]
    fn un_dossier_existant_sans_marqueur_meme_vide_n_est_jamais_adopte() {
        let (home, d) = home_et_support();
        fs::create_dir_all(&d.support).unwrap();
        let r = prendre_le_dossier(&d, home.path());
        assert!(r.as_ref().err().map(|e| e.contains("ne vient pas de moi")).unwrap_or(false), "{r:?}");
        assert!(!d.marqueur().exists(), "il n'est jamais marque comme le notre");
        fs::write(d.support.join("donnees-d-une-autre-appli.txt"), "a eux").unwrap();
        assert!(prendre_le_dossier(&d, home.path()).is_err());
        assert!(d.support.join("donnees-d-une-autre-appli.txt").exists());
    }

    #[test]
    fn un_faux_marqueur_n_est_pas_notre_marqueur() {
        let (home, d) = home_et_support();
        fs::create_dir_all(&d.support).unwrap();
        fs::write(d.marqueur(), "n'importe quoi").unwrap();
        assert!(prendre_le_dossier(&d, home.path()).is_err());
        fs::write(d.marqueur(), CONTENU_MARQUEUR).unwrap();
        assert!(prendre_le_dossier(&d, home.path()).is_ok(), "temoin : la bonne forme passe");
    }

    #[test]
    fn un_lien_ou_un_parent_lien_sous_le_home_est_refuse_et_rien_n_est_ecrit_dans_la_cible() {
        let (home, d) = home_et_support();
        let documents = home.path().join("Documents");
        fs::create_dir_all(&documents).unwrap();
        fs::create_dir_all(d.support.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&documents, &d.support).unwrap();
        let r = prendre_le_dossier(&d, home.path());
        assert!(r.as_ref().err().map(|e| e.contains("est un lien")).unwrap_or(false), "{r:?}");
        assert!(fs::read_dir(&documents).unwrap().next().is_none(), "rien dans la cible du lien");
        // un parent qui est un lien (par exemple « Application Support » deplace sur un disque externe)
        let (home2, d2) = home_et_support();
        let externe = home2.path().join("Disque-externe");
        fs::create_dir_all(&externe).unwrap();
        fs::create_dir_all(home2.path().join("Library")).unwrap();
        std::os::unix::fs::symlink(&externe, home2.path().join("Library/Application Support")).unwrap();
        let r2 = prendre_le_dossier(&d2, home2.path());
        assert!(r2.as_ref().err().map(|e| e.contains("est un lien")).unwrap_or(false), "{r2:?}");
        assert!(fs::read_dir(&externe).unwrap().next().is_none());
    }

    #[test]
    fn un_dossier_a_nous_devenu_inecrivable_est_refuse_par_l_essai_d_ecriture() {
        use std::os::unix::fs::PermissionsExt;
        let (home, d) = home_et_support();
        prendre_le_dossier(&d, home.path()).unwrap();
        fs::set_permissions(&d.support, fs::Permissions::from_mode(0o555)).unwrap();
        let r = prendre_le_dossier(&d, home.path());
        fs::set_permissions(&d.support, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(r.as_ref().err().map(|e| e.contains("Je ne peux pas ecrire")).unwrap_or(false), "{r:?}");
    }

    #[test]
    fn la_liste_fermee_ne_contient_que_nos_noms_et_le_marqueur_part_en_dernier() {
        assert_eq!(*LISTE_FERMEE.last().unwrap(), ".fitra-support");
        for n in LISTE_FERMEE.iter() {
            assert!(!n.contains('/') && *n != ".." && *n != ".", "{n}");
        }
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------
// Sous Windows, le reglage des droits (0o700) n'a pas d'equivalent ici : `%LOCALAPPDATA%\Fitra` herite des droits du profil de
// l'utilisateur (lui, SYSTEM, les administrateurs). Non verifie sur une vraie machine.
