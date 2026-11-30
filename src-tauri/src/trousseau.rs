//! Le trousseau PROPRE A LA MAISON. Sur Mac, le cockpit (plateforme.js) n'a que `security` pour ranger les cles des fournisseurs
//! (ChatGPT, OpenRouter...). Sous le HOME virtuel (`Fitra/maison`) il n'y a aucun trousseau par defaut : brancher un fournisseur
//! echouerait chez tout cousin. Decision (option 1) : l'appli donne a la maison son propre trousseau,
//! `maison/Library/Keychains/fitra-maison.keychain-db`, protege par un mot de passe TIRE AU HASARD, range dans le VRAI trousseau de la
//! personne sous un seul element « Fitra », et le deverrouille a chaque demarrage du cockpit, avec le meme environnement que lui.
//!
//! Regles :
//!  - le mot de passe n'apparait JAMAIS dans un argument de commande (visible par `ps`), un journal ou un fichier : il passe par
//!    l'ENTREE STANDARD de `security -i` (create-keychain, unlock-keychain, add-generic-password), et revient du vrai trousseau par
//!    la sortie standard de `find-generic-password -w` (un tube) ;
//!  - `security` est TOUJOURS injectable (`Securite`) : les tests passent par un faux (`faux-securite/securite.sh`) et ne touchent jamais le
//!    vrai trousseau ; `outil_securite()` rend `None` dans les tests et dans l'appli d'essai tant que `FITRA_SECURITY` n'est pas pose ;
//!  - un echec ne bloque pas le cockpit : il est DIT (« le trousseau n'est pas prêt »), a la place d'un 500 au moment de coller une cle.
//!
//! AUCUNE FENETRE DE macOS CHEZ LA PERSONNE (essai reel sur un second compte) : `security` ne sait pas les interdire, il les OUVRE a la
//! personne et attend. Deux ont ete vues : « Trousseau introuvable » (une commande sans trousseau ; son bouton « Retablir les valeurs par
//! defaut » reinitialiserait les reglages de la PERSONNE) et « security veut utiliser le trousseau « session » » (une commande sur le
//! trousseau verrouille ; macOS affichait l'ancien nom « login » sous le nom « session », et son mot de passe est aleatoire). Donc :
//!  - CHAQUE commande sur le trousseau de la maison porte son CHEMIN explicite (jamais « le trousseau par defaut ») ; les seules commandes
//!    sans ce chemin sont la lecture, l'ecriture et le retrait de l'element « Fitra » chez la personne ;
//!  - JAMAIS `default-keychain` ni `list-keychains` pour la maison (essai reel du tour 8, compte essaifitra) : sur le vrai macOS, le
//!    trousseau par defaut et la liste sont des PREFERENCES du VRAI compte (cfprefsd), pas du HOME de la maison ; sous HOME = maison,
//!    « -s » ne fait rien et la relecture dit « A default keychain could not be found ». La maison n'a donc jamais de trousseau par
//!    defaut : le cockpit recoit le CHEMIN (JARVIS_TROUSSEAU, pose par cockpit::demarrer quand le trousseau est pret) et le donne a
//!    chaque commande ;
//!  - le fichier du trousseau doit EXISTER avant chaque commande qui le vise : sinon on REFUSE sans lancer `security` ;
//!  - on DEVERROUILLE D'ABORD : rien ne touche le trousseau avant que `unlock-keychain` ait dit qu'il a reussi ;
//!  - le trousseau s'appelle `fitra-maison`, ni « login » ni « session » : une fenetre, s'il en venait une, dirait de qui il s'agit.
use crate::cockpit::Dossiers;
use serde::Serialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// L'element unique rangé dans le trousseau de la personne : son nom (service) et son compte.
pub const SERVICE: &str = "Fitra";
pub const COMPTE: &str = "trousseau-maison";
/// Le trousseau de la maison, relatif a `maison/`. Jamais « login » : macOS traduit ce nom par « session », et la personne croit qu'on
/// lui demande SON mot de passe (essai reel sur un second compte).
pub const FICHIER: &str = "Library/Keychains/fitra-maison.keychain-db";
/// L'ANCIEN nom (les premiers essais) : une maison qui l'a encore est RENOMMEE (le meme fichier, les memes cles, le meme mot de passe).
pub const ANCIEN_FICHIER: &str = "Library/Keychains/login.keychain-db";
/// La recherche sonde : un element qui n'existe jamais, cherche dans le trousseau de la maison (par son chemin) pour savoir s'il repond ouvert.
const SONDE: &str = "fitra-sonde-trousseau-pret";
const DELAI: Duration = Duration::from_secs(20);

/// L'outil `security` a lancer et le HOME de la personne (le vrai) ; injectable.
#[derive(Clone, Copy, Debug)]
pub struct Securite<'a> {
    pub outil: &'a Path,
    pub home: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EtatTrousseau {
    pub pret: bool,
    /// Le trousseau vient d'etre cree (ou refait) a ce demarrage.
    pub cree: bool,
    /// Une phrase pour l'ecran ; jamais un mot de passe.
    pub detail: String,
}
impl EtatTrousseau {
    pub fn non_prepare(raison: &str) -> EtatTrousseau {
        EtatTrousseau { pret: false, cree: false, detail: format!("le trousseau n'est pas prêt : {raison}") }
    }
}

/// L'outil a lancer en production : le vrai `/usr/bin/security`. JAMAIS dans les tests ni dans l'appli d'essai sans `FITRA_SECURITY`
/// (un faux) : le trousseau du Mac qui compile et teste n'est jamais touche.
pub fn outil_securite() -> Option<PathBuf> { #[cfg(windows)] return None;
    // trois constructions : les tests (jamais de vrai), l'appli d'essai (le FAUX de FITRA_SECURITY, sinon rien), la Release (le vrai).
    // `#[cfg]` et non un `if` sur une constante : le NOM `FITRA_SECURITY` ne doit pas etre dans le binaire de Release.
    #[cfg(test)]
    {
        None
    }
    #[cfg(all(not(test), feature = "essai"))]
    {
        crate::essai::var("FITRA_SECURITY").map(PathBuf::from)
    }
    #[cfg(all(not(test), not(feature = "essai")))]
    {
        Some(PathBuf::from("/usr/bin/security"))
    }
}

/// Dans quel monde lancer `security` : celui de la PERSONNE (l'environnement de l'appli, avec son HOME) ou celui de la MAISON (l'environnement
/// du cockpit, ni plus ni moins : `env_clear` puis ses variables, dont `HOME = maison`).
pub(crate) enum Monde<'a> {
    Reel,
    Maison(&'a [(String, String)]),
}

pub(crate) struct Sortie {
    pub code: i32,
    /// La sortie STANDARD seule : c'est la que `find-generic-password -w` ecrit le mot de passe.
    pub sortie: String,
    /// La sortie d'ERREUR, a part : un avertissement n'y est jamais colle au mot de passe.
    pub erreur: String,
}
impl Sortie {
    /// Les deux, pour juger d'une erreur ou la dire (jamais pour lire un mot de passe).
    pub(crate) fn tout(&self) -> String {
        format!("{}{}", self.sortie, self.erreur)
    }
}

