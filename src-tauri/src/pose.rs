//! La POSE d'une mise a jour deja verifiee (maj.rs) : verifier l'appli neuve sortie du DMG, choisir le moment (`calme`), echanger
//! les deux paquets de facon atomique, relancer, et revenir en arriere si la neuve ne demarre pas.
//!
//! Gardes (chacune a son temoin dans les tests, et un mutant dans scripts/mutations.sh) :
//!  1. l'appli neuve : `codesign --verify --strict --deep`, equipe = H93UUK3RTP ET = celle de l'appli en cours, `spctl` =
//!     « Notarized Developer ID », meme identifiant, version = celle annoncee par latest.json ;
//!  2. l'emplacement : un vrai paquet .app, pas de translocation, pas un volume en lecture seule (le DMG), un dossier ou l'on peut
//!     ecrire, notre identifiant ; sinon la personne met a jour a la main ;
//!  3. le moment : aucune installation, aucun travail, aucune reponse du cockpit, aucun agent ni rêve (`calme`) ;
//!  4. l'echange : `renamex_np(RENAME_SWAP)` (jamais d'instant sans Fitra.app) ; l'ancienne est gardee jusqu'a la confirmation ;
//!  5. le retour : sans confirmation de la neuve dans le delai, on rechange, on relance l'ancienne, la version est ecartee ;
//!  6. on ne retire qu'un paquet a nous : dans le dossier attendu, au nom attendu, jamais un lien.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const EQUIPE: &str = "H93UUK3RTP";
pub const IDENTIFIANT: &str = "life.fitra.logiciel";
pub const PREFIXE_NEUVE: &str = ".Fitra-maj-";
pub const PREFIXE_ANCIENNE: &str = ".Fitra-ancienne-";
pub const PREFIXE_REFUSEE: &str = ".Fitra-refusee-";
/// Le nom de l'appli dans le DMG (scripts/fabriquer-dmg.sh).
pub const APP_DU_DMG: &str = "Fitra.app";

// ---------- les outils du systeme (injectables : les tests rejouent leurs vraies sorties)

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sortie {
    pub code: i32,
    pub sortie: String,
    pub erreurs: String,
}
pub trait Outils {
    fn lancer(&self, programme: &str, args: &[&str]) -> Sortie;
}
/// Les vrais outils : chemins absolus, entree fermee.
pub struct OutilsSysteme;
impl Outils for OutilsSysteme {
    fn lancer(&self, programme: &str, args: &[&str]) -> Sortie {
        match std::process::Command::new(programme).args(args).stdin(std::process::Stdio::null()).output() {
            Ok(o) => Sortie { code: o.status.code().unwrap_or(-1), sortie: String::from_utf8_lossy(&o.stdout).into(), erreurs: String::from_utf8_lossy(&o.stderr).into() },
            Err(e) => Sortie { code: -1, sortie: String::new(), erreurs: format!("{programme} : {e}") },
        }
    }
}
pub const CODESIGN: &str = "/usr/bin/codesign";
pub const SPCTL: &str = "/usr/sbin/spctl";
pub const PLUTIL: &str = "/usr/bin/plutil";
pub const HDIUTIL: &str = "/usr/bin/hdiutil";
pub const DITTO: &str = "/usr/bin/ditto";

fn s(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// L'equipe (TeamIdentifier) d'un paquet signe ; `None` : pas signe, ad hoc (« not set »), ou illisible.
pub fn equipe_de(o: &dyn Outils, app: &Path) -> Option<String> {
    let r = o.lancer(CODESIGN, &["-dvv", &s(app)]);
    if r.code != 0 {
        return None;
    }
    // codesign ecrit sur stderr ; une ligne exacte « TeamIdentifier=… », dix caracteres majuscules ou chiffres (« not set » : aucune)
    let texte = format!("{}\n{}", r.erreurs, r.sortie);
    let lignes: Vec<&str> = texte.lines().filter_map(|l| l.strip_prefix("TeamIdentifier=")).collect();
    // une seule ligne, sinon illisible : un identifiant de signature peut contenir un saut de ligne et INJECTER une ligne (Dounia, I1)
    (lignes.len() == 1).then(|| lignes[0])
        .map(str::trim)
        .filter(|e| e.len() == 10 && e.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
        .map(String::from)
}

/// Une cle de l'Info.plist d'un paquet (par plutil), ou `None`.
/// L'exigence de signature (langage des « code requirements » d'Apple) : un certificat Developer ID Application d'Apple, de cette
/// equipe, et ce code-signing identifier. `None` si l'equipe ou l'identifiant contiennent de quoi casser l'exigence.
pub fn exigence(equipe: &str, identifiant: &str) -> Option<String> {
    let equipe_ok = equipe.len() == 10 && equipe.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let id_ok = !identifiant.is_empty() && identifiant.len() <= 255 && identifiant.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-!".contains(&b));
    (equipe_ok && id_ok).then(|| {
        format!("anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{equipe}\" and identifier \"{identifiant}\"")
    })
}

/// Le paquet satisfait-il l'exigence ? `codesign --verify [--strict --deep] -R=<exigence>` : une preuve cryptographique, pas une
/// lecture de texte.
pub fn satisfait(o: &dyn Outils, app: &Path, equipe: &str, identifiant: &str, profond: bool) -> bool {
    let Some(e) = exigence(equipe, identifiant) else { return false };
    let r = format!("-R={e}");
    let chemin = s(app);
    let mut args = vec!["--verify"];
    if profond {
        args.extend(["--strict", "--deep"]);
    }
    args.extend([r.as_str(), chemin.as_str()]);
    o.lancer(CODESIGN, &args).code == 0
}

pub fn info_de(o: &dyn Outils, app: &Path, cle: &str) -> Option<String> {
    let plist = app.join("Contents/Info.plist");
    let r = o.lancer(PLUTIL, &["-extract", cle, "raw", "-o", "-", &s(&plist)]);
    let v = r.sortie.trim();
    (r.code == 0 && !v.is_empty()).then(|| v.to_string())
}

// ---------- garde 1 : l'appli neuve

#[derive(Clone, Copy, Debug)]
pub struct GardesApp {
    pub signature: bool,
    pub equipe: bool,
    pub notarisee: bool,
    pub identifiant: bool,
    pub version: bool,
}
impl Default for GardesApp {
    fn default() -> Self {
        GardesApp { signature: true, equipe: true, notarisee: true, identifiant: true, version: true }
    }
}

#[derive(Debug, PartialEq)]
pub enum RefusApp {
    SignatureInvalide(String),
    /// La signature ne satisfait pas l'EXIGENCE cryptographique (codesign -R) : Developer ID d'Apple, equipe et identifiant attendus.
    /// `equipe_lue` n'est qu'une indication (le texte de codesign -dvv), jamais une preuve.
    SignataireRefuse { exigence: String, equipe_lue: Option<String> },
    EquipeDifferente { attendue: String, trouvee: Option<String> },
    EquipeEnCoursDifferente { attendue: String, en_cours: Option<String> },
    NonNotarisee(String),
    IdentifiantDifferent { attendu: String, trouve: Option<String> },
    VersionDifferente { annoncee: String, trouvee: Option<String> },
}
impl std::fmt::Display for RefusApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

pub struct Attendu<'a> {
    pub equipe: &'a str,
    /// L'equipe de l'appli EN COURS (lue sur son paquet) : elle doit etre la meme. `None` (ad hoc, developpement) : tout est refuse.
    pub equipe_en_cours: Option<&'a str>,
    pub identifiant: &'a str,
    pub version: &'a str,
}

pub fn verifier_app(o: &dyn Outils, app: &Path, a: &Attendu, g: GardesApp) -> Result<(), RefusApp> {
    let chemin = s(app);
    if g.signature {
        let r = o.lancer(CODESIGN, &["--verify", "--strict", "--deep", &chemin]);
        if r.code != 0 {
            return Err(RefusApp::SignatureInvalide(r.erreurs.trim().chars().take(300).collect()));
        }
    }
    if g.equipe {
        if a.equipe_en_cours != Some(a.equipe) {
            return Err(RefusApp::EquipeEnCoursDifferente { attendue: a.equipe.into(), en_cours: a.equipe_en_cours.map(String::from) });
        }
        // la preuve cryptographique (exigence de signature), jamais le texte de codesign -dvv (une ligne peut y etre injectee)
        if !satisfait(o, app, a.equipe, a.identifiant, true) {
            return Err(RefusApp::SignataireRefuse { exigence: exigence(a.equipe, a.identifiant).unwrap_or_default(), equipe_lue: equipe_de(o, app) });
        }
    }
    if g.notarisee {
        let r = o.lancer(SPCTL, &["--assess", "--type", "execute", "-vv", &chemin]);
        let texte = format!("{}\n{}", r.erreurs, r.sortie);
        if r.code != 0 || !texte.lines().any(|l| l.trim() == "source=Notarized Developer ID") {
            return Err(RefusApp::NonNotarisee(texte.trim().chars().take(300).collect()));
        }
    }
    if g.identifiant {
        let trouve = info_de(o, app, "CFBundleIdentifier");
        if trouve.as_deref() != Some(a.identifiant) {
            return Err(RefusApp::IdentifiantDifferent { attendu: a.identifiant.into(), trouve });
        }
    }
    if g.version {
        let trouvee = info_de(o, app, "CFBundleShortVersionString");
        if trouvee.as_deref() != Some(a.version) {
            return Err(RefusApp::VersionDifferente { annoncee: a.version.into(), trouvee });
        }
    }
    Ok(())
}

/// Sort l'appli du DMG (deja verifie par maj.rs : somme et minisign) et la verifie : montage en LECTURE SEULE dans `montage` (un dossier
/// a nous), copie par `ditto` vers `neuve` (a cote de l'appli en cours : meme volume), demontage dans tous les cas, puis
/// `verifier_app` sur la COPIE (c'est elle qui tournera). Tout echec : la copie est retiree, rien n'est pose.
pub fn preparer(o: &dyn Outils, dmg: &Path, montage: &Path, neuve: &Path, a: &Attendu, g: GardesApp) -> Result<(), String> {
    let dossier = neuve.parent().ok_or("chemin de la copie sans dossier")?;
    if std::fs::symlink_metadata(neuve).is_ok() {
        retirer_paquet(neuve, dossier, PREFIXE_NEUVE, None)?; // le reste d'un essai precedent
    }
    std::fs::create_dir_all(montage).map_err(|e| format!("{} : {e}", montage.display()))?;
    let r = o.lancer(HDIUTIL, &["attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", &s(montage), &s(dmg)]);
    if r.code != 0 {
        let _ = std::fs::remove_dir(montage);
        return Err(format!("le DMG ne se monte pas : {}", r.erreurs.trim()));
    }
    let source = montage.join(APP_DU_DMG);
    let copie = match std::fs::symlink_metadata(&source) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => o.lancer(DITTO, &[&s(&source), &s(neuve)]),
        _ => Sortie { code: 1, sortie: String::new(), erreurs: format!("{APP_DU_DMG} absente du DMG (ou un lien)") },
    };
    if o.lancer(HDIUTIL, &["detach", &s(montage)]).code != 0 {
        o.lancer(HDIUTIL, &["detach", "-force", &s(montage)]);
    }
    let _ = std::fs::remove_dir(montage);
    let retirer = || {
        if std::fs::symlink_metadata(neuve).is_ok() {
            let _ = retirer_paquet(neuve, dossier, PREFIXE_NEUVE, None);
        }
    };
    if copie.code != 0 {
        retirer();
        return Err(format!("copie impossible : {}", copie.erreurs.trim()));
    }
    verifier_app(o, neuve, a, g).map_err(|e| {
        retirer();
        e.to_string()
    })
}

/// Le vrai lanceur de la garde : l'executable est lance DIRECTEMENT (son PID est connu), dans son propre groupe, sans entree ni sortie.
pub struct LanceurSysteme {
    enfants: std::sync::Mutex<Vec<std::process::Child>>,
}
impl LanceurSysteme {
    pub fn nouveau() -> LanceurSysteme {
        LanceurSysteme { enfants: std::sync::Mutex::new(vec![]) }
    }
}
impl Lanceur for LanceurSysteme {
    fn lancer(&self, exe: &Path) -> std::io::Result<u32> {
        use std::os::unix::process::CommandExt;
        let c = std::process::Command::new(exe).process_group(0).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()?;
        let pid = c.id();
        self.enfants.lock().unwrap().push(c);
        Ok(pid)
    }
    fn vivant(&self, pid: u32) -> bool {
        // un enfant a nous : try_wait (un zombie n'est pas vivant) ; un autre processus (l'ancienne appli) : kill 0
        if let Some(c) = self.enfants.lock().unwrap().iter_mut().find(|c| c.id() == pid) {
            return matches!(c.try_wait(), Ok(None));
        }
        let r = unsafe { libc::kill(pid as i32, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    fn arreter(&self, pid: u32) {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        let debut = std::time::Instant::now();
        while self.vivant(pid) && debut.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.vivant(pid) {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
        if let Some(c) = self.enfants.lock().unwrap().iter_mut().find(|c| c.id() == pid) {
            let _ = c.wait();
        }
    }
}

// ---------- garde 2 : l'emplacement

#[derive(Debug, PartialEq)]
pub struct Emplacement {
    pub app: PathBuf,
    pub dossier: PathBuf,
}
#[derive(Debug, PartialEq)]
pub enum RefusEmplacement {
    PasUnPaquet(PathBuf),
    Translocation,
    LectureSeule,
    PasLeDroit(PathBuf),
    PasNotreIdentifiant(Option<String>),
}

pub trait Disque {
    fn ecrivable(&self, p: &Path) -> bool;
    fn lecture_seule(&self, p: &Path) -> bool;
}
pub struct DisqueSysteme;
impl Disque for DisqueSysteme {
    fn ecrivable(&self, p: &Path) -> bool {
        let c = match std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) {
            Ok(c) => c,
            Err(_) => return false,
        };
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }
    fn lecture_seule(&self, p: &Path) -> bool {
        let c = match std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) {
            Ok(c) => c,
            Err(_) => return true,
        };
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return true; // illisible : on ne pose pas
        }
        (st.f_flags & libc::MNT_RDONLY as u32) != 0
    }
}

/// Ou est l'appli en cours, et peut-on la remplacer ? `exe` = l'executable en cours ; `identifiant` lit l'identifiant d'un paquet.
pub fn emplacement_de(exe: &Path, disque: &dyn Disque, identifiant: &dyn Fn(&Path) -> Option<String>) -> Result<Emplacement, RefusEmplacement> {
    let pas_un_paquet = || RefusEmplacement::PasUnPaquet(exe.to_path_buf());
    let macos = exe.parent().ok_or_else(pas_un_paquet)?;
    let contents = macos.parent().ok_or_else(pas_un_paquet)?;
    let app = contents.parent().ok_or_else(pas_un_paquet)?;
    let dossier = app.parent().ok_or_else(pas_un_paquet)?;
    let nom = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if !exe.is_absolute() || nom(macos) != "MacOS" || nom(contents) != "Contents" || !nom(app).ends_with(".app") || nom(app).len() <= 4 {
        return Err(pas_un_paquet());
    }
    // lancee depuis le dossier de telechargement sans etre deplacee : macOS la fait tourner depuis une copie cachee, en lecture seule
    if app.components().any(|c| c.as_os_str() == "AppTranslocation") {
        return Err(RefusEmplacement::Translocation);
    }
    if disque.lecture_seule(app) {
        return Err(RefusEmplacement::LectureSeule);
    }
    for p in [dossier, app] {
        if !disque.ecrivable(p) {
            return Err(RefusEmplacement::PasLeDroit(p.to_path_buf()));
        }
    }
    let id = identifiant(app);
    if id.as_deref() != Some(IDENTIFIANT) {
        return Err(RefusEmplacement::PasNotreIdentifiant(id));
    }
    Ok(Emplacement { app: app.to_path_buf(), dossier: dossier.to_path_buf() })
}

// ---------- garde 3 : le moment

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signaux {
    pub installation_en_cours: bool,
    pub travaux: usize,
    pub cockpit_lance: bool,
    /// `GET /api/jarvis/etat` → `en_cours` ; `None` : la lecture a echoue.
    pub reponse_en_cours: Option<bool>,
    /// Le code de sortie de `travail-en-cours.js` (0 = rien ne travaille, 1 = agents ou taches, 2 = un rêve) ; `None` : script absent.
    pub travail: Option<i32>,
}
#[derive(Debug, PartialEq)]
pub enum Occupation {
    Installation,
    Reponse,
    CockpitMuet,
    Travail(i32),
}
pub fn calme(sg: &Signaux) -> Result<(), Occupation> {
    if sg.installation_en_cours || sg.travaux > 0 {
        return Err(Occupation::Installation);
    }
    if sg.cockpit_lance {
        match sg.reponse_en_cours {
            Some(false) => {}
            Some(true) => return Err(Occupation::Reponse),
            None => return Err(Occupation::CockpitMuet),
        }
    }
    match sg.travail {
        Some(0) | None => Ok(()),
        Some(c) => Err(Occupation::Travail(c)),
    }
}

// ---------- garde 4 et 5 : l'echange, la marque, la garde, le retour

#[derive(Debug, PartialEq, Clone)]
pub struct Noms {
    pub app: PathBuf,
    pub neuve: PathBuf,
    pub ancienne: PathBuf,
}
pub fn noms(app: &Path, version_neuve: &str, version_ancienne: &str) -> Noms {
    let d = app.parent().unwrap_or(Path::new("/")).to_path_buf();
    Noms { app: app.to_path_buf(), neuve: d.join(format!("{PREFIXE_NEUVE}{version_neuve}.app")), ancienne: d.join(format!("{PREFIXE_ANCIENNE}{version_ancienne}.app")) }
}

/// Echange atomique de deux chemins (APFS : `renamex_np(RENAME_SWAP)`) ; repli en trois renommages si le volume ne sait pas.
pub fn echanger(a: &Path, b: &Path) -> std::io::Result<()> {
    let ca = std::ffi::CString::new(a.as_os_str().as_encoded_bytes()).map_err(std::io::Error::other)?;
    let cb = std::ffi::CString::new(b.as_os_str().as_encoded_bytes()).map_err(std::io::Error::other)?;
    if unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_SWAP) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() != Some(libc::ENOTSUP) {
        return Err(e);
    }
    // repli (HFS+, pas d'echange atomique) : trois renommages par un nom temporaire voisin
    if !a.exists() || !b.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "echange : un des deux chemins manque"));
    }
    let tmp = a.with_file_name(format!(".fitra-echange-{}", std::process::id()));
    std::fs::rename(a, &tmp)?;
    if let Err(e) = std::fs::rename(b, a) {
        let _ = std::fs::rename(&tmp, a);
        return Err(e);
    }
    std::fs::rename(&tmp, b)
}