/// Lance `security` avec une entree standard facultative (c'est ELLE qui porte un mot de passe, jamais les arguments), sous un delai.
pub(crate) fn lancer(s: &Securite, monde: &Monde, args: &[&str], entree: Option<&str>) -> Result<Sortie, String> {
    let mut c = Command::new(s.outil);
    match monde {
        Monde::Reel => {
            c.env("HOME", s.home);
        }
        Monde::Maison(env) => {
            c.env_clear();
            for (k, v) in env.iter() {
                c.env(k, v);
            }
        }
    }
    c.args(args).stdin(if entree.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut enfant = c.spawn().map_err(|e| format!("impossible de lancer security : {e}"))?;
    if let (Some(texte), Some(mut stdin)) = (entree, enfant.stdin.take()) {
        let _ = stdin.write_all(texte.as_bytes());
    }
    let debut = Instant::now();
    let code = loop {
        match enfant.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) if debut.elapsed() > DELAI => {
                let _ = enfant.kill();
                let _ = enfant.wait();
                return Err("security ne repond pas (delai depasse)".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let (mut o, mut e) = (String::new(), String::new());
    if let Some(mut so) = enfant.stdout.take() {
        let _ = so.read_to_string(&mut o);
    }
    if let Some(mut se) = enfant.stderr.take() {
        let _ = se.read_to_string(&mut e);
    }
    Ok(Sortie { code, sortie: o, erreur: e })
}

/// `security` a-t-il dit qu'il a REUSSI ? Un code 0 et aucune ligne « <verbe>: returned N » non nulle (mesure sur le vrai macOS : une commande de
/// `security -i` qui echoue ecrit « returned -60006 » et sort en 154). Sert au DEVERROUILLAGE, dont l'effet ne peut pas etre relu sans
/// risquer une fenetre : un echec annonce est cru (le sens sur : « pas prêt », jamais une fenetre). Les tests l'emploient aussi pour
/// emuler le cockpit (plateforme.js, `ecrireSecret`, qui regarde le code).
pub(crate) fn reussi(s: &Sortie) -> bool {
    s.code == 0 && !s.tout().lines().any(|l| l.rfind("returned ").map(|i| l[i + 9..].trim().parse::<i32>().map(|n| n != 0).unwrap_or(false)).unwrap_or(false))
}

/// 32 octets tires dans `/dev/urandom`, en hexadecimal (64 caracteres). Vide si le hasard est indisponible : `preparer` refuse alors.
pub fn mot_de_passe_aleatoire() -> String {
    let mut octets = [0u8; 32];
    match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut octets)) {
        Ok(()) => octets.iter().map(|b| format!("{b:02x}")).collect(),
        Err(_) => String::new(),
    }
}

/// Un mot pour une commande lue sur l'entree de `security -i` : entre guillemets, `\` et `"` echappes (comme `motSecurity` de plateforme.js).
fn mot(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Une phrase courte pour l'ecran, SANS le mot de passe (jamais, meme si `security` le repetait).
fn court(texte: &str, secrets: &[&str]) -> String {
    let mut t = texte.trim().to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        t = t.replace(s, "***");
    }
    t.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(160).collect()
}

/// La phrase qui dit pourquoi une commande a echoue : la derniere ligne qui n'est PAS « <verbe>: returned N ».
fn diagnostic(s: &Sortie) -> String {
    let tout = s.tout();
    let utile = tout.lines().rev().find(|l| !l.trim().is_empty() && !l.contains("returned ")).unwrap_or_else(|| tout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(""));
    utile.trim().to_string()
}

/// Une commande directe (sans mot de passe) : son code de sortie fait foi. Un echec est `Err("<etape> : <phrase>")`, sans le mot de passe.
fn executer(s: &Securite, monde: &Monde, etape: &str, args: &[&str], mdp: &str) -> Result<Sortie, String> {
    let sortie = lancer(s, monde, args, None).map_err(|e| format!("{etape} : {}", court(&e, &[mdp])))?;
    if sortie.code == 0 {
        Ok(sortie)
    } else {
        Err(format!("{etape} : {}", court(&diagnostic(&sortie), &[mdp])))
    }
}

/// Une commande de `security -i` (le mot de passe est sur l'ENTREE STANDARD). On ne juge PAS de sa reussite sur son texte (« returned N »,
/// code de sortie : on ne sait pas ce que fait le vrai) : l'appelant RELIT l'effet. Rend la phrase de diagnostic, pour le cas ou la
/// relecture dirait que ca n'a pas marche.
fn envoyer(s: &Securite, monde: &Monde, etape: &str, ligne: &str, mdp: &str) -> Result<String, String> {
    let sortie = lancer(s, monde, &["-i"], Some(ligne)).map_err(|e| format!("{etape} : {}", court(&e, &[mdp])))?;
    Ok(court(&diagnostic(&sortie), &[mdp]))
}

fn pas_trouve(s: &Sortie) -> bool {
    s.code == 44 || s.tout().contains("could not be found")
}

/// Un mot de passe est UN mot, sans espace ni retour a la ligne (les notres : 64 caracteres hexadecimaux).
fn mot_de_passe_valide(v: &str) -> bool {
    !v.is_empty() && v.len() <= 256 && !v.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Le mot de passe, dans le VRAI trousseau de la personne : `Ok(None)` s'il n'y est pas ; une autre erreur (trousseau verrouille,
/// invite refusee...) est rendue telle quelle, JAMAIS prise pour « absent » (on ecraserait un mot de passe qui existe). Seule la sortie
/// STANDARD est lue : un avertissement sur la sortie d'erreur ne se colle jamais au mot de passe.
fn lire_element(s: &Securite) -> Result<Option<String>, String> {
    let sortie = lancer(s, &Monde::Reel, &["find-generic-password", "-s", SERVICE, "-a", COMPTE, "-w"], None)?;
    if pas_trouve(&sortie) {
        return Ok(None);
    }
    if sortie.code != 0 {
        return Err(court(&diagnostic(&sortie), &[]));
    }
    let v = sortie.sortie.trim().to_string();
    if v.is_empty() {
        return Ok(None);
    }
    if !mot_de_passe_valide(&v) {
        return Err("la valeur lue n'a pas la forme d'un mot de passe".to_string());
    }
    Ok(Some(v))
}

/// Le trousseau de la maison est-il OUVERT ? Une recherche, PAR SON CHEMIN, d'un element qui n'existe pas : « introuvable » (code 44) veut
/// dire que le trousseau a repondu, deverrouille ; toute autre reponse (« User interaction is not allowed », code 36...) veut dire verrouille.
/// Appelee seulement APRES un deverrouillage qui a dit avoir reussi (sur un trousseau verrouille, la recherche ouvrirait une fenetre).
fn trousseau_ouvert(s: &Securite, maison: &Monde, chemin: &str) -> Result<(), String> {
    let sonde = lancer(s, maison, &["find-generic-password", "-s", SONDE, chemin], None)?;
    if pas_trouve(&sonde) {
        Ok(())
    } else {
        Err(court(&diagnostic(&sonde), &[]))
    }
}

/// Le fichier du trousseau de la maison doit EXISTER avant toute commande qui le vise : sinon macOS ouvrirait « Trousseau introuvable » a la
/// personne. On REFUSE alors sans lancer `security` (un lien pendant, un dossier a sa place : refuse aussi).
fn present(chemin: &Path, etape: &str) -> Result<(), String> {
    if chemin.is_file() {
        Ok(())
    } else {
        Err(format!("{etape} : le trousseau de la maison manque ({}) : rien n'est demandé à macOS", chemin.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()))
    }
}

/// Le deverrouillage, par l'ENTREE STANDARD de `security -i` et le chemin explicite. Son effet ne peut pas etre relu sans risquer une
/// fenetre (toute commande sur un trousseau encore verrouille en ouvre une) : on croit donc ce que `security` en DIT. Un echec annonce
/// (code non nul, ou « returned N » non nul) arrete tout : « pas prêt », et plus aucune commande sur le trousseau.
fn deverrouiller(s: &Securite, maison: &Monde, chemin: &str, mdp: &str) -> Result<(), String> {
    let ligne = format!("unlock-keychain -p {} {}\n", mot(mdp), mot(chemin));
    let sortie = lancer(s, maison, &["-i"], Some(&ligne)).map_err(|e| format!("unlock-keychain : {}", court(&e, &[mdp])))?;
    if reussi(&sortie) {
        Ok(())
    } else {
        let pourquoi = court(&diagnostic(&sortie), &[mdp]);
        Err(format!("unlock-keychain : {}", if pourquoi.is_empty() { format!("security a dit non (code {})", sortie.code) } else { pourquoi }))
    }
}

/// Une maison des premiers essais a encore l'ANCIEN nom (`login.keychain-db`) : on RENOMME le fichier (memes cles, meme mot de
/// passe ; aucune commande `security`). Si les deux existent, l'ancien n'est plus jamais vise (ni defaut, ni liste) et part a la desinstallation.
fn migrer(d: &Dossiers, chemin: &Path) -> Result<bool, String> {
    let ancien = d.maison().join(ANCIEN_FICHIER);
    if std::fs::symlink_metadata(chemin).is_err() && std::fs::symlink_metadata(&ancien).map(|m| m.is_file()).unwrap_or(false) {
        std::fs::rename(&ancien, chemin).map_err(|e| format!("renommer l'ancien trousseau de la maison : {e}"))?;
        return Ok(true);
    }
    Ok(false)
}

/// Une lecture des reglages (trousseau par defaut, liste) dans le monde donne : sa sortie, si elle a reussi.
/// Le chemin du trousseau de la maison, que le cockpit recoit (JARVIS_TROUSSEAU) quand il est pret : il le donne a chaque commande.
pub fn chemin_du_trousseau(d: &Dossiers) -> PathBuf {
    d.maison().join(FICHIER)
}

/// Prepare le trousseau de la maison, dans l'ordre : l'element « Fitra » d'abord (si la creation est interrompue, le mot de passe n'est
/// pas perdu), puis le trousseau (cree seulement s'il manque), son DEVERROUILLAGE (avant toute autre commande sur lui : essai reel du
/// second compte), la sonde qui le relit ouvert, puis ses reglages (ni verrou automatique ni verrou a la veille). « Pret » = l'element « Fitra »
/// se lit, le fichier existe, il se deverrouille, et la sonde le relit OUVERT. Ni trousseau par defaut ni liste : la maison n'en a pas
/// (voir l'en-tete). Toutes les commandes du trousseau de la maison tournent dans l'environnement du cockpit (`env_maison`), jamais dans
/// celui de la personne, et portent son CHEMIN ; le fichier est verifie present avant chacune (sinon : refus, aucun appel).
///
/// La reussite de chaque etape est jugee en RELISANT son effet (l'element relu et compare, le fichier du trousseau present, la sonde qui dit
/// « ouvert ») ; seul le deverrouillage est juge sur ce que `security` en dit (voir `deverrouiller`).
pub fn preparer(d: &Dossiers, s: &Securite, env_maison: &[(String, String)]) -> EtatTrousseau {
    let chemin = d.maison().join(FICHIER);
    let chemin_texte = chemin.to_string_lossy().to_string();
    let maison = Monde::Maison(env_maison);
    let existant = match lire_element(s) {
        Ok(e) => e,
        Err(e) => return EtatTrousseau::non_prepare(&format!("element : {e}")),
    };
    let renomme = match migrer(d, &chemin) {
        Ok(r) => r,
        Err(e) => return EtatTrousseau::non_prepare(&e),
    };
    let existe = std::fs::symlink_metadata(&chemin).is_ok();
    let (mdp, cree, refait) = match (existant, existe) {
        (Some(m), true) => (m, false, false),
        (Some(m), false) => (m, true, false),
        (None, deja_la) => {
            // plus d'element : le trousseau de la maison, s'il existe, ne se deverrouillera plus jamais ; on le refait, ses cles sont a redonner
            if deja_la {
                let _ = std::fs::remove_file(&chemin);
            }
            let neuf = mot_de_passe_aleatoire();
            if neuf.is_empty() {
                return EtatTrousseau::non_prepare("le hasard du systeme est indisponible");
            }
            let ligne = format!("add-generic-password -U -s {} -a {} -l {} -w {}\n", mot(SERVICE), mot(COMPTE), mot(SERVICE), mot(&neuf));
            let diag = match envoyer(s, &Monde::Reel, "element", &ligne, &neuf) {
                Ok(d) => d,
                Err(e) => return EtatTrousseau::non_prepare(&e),
            };
            // l'element est-il VRAIMENT range ? on le relit et on le compare (sinon le trousseau serait cree avec un mot de passe perdu)
            match lire_element(s) {
                Ok(Some(relu)) if relu == neuf => {}
                _ => return EtatTrousseau::non_prepare(&format!("element : {diag}")),
            }
            (neuf, true, deja_la)
        }
    };
    let faire = || -> Result<(), String> {
        if cree {
            if let Some(dossier) = chemin.parent() {
                std::fs::create_dir_all(dossier).map_err(|e| format!("dossier du trousseau : {e}"))?;
                #[cfg(unix)] use std::os::unix::fs::PermissionsExt;
                #[cfg(unix)] let _ = std::fs::set_permissions(dossier, std::fs::Permissions::from_mode(0o700));
            }
            let ligne = format!("create-keychain -p {} {}\n", mot(&mdp), mot(&chemin_texte));
            let diag = envoyer(s, &maison, "create-keychain", &ligne, &mdp)?;
            if std::fs::symlink_metadata(&chemin).is_err() {
                return Err(format!("create-keychain : {diag}"));
            }
        }
        // 1. DEVERROUILLER D'ABORD : sur un trousseau verrouille, toute autre commande ouvrirait « security veut utiliser le trousseau… »
        present(&chemin, "unlock-keychain")?;
        deverrouiller(s, &maison, &chemin_texte, &mdp)?;
        present(&chemin, "find-generic-password")?;
        trousseau_ouvert(s, &maison, &chemin_texte).map_err(|sonde| format!("unlock-keychain : {sonde}"))?;
        // 2. ensuite seulement : ses reglages (par son chemin). Ni default-keychain ni list-keychains : la maison n'en a pas (l'en-tete).
        present(&chemin, "set-keychain-settings")?;
        executer(s, &maison, "set-keychain-settings", &["set-keychain-settings", &chemin_texte], &mdp)?;
        // « pret » veut dire que le fichier est encore la (le cockpit va le viser par son chemin) : s'il a disparu, on le dit
        present(&chemin, "fin de la preparation")?;
        Ok(())
    };
    match faire() {
        Ok(()) => EtatTrousseau {
            pret: true,
            cree,
            detail: if refait {
                "le trousseau de la maison a été refait : tes clés (ChatGPT, OpenRouter…) sont à redonner".to_string()
            } else if cree {
                "le trousseau de la maison est créé".to_string()
            } else if renomme {
                "le trousseau de la maison est prêt (renommé « fitra-maison »)".to_string()
            } else {
                "le trousseau de la maison est prêt".to_string()
            },
        },
        Err(e) => EtatTrousseau::non_prepare(&e),
    }
}

/// Retire l'element « Fitra » du trousseau de la personne : `Ok(true)` s'il y etait, `Ok(false)` s'il n'y etait pas.
pub fn retirer_element(s: &Securite) -> Result<bool, String> {
    let sortie = lancer(s, &Monde::Reel, &["delete-generic-password", "-s", SERVICE, "-a", COMPTE], None)?;
    if pas_trouve(&sortie) {
        return Ok(false);
    }
    if sortie.code == 0 {
        Ok(true)
    } else {
        Err(court(&diagnostic(&sortie), &[]))
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    pub const FAUX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../faux-securite/securite.sh");

    /// Un compte d'essai : le HOME de la « personne », la maison sous Application Support/Fitra, l'environnement du cockpit.
    pub struct Cadre {
        pub racine: tempfile::TempDir,
        pub home: PathBuf,
        pub d: Dossiers,
        pub env: Vec<(String, String)>,
    }
    impl Cadre {
        pub fn new() -> Cadre {
            let racine = tempfile::tempdir().unwrap();
            let home = racine.path().join("reel");
            let support = home.join("Library/Application Support/Fitra");
            fs::create_dir_all(support.join("maison")).unwrap();
            let d = Dossiers::nouveau(&support);
            let env = vec![("HOME".to_string(), d.maison().display().to_string()), ("PATH".to_string(), "/usr/bin:/bin".to_string())];
            Cadre { racine, home, d, env }
        }
        pub fn s(&self) -> Securite<'_> {
            Securite { outil: Path::new(FAUX), home: &self.home }
        }
        pub fn etat_reel(&self) -> PathBuf {
            self.home.join("Library/.faux-securite-reel")
        }
        pub fn etat_maison(&self) -> PathBuf {
            self.d.maison().join("Library/.faux-securite")
        }
        pub fn mot_de_passe_range(&self) -> Option<String> {
            fs::read_to_string(self.etat_reel().join(format!("items/{SERVICE}@{COMPTE}"))).ok()
        }
        pub fn ordre(&self) -> Vec<String> {
            fs::read_to_string(self.etat_reel().join("ordre.log")).unwrap_or_default().lines().map(String::from).collect()
        }
        fn poser(&self, monde_reel: bool, fichier: &str, verbe: &str) {
            let dir = if monde_reel { self.etat_reel() } else { self.etat_maison() };
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(fichier), format!("{verbe}\n")).unwrap();
        }
        /// La commande ECHOUE (message d'erreur, « returned 1 »).
        pub fn echec(&self, monde_reel: bool, verbe: &str) {
            self.poser(monde_reel, "echec", verbe);
        }
        /// La commande de `security -i` ne fait RIEN et ne dit RIEN (un faux succes).
        pub fn silencieux(&self, monde_reel: bool, verbe: &str) {
            self.poser(monde_reel, "silencieux", verbe);
        }
        /// La commande de `security -i` FAIT son travail mais ecrit « returned 1 » (un faux echec).
        pub fn bavard(&self, monde_reel: bool, verbe: &str) {
            self.poser(monde_reel, "bavard", verbe);
        }
        /// La lecture reussie d'un mot de passe ecrit un avertissement sur la sortie d'ERREUR.
        pub fn avertissement(&self) {
            self.poser(true, "avertissement", "oui");
        }
        /// Le fichier du trousseau vise DISPARAIT juste apres cette commande de la maison (quelqu'un l'a efface).
        pub fn disparait(&self, verbe: &str) {
            self.poser(false, "disparait", verbe);
        }
        /// Un REDEMARRAGE du Mac : la session oublie les trousseaux deverrouilles (celui de la maison est verrouille).
        pub fn redemarrer(&self) {
            fs::create_dir_all(self.etat_reel()).unwrap();
            fs::write(self.etat_reel().join("deverrouilles"), "").unwrap();
        }
        /// Les FENETRES que macOS aurait ouvertes a la personne (aucune, attendu).
        pub fn fenetres(&self) -> Vec<String> {
            fs::read_to_string(self.etat_reel().join("fenetres.log")).unwrap_or_default().lines().map(String::from).collect()
        }
        /// CHAQUE commande recue par `security` (monde, verbe, « -s », service, compte, chemins ; jamais un mot de passe).
        pub fn commandes(&self) -> String {
            fs::read_to_string(self.etat_reel().join("commandes.log")).unwrap_or_default()
        }
        pub fn chemin(&self) -> String {
            self.d.maison().join(FICHIER).to_string_lossy().to_string()
        }
    }

    /// Le cockpit CORRIGE (ce que plateforme.js doit faire, voir le rapport) : la meme ligne, avec le CHEMIN du trousseau de la maison.
    pub fn ecrire_avec_le_chemin(c: &Cadre, service: &str, compte: &str, valeur: &str) -> bool {
        let ligne = format!("add-generic-password -U -s \"{service}\" -a \"{compte}\" -w \"{valeur}\" {}\n", mot(&c.chemin()));
        lancer(&c.s(), &Monde::Maison(&c.env), &["-i"], Some(&ligne)).map(|o| reussi(&o)).unwrap_or(false)
    }
    pub fn lire_avec_le_chemin(c: &Cadre, service: &str, compte: &str) -> Option<String> {
        let chemin = c.chemin();
        let sortie = lancer(&c.s(), &Monde::Maison(&c.env), &["find-generic-password", "-s", service, "-a", compte, "-w", &chemin], None).ok()?;
        if sortie.code == 0 { Some(sortie.sortie.trim().to_string()).filter(|v| !v.is_empty()) } else { None }
    }

    /// LE GARDIEN : chaque commande de `commandes.log` qui ne porte pas le CHEMIN du trousseau de la maison est une faute, sauf chez la
    /// PERSONNE : la lecture, l'ecriture et le retrait de l'element « Fitra » (service Fitra, compte trousseau-maison), sans chemin.
    /// Dans la MAISON, aucune exception : ni `default-keychain` ni `list-keychains`, meme pour relire (essai reel du tour 8 : la maison
    /// n'a ni defaut ni liste) ; aucun autre trousseau que le sien. Et aucun chemin de trousseau ne porte « login » ni « session ».
    pub fn violations(commandes: &str, chemin: &str) -> Vec<String> {
        let mut v = vec![];
        for l in commandes.lines().filter(|l| !l.trim().is_empty()) {
            let c: Vec<&str> = l.split('\t').collect();
            let champ = |i: usize| c.get(i).copied().unwrap_or("");
            let (monde, verbe, _pose, service, compte) = (champ(0), champ(1), champ(2), champ(3), champ(4));
            let chemins: Vec<&str> = c.iter().skip(5).copied().filter(|p| !p.is_empty()).collect();
            for p in &chemins {
                let nom = Path::new(p).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                if nom.contains("login") || nom.contains("session") {
                    v.push(format!("nom interdit (« login » ou « session ») : {l}"));
                }
            }
            match monde {
                "reel" => {
                    let element = ["find-generic-password", "add-generic-password", "delete-generic-password"].contains(&verbe) && service == SERVICE && compte == COMPTE && chemins.is_empty();
                    if !element {
                        v.push(format!("chez la personne, autre chose que l'element « Fitra » : {l}"));
                    }
                }
                "maison" => {
                    // (tour 8) le trousseau par defaut et la liste ne sont pas ceux de la maison : jamais, ni pour poser, ni pour relire
                    if verbe == "default-keychain" || verbe == "list-keychains" {
                        v.push(format!("{verbe} pour la maison (la maison n'a ni trousseau par defaut ni liste) : {l}"));
                        continue;
                    }
                    if !chemins.contains(&chemin) {
                        v.push(format!("sans le chemin du trousseau de la maison : {l}"));
                    }
                    if chemins.iter().any(|p| *p != chemin) {
                        v.push(format!("un autre trousseau que celui de la maison : {l}"));
                    }
                }
                _ => v.push(format!("monde inconnu : {l}")),
            }
        }
        v
    }

    /// Ce que fait le cockpit (plateforme.js, `ecrireSecret`) : `security -i` avec la commande sur l'entree, dans SON environnement.
    /// Reussi = code 0 ET aucune ligne « returned N » non nulle.
    pub fn ecrire_comme_le_cockpit(c: &Cadre, service: &str, compte: &str, valeur: &str) -> bool {
        let ligne = format!("add-generic-password -U -s \"{service}\" -a \"{compte}\" -w \"{valeur}\"\n");
        let s = c.s();
        match lancer(&s, &Monde::Maison(&c.env), &["-i"], Some(&ligne)) {
            Ok(sortie) => reussi(&sortie),
            Err(_) => false,
        }
    }
    /// `lireSecret` : `security find-generic-password -s … -a … -w`.
    pub fn lire_comme_le_cockpit(c: &Cadre, service: &str, compte: &str) -> Option<String> {
        let s = c.s();
        let sortie = lancer(&s, &Monde::Maison(&c.env), &["find-generic-password", "-s", service, "-a", compte, "-w"], None).ok()?;
        if sortie.code == 0 { Some(sortie.sortie.trim().to_string()).filter(|v| !v.is_empty()) } else { None }
    }

    fn tout_lire(dir: &Path, v: &mut Vec<(PathBuf, String)>) {
        if let Ok(es) = fs::read_dir(dir) {
            for e in es.flatten() {
                let p = e.path();
                if fs::symlink_metadata(&p).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false) {
                    tout_lire(&p, v);
                } else if let Ok(t) = fs::read_to_string(&p) {
                    v.push((p, t));
                }
            }
        }
    }

    #[test]
    fn le_premier_demarrage_cree_le_trousseau_range_le_mot_de_passe_dans_le_vrai_et_deverrouille_dans_l_ordre() {
        let c = Cadre::new();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret && e.cree, "{e:?}");
        assert!(c.d.maison().join(FICHIER).exists(), "le trousseau de la maison existe");
        let mdp = c.mot_de_passe_range().expect("le mot de passe est dans le VRAI trousseau, sous l'element « Fitra »");
        assert_eq!(mdp.len(), 64, "tire au hasard, assez long");
        // l'ordre : l'element d'abord (si la creation est interrompue, le mot de passe n'est pas perdu), puis le trousseau, puis son
        // DEVERROUILLAGE (avant toute autre commande sur lui), la sonde, ses reglages ; JAMAIS de trousseau par defaut ni de liste (tour 8)
        let ordre = c.ordre().join("\n");
        let pos = |m: &str| ordre.find(m).unwrap_or_else(|| panic!("{m} absent de l'ordre : {ordre}"));
        assert!(pos("[reel] find-generic-password") < pos("[reel] -i add-generic-password"), "{ordre}");
        assert!(pos("[reel] -i add-generic-password") < pos("[maison] -i create-keychain"), "{ordre}");
        assert!(pos("[maison] -i create-keychain") < pos("[maison] -i unlock-keychain"), "{ordre}");
        assert!(pos("[maison] -i unlock-keychain") < pos("[maison] find-generic-password"), "la sonde apres le deverrouillage : {ordre}");
        assert!(pos("[maison] find-generic-password") < pos("[maison] set-keychain-settings"), "{ordre}");
        assert!(!ordre.contains("default-keychain") && !ordre.contains("list-keychains"), "ni defaut ni liste, nulle part : {ordre}");
        assert!(c.fenetres().is_empty(), "aucune fenetre : {:?}", c.fenetres());
        // les commandes du trousseau de la maison ont le HOME de la maison ; celles du vrai trousseau, le HOME de la personne
        for l in c.ordre() {
            if l.contains("create-keychain") || l.contains("default-keychain") || l.contains("list-keychains") || l.contains("set-keychain-settings") || l.contains("unlock-keychain") {
                assert!(l.starts_with("[maison]"), "{l} : doit tourner dans l'environnement du cockpit (HOME = la maison)");
            }
            if l.contains("add-generic-password") && !l.contains("[maison]") {
                assert!(l.starts_with("[reel]"), "{l}");
            }
        }
        assert!(!c.ordre().iter().any(|l| l.starts_with("[reel]") && (l.contains("create-keychain") || l.contains("unlock-keychain") || l.contains("default-keychain") || l.contains("list-keychains"))), "jamais le trousseau de la personne : {ordre}");
    }

    #[test]
    fn le_mot_de_passe_n_apparait_dans_aucun_argument_aucun_journal_aucun_fichier_et_vient_de_l_entree_standard() {
        let c = Cadre::new();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret, "{e:?}");
        let mdp = c.mot_de_passe_range().unwrap();
        // les ARGUMENTS recus par `security` (ce que `ps` montrerait) : jamais le mot de passe
        for dir in [c.etat_reel(), c.etat_maison()] {
            let args = fs::read_to_string(dir.join("appels.log")).unwrap_or_default();
            assert!(!args.is_empty() && !args.contains(&mdp), "un argument de commande porte le mot de passe : {args}");
        }
        assert!(!c.ordre().join("\n").contains(&mdp), "le journal d'ordre ne porte pas le mot de passe");
        // il passe bien par l'entree standard de `security -i`
        assert!(fs::read_to_string(c.etat_maison().join("stdin.log")).unwrap().contains(&mdp), "create-keychain et unlock-keychain le lisent sur l'entree standard");
        // aucun fichier de la maison ni du dossier Fitra ne le contient (hors le trousseau lui-meme, qui est chiffre en vrai, et les etats du faux)
        let mut fichiers = vec![];
        tout_lire(&c.d.support, &mut fichiers);
        for (p, t) in fichiers {
            let nom = p.display().to_string();
            if nom.contains(".faux-securite") || nom.ends_with(Path::new(FICHIER).file_name().unwrap().to_str().unwrap()) {
                continue;
            }
            assert!(!t.contains(&mdp), "{nom} contient le mot de passe");
        }
        assert!(!e.detail.contains(&mdp), "{e:?}");
    }

    #[test]
    fn le_mot_de_passe_est_tire_au_hasard_et_long() {
        let a = mot_de_passe_aleatoire();
        let b = mot_de_passe_aleatoire();
        assert!(a.len() >= 32 && a.chars().all(|x| x.is_ascii_hexdigit()), "{a}");
        assert_ne!(a, b, "deux tirages ne se ressemblent pas");
        let (c1, c2) = (Cadre::new(), Cadre::new());
        preparer(&c1.d, &c1.s(), &c1.env);
        preparer(&c2.d, &c2.s(), &c2.env);
        assert_ne!(c1.mot_de_passe_range().unwrap(), c2.mot_de_passe_range().unwrap(), "chaque maison a son mot de passe");
    }

    #[test]
    fn un_second_demarrage_reutilise_l_element_et_ne_recree_rien() {
        let c = Cadre::new();
        assert!(preparer(&c.d, &c.s(), &c.env).cree);
        let mdp = c.mot_de_passe_range().unwrap();
        let e2 = preparer(&c.d, &c.s(), &c.env);
        assert!(e2.pret && !e2.cree, "{e2:?}");
        assert_eq!(c.mot_de_passe_range().unwrap(), mdp, "le meme mot de passe");
        let ordre = c.ordre().join("\n");
        assert_eq!(ordre.matches("-i create-keychain").count(), 1, "le trousseau n'est cree qu'une fois : {ordre}");
        assert_eq!(ordre.matches("-i add-generic-password").count(), 1, "l'element n'est range qu'une fois : {ordre}");
        assert_eq!(ordre.matches("-i unlock-keychain").count(), 2, "mais il est deverrouille a chaque demarrage : {ordre}");
        assert_eq!(fs::read_dir(c.etat_reel().join("items")).unwrap().count(), 1, "un SEUL element « Fitra » dans le trousseau de la personne");
    }

    #[test]
    fn une_cle_chatgpt_ou_openrouter_se_range_par_le_chemin_et_sans_chemin_elle_echoue_meme_trousseau_pret() {
        // TEMOIN : sans le trousseau de la maison, ce que le cockpit fait aujourd'hui ECHOUE, et ouvre la fenetre « Trousseau introuvable »
        // a la personne (essai reel sur un second compte : « returned -60006 », sortie 154) : le DEFAUT 1, que seul le cockpit peut fermer (le rapport)
        let sans = Cadre::new();
        assert!(!ecrire_comme_le_cockpit(&sans, "fitra-chatgpt", "acces", "jeton-chatgpt-factice"), "sans trousseau, brancher ChatGPT echoue");
        assert!(!ecrire_comme_le_cockpit(&sans, "fitra-openrouter", "cle", "cle-openrouter-factice"), "sans trousseau, une cle OpenRouter ne se range pas");
        assert_eq!(lire_comme_le_cockpit(&sans, "fitra-chatgpt", "acces"), None);
        assert!(sans.fenetres().iter().any(|f| f.contains("Trousseau introuvable")), "le faux imite la fenetre du defaut 1 : {:?}", sans.fenetres());
        // (tour 8, le vrai macOS) MEME avec le trousseau prepare, le cockpit d'aujourd'hui (sans chemin) echoue : la maison n'a pas de
        // trousseau par defaut, et n'en aura jamais (ce sont des preferences du vrai compte). Seul le cockpit CORRIGE (le chemin) marche.
        let avec = Cadre::new();
        let e = preparer(&avec.d, &avec.s(), &avec.env);
        assert!(e.pret, "{e:?}");
        assert!(!ecrire_comme_le_cockpit(&avec, "fitra-chatgpt", "acces", "jeton-chatgpt-factice"), "sans chemin : echoue, meme trousseau pret");
        assert!(avec.fenetres().iter().any(|f| f.contains("Trousseau introuvable")), "et ouvrirait une fenetre : {:?}", avec.fenetres());
        let avec = Cadre::new();
        assert!(preparer(&avec.d, &avec.s(), &avec.env).pret);
        assert!(ecrire_avec_le_chemin(&avec, "fitra-chatgpt", "acces", "jeton-chatgpt-factice"), "une cle ChatGPT se range, par le chemin");
        assert!(ecrire_avec_le_chemin(&avec, "fitra-openrouter", "cle", "cle-openrouter-factice"), "une cle OpenRouter se range");
        assert_eq!(lire_avec_le_chemin(&avec, "fitra-chatgpt", "acces").as_deref(), Some("jeton-chatgpt-factice"), "et se relit");
        assert_eq!(lire_avec_le_chemin(&avec, "fitra-openrouter", "cle").as_deref(), Some("cle-openrouter-factice"));
        // et elles vivent dans le trousseau de la MAISON : le trousseau de la personne ne recoit qu'un element, « Fitra »
        assert!(avec.etat_maison().join("items/fitra-chatgpt@acces").exists());
        assert!(!avec.etat_reel().join("items/fitra-chatgpt@acces").exists(), "jamais dans le trousseau de la personne");
        // apres un REDEMARRAGE du Mac (le trousseau de la maison est verrouille), la preparation le deverrouille : elles se relisent encore
        avec.redemarrer();
        assert!(preparer(&avec.d, &avec.s(), &avec.env).pret);
        assert_eq!(lire_avec_le_chemin(&avec, "fitra-chatgpt", "acces").as_deref(), Some("jeton-chatgpt-factice"));
        assert_eq!(lire_avec_le_chemin(&avec, "fitra-openrouter", "cle").as_deref(), Some("cle-openrouter-factice"), "par le chemin (le cockpit corrige)");
        assert!(avec.fenetres().is_empty(), "aucune fenetre avec le trousseau : {:?}", avec.fenetres());
    }

    #[test]
    fn un_trousseau_sans_son_element_est_refait_et_le_dit_les_cles_sont_a_redonner() {
        let c = Cadre::new();
        preparer(&c.d, &c.s(), &c.env);
        let ancien = c.mot_de_passe_range().unwrap();
        assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton"));
        fs::remove_file(c.etat_reel().join(format!("items/{SERVICE}@{COMPTE}"))).unwrap(); // la personne a supprime l'element « Fitra »
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret && e.cree && e.detail.contains("redonner"), "{e:?}");
        assert_ne!(c.mot_de_passe_range().unwrap(), ancien, "un nouveau mot de passe");
        assert_eq!(lire_avec_le_chemin(&c, "fitra-chatgpt", "acces"), None, "les anciennes cles sont perdues : a redonner");
        assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton2"), "mais le trousseau refait marche");
    }

    #[test]
    fn si_l_element_reste_et_le_trousseau_a_disparu_il_est_recree_avec_le_meme_mot_de_passe() {
        let c = Cadre::new();
        preparer(&c.d, &c.s(), &c.env);
        let mdp = c.mot_de_passe_range().unwrap();
        fs::remove_file(c.d.maison().join(FICHIER)).unwrap();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret && e.cree, "{e:?}");
        assert_eq!(c.mot_de_passe_range().unwrap(), mdp, "le mot de passe du vrai trousseau est reutilise, pas tire a nouveau");
        assert_eq!(c.ordre().join("\n").matches("-i add-generic-password").count(), 1, "l'element n'est pas range une seconde fois");
    }

    #[test]
    fn un_echec_a_chaque_etape_dit_que_le_trousseau_n_est_pas_pret_sans_dire_le_mot_de_passe() {
        for (reel, verbe, etape) in [
            (false, "create-keychain", "create-keychain"),
            (false, "set-keychain-settings", "set-keychain-settings"),
            (false, "unlock-keychain", "unlock-keychain"),
            (true, "add-generic-password", "element"),
        ] {
            let c = Cadre::new();
            c.echec(reel, verbe);
            let e = preparer(&c.d, &c.s(), &c.env);
            assert!(!e.pret, "{verbe} : {e:?}");
            assert!(e.detail.starts_with("le trousseau n'est pas prêt") && e.detail.contains(etape), "{verbe} : {e:?}");
            if let Some(mdp) = c.mot_de_passe_range() {
                assert!(!e.detail.contains(&mdp), "{verbe} : le mot de passe n'est pas dans le message");
            }
            // le faux REPETE ses arguments dans un echec injecte (donc le mot de passe) : aucune suite de 32 chiffres hexadecimaux ne doit
            // arriver a l'ecran, meme celle d'un mot de passe qu'on n'a jamais pu ranger
            let mut suite = 0;
            for ch in e.detail.chars() {
                suite = if ch.is_ascii_hexdigit() { suite + 1 } else { 0 };
                assert!(suite < 32, "{verbe} : un mot de passe est passe dans le message : {}", e.detail);
            }
        }
        // une erreur de LECTURE de l'element (autre que « absent ») ne doit jamais faire ecraser un mot de passe qui existe
        let c = Cadre::new();
        preparer(&c.d, &c.s(), &c.env);
        let mdp = c.mot_de_passe_range().unwrap();
        c.echec(true, "find-generic-password");
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(!e.pret && e.detail.contains("element"), "{e:?}");
        assert_eq!(c.mot_de_passe_range().unwrap(), mdp, "le mot de passe n'a pas ete ecrase");
        assert_eq!(c.ordre().join("\n").matches("-i add-generic-password").count(), 1);
        // si l'element ne peut pas etre range, le trousseau n'est pas cree (sinon son mot de passe serait perdu)
        let c = Cadre::new();
        c.echec(true, "add-generic-password");
        preparer(&c.d, &c.s(), &c.env);
        assert!(!c.d.maison().join(FICHIER).exists(), "pas d'element, pas de trousseau");
        assert!(!c.ordre().join("\n").contains("create-keychain"));
        // (revue de la relecture) le deverrouillage qui ECHOUE au 2e demarrage, apres un redemarrage du Mac : le seul cas ou il a quelque chose a
        // ouvrir (un trousseau neuf est deja ouvert). « pas prêt », AUCUNE fenetre, et plus aucune commande sur le trousseau apres lui
        let c = Cadre::new();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        c.redemarrer();
        c.echec(false, "unlock-keychain");
        let avant = c.ordre().len();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(!e.pret && e.detail.contains("unlock-keychain"), "{e:?}");
        assert!(c.fenetres().is_empty(), "aucune fenetre : {:?}", c.fenetres());
        let apres: Vec<String> = c.ordre()[avant..].to_vec();
        let i = apres.iter().position(|l| l.contains("unlock-keychain")).expect("le deverrouillage a ete tente");
        assert!(apres[i + 1..].iter().all(|l| !l.starts_with("[maison]")), "rien sur le trousseau apres un deverrouillage rate : {apres:?}");
    }

    #[test]
    fn la_reussite_se_juge_sur_l_effet_relu_jamais_sur_le_texte_de_security_i() {
        // FAUX SUCCES : la commande ne fait rien et ne dit rien -> l'effet manque -> « pas prêt » (avant : « prêt », a tort)
        for (reel, verbe, etape) in [(true, "add-generic-password", "element"), (false, "create-keychain", "create-keychain")] {
            let c = Cadre::new();
            c.silencieux(reel, verbe);
            let e = preparer(&c.d, &c.s(), &c.env);
            assert!(!e.pret && e.detail.contains(etape), "{verbe} silencieux : {e:?}");
            if verbe == "add-generic-password" {
                assert!(!c.d.maison().join(FICHIER).exists() && !c.ordre().join("\n").contains("create-keychain"), "l'element non range : pas de trousseau cree");
            }
            if verbe == "create-keychain" {
                assert!(!c.d.maison().join(FICHIER).exists(), "le trousseau n'a pas ete cree");
                assert!(!c.ordre().join("\n").contains("unlock-keychain"), "rien n'est demande a un trousseau qui n'existe pas");
            }
            assert!(c.fenetres().is_empty(), "{verbe} silencieux : aucune fenetre : {:?}", c.fenetres());
        }
        // (revue de la relecture) le deverrouillage SILENCIEUX : au 1er demarrage, le trousseau neuf est deja ouvert -> « prêt » (juste) ;
        // au 2e demarrage, apres un redemarrage du Mac, il reste verrouille -> la sonde le voit -> « pas prêt ». LIMITE dite : seul un
        // `security` qui MENT (« reussi » sans rien faire) en arrive la, et la sonde, seul moyen de le voir, ouvre alors UNE fenetre (le faux la
        // note) ; rien d'autre ne touche le trousseau ensuite (ni reglages)
        let c = Cadre::new();
        c.silencieux(false, "unlock-keychain");
        assert!(preparer(&c.d, &c.s(), &c.env).pret, "1er demarrage : un trousseau neuf est ouvert");
        c.redemarrer();
        let avant = c.ordre().len();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(!e.pret && e.detail.contains("unlock-keychain"), "unlock-keychain silencieux au 2e demarrage : {e:?}");
        let apres: Vec<String> = c.ordre()[avant..].to_vec();
        assert!(!apres.iter().any(|l| l.contains("set-keychain-settings") || l.contains("default-keychain") || l.contains("list-keychains")), "rien apres la sonde : {apres:?}");
        assert_eq!(c.fenetres().len(), 1, "une seule fenetre, celle de la sonde : {:?}", c.fenetres());
        assert!(c.fenetres()[0].contains("find-generic-password") && c.fenetres()[0].contains("fitra-maison"), "{:?}", c.fenetres());
        // FAUX ECHEC : la commande a marche mais ecrit « returned 1 » -> l'effet est la -> « prêt » (avant : « pas prêt », a tort)
        for (reel, verbe) in [(true, "add-generic-password"), (false, "create-keychain")] {
            let c = Cadre::new();
            c.bavard(reel, verbe);
            let e = preparer(&c.d, &c.s(), &c.env);
            assert!(e.pret, "{verbe} bavard (« returned 1 » mais fait) : {e:?}");
            assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton"), "{verbe} bavard : le trousseau marche vraiment");
        }
        // ... sauf le DEVERROUILLAGE : son effet ne se relit pas sans risquer une fenetre, donc un echec ANNONCE est cru : « pas prêt »
        // (le sens sur), aucune fenetre, rien apres lui
        for redemarre in [false, true] {
            let c = Cadre::new();
            if redemarre {
                assert!(preparer(&c.d, &c.s(), &c.env).pret);
                c.redemarrer();
            }
            c.bavard(false, "unlock-keychain");
            let avant = c.ordre().len();
            let e = preparer(&c.d, &c.s(), &c.env);
            assert!(!e.pret && e.detail.contains("unlock-keychain"), "unlock-keychain bavard (redemarre : {redemarre}) : {e:?}");
            assert!(c.fenetres().is_empty(), "{:?}", c.fenetres());
            assert!(!c.ordre()[avant..].iter().any(|l| l.contains("set-keychain-settings")), "{:?}", c.ordre());
        }
    }

    #[test]
    fn un_avertissement_sur_la_sortie_d_erreur_ne_se_colle_pas_au_mot_de_passe() {
        let c = Cadre::new();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        let mdp = c.mot_de_passe_range().unwrap();
        c.avertissement();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret && !e.cree, "la lecture reussie d'un mot de passe qui avertit sur stderr marche : {e:?}");
        assert_eq!(c.mot_de_passe_range().unwrap(), mdp, "le mot de passe n'a pas ete change");
        // ce qui est lu pour deverrouiller est EXACTEMENT le mot de passe : sinon create/unlock auraient echoue avec « avertissement collé »
        assert_eq!(lire_element(&c.s()).unwrap().as_deref(), Some(mdp.as_str()));
        // une valeur qui n'a pas la forme d'un mot de passe n'est jamais prise pour tel
        assert!(mot_de_passe_valide(&mdp) && !mot_de_passe_valide("deux mots") && !mot_de_passe_valide("a\nb") && !mot_de_passe_valide(""));
        assert!(!mot_de_passe_valide(&"x".repeat(300)) && !mot_de_passe_valide("a\u{7}b") && mot_de_passe_valide(&"x".repeat(256)));
        // un element dont la valeur n'a pas la forme d'un mot de passe (un avertissement qui se serait colle, un autre contenu) : refuse, jamais utilise
        fs::write(c.etat_reel().join(format!("items/{SERVICE}@{COMPTE}")), "deux mots").unwrap();
        assert!(lire_element(&c.s()).is_err(), "une valeur qui n'a pas la forme d'un mot de passe est refusee");
        let e2 = preparer(&c.d, &c.s(), &c.env);
        assert!(!e2.pret && e2.detail.contains("element"), "{e2:?}");
    }

    #[test]
    fn le_dossier_du_trousseau_est_prive_et_les_mots_de_la_commande_sont_cites_et_echappes() {
        use std::os::unix::fs::PermissionsExt;
        let c = Cadre::new();
        preparer(&c.d, &c.s(), &c.env);
        let mode = fs::metadata(c.d.maison().join("Library/Keychains")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "le dossier du trousseau n'est lisible que par la personne");
        // les mots lus par `security -i` : entre guillemets, \ et " echappes (un chemin ou une valeur ne referme jamais la citation)
        assert_eq!(mot("simple"), "\"simple\"");
        assert_eq!(mot("a\"b"), "\"a\\\"b\"");
        assert_eq!(mot("a\\b"), "\"a\\\\b\"");
        assert_eq!(mot("Application Support"), "\"Application Support\"");
    }

    #[test]
    fn retirer_l_element_le_supprime_une_fois_dit_s_il_n_y_etait_pas_et_signale_un_echec() {
        let c = Cadre::new();
        preparer(&c.d, &c.s(), &c.env);
        assert_eq!(retirer_element(&c.s()), Ok(true));
        assert!(c.mot_de_passe_range().is_none());
        assert_eq!(retirer_element(&c.s()), Ok(false), "deja absent");
        preparer(&c.d, &c.s(), &c.env);
        c.echec(true, "delete-generic-password");
        assert!(retirer_element(&c.s()).is_err(), "un echec est rendu, pas avale");
    }

    #[test]
    fn defaut_2_apres_un_redemarrage_le_trousseau_est_deverrouille_d_abord_et_aucune_fenetre_ne_s_ouvre() {
        // l'essai reel sur un second compte (etape f) : apres le verrouillage, la relance appelait set-keychain-settings sur le trousseau VERROUILLE ;
        // macOS ouvrait « security veut utiliser le trousseau « session » » (son mot de passe est aleatoire), puis le delai depassait
        let c = Cadre::new();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton-chatgpt-factice"));
        c.redemarrer();
        let avant = c.ordre().len();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret && !e.cree, "la relance apres un redemarrage est prete : {e:?}");
        assert!(c.fenetres().is_empty(), "aucune fenetre : {:?}", c.fenetres());
        // la PREMIERE commande sur le trousseau de la maison est le deverrouillage
        let apres: Vec<String> = c.ordre()[avant..].to_vec();
        let premiere = apres.iter().find(|l| l.starts_with("[maison]")).cloned().unwrap_or_default();
        assert_eq!(premiere, "[maison] -i unlock-keychain", "deverrouiller d'abord : {apres:?}");
        assert_eq!(lire_avec_le_chemin(&c, "fitra-chatgpt", "acces").as_deref(), Some("jeton-chatgpt-factice"), "la cle se relit");
    }

    #[test]
    fn gardien_chaque_appel_a_security_porte_le_chemin_du_trousseau_de_la_maison_sur_tout_le_parcours() {
        // TOUT le parcours : preparation (1er demarrage), cles (comme le cockpit corrige), redemarrage du Mac et relance, desinstallation
        let c = Cadre::new();
        fs::write(c.d.marqueur(), crate::espace::CONTENU_MARQUEUR).unwrap();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton-chatgpt-factice"));
        assert!(ecrire_avec_le_chemin(&c, "fitra-openrouter", "cle", "cle-openrouter-factice"));
        assert_eq!(lire_avec_le_chemin(&c, "fitra-chatgpt", "acces").as_deref(), Some("jeton-chatgpt-factice"));
        c.redemarrer();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        assert_eq!(lire_avec_le_chemin(&c, "fitra-openrouter", "cle").as_deref(), Some("cle-openrouter-factice"));
        let r = crate::desinstaller::desinstaller_avec(&c.d.support, &c.home.join("agents"), &c.home, &crate::desinstaller::Mode::Garder, Some(&c.s())).unwrap();
        assert!(r.element_retire, "{r:?}");
        let commandes = c.commandes();
        eprintln!("--- les appels a security du parcours (monde, verbe, -s, service, compte, chemins) :\n{}", commandes.replace(&c.home.display().to_string(), "~"));
        let fautes = violations(&commandes, &c.chemin());
        assert!(fautes.is_empty(), "des appels a security sans le chemin du trousseau de la maison :\n{}\n--- tout :\n{commandes}", fautes.join("\n"));
        assert!(c.fenetres().is_empty(), "aucune fenetre sur tout le parcours : {:?}", c.fenetres());
        // le gardien a VU tout le parcours (sinon il ne prouverait rien)
        for (monde, verbe) in [("reel", "find-generic-password"), ("reel", "add-generic-password"), ("reel", "delete-generic-password"), ("maison", "create-keychain"), ("maison", "unlock-keychain"), ("maison", "find-generic-password"), ("maison", "set-keychain-settings"), ("maison", "add-generic-password")] {
            assert!(commandes.lines().any(|l| l.starts_with(&format!("{monde}\t{verbe}\t"))), "{monde} {verbe} absent du parcours :\n{commandes}");
        }
        assert_eq!(commandes.lines().filter(|l| l.starts_with("maison\tunlock-keychain\t")).count(), 2, "deux demarrages, deux deverrouillages");
        // TEMOINS : le gardien voit une commande sans chemin (le cockpit d'aujourd'hui), une sonde sans chemin, un trousseau de la maison
        // vise chez la personne, un autre trousseau, un nom « login »
        let k = c.chemin();
        for faute in [
            "maison\tadd-generic-password\t\tfitra-chatgpt\tacces".to_string(),
            format!("maison\tfind-generic-password\t\t{SONDE}\t"),
            "maison\tset-keychain-settings\t\t\t".to_string(),
            format!("reel\tcreate-keychain\t\t\t\t{k}"),
            format!("reel\tfind-generic-password\t\tfitra-chatgpt\tacces"),
            format!("maison\tunlock-keychain\t\t\t\t{}/Library/Keychains/autre.keychain-db", c.home.display()),
            format!("maison\tdefault-keychain\t-s\t\t\t{}", c.d.maison().join(ANCIEN_FICHIER).display()),
            // (tour 8) ni defaut ni liste pour la maison, meme pour relire, meme avec son propre chemin
            "maison\tdefault-keychain\t\t\t".to_string(),
            "maison\tlist-keychains\t\t\t".to_string(),
            format!("maison\tdefault-keychain\t-s\t\t\t{k}"),
            format!("maison\tlist-keychains\t-s\t\t\t{k}"),
        ] {
            assert!(!violations(&faute, &k).is_empty(), "le gardien laisse passer : {faute}");
        }
        assert!(!commandes.contains("default-keychain") && !commandes.contains("list-keychains"), "ni defaut ni liste sur tout le parcours");
    }

    #[test]
    fn la_reussite_annoncee_par_security_veut_un_code_nul_et_aucun_returned_non_nul() {
        let s = |code: i32, sortie: &str, erreur: &str| Sortie { code, sortie: sortie.to_string(), erreur: erreur.to_string() };
        assert!(reussi(&s(0, "", "")), "rien a dire, code 0 : reussi");
        assert!(!reussi(&s(154, "", "")), "un code non nul sans texte (mesure : 154) : echec");
        assert!(!reussi(&s(0, "unlock-keychain: returned -25293\n", "")), "« returned » non nul, meme avec un code 0 : echec");
        assert!(!reussi(&s(0, "", "add-generic-password: returned -60006\n")), "sur la sortie d'erreur aussi");
        assert!(reussi(&s(0, "x: returned 0\n", "")), "« returned 0 » n'est pas un echec");
    }

    #[test]
    fn si_le_trousseau_de_la_maison_manque_le_logiciel_refuse_avant_tout_appel_a_security() {
        // il disparait juste apres une commande (quelqu'un l'a efface) : refus, rien d'autre n'est demande a macOS sur lui
        for verbe in ["unlock-keychain", "find-generic-password", "set-keychain-settings"] {
            let c = Cadre::new();
            assert!(preparer(&c.d, &c.s(), &c.env).pret);
            c.redemarrer();
            c.disparait(verbe);
            let avant = c.commandes().lines().count();
            let e = preparer(&c.d, &c.s(), &c.env);
            assert!(!e.pret && e.detail.contains("manque") && e.detail.contains("rien n'est demandé"), "{verbe} : {e:?}");
            let apres: Vec<String> = c.commandes().lines().skip(avant).map(String::from).collect();
            let i = apres.iter().position(|l| l.starts_with(&format!("maison\t{verbe}\t"))).unwrap_or_else(|| panic!("{verbe} absent : {apres:?}"));
            let suite: Vec<&String> = apres[i + 1..].iter().collect();
            assert!(suite.is_empty(), "{verbe} : plus rien sur le trousseau apres sa disparition : {suite:?}");
            assert!(c.fenetres().is_empty(), "{verbe} : {:?}", c.fenetres());
        }
        // il disparait juste apres sa creation : refus avant le deverrouillage
        let c = Cadre::new();
        c.disparait("create-keychain");
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(!e.pret, "{e:?}");
        assert!(!c.commandes().contains("unlock-keychain"), "{}", c.commandes());
        assert!(c.fenetres().is_empty(), "{:?}", c.fenetres());
        // a sa place, un lien PENDANT (ou un dossier) : il « existe » sans etre un trousseau -> refus avant TOUT appel sur la maison
        for dossier in [false, true] {
            let c = Cadre::new();
            assert!(preparer(&c.d, &c.s(), &c.env).pret);
            let k = c.d.maison().join(FICHIER);
            fs::remove_file(&k).unwrap();
            if dossier {
                fs::create_dir_all(&k).unwrap();
            } else {
                std::os::unix::fs::symlink(c.racine.path().join("nulle-part.keychain-db"), &k).unwrap();
            }
            let avant = c.commandes().lines().count();
            let e = preparer(&c.d, &c.s(), &c.env);
            assert!(!e.pret && e.detail.contains("manque"), "{e:?}");
            let apres: Vec<String> = c.commandes().lines().skip(avant).map(String::from).collect();
            assert!(apres.iter().all(|l| l.starts_with("reel\tfind-generic-password\t\tFitra\t")), "seule la lecture de l'element « Fitra » : {apres:?}");
            assert!(c.fenetres().is_empty(), "{:?}", c.fenetres());
        }
        // TEMOIN de la garde : le meme deverrouillage, lance sans elle sur le fichier absent, ouvre bien la fenetre « Trousseau introuvable »
        let c = Cadre::new();
        assert!(deverrouiller(&c.s(), &Monde::Maison(&c.env), &c.chemin(), "x").is_err());
        assert!(c.fenetres().iter().any(|f| f.contains("Trousseau introuvable")), "{:?}", c.fenetres());
        assert!(present(&c.d.maison().join(FICHIER), "unlock-keychain").is_err());
    }

    #[test]
    fn le_trousseau_s_appelle_fitra_maison_jamais_login_ni_session_et_l_ancien_est_renomme() {
        assert!(FICHIER.ends_with("/fitra-maison.keychain-db"), "{FICHIER}");
        let c = Cadre::new();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        let noms: Vec<String> = fs::read_dir(c.d.maison().join("Library/Keychains")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(noms, vec!["fitra-maison.keychain-db".to_string()], "un seul trousseau cree, ce nom-la");
        // aucun chemin de trousseau d'une commande (creation comprise) ne porte « login » ni « session »
        let maison = c.d.maison().to_string_lossy().to_string();
        for l in c.commandes().lines() {
            for p in l.split('\t').skip(5).filter(|p| p.starts_with(&maison)) {
                let rel = p[maison.len()..].to_lowercase();
                assert!(!rel.contains("login") && !rel.contains("session"), "{l}");
            }
        }
        assert!(c.commandes().lines().any(|l| l.starts_with("maison\tcreate-keychain\t") && l.ends_with("/fitra-maison.keychain-db")), "{}", c.commandes());
        // MIGRATION : une maison des essais d'avant (login.keychain-db, son element « Fitra ») -> le MEME fichier renomme, rien de recree
        let c = Cadre::new();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        assert!(ecrire_avec_le_chemin(&c, "fitra-chatgpt", "acces", "jeton-ancien"));
        let (nouveau, ancien) = (c.d.maison().join(FICHIER), c.d.maison().join(ANCIEN_FICHIER));
        fs::rename(&nouveau, &ancien).unwrap(); // l'etat laisse par un essai d'avant
        let contenu = fs::read(&ancien).unwrap();
        c.redemarrer();
        let avant = c.ordre().len();
        let e = preparer(&c.d, &c.s(), &c.env);
        assert!(e.pret && !e.cree && e.detail.contains("fitra-maison"), "{e:?}");
        assert!(nouveau.exists() && !ancien.exists(), "renomme");
        assert_eq!(fs::read(&nouveau).unwrap(), contenu, "le meme fichier : memes cles, meme mot de passe");
        assert!(!c.ordre()[avant..].iter().any(|l| l.contains("create-keychain") || l.contains("add-generic-password")), "rien de recree : {:?}", c.ordre());
        assert_eq!(lire_avec_le_chemin(&c, "fitra-chatgpt", "acces").as_deref(), Some("jeton-ancien"), "la cle d'avant se relit");
        assert!(c.fenetres().is_empty(), "{:?}", c.fenetres());
        // les deux noms : l'ancien n'est plus jamais vise
        fs::write(&ancien, "un reste").unwrap();
        let avant = c.commandes().lines().count();
        assert!(preparer(&c.d, &c.s(), &c.env).pret);
        assert!(!c.commandes().lines().skip(avant).any(|l| l.contains("login.keychain-db")), "{}", c.commandes());
    }

    #[test]
    fn aucun_test_n_appelle_le_vrai_security() {
        assert_eq!(outil_securite(), None, "dans les tests, il n'y a pas de vrai `security` : on passe un faux");
        // le chemin du vrai n'est ecrit qu'ici, dans `outil_securite`
        let sources = [
            ("acceptation.rs", include_str!("acceptation.rs")),
            ("cockpit.rs", include_str!("cockpit.rs")),
            ("demarrage.rs", include_str!("demarrage.rs")),
            ("desinstaller.rs", include_str!("desinstaller.rs")),
            ("espace.rs", include_str!("espace.rs")),
            ("extraire.rs", include_str!("extraire.rs")),
            ("installation.rs", include_str!("installation.rs")),
            ("lib.rs", include_str!("lib.rs")),
            ("maj.rs", include_str!("maj.rs")),
            ("processus.rs", include_str!("processus.rs")),
            ("sondes.rs", include_str!("sondes.rs")),
            ("sources.rs", include_str!("sources.rs")),
            ("telecharger.rs", include_str!("telecharger.rs")),
        ];
        let vrai = concat!("/usr/bin/", "security");
        for (nom, texte) in sources {
            let n = texte.lines().filter(|l| l.contains(vrai) && !l.trim_start().starts_with("//")).count();
            assert_eq!(n, 0, "{nom} nomme le vrai `security` : seul trousseau.rs le fait");
        }
    }
}