/// Pose : la neuve prend la place de l'appli, l'ancienne est gardee a cote.
pub fn poser(n: &Noms) -> std::io::Result<()> {
    if !n.neuve.is_dir() || !n.app.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "pose : l'appli ou la neuve manque"));
    }
    if std::fs::symlink_metadata(&n.ancienne).is_ok() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("pose : {} existe deja", n.ancienne.display())));
    }
    echanger(&n.neuve, &n.app)?; // d'un coup : Fitra.app est la neuve, le nom de la neuve porte l'ancienne
    std::fs::rename(&n.neuve, &n.ancienne)
}

/// Retour : l'ancienne reprend sa place ; la neuve (refusee) est retiree.
pub fn revenir(n: &Noms, version_neuve: &str) -> std::io::Result<()> {
    echanger(&n.ancienne, &n.app)?; // d'un coup : Fitra.app redevient l'ancienne, le nom de l'ancienne porte la refusee
    let dossier = n.app.parent().unwrap_or(Path::new("/"));
    let refusee = dossier.join(format!("{PREFIXE_REFUSEE}{version_neuve}.app"));
    if std::fs::symlink_metadata(&refusee).is_ok() {
        retirer_paquet(&refusee, dossier, PREFIXE_REFUSEE, None).map_err(std::io::Error::other)?;
    }
    std::fs::rename(&n.ancienne, &refusee)?;
    retirer_paquet(&refusee, dossier, PREFIXE_REFUSEE, None).map_err(std::io::Error::other)
}

/// Retire un paquet QUE NOUS AVONS POSE : dans `dossier`, nom `<prefixe>….app`, un vrai dossier (jamais un lien) ; avec
/// `identifiant`, son Info.plist doit le porter.
pub fn retirer_paquet(chemin: &Path, dossier: &Path, prefixe: &str, identifiant: Option<(&str, &dyn Fn(&Path) -> Option<String>)>) -> Result<(), String> {
    let nom = chemin.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if chemin.parent() != Some(dossier) || chemin.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
        return Err(format!("{} n'est pas dans {}", chemin.display(), dossier.display()));
    }
    if !nom.starts_with(prefixe) || !nom.ends_with(".app") || nom.contains('/') {
        return Err(format!("{nom} : pas un paquet que Fitra a pose"));
    }
    let m = std::fs::symlink_metadata(chemin).map_err(|e| format!("{} : {e}", chemin.display()))?;
    if !m.is_dir() || m.file_type().is_symlink() {
        return Err(format!("{} n'est pas un dossier (un lien n'est jamais suivi)", chemin.display()));
    }
    if let Some((attendu, lire)) = identifiant {
        let id = lire(chemin);
        if id.as_deref() != Some(attendu) {
            return Err(format!("{} porte l'identifiant {id:?}, pas {attendu}", chemin.display()));
        }
    }
    std::fs::remove_dir_all(chemin).map_err(|e| format!("{} : {e}", chemin.display()))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Marque {
    pub version_neuve: String,
    pub version_ancienne: String,
    pub app: PathBuf,
    pub ancienne: PathBuf,
    pub neuve: PathBuf,
    /// « posee » → « confirmee » → « garde_finie » ; ou « revenue »
    pub etat: String,
    #[serde(default)]
    pub raison: Option<String>,
}
impl Marque {
    pub fn noms(&self) -> Noms {
        Noms { app: self.app.clone(), neuve: self.neuve.clone(), ancienne: self.ancienne.clone() }
    }
}
pub fn fichier_marque(dossier_maj: &Path) -> PathBuf {
    dossier_maj.join("pose.json")
}
pub fn lire_marque(f: &Path) -> Option<Marque> {
    serde_json::from_str(&std::fs::read_to_string(f).ok()?).ok()
}
pub fn ecrire_marque(f: &Path, m: &Marque) -> std::io::Result<()> {
    crate::installation::ecrire_atomique(f, &format!("{}\n", serde_json::to_string_pretty(m).unwrap_or_default()))
}

/// La nouvelle appli, a son demarrage : si la marque l'attend (« posee », meme version), elle la passe a « confirmee ».
/// Change l'etat de la marque si elle est dans un des etats `depuis` ET qu'elle attend CETTE version.
pub fn marquer(f: &Path, ma_version: &str, depuis: &[&str], vers: &str, raison: Option<String>) -> Option<Marque> {
    let mut m = lire_marque(f)?;
    if !depuis.contains(&m.etat.as_str()) || m.version_neuve != ma_version {
        return None;
    }
    m.etat = vers.into();
    if raison.is_some() {
        m.raison = raison;
    }
    ecrire_marque(f, &m).ok()?;
    Some(m)
}

/// La nouvelle appli tourne (ou sa mise a niveau a reussi) : « confirmee ».
pub fn confirmer(f: &Path, ma_version: &str) -> Option<Marque> {
    marquer(f, ma_version, &["posee", "mise_a_niveau"], "confirmee", None)
}

/// Une seule instance de l'appli : un verrou flock sur `<dossier>/instance.verrou`, tenu tant que le fichier rendu vit.
pub fn verrou_instance(dossier: &Path) -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    std::fs::create_dir_all(dossier).ok()?;
    let f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(dossier.join("instance.verrou")).ok()?;
    (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(f)
}

/// Au demarrage, sans marque de pose : les restes d'une pose coupee (`.Fitra-maj-*`, `.Fitra-ancienne-*`, `.Fitra-refusee-*`) a cote
/// de l'appli, s'ils portent NOTRE identifiant, sont retires (retirer_paquet et ses gardes). Rend ce qui a ete retire.
pub fn nettoyer_restes(dossier: &Path, identifiant: &dyn Fn(&Path) -> Option<String>) -> Vec<PathBuf> {
    let mut retires = vec![];
    let Ok(entrees) = std::fs::read_dir(dossier) else { return retires };
    for e in entrees.flatten() {
        let nom = e.file_name().to_string_lossy().to_string();
        let Some(prefixe) = [PREFIXE_NEUVE, PREFIXE_ANCIENNE, PREFIXE_REFUSEE].into_iter().find(|p| nom.starts_with(p)) else { continue };
        let chemin = dossier.join(&nom);
        if retirer_paquet(&chemin, dossier, prefixe, Some((IDENTIFIANT, identifiant))).is_ok() {
            retires.push(chemin);
        }
    }
    retires
}

pub trait Lanceur {
    /// Lance l'executable (detache) ; rend son PID.
    fn lancer(&self, exe: &Path) -> std::io::Result<u32>;
    fn vivant(&self, pid: u32) -> bool;
    /// Arret par le PID (SIGTERM, attente, SIGKILL).
    fn arreter(&self, pid: u32);
}

#[derive(Debug, PartialEq)]
pub enum IssueGarde {
    Confirmee,
    Revenue(String),
    /// Aucune marque « posee » : rien n'a ete echange, rien n'est lance.
    SansMarque,
}

/// La GARDE (l'ancien binaire, lance en `--garde-maj` apres l'echange) : attend la fin de l'ancienne appli, lance la neuve, attend sa
/// confirmation ; sinon revient en arriere et relance l'ancienne. `exe` = le nom de l'executable dans Contents/MacOS.
pub fn garder(f: &Path, pid_ancienne: u32, exe: &str, l: &dyn Lanceur, delai: Duration, delai_long: Duration, pas: Duration) -> IssueGarde {
    let Some(mut m) = lire_marque(f).filter(|m| m.etat == "posee") else {
        return IssueGarde::SansMarque;
    };
    let exe_de = |app: &Path| app.join("Contents/MacOS").join(exe);
    // l'ancienne appli quitte juste apres m'avoir lance : je l'attends (borne), pour qu'elles ne tournent jamais ensemble
    let debut = std::time::Instant::now();
    while l.vivant(pid_ancienne) && debut.elapsed() < delai {
        std::thread::sleep(pas);
    }
    let raison = match l.lancer(&exe_de(&m.app)) {
        Err(e) => format!("la nouvelle version ne s'est pas lancee : {e}"),
        Ok(pid) => {
            let debut = std::time::Instant::now();
            loop {
                let lue = lire_marque(f);
                let etat = lue.as_ref().map(|x| x.etat.clone()).unwrap_or_default();
                if etat == "confirmee" {
                    m.etat = "garde_finie".into();
                    let _ = ecrire_marque(f, &m);
                    return IssueGarde::Confirmee;
                }
                // la neuve a dit que sa mise a niveau (code, deps) a echoue : retour tout de suite
                if etat == "echec" {
                    if l.vivant(pid) {
                        l.arreter(pid);
                    }
                    break format!("la mise a niveau de la nouvelle version a echoue : {}", lue.and_then(|x| x.raison).unwrap_or_default());
                }
                if !l.vivant(pid) {
                    break format!("la nouvelle version s'est arretee avant d'avoir demarre (pid {pid})");
                }
                // la neuve tourne et met son code a niveau (des telechargements) : le delai long
                let limite = if etat == "mise_a_niveau" { delai_long } else { delai };
                if debut.elapsed() >= limite {
                    l.arreter(pid);
                    break format!("la nouvelle version n'a pas confirme son demarrage en {} s", limite.as_secs());
                }
                std::thread::sleep(pas);
            }
        }
    };
    m.etat = "revenue".into();
    m.raison = Some(match revenir(&m.noms(), &m.version_neuve) {
        Ok(()) => raison,
        Err(e) => format!("{raison} ; le retour a echoue : {e}"),
    });
    let _ = ecrire_marque(f, &m);
    let _ = l.lancer(&exe_de(&m.app));
    IssueGarde::Revenue(m.raison.clone().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::fs;

    // ---------- de vraies sorties des outils, relevees sur ce Mac, rejouees

    /// `codesign -dvv` d'une appli Developer ID notarisee (sortie sur stderr).
    fn dvv(equipe: &str) -> String {
        format!("Executable=/x/Fitra.app/Contents/MacOS/fitra-logiciel\nIdentifier=life.fitra.logiciel\nFormat=app bundle with Mach-O thin (arm64)\nCodeDirectory v=20500 size=1 flags=0x10000(runtime) hashes=1+7 location=embedded\nSignature size=9000\nAuthority=Developer ID Application: X ({equipe})\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTimestamp=3 Dec 2026\nInfo.plist entries=20\nTeamIdentifier={equipe}\nRuntime Version=15.0.0\nSealed Resources version=2 rules=13 files=3\nInternal requirements count=1 size=200\n")
    }
    const DVV_ADHOC: &str = "Executable=/x/Fitra.app/Contents/MacOS/fitra-logiciel\nIdentifier=fitra-logiciel\nFormat=app bundle with Mach-O thin (arm64)\nCodeDirectory v=20400 size=1 flags=0x2(adhoc) hashes=1+7 location=embedded\nSignature=adhoc\nInfo.plist entries=20\nTeamIdentifier=not set\nSealed Resources version=2 rules=13 files=3\n";
    fn spctl_ok(equipe: &str) -> String {
        format!("/x/.Fitra-maj-0.1.6.app: accepted\nsource=Notarized Developer ID\norigin=Developer ID Application: X ({equipe})\n")
    }
    const SPCTL_NON_NOTARISEE: &str = "/x/.Fitra-maj-0.1.6.app: rejected\nsource=Unnotarized Developer ID\norigin=Developer ID Application: X (H93UUK3RTP)\n";
    const SPCTL_ADHOC: &str = "/x/.Fitra-maj-0.1.6.app: rejected\n";

    /// De faux outils : une reponse par (programme, premier argument).
    struct Faux {
        r: HashMap<(String, String), Sortie>,
        appels: RefCell<Vec<String>>,
    }
    impl Faux {
        fn appli(verif: i32, dvv: &str, spctl: (i32, &str), id: &str, version: &str) -> Faux {
            let mut r = HashMap::new();
            r.insert((CODESIGN.into(), "--verify".into()), Sortie { code: verif, sortie: String::new(), erreurs: if verif == 0 { String::new() } else { "a sealed resource is missing or invalid".into() } });
            r.insert((CODESIGN.into(), "-dvv".into()), Sortie { code: 0, sortie: String::new(), erreurs: dvv.into() });
            // l'exigence (codesign -R) : la VERITE cryptographique, que le texte injecte ne change pas : la DERNIERE ligne TeamIdentifier
            let vraie = dvv.lines().filter_map(|l| l.strip_prefix("TeamIdentifier=")).last().unwrap_or("");
            r.insert((CODESIGN.into(), "-R".into()), Sortie { code: if vraie == EQUIPE { 0 } else { 3 }, sortie: String::new(), erreurs: if vraie == EQUIPE { String::new() } else { "test-requirement: code failed to satisfy specified code requirement(s)".into() } });
            r.insert((SPCTL.into(), "--assess".into()), Sortie { code: spctl.0, sortie: String::new(), erreurs: spctl.1.into() });
            r.insert((PLUTIL.into(), "CFBundleIdentifier".into()), Sortie { code: 0, sortie: format!("{id}\n"), erreurs: String::new() });
            r.insert((PLUTIL.into(), "CFBundleShortVersionString".into()), Sortie { code: 0, sortie: format!("{version}\n"), erreurs: String::new() });
            Faux { r, appels: RefCell::new(vec![]) }
        }
        fn bonne() -> Faux {
            Faux::appli(0, &dvv(EQUIPE), (0, &spctl_ok(EQUIPE)), IDENTIFIANT, "0.1.6")
        }
    }
    impl Outils for Faux {
        fn lancer(&self, programme: &str, args: &[&str]) -> Sortie {
            self.appels.borrow_mut().push(format!("{programme} {}", args.join(" ")));
            // plutil -extract <cle> raw -o - <plist> : la cle est le 2e argument
            let cle = if programme == PLUTIL { args.get(1).copied().unwrap_or("") } else if args.iter().any(|a| a.starts_with("-R=")) { "-R" } else { args.first().copied().unwrap_or("") };
            self.r.get(&(programme.to_string(), cle.to_string())).cloned().unwrap_or(Sortie { code: 1, sortie: String::new(), erreurs: "inconnu".into() })
        }
    }
    fn attendu() -> Attendu<'static> {
        Attendu { equipe: EQUIPE, equipe_en_cours: Some(EQUIPE), identifiant: IDENTIFIANT, version: "0.1.6" }
    }
    const APP: &str = "/Applications/.Fitra-maj-0.1.6.app";

    #[test]
    fn l_equipe_et_l_info_plist_se_lisent_dans_les_vraies_sorties() {
        let f = Faux::bonne();
        assert_eq!(equipe_de(&f, Path::new(APP)).as_deref(), Some(EQUIPE));
        assert_eq!(info_de(&f, Path::new(APP), "CFBundleIdentifier").as_deref(), Some(IDENTIFIANT));
        let adhoc = Faux::appli(0, DVV_ADHOC, (3, SPCTL_ADHOC), IDENTIFIANT, "0.1.6");
        assert_eq!(equipe_de(&adhoc, Path::new(APP)), None, "« not set » : pas d'equipe");
        assert!(f.appels.borrow().iter().any(|a| a.contains("-extract CFBundleIdentifier raw -o - /Applications/.Fitra-maj-0.1.6.app/Contents/Info.plist")), "{:?}", f.appels.borrow());
    }

    #[test]
    fn une_appli_signee_notarisee_de_notre_equipe_a_la_bonne_version_passe() {
        assert_eq!(verifier_app(&Faux::bonne(), Path::new(APP), &attendu(), GardesApp::default()), Ok(()));
    }

    #[test]
    fn signature_cassee_refusee_et_temoin() {
        let f = Faux::appli(1, &dvv(EQUIPE), (0, &spctl_ok(EQUIPE)), IDENTIFIANT, "0.1.6");
        assert!(matches!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::SignatureInvalide(_))));
        assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp { signature: false, ..Default::default() }), Ok(()), "temoin");
    }

    #[test]
    fn une_autre_equipe_ou_une_signature_ad_hoc_refusee_et_temoin() {
        let autre = Faux::appli(0, &dvv("ABCDE12345"), (0, &spctl_ok("ABCDE12345")), IDENTIFIANT, "0.1.6");
        assert!(matches!(verifier_app(&autre, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::SignataireRefuse { equipe_lue: Some(ref e), .. }) if e == "ABCDE12345"));
        let adhoc = Faux::appli(0, DVV_ADHOC, (0, &spctl_ok(EQUIPE)), IDENTIFIANT, "0.1.6");
        assert!(matches!(verifier_app(&adhoc, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::SignataireRefuse { equipe_lue: None, .. })));
        assert_eq!(verifier_app(&autre, Path::new(APP), &attendu(), GardesApp { equipe: false, ..Default::default() }), Ok(()), "temoin");
    }

    #[test]
    fn l_appli_en_cours_doit_etre_de_la_meme_equipe_sinon_tout_est_refuse_et_temoin() {
        for en_cours in [None, Some("ABCDE12345")] {
            let a = Attendu { equipe_en_cours: en_cours, ..attendu() };
            assert_eq!(verifier_app(&Faux::bonne(), Path::new(APP), &a, GardesApp::default()), Err(RefusApp::EquipeEnCoursDifferente { attendue: EQUIPE.into(), en_cours: en_cours.map(String::from) }));
            assert_eq!(verifier_app(&Faux::bonne(), Path::new(APP), &a, GardesApp { equipe: false, ..Default::default() }), Ok(()), "temoin");
        }
    }

    #[test]
    fn non_notarisee_ou_rejetee_par_gatekeeper_refusee_et_temoin() {
        for (code, txt) in [(3, SPCTL_NON_NOTARISEE), (0, "/x: accepted\nsource=Developer ID\n"), (3, SPCTL_ADHOC)] {
            let f = Faux::appli(0, &dvv(EQUIPE), (code, txt), IDENTIFIANT, "0.1.6");
            assert!(matches!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::NonNotarisee(_))), "{txt}");
            assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp { notarisee: false, ..Default::default() }), Ok(()), "temoin");
        }
        // un code de sortie 0 ne suffit pas, le texte « Notarized Developer ID » non plus sans le code 0
        let f = Faux::appli(0, &dvv(EQUIPE), (3, &spctl_ok(EQUIPE)), IDENTIFIANT, "0.1.6");
        assert!(matches!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::NonNotarisee(_))));
    }

    #[test]
    fn un_autre_identifiant_refuse_et_temoin() {
        let f = Faux::appli(0, &dvv(EQUIPE), (0, &spctl_ok(EQUIPE)), "life.fitra.autre", "0.1.6");
        assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::IdentifiantDifferent { attendu: IDENTIFIANT.into(), trouve: Some("life.fitra.autre".into()) }));
        assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp { identifiant: false, ..Default::default() }), Ok(()), "temoin");
    }

    #[test]
    fn une_version_qui_n_est_pas_celle_annoncee_refusee_et_temoin() {
        let f = Faux::appli(0, &dvv(EQUIPE), (0, &spctl_ok(EQUIPE)), IDENTIFIANT, "0.1.5");
        assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::VersionDifferente { annoncee: "0.1.6".into(), trouvee: Some("0.1.5".into()) }));
        assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp { version: false, ..Default::default() }), Ok(()), "temoin");
    }

    /// Un faux systeme pour `preparer` : hdiutil attach pose un Fitra.app dans le montage, ditto copie pour de vrai, le reste repond
    /// comme `Faux` ; chaque appel est note.
    struct FauxDmg {
        faux: Faux,
        version_dans_le_dmg: &'static str,
    }
    impl Outils for FauxDmg {
        fn lancer(&self, programme: &str, args: &[&str]) -> Sortie {
            if programme == HDIUTIL && args[0] == "attach" {
                self.faux.appels.borrow_mut().push(format!("{programme} {}", args.join(" ")));
                paquet(&Path::new(args[5]).join(APP_DU_DMG), self.version_dans_le_dmg, IDENTIFIANT);
                return Sortie::default();
            }
            if programme == HDIUTIL && args[0] == "detach" {
                self.faux.appels.borrow_mut().push(format!("{programme} {}", args.join(" ")));
                let _ = fs::remove_dir_all(Path::new(args[1]).join(APP_DU_DMG));
                return Sortie::default();
            }
            if programme == DITTO {
                self.faux.appels.borrow_mut().push(format!("{programme} {}", args.join(" ")));
                let ok = std::process::Command::new(DITTO).args(args).status().map(|s| s.success()).unwrap_or(false);
                return Sortie { code: if ok { 0 } else { 1 }, ..Default::default() };
            }
            // plutil : la VRAIE lecture de la copie (la version vient du paquet copie)
            if programme == PLUTIL {
                return OutilsSysteme.lancer(programme, args);
            }
            self.faux.lancer(programme, args)
        }
    }

    #[test]
    fn preparer_monte_en_lecture_seule_copie_demonte_et_verifie_la_copie() {
        let t = tempfile::tempdir().unwrap();
        let (dmg, montage, neuve) = (t.path().join("F.dmg"), t.path().join("montage"), t.path().join(".Fitra-maj-0.1.6.app"));
        fs::write(&dmg, b"dmg").unwrap();
        let o = FauxDmg { faux: Faux::bonne(), version_dans_le_dmg: "0.1.6" };
        assert_eq!(preparer(&o, &dmg, &montage, &neuve, &attendu(), GardesApp::default()), Ok(()));
        assert_eq!(version_de(&neuve), "0.1.6");
        let appels = o.faux.appels.borrow();
        assert!(appels[0].starts_with(&format!("{HDIUTIL} attach -readonly -nobrowse -noautoopen -mountpoint ")), "{appels:?}");
        assert!(appels.iter().any(|a| a.starts_with(&format!("{HDIUTIL} detach"))), "demonte : {appels:?}");
        assert!(!montage.exists(), "le dossier de montage est retire");
    }

    #[test]
    fn preparer_retire_la_copie_refusee_et_demonte_quand_meme_et_temoin() {
        let t = tempfile::tempdir().unwrap();
        let (dmg, montage, neuve) = (t.path().join("F.dmg"), t.path().join("montage"), t.path().join(".Fitra-maj-0.1.6.app"));
        fs::write(&dmg, b"dmg").unwrap();
        // le DMG contient une 0.1.5 alors que latest.json annonce 0.1.6
        let o = FauxDmg { faux: Faux::bonne(), version_dans_le_dmg: "0.1.5" };
        let r = preparer(&o, &dmg, &montage, &neuve, &attendu(), GardesApp::default());
        assert!(r.as_ref().is_err_and(|e| e.contains("VersionDifferente")), "{r:?}");
        assert!(!neuve.exists(), "la copie refusee est retiree");
        assert!(o.faux.appels.borrow().iter().any(|a| a.starts_with(&format!("{HDIUTIL} detach"))));
        // temoin : sans la garde de version, la meme copie reste
        assert_eq!(preparer(&o, &dmg, &montage, &neuve, &attendu(), GardesApp { version: false, ..Default::default() }), Ok(()));
        assert!(neuve.exists());
    }

    #[test]
    fn preparer_sans_fitra_app_dans_le_dmg_s_arrete_a_la_copie() {
        let t = tempfile::tempdir().unwrap();
        let (dmg, montage, neuve) = (t.path().join("F.dmg"), t.path().join("montage"), t.path().join(".Fitra-maj-0.1.6.app"));
        fs::write(&dmg, b"dmg").unwrap();
        struct SansApp(Faux);
        impl Outils for SansApp {
            fn lancer(&self, programme: &str, args: &[&str]) -> Sortie {
                if programme == HDIUTIL || programme == DITTO {
                    return Sortie::default(); // le montage « reussit » mais le DMG n'a pas de Fitra.app
                }
                self.0.lancer(programme, args)
            }
        }
        let r = preparer(&SansApp(Faux::bonne()), &dmg, &montage, &neuve, &attendu(), GardesApp::default());
        assert!(r.as_ref().is_err_and(|e| e.contains("copie impossible") && e.contains("absente du DMG")), "{r:?}");
        assert!(!neuve.exists());
    }

    // ---------- l'emplacement

    struct FauxDisque {
        non_ecrivables: Vec<PathBuf>,
        lecture_seule: bool,
    }
    impl Disque for FauxDisque {
        fn ecrivable(&self, p: &Path) -> bool {
            !self.non_ecrivables.iter().any(|n| n == p)
        }
        fn lecture_seule(&self, _p: &Path) -> bool {
            self.lecture_seule
        }
    }
    fn notre(_: &Path) -> Option<String> {
        Some(IDENTIFIANT.into())
    }
    const EXE: &str = "/Applications/Fitra.app/Contents/MacOS/fitra-logiciel";

    #[test]
    fn une_appli_dans_applications_ou_l_on_peut_ecrire_peut_etre_remplacee() {
        let d = FauxDisque { non_ecrivables: vec![], lecture_seule: false };
        assert_eq!(emplacement_de(Path::new(EXE), &d, &notre), Ok(Emplacement { app: "/Applications/Fitra.app".into(), dossier: "/Applications".into() }));
    }

    #[test]
    fn hors_d_un_paquet_app_refuse() {
        let d = FauxDisque { non_ecrivables: vec![], lecture_seule: false };
        for exe in ["/Users/<personne>/target/release/fitra-logiciel", "/Applications/Fitra/Contents/MacOS/fitra-logiciel", "/Applications/Fitra.app/Contents/Autre/fitra-logiciel", "fitra-logiciel"] {
            assert!(matches!(emplacement_de(Path::new(exe), &d, &notre), Err(RefusEmplacement::PasUnPaquet(_))), "{exe}");
        }
    }

    #[test]
    fn translocation_lecture_seule_ou_sans_droit_refuse_et_temoin() {
        let d = FauxDisque { non_ecrivables: vec![], lecture_seule: false };
        let tr = "/private/var/folders/ab/T/AppTranslocation/1234-5678/d/Fitra.app/Contents/MacOS/fitra-logiciel";
        assert_eq!(emplacement_de(Path::new(tr), &d, &notre), Err(RefusEmplacement::Translocation));
        let dmg = FauxDisque { non_ecrivables: vec![], lecture_seule: true };
        assert_eq!(emplacement_de(Path::new("/Volumes/Fitra 0.1.6/Fitra.app/Contents/MacOS/fitra-logiciel"), &dmg, &notre), Err(RefusEmplacement::LectureSeule));
        let sans_droit = FauxDisque { non_ecrivables: vec!["/Applications".into()], lecture_seule: false };
        assert_eq!(emplacement_de(Path::new(EXE), &sans_droit, &notre), Err(RefusEmplacement::PasLeDroit("/Applications".into())));
        let paquet_verrouille = FauxDisque { non_ecrivables: vec!["/Applications/Fitra.app".into()], lecture_seule: false };
        assert_eq!(emplacement_de(Path::new(EXE), &paquet_verrouille, &notre), Err(RefusEmplacement::PasLeDroit("/Applications/Fitra.app".into())));
        // temoin : le meme chemin, ecrivable, passe
        assert!(emplacement_de(Path::new("/Volumes/Fitra 0.1.6/Fitra.app/Contents/MacOS/fitra-logiciel"), &d, &notre).is_ok());
    }

    #[test]
    fn un_paquet_qui_n_est_pas_le_notre_refuse() {
        let d = FauxDisque { non_ecrivables: vec![], lecture_seule: false };
        assert_eq!(emplacement_de(Path::new(EXE), &d, &|_| Some("com.autre".into())), Err(RefusEmplacement::PasNotreIdentifiant(Some("com.autre".into()))));
        assert_eq!(emplacement_de(Path::new(EXE), &d, &|_| None), Err(RefusEmplacement::PasNotreIdentifiant(None)));
    }

    #[test]
    fn le_vrai_disque_dit_lecture_seule_pour_le_systeme_et_ecrivable_pour_un_dossier_a_nous() {
        let t = tempfile::tempdir().unwrap();
        assert!(DisqueSysteme.ecrivable(t.path()));
        assert!(!DisqueSysteme.lecture_seule(t.path()));
        assert!(DisqueSysteme.lecture_seule(Path::new("/System")), "le volume systeme scelle de macOS est en lecture seule");
        let ro = t.path().join("ro");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
        assert!(!DisqueSysteme.ecrivable(&ro));
        fs::set_permissions(&ro, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    // ---------- le moment

    #[test]
    fn calme_seulement_si_rien_ne_travaille_et_temoins() {
        let ok = Signaux { cockpit_lance: true, reponse_en_cours: Some(false), travail: Some(0), ..Default::default() };
        assert_eq!(calme(&ok), Ok(()));
        assert_eq!(calme(&Signaux { installation_en_cours: true, ..ok.clone() }), Err(Occupation::Installation));
        assert_eq!(calme(&Signaux { travaux: 1, ..ok.clone() }), Err(Occupation::Installation));
        assert_eq!(calme(&Signaux { reponse_en_cours: Some(true), ..ok.clone() }), Err(Occupation::Reponse));
        assert_eq!(calme(&Signaux { reponse_en_cours: None, ..ok.clone() }), Err(Occupation::CockpitMuet), "le cockpit tourne mais ne dit rien : occupe (echec ferme)");
        assert_eq!(calme(&Signaux { travail: Some(1), ..ok.clone() }), Err(Occupation::Travail(1)));
        assert_eq!(calme(&Signaux { travail: Some(2), ..ok.clone() }), Err(Occupation::Travail(2)), "un rêve : arreter le demon le couperait");
        assert_eq!(calme(&Signaux { travail: None, ..ok.clone() }), Ok(()), "script absent : ce signal est ignore");
        // le cockpit ne tourne pas (erreur de demarrage, pause) : rien a interrompre
        assert_eq!(calme(&Signaux { cockpit_lance: false, reponse_en_cours: None, travail: None, ..Default::default() }), Ok(()));
    }

    // ---------- l'echange, le retour, le retrait

    /// Un faux paquet .app : Info.plist (vrai XML, lu par le vrai plutil) et un executable qui dit sa version.
    fn paquet(chemin: &Path, version: &str, identifiant: &str) {
        fs::create_dir_all(chemin.join("Contents/MacOS")).unwrap();
        fs::write(chemin.join("Contents/Info.plist"), format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{identifiant}</string><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n")).unwrap();
        fs::write(chemin.join("Contents/MacOS/version"), version).unwrap();
    }
    fn version_de(app: &Path) -> String {
        fs::read_to_string(app.join("Contents/MacOS/version")).unwrap_or_default()
    }
    fn id_reel(app: &Path) -> Option<String> {
        info_de(&OutilsSysteme, app, "CFBundleIdentifier")
    }
    const ID_REEL: &dyn Fn(&Path) -> Option<String> = &id_reel;

    #[test]
    fn le_vrai_plutil_lit_l_identifiant_d_un_paquet() {
        let t = tempfile::tempdir().unwrap();
        paquet(&t.path().join("Fitra.app"), "0.1.5", IDENTIFIANT);
        assert_eq!(id_reel(&t.path().join("Fitra.app")).as_deref(), Some(IDENTIFIANT));
        assert_eq!(id_reel(&t.path().join("Absent.app")), None);
    }

    #[test]
    fn echanger_permute_deux_dossiers_d_un_coup() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a.app"), t.path().join("b.app"));
        paquet(&a, "A", IDENTIFIANT);
        paquet(&b, "B", IDENTIFIANT);
        echanger(&a, &b).unwrap();
        assert_eq!((version_de(&a), version_de(&b)), ("B".into(), "A".into()));
        assert!(echanger(&a, &t.path().join("absent.app")).is_err(), "un chemin absent : erreur, rien ne bouge");
        assert_eq!(version_de(&a), "B");
    }

    #[test]
    fn poser_met_la_neuve_a_la_place_et_garde_l_ancienne_a_cote() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("Fitra.app");
        let n = noms(&app, "0.1.6", "0.1.5");
        assert_eq!(n.neuve, t.path().join(".Fitra-maj-0.1.6.app"));
        assert_eq!(n.ancienne, t.path().join(".Fitra-ancienne-0.1.5.app"));
        paquet(&app, "0.1.5", IDENTIFIANT);
        paquet(&n.neuve, "0.1.6", IDENTIFIANT);
        poser(&n).unwrap();
        assert_eq!(version_de(&app), "0.1.6");
        assert_eq!(version_de(&n.ancienne), "0.1.5");
        assert!(!n.neuve.exists());
    }

    #[test]
    fn poser_sans_neuve_ne_touche_a_rien() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("Fitra.app");
        paquet(&app, "0.1.5", IDENTIFIANT);
        let n = noms(&app, "0.1.6", "0.1.5");
        assert!(poser(&n).is_err());
        assert_eq!(version_de(&app), "0.1.5");
        assert!(!n.ancienne.exists());
    }

    #[test]
    fn revenir_remet_l_ancienne_et_retire_la_neuve() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("Fitra.app");
        let n = noms(&app, "0.1.6", "0.1.5");
        paquet(&app, "0.1.5", IDENTIFIANT);
        paquet(&n.neuve, "0.1.6", IDENTIFIANT);
        poser(&n).unwrap();
        revenir(&n, "0.1.6").unwrap();
        assert_eq!(version_de(&app), "0.1.5");
        assert!(!n.ancienne.exists() && !n.neuve.exists());
        assert!(!t.path().join(".Fitra-refusee-0.1.6.app").exists(), "la refusee est retiree");
    }

    #[test]
    fn on_ne_retire_qu_un_paquet_a_nous_et_temoin() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let bon = d.join(".Fitra-ancienne-0.1.5.app");
        paquet(&bon, "0.1.5", IDENTIFIANT);
        // un autre dossier, un autre prefixe, un lien, un autre identifiant : refuses, rien n'est retire
        let ailleurs = tempfile::tempdir().unwrap();
        let hors = ailleurs.path().join(".Fitra-ancienne-0.1.5.app");
        paquet(&hors, "0.1.5", IDENTIFIANT);
        assert!(retirer_paquet(&hors, d, PREFIXE_ANCIENNE, None).is_err());
        assert!(hors.exists());
        let autre_nom = d.join("Fitra.app");
        paquet(&autre_nom, "0.1.5", IDENTIFIANT);
        assert!(retirer_paquet(&autre_nom, d, PREFIXE_ANCIENNE, None).is_err(), "jamais Fitra.app elle-meme");
        assert!(autre_nom.exists());
        let lien = d.join(".Fitra-ancienne-lien.app");
        std::os::unix::fs::symlink(ailleurs.path(), &lien).unwrap();
        assert!(retirer_paquet(&lien, d, PREFIXE_ANCIENNE, None).is_err());
        assert!(hors.exists(), "la cible du lien n'est pas touchee");
        let etranger = d.join(".Fitra-ancienne-9.app");
        paquet(&etranger, "9", "com.autre");
        assert!(retirer_paquet(&etranger, d, PREFIXE_ANCIENNE, Some((IDENTIFIANT, ID_REEL))).is_err());
        assert!(etranger.exists());
        let remonte = d.join(".Fitra-ancienne-x.app/../Fitra.app");
        assert!(retirer_paquet(&remonte, d, PREFIXE_ANCIENNE, None).is_err());
        // temoin : le bon paquet est retire
        assert_eq!(retirer_paquet(&bon, d, PREFIXE_ANCIENNE, Some((IDENTIFIANT, ID_REEL))), Ok(()));
        assert!(!bon.exists());
    }

    #[test]
    fn poser_refuse_si_une_ancienne_est_deja_la_et_ne_touche_a_rien() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("Fitra.app");
        let n = noms(&app, "0.1.6", "0.1.5");
        paquet(&app, "0.1.5", IDENTIFIANT);
        paquet(&n.neuve, "0.1.6", IDENTIFIANT);
        paquet(&n.ancienne, "0.1.4", IDENTIFIANT);
        assert!(poser(&n).is_err());
        assert_eq!((version_de(&app), version_de(&n.neuve), version_de(&n.ancienne)), ("0.1.5".into(), "0.1.6".into(), "0.1.4".into()));
    }


    // ---------- I1 (relecture de Dounia) : la garde d'equipe ne lit plus le texte, elle exige une signature

    /// La sortie REELLE (demonstration de Dounia) d'une appli ad hoc signee avec `-i $'life.fitra.logiciel\nTeamIdentifier=H93UUK3RTP'`.
    const DVV_INJECTE: &str = "Executable=/x/Fitra.app/Contents/MacOS/fitra-logiciel\nIdentifier=life.fitra.logiciel\nTeamIdentifier=H93UUK3RTP\nFormat=app bundle with Mach-O thin (arm64)\nCodeDirectory v=20400 size=1 flags=0x2(adhoc) hashes=1+7 location=embedded\nSignature=adhoc\nInfo.plist entries=20\nTeamIdentifier=not set\nSealed Resources version=2 rules=13 files=3\n";

    #[test]
    fn un_identifiant_injecte_dans_la_signature_ne_passe_pas_la_garde_d_equipe_et_temoin() {
        let f = Faux::appli(0, DVV_INJECTE, (0, &spctl_ok(EQUIPE)), IDENTIFIANT, "0.1.6");
        assert_eq!(equipe_de(&f, Path::new(APP)), None, "deux lignes TeamIdentifier : illisible, jamais la premiere");
        assert!(matches!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp::default()), Err(RefusApp::SignataireRefuse { .. })));
        assert_eq!(verifier_app(&f, Path::new(APP), &attendu(), GardesApp { equipe: false, ..Default::default() }), Ok(()), "temoin : sans la garde, l'injection passe");
    }

    #[test]
    fn l_exigence_nomme_le_developer_id_d_apple_l_equipe_et_l_identifiant() {
        let e = exigence(EQUIPE, IDENTIFIANT).unwrap();
        assert_eq!(e, "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"H93UUK3RTP\" and identifier \"life.fitra.logiciel\"");
        for mauvais in ["H93\"UUK3RTP", "h93uuk3rtp", "H93UUK3RT", "H93UUK3RTP\n"] {
            assert_eq!(exigence(mauvais, IDENTIFIANT), None, "{mauvais:?}");
        }
        for mauvais in ["life.fitra\" or true or identifier \"x", "a\nb", "", "a b"] {
            assert_eq!(exigence(EQUIPE, mauvais), None, "{mauvais:?}");
        }
        assert!(exigence("A774567WBH", "com.blacey.SuperDuper!").is_some(), "un identifiant reel avec un point d'exclamation");
        let f = Faux::bonne();
        assert!(satisfait(&f, Path::new(APP), EQUIPE, IDENTIFIANT, true));
        let appels = f.appels.borrow();
        let r = appels.iter().find(|a| a.contains("-R=")).expect("codesign -R appele");
        assert!(r.starts_with(&format!("{CODESIGN} --verify --strict --deep -R=anchor apple generic")), "{r}");
        assert!(r.ends_with(&format!("identifier \"{IDENTIFIANT}\" {APP}")), "{r}");
        assert!(!satisfait(&f, Path::new(APP), "H93\"X", IDENTIFIANT, true), "une exigence impossible a ecrire : refus, sans rien lancer");
    }

    // ---------- I2/I4 : la confirmation en deux temps (mise a niveau), et la garde qui l'attend plus longtemps

    #[test]
    fn la_marque_passe_par_la_mise_a_niveau_puis_la_confirmation_ou_l_echec() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("pose.json");
        ecrire_marque(&f, &marque(&t.path().join("Fitra.app"))).unwrap();
        assert_eq!(marquer(&f, "0.1.5", &["posee"], "mise_a_niveau", None), None, "pas la bonne version");
        assert_eq!(marquer(&f, "0.1.6", &["posee"], "mise_a_niveau", None).map(|m| m.etat), Some("mise_a_niveau".into()));
        assert_eq!(marquer(&f, "0.1.6", &["posee"], "mise_a_niveau", None), None, "deja passee");
        assert_eq!(confirmer(&f, "0.1.6").map(|m| m.etat), Some("confirmee".into()), "apres une mise a niveau reussie");
        ecrire_marque(&f, &Marque { etat: "mise_a_niveau".into(), ..marque(&t.path().join("Fitra.app")) }).unwrap();
        let m = marquer(&f, "0.1.6", &["mise_a_niveau"], "echec", Some("hors ligne".into())).unwrap();
        assert_eq!((m.etat.as_str(), m.raison.as_deref()), ("echec", Some("hors ligne")));
    }

    #[test]
    fn pendant_la_mise_a_niveau_la_garde_attend_plus_longtemps_puis_voit_la_confirmation_et_temoin() {
        let (_t, f, n, l) = monde("mise_a_niveau");
        let f2 = f.clone();
        let fil = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            confirmer(&f2, "0.1.6");
        });
        // delai court 100 ms : sans le delai long, la garde reviendrait avant la confirmation (300 ms)
        assert_eq!(garder(&f, 1, "fitra-logiciel", &l, Duration::from_millis(100), Duration::from_secs(5), Duration::from_millis(5)), IssueGarde::Confirmee);
        fil.join().unwrap();
        assert_eq!(version_de(&n.app), "0.1.6");
        // temoin : un delai long egal au court, et la meme mise a niveau lente fait revenir
        let (_t2, f, n, l) = monde("mise_a_niveau");
        assert!(matches!(garder(&f, 1, "fitra-logiciel", &l, Duration::from_millis(100), Duration::from_millis(100), Duration::from_millis(5)), IssueGarde::Revenue(_)));
        assert_eq!(version_de(&n.app), "0.1.5");
    }

    #[test]
    fn un_echec_de_mise_a_niveau_fait_revenir_tout_de_suite() {
        let (_t, f, n, l) = monde("echec");
        let debut = std::time::Instant::now();
        let issue = garder(&f, 1, "fitra-logiciel", &l, Duration::from_secs(5), Duration::from_secs(5), Duration::from_millis(5));
        assert!(matches!(&issue, IssueGarde::Revenue(r) if r.contains("hors ligne")), "{issue:?}");
        assert!(debut.elapsed() < Duration::from_secs(2), "sans attendre le delai");
        assert_eq!(version_de(&n.app), "0.1.5");
        assert_eq!(*l.arretes.borrow(), vec![101], "la neuve encore vivante est arretee par son pid");
    }

    // ---------- mineurs : une seule instance, le menage des restes

    #[test]
    fn une_seule_instance_tient_le_verrou_et_temoin() {
        let t = tempfile::tempdir().unwrap();
        let a = verrou_instance(t.path()).expect("la premiere prend le verrou");
        assert!(verrou_instance(t.path()).is_none(), "la deuxieme est refusee tant que la premiere vit");
        drop(a);
        assert!(verrou_instance(t.path()).is_some(), "temoin : la premiere partie, le verrou est libre");
    }

    #[test]
    fn le_menage_retire_les_restes_a_nous_et_rien_d_autre() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        paquet(&d.join("Fitra.app"), "0.1.6", IDENTIFIANT);
        paquet(&d.join(".Fitra-ancienne-0.1.5.app"), "0.1.5", IDENTIFIANT);
        paquet(&d.join(".Fitra-maj-0.1.7.app"), "0.1.7", IDENTIFIANT);
        paquet(&d.join(".Fitra-refusee-0.1.6.app"), "0.1.6", IDENTIFIANT);
        paquet(&d.join(".Fitra-maj-9.app"), "9", "com.autre");
        paquet(&d.join("Autre.app"), "1", IDENTIFIANT);
        let mut retires = nettoyer_restes(d, ID_REEL);
        retires.sort();
        assert_eq!(retires, vec![d.join(".Fitra-ancienne-0.1.5.app"), d.join(".Fitra-maj-0.1.7.app"), d.join(".Fitra-refusee-0.1.6.app")]);
        assert!(d.join("Fitra.app").exists() && d.join("Autre.app").exists(), "jamais l'appli ni un autre paquet");
        assert!(d.join(".Fitra-maj-9.app").exists(), "un reste qui n'est pas a nous reste");
    }
    // ---------- la marque et la garde

    fn marque(app: &Path) -> Marque {
        let n = noms(app, "0.1.6", "0.1.5");
        Marque { version_neuve: "0.1.6".into(), version_ancienne: "0.1.5".into(), app: n.app, ancienne: n.ancienne, neuve: n.neuve, etat: "posee".into(), raison: None }
    }

    #[test]
    fn la_neuve_confirme_seulement_si_c_est_bien_elle_qui_est_attendue() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("pose.json");
        assert_eq!(confirmer(&f, "0.1.6"), None, "pas de marque : rien");
        ecrire_marque(&f, &marque(&t.path().join("Fitra.app"))).unwrap();
        assert_eq!(confirmer(&f, "0.1.5"), None, "l'ancienne (relancee) ne confirme pas la neuve");
        assert_eq!(lire_marque(&f).unwrap().etat, "posee");
        assert_eq!(confirmer(&f, "0.1.6").map(|m| m.etat), Some("confirmee".into()));
        assert_eq!(lire_marque(&f).unwrap().etat, "confirmee");
        assert_eq!(confirmer(&f, "0.1.6"), None, "une seule fois");
    }

    /// Un faux lanceur : « lancer » joue un scenario (la neuve confirme, ou meurt, ou ne dit rien), et note tout.
    struct FauxLanceur {
        marque: PathBuf,
        scenario: &'static str,
        lances: RefCell<Vec<String>>,
        arretes: RefCell<Vec<u32>>,
        prochain: RefCell<u32>,
    }
    impl Lanceur for FauxLanceur {
        fn lancer(&self, exe: &Path) -> std::io::Result<u32> {
            let app = exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).unwrap();
            self.lances.borrow_mut().push(version_de(app));
            if self.scenario == "confirme" && version_de(app) == "0.1.6" {
                confirmer(&self.marque, "0.1.6");
            }
            if (self.scenario == "mise_a_niveau" || self.scenario == "echec") && version_de(app) == "0.1.6" {
                marquer(&self.marque, "0.1.6", &["posee"], "mise_a_niveau", None);
                if self.scenario == "echec" {
                    marquer(&self.marque, "0.1.6", &["mise_a_niveau"], "echec", Some("hors ligne".into()));
                }
            }
            let mut p = self.prochain.borrow_mut();
            *p += 1;
            Ok(*p)
        }
        fn vivant(&self, pid: u32) -> bool {
            pid != 1 && self.scenario != "meurt" // le pid 1 est l'ancienne appli : deja partie
        }
        fn arreter(&self, pid: u32) {
            self.arretes.borrow_mut().push(pid);
        }
    }
    fn monde(scenario: &'static str) -> (tempfile::TempDir, PathBuf, Noms, FauxLanceur) {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("Fitra.app");
        let m = marque(&app);
        paquet(&app, "0.1.5", IDENTIFIANT);
        paquet(&m.neuve, "0.1.6", IDENTIFIANT);
        let n = m.noms();
        poser(&n).unwrap();
        let f = t.path().join("pose.json");
        ecrire_marque(&f, &m).unwrap();
        let l = FauxLanceur { marque: f.clone(), scenario, lances: RefCell::new(vec![]), arretes: RefCell::new(vec![]), prochain: RefCell::new(100) };
        (t, f, n, l)
    }

    #[test]
    fn la_garde_lance_la_neuve_et_s_arrete_quand_elle_confirme() {
        let (_t, f, n, l) = monde("confirme");
        assert_eq!(garder(&f, 1, "fitra-logiciel", &l, Duration::from_millis(500), Duration::from_millis(500), Duration::from_millis(5)), IssueGarde::Confirmee);
        assert_eq!(*l.lances.borrow(), vec!["0.1.6".to_string()]);
        assert_eq!(lire_marque(&f).unwrap().etat, "garde_finie");
        assert_eq!(version_de(&n.app), "0.1.6");
        assert!(n.ancienne.exists(), "l'ancienne reste : la neuve la retire elle-meme");
        assert!(l.arretes.borrow().is_empty());
    }

    #[test]
    fn sans_confirmation_la_garde_arrete_la_neuve_revient_et_relance_l_ancienne_et_temoin() {
        for scenario in ["muette", "meurt"] {
            let (_t, f, n, l) = monde(scenario);
            let issue = garder(&f, 1, "fitra-logiciel", &l, Duration::from_millis(200), Duration::from_millis(200), Duration::from_millis(5));
            assert!(matches!(issue, IssueGarde::Revenue(_)), "{scenario} : {issue:?}");
            assert_eq!(version_de(&n.app), "0.1.5", "{scenario} : l'ancienne a repris sa place");
            assert!(!n.ancienne.exists() && !n.neuve.exists());
            assert_eq!(*l.lances.borrow(), vec!["0.1.6".to_string(), "0.1.5".to_string()], "{scenario} : la neuve, puis l'ancienne");
            let m = lire_marque(&f).unwrap();
            assert_eq!(m.etat, "revenue");
            assert!(m.raison.is_some());
            if scenario == "muette" {
                assert_eq!(*l.arretes.borrow(), vec![101], "la neuve muette est arretee par SON pid");
            }
        }
    }

    #[test]
    fn la_garde_ne_fait_rien_sans_marque_posee() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("pose.json");
        let l = FauxLanceur { marque: f.clone(), scenario: "confirme", lances: RefCell::new(vec![]), arretes: RefCell::new(vec![]), prochain: RefCell::new(100) };
        assert_eq!(garder(&f, 1, "fitra-logiciel", &l, Duration::from_millis(50), Duration::from_millis(50), Duration::from_millis(5)), IssueGarde::SansMarque);
        assert!(l.lances.borrow().is_empty(), "rien n'est lance");
        // une marque qui n'est pas « posee » (deja confirmee, deja revenue) : rien non plus
        for etat in ["confirmee", "garde_finie", "revenue"] {
            ecrire_marque(&f, &Marque { etat: etat.into(), ..marque(&t.path().join("Fitra.app")) }).unwrap();
            assert_eq!(garder(&f, 1, "fitra-logiciel", &l, Duration::from_millis(50), Duration::from_millis(50), Duration::from_millis(5)), IssueGarde::SansMarque, "{etat}");
        }
        assert!(l.lances.borrow().is_empty(), "rien n'est lance");
    }
}
