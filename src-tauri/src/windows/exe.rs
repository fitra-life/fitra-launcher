//! La logique PURE de l'installateur .exe de Fitra sous Windows : l'appli pilote les scripts deja prouves, elle ne les refait pas.
//!
//! Ce fichier se compile SEUL (il ne cite ni `crate::` ni `super::`), comme `logique.rs` : on le teste sur un Mac sans cible Windows,
//! `rustc --edition 2021 --test src-tauri/src/windows/exe.rs -o <dossier>/exe && <dossier>/exe`. Dans l'appli, il n'est compile que
//! pour Windows (`crate::windows::exe`). Les chemins de Windows y sont du TEXTE (sur un Mac, `std::path` ne les comprend pas).
//!
//! Le parcours : l'appli (non elevee) lance `powershell.exe -File <ressources>\lancer-en-admin.ps1 installer [arguments]` avec
//! FITRA_LANCEUR_CI=1 (pas de pause, le code du script revient) ; c'est le lanceur qui demande la SEULE UAC. Pendant ce temps, l'appli
//! lit `installation.json` et la fin de `journal.log` dans `%LOCALAPPDATA%\Fitra` de l'utilisateur courant (le `$Racine` de
//! fitra-commun.ps1). A la fin, le code de sortie choisit l'action (`action`). Un code 10 (redemarrage) pose la valeur « Fitra - appli »
//! sous HKCU\...\RunOnce (l'appli revient a la prochaine ouverture de session, en `--reprise`, pour montrer la reprise que fait la tache du
//! script) ; toute autre fin la retire. Le programme d'un outil de Windows (powershell.exe, reg.exe) est TOUJOURS un chemin absolu sous System32, donne par
//! l'appelant (`logique::outil_systeme`), jamais une recherche dans le PATH.

use std::io::{Read, Seek, SeekFrom};

/// Le retour de l'appli apres un redemarrage : une valeur RunOnce de l'utilisateur (aucun droit d'administrateur, et Windows l'efface
/// lui-meme AVANT de lancer la commande). Les taches planifiees, elles, sont au script.
pub const CLE_RUNONCE: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce";
pub const VALEUR_APPLI: &str = "Fitra - appli";
/// Le lanceur (`windows/lancer-en-admin.ps1`) : une UAC, -EncodedCommand, le code du script avec FITRA_LANCEUR_CI=1.
pub const LANCEUR: &str = "lancer-en-admin.ps1";
/// Les codes du LANCEUR (lancer-en-admin.ps1) : 2 usage, 3 script absent a cote, 4 UAC refusee, 5 compte non administrateur.
/// Ceux du SCRIPT sont dans `$Code` de fitra-commun.ps1 : 0, 1, 10, 12, 13, 20, 30, 31, 40 a 43 (voir `signification`).
pub const CODE_UAC_REFUSEE: i32 = 4;
pub const CODE_COMPTE_NON_ADMIN: i32 = 5;
/// Le code 13 du script (`$Code.DejaEnCours`) : une installation ou une desinstallation de Fitra tient deja le verrou.
pub const CODE_DEJA_EN_COURS: i32 = 13;
pub const MESSAGE_COMPTE_NON_ADMIN: &str = "Fitra doit être installé depuis un compte administrateur : connecte-toi avec ce compte.";
/// Les etapes du script, dans SON ordre (installer-fitra.ps1, en-tete et appels `Etape-Fitra`) : installation.json les range dans un
/// Hashtable, donc dans un ordre quelconque.
pub const ETAPES: [&str; 11] = ["copie-installateur", "sauvegarde", "minisign", "fonctions-wsl", "reseau-wsl", "distribution", "demarrage-wsl", "linux", "ollama", "taches", "modele"];
/// La fin du journal lue a chaque fois : jamais plus que cela, quelle que soit la taille du fichier.
pub const JOURNAL_MAX_OCTETS: u64 = 64 * 1024;
pub const JOURNAL_MAX_LIGNES: usize = 200;
/// La longueur maximale de la commande d'une valeur Run ou RunOnce (documentation de Microsoft, « Run and RunOnce Registry Keys »).
pub const RUNONCE_MAX: usize = 260;
/// Au-dela, un JSON est refuse (aucun debordement de pile sur un fichier abime).
const PROFONDEUR_MAX: usize = 32;

/// Un programme a lancer : son chemin absolu, ses arguments un par un (std::process les met entre guillemets pour Windows), et des
/// variables d'environnement a AJOUTER.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commande {
    pub programme: String,
    pub arguments: Vec<String>,
    pub environnement: Vec<(String, String)>,
}

// ---------- les chemins (du texte de Windows) ----------

/// Separateurs `\`, sans prefixe `\\?\` (ni `\\?\UNC\`, rendu `\\`), sans `\` final (sauf la racine d'un lecteur, `C:\`).
fn propre(p: &str) -> String {
    let p = p.replace('/', "\\");
    let p = if let Some(r) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{r}")
    } else if let Some(r) = p.strip_prefix(r"\\?\") {
        r.to_string()
    } else {
        p
    };
    let t = p.trim_end_matches('\\');
    if t.len() == 2 && t.as_bytes()[1] == b':' && p.len() > 2 {
        format!("{t}\\")
    } else {
        t.to_string()
    }
}

fn joindre(base: &str, nom: &str) -> String {
    let b = propre(base);
    if b.ends_with('\\') {
        format!("{b}{nom}")
    } else {
        format!("{b}\\{nom}")
    }
}

/// `C:\...` ou `\\serveur\...` (apres `propre`).
fn absolu(p: &str) -> bool {
    let o = p.as_bytes();
    (o.len() >= 3 && o[0].is_ascii_alphabetic() && o[1] == b':' && o[2] == b'\\') || (p.starts_with(r"\\") && p.len() > 2)
}

pub fn fichier_etat(dossier_fitra: &str) -> String {
    joindre(dossier_fitra, "installation.json")
}

pub fn fichier_journal(dossier_fitra: &str) -> String {
    joindre(dossier_fitra, "journal.log")
}

/// Les ressources de l'appli (les .ps1) ne sont JAMAIS dans le dossier Fitra : le script s'y copie (`installateur\`, ou pointe la
/// reprise) et le desinstallateur l'efface en entier. Refuse aussi un chemin relatif, ou un dossier Fitra inconnu.
pub fn ressources_permises(ressources: &str, dossier_fitra: &str) -> Result<(), String> {
    let (r, f) = (propre(ressources).to_lowercase(), propre(dossier_fitra).to_lowercase());
    if !absolu(&r) || !absolu(&f) {
        return Err(format!("chemins non absolus : ressources « {ressources} », dossier Fitra « {dossier_fitra} »"));
    }
    if r == f || r.starts_with(&format!("{}\\", f.trim_end_matches('\\'))) {
        return Err(format!("les scripts de l'appli sont dans le dossier Fitra ({ressources}) : le script s'y copie et le desinstallateur l'efface ; l'appli doit etre installee ailleurs"));
    }
    Ok(())
}

// ---------- 1. l'appel du lanceur ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cible {
    Installer,
    Desinstaller,
}

/// `<powershell> -NoProfile -ExecutionPolicy Bypass -File <ressources>\lancer-en-admin.ps1 installer|desinstaller <arguments du ps1>`,
/// avec FITRA_LANCEUR_CI=1. Chaque argument reste UN argument (std::process le met entre guillemets) : le lanceur les reprend en
/// litteraux PowerShell, donc rien n'y est interprete (`$`, apostrophes, espaces, accents).
pub fn commande_lanceur(powershell: &str, ressources: &str, cible: Cible, arguments_ps1: &[String]) -> Commande {
    let mut arguments: Vec<String> = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"].iter().map(|s| s.to_string()).collect();
    arguments.push(joindre(ressources, LANCEUR));
    arguments.push(match cible {
        Cible::Installer => "installer",
        Cible::Desinstaller => "desinstaller",
    }
    .to_string());
    arguments.extend(arguments_ps1.iter().cloned());
    Commande { programme: powershell.to_string(), arguments, environnement: vec![("FITRA_LANCEUR_CI".into(), "1".into())] }
}

// ---------- 2. installation.json ----------

/// Le statut d'une etape, tel que l'ecrivent `Marquer` et `Etape-Fitra`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Statut {
    EnCours,
    Fait,
    Echoue,
    Saute,
    Autre(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Etape {
    pub id: String,
    pub statut: Statut,
    pub detail: String,
    pub date: String,
}

/// `sortie` d'installation.json : ecrite par `Sortir`, la seule sortie du script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sortie {
    pub code: i64,
    pub message: String,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progression {
    /// les etapes connues dans l'ordre du script, puis les autres dans l'ordre du fichier
    pub etapes: Vec<Etape>,
    pub sortie: Option<Sortie>,
    /// la raison du dernier redemarrage demande (`Demander-Redemarrage`)
    pub redemarrage: Option<String>,
    /// `termine` : la fin heureuse a ete ecrite
    pub termine: bool,
    pub port_cockpit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lecture {
    /// rien de lisible (fichier absent, vide, a moitie ecrit, abime) : l'interface garde ce qu'elle montrait et attend
    EnAttente,
    Lue(Progression),
}

pub fn lire_etat(octets: &[u8]) -> Lecture {
    let o = octets.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(octets);
    let texte = String::from_utf8_lossy(o);
    let Some(Valeur::Objet(racine)) = json(&texte) else { return Lecture::EnAttente };
    let mut p = Progression::default();
    if let Some(Valeur::Objet(etapes)) = champ(&racine, "etapes") {
        let mut connues: Vec<(usize, Etape)> = Vec::new();
        let mut autres = Vec::new();
        for (id, v) in etapes {
            let Valeur::Objet(e) = v else { continue };
            let statut = match texte_de(e, "statut").as_str() {
                "en_cours" => Statut::EnCours,
                "fait" => Statut::Fait,
                "echoue" => Statut::Echoue,
                "saute" => Statut::Saute,
                autre => Statut::Autre(autre.to_string()),
            };
            let etape = Etape { id: id.clone(), statut, detail: texte_de(e, "detail"), date: texte_de(e, "date") };
            match ETAPES.iter().position(|x| x == id) {
                Some(i) => connues.push((i, etape)),
                None => autres.push(etape),
            }
        }
        connues.sort_by_key(|(i, _)| *i);
        p.etapes = connues.into_iter().map(|(_, e)| e).chain(autres).collect();
    }
    if let Some(Valeur::Objet(s)) = champ(&racine, "sortie") {
        if let Some(code) = champ(s, "code").and_then(entier) {
            p.sortie = Some(Sortie { code, message: texte_de(s, "message"), date: texte_de(s, "date") });
        }
    }
    if let Some(Valeur::Objet(r)) = champ(&racine, "redemarrage") {
        p.redemarrage = Some(texte_de(r, "raison"));
    }
    p.termine = matches!(champ(&racine, "termine"), Some(Valeur::Texte(_)));
    if let Some(Valeur::Objet(ports)) = champ(&racine, "ports") {
        p.port_cockpit = champ(ports, "cockpit").and_then(entier).filter(|n| (1..=65535).contains(n)).map(|n| n as u16);
    }
    Lecture::Lue(p)
}

impl Progression {
    /// Les etapes connues finies (faites ou sautees) : la progression montree, sur `ETAPES.len()`.
    pub fn faites(&self) -> usize {
        self.etapes.iter().filter(|e| ETAPES.contains(&e.id.as_str()) && matches!(e.statut, Statut::Fait | Statut::Saute)).count()
    }

    pub fn en_cours(&self) -> Option<&Etape> {
        self.etapes.iter().find(|e| e.statut == Statut::EnCours)
    }

    /// Une fois installe, demarrer = ouvrir le cockpit au port choisi par le script (`ports.cockpit`).
    pub fn adresse_cockpit(&self) -> Option<String> {
        self.port_cockpit.map(|p| format!("http://localhost:{p}/"))
    }
}

/// Un changement a montrer dans l'interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evenement {
    /// `rang` : 1 a `total` pour une etape connue, 0 pour une etape que l'appli ne connait pas
    Etape { id: String, rang: usize, total: usize, statut: Statut, detail: String },
    Redemarrage { raison: String },
    Sortie { code: i64, message: String },
}

/// Ce qui a change entre deux lectures. `avant` est la lecture precedente, ou celle faite AVANT de lancer le script (installation.json
/// survit d'une fois a l'autre : sa vieille sortie n'est pas un evenement). Sans `avant` : tout est neuf.
pub fn evenements(avant: Option<&Progression>, apres: &Progression) -> Vec<Evenement> {
    let mut ev = Vec::new();
    for e in &apres.etapes {
        let vu = avant.and_then(|a| a.etapes.iter().find(|x| x.id == e.id));
        if vu != Some(e) {
            let rang = ETAPES.iter().position(|x| *x == e.id).map(|i| i + 1).unwrap_or(0);
            ev.push(Evenement::Etape { id: e.id.clone(), rang, total: ETAPES.len(), statut: e.statut.clone(), detail: e.detail.clone() });
        }
    }
    if let Some(r) = &apres.redemarrage {
        if avant.and_then(|a| a.redemarrage.as_ref()) != Some(r) {
            ev.push(Evenement::Redemarrage { raison: r.clone() });
        }
    }
    if let Some(s) = sortie_nouvelle(avant, apres) {
        ev.push(Evenement::Sortie { code: s.code, message: s.message.clone() });
    }
    ev
}

/// La sortie ecrite DEPUIS `avant` (code, message ou date differents) : la vieille sortie d'une installation precedente ne compte pas.
pub fn sortie_nouvelle<'a>(avant: Option<&Progression>, apres: &'a Progression) -> Option<&'a Sortie> {
    let s = apres.sortie.as_ref()?;
    if avant.and_then(|a| a.sortie.as_ref()) == Some(s) {
        None
    } else {
        Some(s)
    }
}

/// Au demarrage en `--reprise` : une sortie autre que 10 est deja la fin (la reprise du script a fini avant que l'appli s'ouvre) ;
/// une sortie 10, c'est celle d'avant le redemarrage : on attend la nouvelle.
pub fn fin_deja_connue_en_reprise(p: &Progression) -> Option<&Sortie> {
    p.sortie.as_ref().filter(|s| s.code != 10)
}

// ---------- un lecteur JSON minimal (aucune dependance), qui ne panique jamais ----------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Valeur {
    Nul,
    Booleen(bool),
    Nombre(f64),
    Texte(String),
    Liste(Vec<Valeur>),
    Objet(Vec<(String, Valeur)>),
}

pub(crate) fn champ<'a>(o: &'a [(String, Valeur)], nom: &str) -> Option<&'a Valeur> {
    o.iter().rev().find(|(k, _)| k == nom).map(|(_, v)| v)
}

fn texte_de(o: &[(String, Valeur)], nom: &str) -> String {
    match champ(o, nom) {
        Some(Valeur::Texte(t)) => t.clone(),
        _ => String::new(),
    }
}

fn entier(v: &Valeur) -> Option<i64> {
    match v {
        Valeur::Nombre(n) if n.fract() == 0.0 && n.abs() < 9.0e15 => Some(*n as i64),
        _ => None,
    }
}

/// Tout le texte doit etre UNE valeur JSON (des espaces autour, rien d'autre) ; sinon `None`.
pub(crate) fn json(t: &str) -> Option<Valeur> {
    let mut l = Lecteur { c: t.chars().collect(), i: 0 };
    let v = l.valeur(0)?;
    l.espaces();
    if l.i == l.c.len() {
        Some(v)
    } else {
        None
    }
}

struct Lecteur {
    c: Vec<char>,
    i: usize,
}

impl Lecteur {
    fn espaces(&mut self) {
        while matches!(self.c.get(self.i), Some(' ' | '\t' | '\r' | '\n')) {
            self.i += 1;
        }
    }

    fn mot(&mut self, m: &str, v: Valeur) -> Option<Valeur> {
        for x in m.chars() {
            if self.c.get(self.i) != Some(&x) {
                return None;
            }
            self.i += 1;
        }
        Some(v)
    }

    fn valeur(&mut self, profondeur: usize) -> Option<Valeur> {
        if profondeur > PROFONDEUR_MAX {
            return None;
        }
        self.espaces();
        match *self.c.get(self.i)? {
            '{' => {
                self.i += 1;
                let mut o = Vec::new();
                self.espaces();
                if self.c.get(self.i) == Some(&'}') {
                    self.i += 1;
                    return Some(Valeur::Objet(o));
                }
                loop {
                    self.espaces();
                    let k = self.chaine()?;
                    self.espaces();
                    if self.c.get(self.i) != Some(&':') {
                        return None;
                    }
                    self.i += 1;
                    o.push((k, self.valeur(profondeur + 1)?));
                    self.espaces();
                    match self.c.get(self.i)? {
                        ',' => self.i += 1,
                        '}' => {
                            self.i += 1;
                            return Some(Valeur::Objet(o));
                        }
                        _ => return None,
                    }
                }
            }
            '[' => {
                self.i += 1;
                let mut l = Vec::new();
                self.espaces();
                if self.c.get(self.i) == Some(&']') {
                    self.i += 1;
                    return Some(Valeur::Liste(l));
                }
                loop {
                    l.push(self.valeur(profondeur + 1)?);
                    self.espaces();
                    match self.c.get(self.i)? {
                        ',' => self.i += 1,
                        ']' => {
                            self.i += 1;
                            return Some(Valeur::Liste(l));
                        }
                        _ => return None,
                    }
                }
            }
            '"' => self.chaine().map(Valeur::Texte),
            't' => self.mot("true", Valeur::Booleen(true)),
            'f' => self.mot("false", Valeur::Booleen(false)),
            'n' => self.mot("null", Valeur::Nul),
            '-' | '0'..='9' => {
                let debut = self.i;
                while matches!(self.c.get(self.i), Some('-' | '+' | '.' | 'e' | 'E' | '0'..='9')) {
                    self.i += 1;
                }
                let t: String = self.c[debut..self.i].iter().collect();
                t.parse::<f64>().ok().filter(|n| n.is_finite()).map(Valeur::Nombre)
            }
            _ => None,
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let t: String = self.c.get(self.i..self.i + 4)?.iter().collect();
        self.i += 4;
        if t.chars().all(|c| c.is_ascii_hexdigit()) {
            u32::from_str_radix(&t, 16).ok()
        } else {
            None
        }
    }

    fn chaine(&mut self) -> Option<String> {
        if self.c.get(self.i) != Some(&'"') {
            return None;
        }
        self.i += 1;
        let mut s = String::new();
        loop {
            let c = *self.c.get(self.i)?;
            self.i += 1;
            match c {
                '"' => return Some(s),
                '\\' => {
                    let e = *self.c.get(self.i)?;
                    self.i += 1;
                    match e {
                        '"' | '\\' | '/' => s.push(e),
                        'b' => s.push('\u{8}'),
                        'f' => s.push('\u{c}'),
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        'u' => {
                            let u = self.hex4()?;
                            // une paire UTF-16 (\ud83d\ude00) ; une moitie seule devient le caractere de remplacement
                            if (0xD800..0xDC00).contains(&u) && self.c.get(self.i) == Some(&'\\') && self.c.get(self.i + 1) == Some(&'u') {
                                let garde = self.i;
                                self.i += 2;
                                let bas = self.hex4()?;
                                if (0xDC00..0xE000).contains(&bas) {
                                    s.push(char::from_u32(0x10000 + ((u - 0xD800) << 10) + (bas - 0xDC00)).unwrap_or('\u{FFFD}'));
                                    continue;
                                }
                                self.i = garde;
                            }
                            s.push(char::from_u32(u).unwrap_or('\u{FFFD}'));
                        }
                        _ => return None,
                    }
                }
                // un caractere de controle brut (PowerShell les echappe toujours) est garde : la tolerance avant la rigueur
                c => s.push(c),
            }
        }
    }
}

// ---------- 3. la fin de journal.log ----------

/// Ou commencer a lire pour n'avoir que les `max` derniers octets.
pub fn debut_lecture(taille: u64, max: u64) -> u64 {
    taille.saturating_sub(max)
}

/// Les dernieres lignes d'un morceau de journal. `coupe` : le morceau ne commence pas au debut du fichier, sa premiere ligne est
/// donc coupee et jetee (une seule ligne plus longue que la fenetre : on en garde la fin lisible). Retours chariot retires ; une
/// derniere ligne sans fin de ligne (en cours d'ecriture) est gardee.
pub fn lignes_de_fin(morceau: &[u8], coupe: bool, max_lignes: usize) -> Vec<String> {
    let o = if coupe {
        match morceau.iter().position(|&b| b == b'\n') {
            Some(i) => &morceau[i + 1..],
            None => {
                let debut = morceau.iter().position(|&b| !(0x80..0xC0).contains(&b)).unwrap_or(morceau.len());
                &morceau[debut..]
            }
        }
    } else {
        morceau.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(morceau)
    };
    let texte = String::from_utf8_lossy(o);
    let mut lignes: Vec<String> = texte.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
    if lignes.last().map(|l| l.is_empty()).unwrap_or(false) {
        lignes.pop();
    }
    let debut = lignes.len().saturating_sub(max_lignes);
    lignes.split_off(debut)
}

/// La fin de journal.log, sans jamais lire plus de `max_octets` (le fichier peut grossir sans fin) ; rien s'il ne se lit pas.
pub fn lire_fin_journal(chemin: &std::path::Path, max_octets: u64, max_lignes: usize) -> Vec<String> {
    let lire = || -> std::io::Result<Vec<String>> {
        let mut f = std::fs::File::open(chemin)?;
        let taille = f.metadata()?.len();
        let debut = debut_lecture(taille, max_octets);
        f.seek(SeekFrom::Start(debut))?;
        let mut o = Vec::new();
        f.take(max_octets).read_to_end(&mut o)?;
        Ok(lignes_de_fin(&o, debut > 0, max_lignes))
    };
    lire().unwrap_or_default()
}

// ---------- 4. la ligne de commande ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// l'appli normale
    Fenetre,
    /// `--installer [-- <arguments du ps1>]` : sans fenetre (la CI), le code de sortie de l'appli est celui du script
    Installer(Vec<String>),
    /// `--reprise` : lancee par la valeur RunOnce « Fitra - appli » apres un redemarrage ; elle MONTRE la reprise que fait la tache du script
    /// (elle ne relance pas le script : ce serait une seconde UAC et deux installateurs a la fois)
    Reprise,
}

pub const USAGE: &str = "usage : fitra-logiciel [--installer [-- <arguments de installer-fitra.ps1>] | --reprise]";

/// `arguments` : sans le nom du programme. Tout ce qui n'est pas reconnu est refuse (une faute de frappe en CI ne doit pas ouvrir une
/// fenetre qui attendrait pour rien).
pub fn analyser_ligne(arguments: &[String]) -> Result<Mode, String> {
    let a: Vec<&str> = arguments.iter().map(|s| s.as_str()).collect();
    match a.as_slice() {
        [] => Ok(Mode::Fenetre),
        ["--reprise"] => Ok(Mode::Reprise),
        ["--installer"] => Ok(Mode::Installer(vec![])),
        ["--installer", "--", reste @ ..] => Ok(Mode::Installer(reste.iter().map(|s| s.to_string()).collect())),
        _ => Err(format!("arguments non reconnus : {arguments:?}. {USAGE}")),
    }
}

// ---------- 5. le retour de l'appli apres un redemarrage (RunOnce) ----------

/// `reg add HKCU\...\RunOnce /v "Fitra - appli" /t REG_SZ /d "\"<exe>\" --reprise" /f` : l'appli revient a la prochaine ouverture de
/// session de CET utilisateur, sans elevation, une seule fois. `exe` absolu et sans guillemet ; la commande fait au plus
/// `RUNONCE_MAX` caracteres de Windows (UTF-16).
pub fn poser_reprise_appli(reg: &str, exe: &str) -> Result<Commande, String> {
    if !absolu(&propre(exe)) || exe.contains('"') {
        return Err(format!("chemin de l'appli refuse pour RunOnce : « {exe} »"));
    }
    let commande = format!("\"{exe}\" --reprise");
    let n = commande.encode_utf16().count();
    if n > RUNONCE_MAX {
        return Err(format!("le chemin de l'appli est trop long pour RunOnce ({n} caracteres, {RUNONCE_MAX} au plus)"));
    }
    let arguments = ["add", CLE_RUNONCE, "/v", VALEUR_APPLI, "/t", "REG_SZ", "/d", &commande, "/f"].iter().map(|s| s.to_string()).collect();
    Ok(Commande { programme: reg.to_string(), arguments, environnement: vec![] })
}

/// `reg delete HKCU\...\RunOnce /v "Fitra - appli" /f` (une valeur deja absente rend 1 : l'appelant l'ignore).
pub fn retirer_reprise_appli(reg: &str) -> Commande {
    Commande { programme: reg.to_string(), arguments: ["delete", CLE_RUNONCE, "/v", VALEUR_APPLI, "/f"].iter().map(|s| s.to_string()).collect(), environnement: vec![] }
}

// ---------- 6. le code de sortie ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// 0, confirme par installation.json : ouvrir le cockpit
    Termine,
    /// 10 : redemarrer le PC ; la valeur RunOnce « Fitra - appli » est posee
    Redemarrer,
    /// 31 : le dictionnaire du filtre d'identite manque, echec ferme (une relance n'y change rien)
    FiltreAbsent { message: String },
    /// 4 (lanceur) : l'UAC a ete refusee (ou n'a pas pu s'ouvrir)
    UacRefusee,
    /// 5 (lanceur) : le compte n'est pas administrateur
    CompteNonAdmin,
    /// 2 ou 3 (lanceur) : usage, ou script introuvable a cote du lanceur
    LanceurIncomplet { code: i32 },
    /// 13 (script) : le verrou `Global\Fitra-installation` est tenu, une autre installation ou desinstallation tourne ; le script n'a rien
    /// touche (ni installation.json, ni sa tache de reprise) : l'appli ne touche pas non plus a sa valeur RunOnce
    DejaEnCours,
    /// tout autre code ; `message` : la raison ecrite par le script pour CE code (vide sinon)
    Echec { code: i32, message: String },
    /// 0 sans sortie 0 neuve dans installation.json : le lanceur rend `[int]$p.ExitCode`, et un ExitCode perdu y deviendrait 0
    Incertain,
}

/// `sortie_nouvelle` : celle d'installation.json ecrite pendant ce lancement (`sortie_nouvelle(avant, apres)`).
pub fn action(code: i32, sortie_nouvelle: Option<&Sortie>) -> Action {
    let raison = sortie_nouvelle.filter(|s| s.code == code as i64).map(|s| s.message.clone()).unwrap_or_default();
    match code {
        0 if sortie_nouvelle.map(|s| s.code) == Some(0) => Action::Termine,
        0 => Action::Incertain,
        10 => Action::Redemarrer,
        31 => Action::FiltreAbsent { message: raison },
        CODE_UAC_REFUSEE => Action::UacRefusee,
        CODE_COMPTE_NON_ADMIN => Action::CompteNonAdmin,
        CODE_DEJA_EN_COURS => Action::DejaEnCours,
        2 | 3 => Action::LanceurIncomplet { code },
        _ => Action::Echec { code, message: raison },
    }
}

/// Le sens de chaque code connu : ceux du lanceur, puis le `$Code` de fitra-commun.ps1.
pub fn signification(code: i32) -> Option<&'static str> {
    Some(match code {
        0 => "installation terminée",
        1 => "erreur",
        2 => "lanceur : usage",
        3 => "lanceur : script absent à côté du lanceur",
        4 => "lanceur : demande de Windows (UAC) refusée",
        5 => "lanceur : compte non administrateur",
        10 => "redémarrage demandé",
        12 => "une autre distribution WSL tourne",
        13 => "une installation ou une désinstallation de Fitra est déjà en cours",
        20 => "virtualisation absente ou éteinte",
        30 => "machine non prévue ou droits manquants",
        31 => "dictionnaire du filtre d'identité absent",
        40 => "sources.json refusé",
        41 => "somme SHA-256 fausse",
        42 => "signature minisign fausse",
        43 => "version plus ancienne refusée",
        _ => return None,
    })
}

impl Action {
    pub fn poser_reprise_appli(&self) -> bool {
        *self == Action::Redemarrer
    }

    /// Toute fin autre que « redemarre » retire la valeur RunOnce (comme `Sortir` retire la tache de reprise du script) : si le PC n'a
    /// pas redemarre entre-temps, elle relancerait l'appli pour rien a la prochaine ouverture de session.
    /// Le 13 (deja en cours) ne retire rien non plus : l'autre instance decide de la suite.
    pub fn retirer_reprise_appli(&self) -> bool {
        !self.poser_reprise_appli() && *self != Action::DejaEnCours
    }

    /// Le code de sortie de l'appli en `--installer` : celui du script ; 1 si le succes n'est pas confirme.
    pub fn code_ci(&self) -> i32 {
        match self {
            Action::Termine => 0,
            Action::Redemarrer => 10,
            Action::FiltreAbsent { .. } => 31,
            Action::UacRefusee => CODE_UAC_REFUSEE,
            Action::CompteNonAdmin => CODE_COMPTE_NON_ADMIN,
            Action::DejaEnCours => CODE_DEJA_EN_COURS,
            Action::LanceurIncomplet { code } | Action::Echec { code, .. } => *code,
            Action::Incertain => 1,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Action::Termine => "Fitra est installé.".into(),
            Action::Redemarrer => "Il faut redémarrer le PC : l'installation reprendra toute seule quand tu rouvriras ta session.".into(),
            Action::FiltreAbsent { message } if !message.is_empty() => message.clone(),
            Action::FiltreAbsent { .. } => "Le dictionnaire du filtre d'identité manque : l'installation s'arrête, rien ne doit partir sans lui.".into(),
            Action::UacRefusee => "Windows n'a pas obtenu ton accord : relance l'installation, puis réponds Oui à la demande de Windows.".into(),
            Action::CompteNonAdmin => MESSAGE_COMPTE_NON_ADMIN.into(),
            Action::DejaEnCours => "Une installation ou une désinstallation de Fitra est déjà en cours sur ce PC : attends qu'elle se termine, puis relance si besoin.".into(),
            Action::LanceurIncomplet { code } => format!("Les fichiers d'installation de l'appli sont incomplets (code {code}) : réinstalle l'appli Fitra."),
            Action::Echec { message, .. } if !message.is_empty() => message.clone(),
            Action::Echec { code, .. } => match signification(*code) {
                Some(s) => format!("L'installation s'est arrêtée (code {code} : {s}) : regarde le journal."),
                None => format!("L'installation s'est arrêtée (code {code}) : regarde le journal."),
            },
            Action::Incertain => "L'installation s'est terminée sans dire si elle a réussi : regarde le journal.".into(),
        }
    }
}

// ---------- 7. le branchement dans l'appli (src/windows/installateur.rs) ----------

/// Le code de sortie d'une ligne de commande mal formee (comme le 2 du lanceur).
pub const CODE_USAGE: i32 = 2;

/// Le nom montre de chaque etape du script (meme ordre que `ETAPES`).
pub const NOMS_ETAPES: [&str; 11] = [
    "Copie de l'installateur",
    "Sauvegarde de ton profil et de ta mémoire",
    "Vérificateur des signatures (minisign)",
    "Fonctions de Windows pour Linux (WSL)",
    "Réseau de WSL",
    "La distribution Linux de Fitra",
    "Démarrage de WSL",
    "Fitra dans Linux",
    "Ollama (le cœur local)",
    "Tâches de démarrage",
    "Le modèle du cœur",
];

/// Ce que l'appli fait de sa ligne de commande sous Windows, AVANT celle du Mac (`cli` de lib.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Aiguillage {
    /// ni `--installer` ni `--reprise` : la ligne de commande du Mac, puis la fenetre, suivent leur cours
    Suite,
    /// `--installer [-- <arguments du ps1>]` : sans fenetre, l'appli sort avec le code mappe du script (la CI)
    Installer(Vec<String>),
    /// `--reprise` : la fenetre de progression (elle ne relance jamais le script)
    Reprise,
    /// `--installer` ou `--reprise` mal formes : l'usage et le code 2. JAMAIS la suite : le `--installer` du Mac installerait autrement.
    Usage(String),
}

/// `argv` : la ligne entiere, nom du programme compris.
pub fn aiguiller(argv: &[String]) -> Aiguillage {
    let reste = argv.get(1..).unwrap_or(&[]);
    if !matches!(reste.first().map(|s| s.as_str()), Some("--installer") | Some("--reprise")) {
        return Aiguillage::Suite;
    }
    match analyser_ligne(reste) {
        Ok(Mode::Installer(a)) => Aiguillage::Installer(a),
        Ok(Mode::Reprise) => Aiguillage::Reprise,
        Ok(Mode::Fenetre) => Aiguillage::Suite,
        Err(m) => Aiguillage::Usage(m),
    }
}

/// Les scripts de l'appli : `<dossier des ressources>\windows` (tauri.windows.conf.json les y pose ; sous Windows, le dossier des
/// ressources de Tauri est celui de l'executable).
pub fn ressources_windows(dossier_ressources: &str) -> String {
    joindre(dossier_ressources, "windows")
}

/// Les arguments du script pour une installation lancee depuis la fenetre : le prenom tape (`-Createur`), s'il y en a un.
pub fn arguments_fenetre(createur: &str) -> Vec<String> {
    let c = createur.trim();
    if c.is_empty() {
        vec![]
    } else {
        vec!["-Createur".to_string(), c.to_string()]
    }
}

/// Une installation finie : `termine` ecrit, aucune sortie d'echec depuis, et le port du cockpit connu. Rend ce port.
pub fn port_si_installe(p: &Progression) -> Option<u16> {
    if !p.termine || p.sortie.as_ref().map(|s| s.code != 0).unwrap_or(false) {
        return None;
    }
    p.port_cockpit
}

/// Un pas a montrer dans la page d'installation existante (ui/installateur.html), au format de `installation::Evenement` :
/// `etat` vaut « debut », « fait », « saute » ou « erreur ».
#[derive(Debug, Clone, PartialEq)]
pub struct Pas {
    pub etape: String,
    pub etat: String,
    pub texte: String,
    pub fraction: f64,
}

/// La fraction des etapes connues finies (0 a 1).
pub fn fraction(p: &Progression) -> f64 {
    p.faites() as f64 / ETAPES.len() as f64
}

/// Un changement d'installation.json, dit pour la page.
pub fn pas_de(ev: &Evenement, p: &Progression) -> Pas {
    let (etape, etat, texte) = match ev {
        Evenement::Etape { id, rang, total, statut, detail } => {
            let etat = match statut {
                Statut::Fait => "fait",
                Statut::Saute => "saute",
                Statut::Echoue => "erreur",
                Statut::EnCours | Statut::Autre(_) => "debut",
            };
            let nom = match rang.checked_sub(1).and_then(|i| NOMS_ETAPES.get(i)) {
                Some(n) => format!("Étape {rang} sur {total} : {n}"),
                None => id.clone(),
            };
            let texte = if detail.is_empty() { nom } else { format!("{nom} : {detail}") };
            (id.clone(), etat, texte)
        }
        Evenement::Redemarrage { raison } => ("redemarrage".to_string(), "debut", format!("Redémarrage demandé : {raison}")),
        Evenement::Sortie { code, message } => {
            let texte = if !message.is_empty() {
                message.clone()
            } else {
                i32::try_from(*code).ok().and_then(signification).map(|s| s.to_string()).unwrap_or_else(|| format!("code {code}"))
            };
            ("sortie".to_string(), if *code == 0 { "fait" } else { "erreur" }, texte)
        }
    };
    Pas { etape, etat: etat.to_string(), texte, fraction: fraction(p) }
}

/// La derniere ligne non vide du journal, si elle a change depuis `avant` : elle s'affiche sous l'etape en cours.
pub fn ligne_neuve(avant: Option<&str>, lignes: &[String]) -> Option<String> {
    let derniere = lignes.iter().rev().find(|l| !l.trim().is_empty())?;
    if avant == Some(derniere.as_str()) {
        None
    } else {
        Some(derniere.clone())
    }
}

/// La ligne du journal, dite pour la page : sous l'etape en cours (ou « journal » s'il n'y en a pas).
pub fn pas_journal(ligne: &str, p: &Progression) -> Pas {
    let etape = p.en_cours().map(|e| e.id.clone()).unwrap_or_else(|| "journal".to_string());
    Pas { etape, etat: "debut".to_string(), texte: ligne.to_string(), fraction: fraction(p) }
}

/// Vrai si quelque chose ecoute sur `adresse` avant `delai` : le cockpit dans WSL, a l'adresse du relais (jeton::adresse_amont : l'IP de
/// la VM en NAT, la boucle en miroir). Jamais le port 0.
pub fn repond(adresse: std::net::SocketAddr, delai: std::time::Duration) -> bool {
    if adresse.port() == 0 {
        return false;
    }
    let debut = std::time::Instant::now();
    while debut.elapsed() < delai {
        if std::net::TcpStream::connect_timeout(&adresse, std::time::Duration::from_millis(200)).is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

// ---------- 8. « Lire en ligne » et « Retour » pendant l'installation ----------

/// Les seuls caracteres permis apres `https://fitra.life/` dans l'adresse donnee a l'Explorateur : lettres et chiffres ASCII et `-._~/`.
/// Ni espace ni guillemet (ils couperaient ou fermeraient l'argument), ni virgule (l'Explorateur lit ses options entre virgules), ni `%`,
/// `&`, `^`, `|`, `<`, `>`, `?`, `#`, `@`, `:`. Les pages de la charte (ui/charte.json) n'en ont pas besoin.
fn caractere_de_page(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~/".contains(c)
}

/// `%SystemRoot%\explorer.exe <page>` : l'Explorateur ouvre l'adresse dans le navigateur par defaut de la personne. Seulement une page de
/// `https://fitra.life/`, ecrite avec `caractere_de_page`. L'Explorateur vient de `%SystemRoot%` (absolu, sinon `C:\Windows`), jamais
/// du PATH. Ni `cmd /c start` (un interprete de commandes lirait `&` et `^`), ni `rundll32 url.dll,FileProtocolHandler` (la fin de sa
/// ligne de commande passe brute, guillemets compris, et ce detour est surveille par les antivirus).
pub fn commande_navigateur(systemroot: Option<&str>, page: &str) -> Result<Commande, String> {
    let reste = page.strip_prefix("https://fitra.life/").ok_or_else(|| format!("adresse refusee (pas une page de fitra.life) : {page}"))?;
    if !reste.chars().all(caractere_de_page) {
        return Err(format!("adresse refusee (caractere non permis) : {page}"));
    }
    let racine = systemroot.map(propre).filter(|s| absolu(s)).unwrap_or_else(|| r"C:\Windows".to_string());
    Ok(Commande { programme: joindre(&racine, "explorer.exe"), arguments: vec![page.to_string()], environnement: vec![] })
}

/// Ce que « Retour » rend pendant une installation de Windows : elle n'est PAS arretee. Le script tourne eleve (UAC) et n'a aucun
/// point ou l'on peut lui demander de s'arreter ; le tuer en pleine etape (fonctions de Windows, import de la distribution, .wslconfig)
/// laisserait le PC a moitie prepare. La page le dit ; l'installation va jusqu'a sa fin (puis « pret » ou l'erreur).
pub const MESSAGE_PAS_D_ARRET: &str = "L'installation continue : dans Windows, elle ne s'arrête pas en route (elle tourne avec les droits d'administrateur, et l'arrêter au milieu d'une étape laisserait ton PC à moitié préparé). Elle va jusqu'au bout ; ensuite, tu pourras désinstaller Fitra depuis les Applications installées de Windows.";

/// La reponse de « Retour » sous Windows : `None` si aucune installation (ni reprise) de cette appli ne tourne (le Mac decide alors) ;
/// sinon `(false, message)` : pas arretee, elle continue. Le drapeau d'annulation du Mac n'est jamais pose.
pub fn reponse_arret(installation_en_cours: bool, reprise_suivie: bool) -> Option<(bool, &'static str)> {
    if installation_en_cours || reprise_suivie {
        Some((false, MESSAGE_PAS_D_ARRET))
    } else {
        None
    }
}

// ---------- 9. le jeton du cockpit : lu dans WSL, donne a la SEULE fenetre de l'appli (src/windows/jeton.rs) ----------
//
// La boucle locale ne distingue pas les comptes de Windows (en NAT, WSL republie le port du cockpit sur le localhost de Windows ; en
// miroir, la boucle est partagee) : un AUTRE compte qui lisait une page du cockpit y prenait le jeton de son API. Le cockpit de WSL le
// recoit maintenant de systemd (EnvironmentFile du seul service naissance-cockpit, ecrit par installer-cousin.sh) et ne le met plus dans
// ses pages ; l'appli le lit dans la distribution (la distribution et son disque sont au compte de la personne) et le pose dans SA fenetre.

/// La distribution et l'utilisateur de Fitra (fitra-commun.ps1 : `$NomDistro`, `$Utilisateur`, cree par `useradd -m`, avec sa maison).
pub const DISTRO: &str = "Fitra";
pub const UTILISATEUR_WSL: &str = "fitra";
/// Le fichier du jeton dans la distribution, depuis la maison de l'utilisateur (installer-cousin.sh, `jeton_du_cockpit`) : les
/// hexadecimaux seuls et une fin de ligne, 0600 dans un dossier 0700 ; le cockpit le recoit en fichier ouvert (OpenFile=), pas par son
/// environnement. Hors des chemins sauvegardes (sources.json, `sauvegarde.chemins_wsl`) : jamais copie du cote de Windows.
pub const JETON_WSL: &str = ".config/fitra-jeton/cockpit";
/// L'attente maximale de `wsl.exe` (il peut avoir a demarrer la distribution) ; au-dela, il est arrete par sa poignee.
pub const DELAI_JETON_S: u64 = 20;
/// La sortie lue au plus (la borne du fichier pour le cockpit) : au-dela, c'est autre chose qu'un jeton.
pub const JETON_MAX_OCTETS: usize = 256;
pub const MESSAGE_JETON_ABSENT: &str = "Le jeton du cockpit manque dans la distribution Fitra : relance l'installation de Fitra, elle le pose. La fenêtre de Fitra reste fermée en attendant : sans ce jeton, une autre session de ce PC pourrait commander ton IA.";
pub const MESSAGE_JETON_ILLISIBLE: &str = "Le jeton du cockpit est illisible : relance l'installation de Fitra, elle le remplace. La fenêtre de Fitra reste fermée en attendant : sans ce jeton, une autre session de ce PC pourrait commander ton IA.";
pub const MESSAGE_JETON_DELAI: &str = "La distribution Fitra n'a pas donné le jeton du cockpit à temps (wsl.exe ne répond pas) : ferme Fitra, puis rouvre-le. La fenêtre de Fitra reste fermée en attendant.";

/// `%SystemRoot%\System32\wsl.exe -d Fitra -u fitra --cd ~ --exec /bin/cat <JETON_WSL>` (`--cd ~` : la maison de cet utilisateur, dite
/// par wsl.exe lui-meme) : aucun interprete (ni cmd, ni bash : `--exec` lance cat lui-meme), aucun secret dans la ligne de commande (seulement le chemin du fichier) ; le jeton revient par la sortie standard, un
/// tube de ce seul processus. wsl.exe vient de `%SystemRoot%` (absolu, sinon `C:\Windows`), jamais du PATH.
pub fn commande_jeton(systemroot: Option<&str>) -> Commande {
    let racine = systemroot.map(propre).filter(|r| absolu(r)).unwrap_or_else(|| r"C:\Windows".to_string());
    let arguments = ["-d", DISTRO, "-u", UTILISATEUR_WSL, "--cd", "~", "--exec", "/bin/cat", JETON_WSL].iter().map(|a| a.to_string()).collect();
    Commande { programme: joindre(&racine, r"System32\wsl.exe"), arguments, environnement: vec![] }
}

/// 64 a 128 hexadecimaux minuscules : la regle du cockpit (server.js, partie fermee « jeton » : ^[0-9a-f]{64,128}$).
fn jeton_bien_forme(j: &[u8]) -> bool {
    (64..=128).contains(&j.len()) && j.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// Ce que l'appli fait de la sortie de `commande_jeton`, avec la validation du cockpit : 256 octets au plus, une seule fin de ligne
/// permise (`\n` ou `\r\n`), puis 64 a 128 hexadecimaux minuscules, rien d'autre (l'ancien format « COCKPIT_JETON=... » est refuse). Un
/// code autre que 0 (fichier absent, distribution absente) : absent. Aucun repli : sans jeton, la fenetre ne s'ouvre pas. Un message
/// d'erreur ne cite JAMAIS la sortie (ce pourrait etre un jeton abime).
pub fn lire_jeton(code: Option<i32>, sortie: &[u8]) -> Result<String, &'static str> {
    if code != Some(0) {
        return Err(MESSAGE_JETON_ABSENT);
    }
    // (256 octets au plus, la borne du cockpit : deja tenue, la plus longue forme permise fait 130 octets ; jeton.rs n'en lit pas davantage)
    let j = sortie.strip_suffix(b"\r\n").or_else(|| sortie.strip_suffix(b"\n")).unwrap_or(sortie);
    if jeton_bien_forme(j) {
        Ok(String::from_utf8_lossy(j).into_owned())
    } else {
        Err(MESSAGE_JETON_ILLISIBLE)
    }
}

// ---------- 10. la preuve du cockpit (cockpit::preuve_avec_nonce, commune a toutes les plateformes) ----------
//
// Avant chaque ouverture de sa fenetre, le cockpit prouve qu'il connait le jeton : HMAC-SHA256(jeton, « fitra-preuve:<port>:<nonce> ») pour un
// nonce NEUF (en-tetes X-Fitra-Nonce / X-Fitra-Preuve). Le calcul et la requete sont dans cockpit.rs ; ici, ce qui est propre a Windows :
// le nonce (l'alea du systeme, tire par jeton.rs), l'attente, et le message.

/// L'attente maximale de la preuve (connexion, envoi, reponse) : la boucle locale repond en quelques millisecondes.
pub const DELAI_PREUVE_MS: u64 = 3000;
pub const MESSAGE_PREUVE: &str = "Le cockpit n'a pas prouvé qui il est : la fenêtre de Fitra reste fermée, et son jeton n'est donné à personne. Un autre programme répond peut-être à sa place sur ce port : ferme Fitra, puis rouvre-le.";

/// Le nonce : 32 octets de l'alea du systeme (tires par l'appelant), en hexadecimal minuscule (64 caracteres ; le cockpit en accepte
/// de 32 a 128).
pub fn nonce_hexa(octets: &[u8; 32]) -> String {
    octets.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------- 11. le relais de la fenetre du cockpit (Windows) : la fenetre ne parle qu'a l'appli, l'appli parle au cockpit prouve ----------
//
// Sous Windows, aucun port de la boucle locale n'est sur : un autre compte peut s'asseoir sur celui que republie wslrelay (mesure). La
// fenetre du cockpit charge donc http://fitra-cockpit.localhost/... : WebView2 donne chaque requete a l'appli (WebResourceRequested), jamais
// au reseau. L'appli la relaie au cockpit de WSL sur une connexion PROUVEE (la preuve HMAC du jeton, pour un nonce neuf, sur CETTE
// connexion, avant tout octet qui porte le jeton), y ajoute le jeton en en-tete, et rend la reponse a la fenetre en flux (SSE compris).
// Le jeton n'est JAMAIS dans la page. Ici : la logique (adresses, en-tetes, cadrage HTTP/1.1, preuve sur la connexion), sans dependance ;
// la SHA-256 et le nonce viennent de l'appelant.

pub const HOTE_RELAIS: &str = "fitra-cockpit.localhost";
pub const ORIGINE_RELAIS: &str = "http://fitra-cockpit.localhost";
/// Les en-tetes d'une reponse lus au plus.
pub const ENTETES_MAX_OCTETS: usize = 64 * 1024;
/// Une ligne de taille d'un morceau (chunked) lue au plus.
const LIGNE_MORCEAU_MAX: usize = 1024;
pub const MESSAGE_RELAIS: &str = "Le cockpit ne répond pas, ou n'a pas prouvé qui il est : rien ne lui est envoyé, et son jeton n'est donné à personne.";

/// Le chemin (et la requete) d'une adresse de la fenetre : seulement `http://fitra-cockpit.localhost/...` (ni port, ni utilisateur, ni un
/// autre hote qui commencerait pareil) ; sans le fragment ; aucun caractere de controle ni espace.
pub fn chemin_relaye(uri: &str) -> Option<String> {
    let reste = uri.strip_prefix(ORIGINE_RELAIS)?;
    if !reste.starts_with('/') {
        return None;
    }
    let chemin = reste.split('#').next().unwrap_or(reste);
    if chemin.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return None;
    }
    Some(chemin.to_string())
}

/// Un nom de methode ou d'en-tete HTTP : des « tchar » (RFC 9110), au moins un.
fn est_jeton_http(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Les en-tetes de la page qui ne passent JAMAIS au cockpit (comparaison sans casse).
fn retire_de_la_requete(nom: &str) -> bool {
    let n = nom.to_ascii_lowercase();
    n.starts_with("x-fitra-") || n.starts_with("proxy-") || ["host", "connection", "keep-alive", "te", "trailer", "transfer-encoding", "upgrade", "content-length", "origin", "referer", "x-jeton"].contains(&n.as_str())
}

/// La requete pour le cockpit : la methode et le chemin verifies ; Host = 127.0.0.1:<port du cockpit> (celui qu'il accepte) ; les en-tetes
/// de la page, SAUF ceux de saut (Connection...), Host, Content-Length (recalcule), Origin, Referer et ceux du jeton et de l'identite
/// (X-Jeton, X-Fitra-*) : une page ne peut ni poser un jeton, ni se dire un appareil ; puis X-Jeton = le jeton de l'appli.
pub fn requete_amont(methode: &str, chemin: &str, entetes: &[(String, String)], corps: &[u8], port_cockpit: u16, jeton: &str) -> Result<Vec<u8>, &'static str> {
    if !est_jeton_http(methode) || !chemin.starts_with('/') || chemin.bytes().any(|b| b <= b' ' || b == 0x7f) || !jeton_bien_forme(jeton.as_bytes()) {
        return Err(MESSAGE_RELAIS);
    }
    let mut t = format!("{methode} {chemin} HTTP/1.1\r\nHost: 127.0.0.1:{port_cockpit}\r\n");
    for (nom, valeur) in entetes {
        if !est_jeton_http(nom) || valeur.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(MESSAGE_RELAIS);
        }
        if !retire_de_la_requete(nom) {
            t.push_str(&format!("{nom}: {valeur}\r\n"));
        }
    }
    t.push_str(&format!("X-Jeton: {jeton}\r\n"));
    if !corps.is_empty() || ["POST", "PUT", "PATCH"].contains(&methode) {
        t.push_str(&format!("Content-Length: {}\r\n", corps.len()));
    }
    t.push_str("Connection: keep-alive\r\n\r\n");
    let mut o = t.into_bytes();
    o.extend_from_slice(corps);
    Ok(o)
}

/// Le cadrage du corps d'une reponse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corps {
    Aucun,
    Longueur(u64),
    Morceaux,
    JusquALaFin,
}

/// La tete d'une reponse HTTP/1.x.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tete {
    pub statut: u16,
    pub raison: String,
    pub entetes: Vec<(String, String)>,
    pub corps: Corps,
    /// La connexion peut servir encore (HTTP/1.1, pas « Connection: close », un corps de longueur connue).
    pub garder: bool,
}

/// La tete d'une reponse au debut de `octets` : `Ok(None)` si elle n'est pas encore entiere, `Ok(Some((tete, taille)))`, ou une erreur
/// (trop longue, mal formee, deux Content-Length differents). `tete_seule` : la requete etait un HEAD (pas de corps).
pub fn tete_de_reponse(octets: &[u8], tete_seule: bool) -> Result<Option<(Tete, usize)>, &'static str> {
    let Some(fin) = octets.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if octets.len() > ENTETES_MAX_OCTETS { Err(MESSAGE_RELAIS) } else { Ok(None) };
    };
    if fin > ENTETES_MAX_OCTETS {
        return Err(MESSAGE_RELAIS);
    }
    let texte = std::str::from_utf8(&octets[..fin]).map_err(|_| MESSAGE_RELAIS)?;
    let mut lignes = texte.split("\r\n");
    let etat = lignes.next().unwrap_or("");
    let (version, reste) = etat.split_once(' ').ok_or(MESSAGE_RELAIS)?;
    let un_un = match version {
        "HTTP/1.1" => true,
        "HTTP/1.0" => false,
        _ => return Err(MESSAGE_RELAIS),
    };
    let (code, raison) = reste.split_once(' ').unwrap_or((reste, ""));
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(MESSAGE_RELAIS);
    }
    let statut: u16 = code.parse().map_err(|_| MESSAGE_RELAIS)?;
    let mut entetes = vec![];
    let (mut longueur, mut morceaux, mut fermer) = (None::<u64>, false, !un_un);
    for l in lignes {
        let (nom, valeur) = l.split_once(':').ok_or(MESSAGE_RELAIS)?;
        let (nom, valeur) = (nom.trim().to_string(), valeur.trim().to_string());
        if !est_jeton_http(&nom) {
            return Err(MESSAGE_RELAIS);
        }
        match nom.to_ascii_lowercase().as_str() {
            "content-length" => {
                if valeur.is_empty() || !valeur.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(MESSAGE_RELAIS);
                }
                let n: u64 = valeur.parse().map_err(|_| MESSAGE_RELAIS)?;
                if longueur.is_some_and(|m| m != n) {
                    return Err(MESSAGE_RELAIS);
                }
                longueur = Some(n);
            }
            "transfer-encoding" => {
                if !valeur.to_ascii_lowercase().split(',').map(|c| c.trim()).last().is_some_and(|c| c == "chunked") {
                    return Err(MESSAGE_RELAIS);
                }
                morceaux = true;
            }
            "connection" => fermer = fermer || valeur.to_ascii_lowercase().split(',').any(|c| c.trim() == "close"),
            _ => {}
        }
        entetes.push((nom, valeur));
    }
    let corps = if tete_seule || statut / 100 == 1 || statut == 204 || statut == 304 {
        Corps::Aucun
    } else if morceaux {
        Corps::Morceaux
    } else if let Some(n) = longueur {
        Corps::Longueur(n)
    } else {
        Corps::JusquALaFin
    };
    let garder = !fermer && corps != Corps::JusquALaFin;
    Ok(Some((Tete { statut, raison: raison.to_string(), entetes, corps, garder }, fin + 4)))
}

/// Les en-tetes rendus a la fenetre : sans ceux de saut ni de cadrage (WebView2 recoit le corps deja decoupe), sans la preuve ; une
/// redirection vers le cockpit lui-meme (127.0.0.1, localhost ou [::1], son port) repart sur l'origine du relais.
pub fn entetes_pour_la_fenetre(t: &Tete, port_cockpit: u16) -> Vec<(String, String)> {
    let mut o = vec![];
    for (nom, valeur) in &t.entetes {
        let n = nom.to_ascii_lowercase();
        if ["connection", "keep-alive", "transfer-encoding", "x-fitra-preuve", "trailer", "upgrade"].contains(&n.as_str()) || (n == "content-length" && !matches!(t.corps, Corps::Longueur(_))) {
            continue;
        }
        let mut v = valeur.clone();
        if n == "location" {
            for hote in [format!("http://127.0.0.1:{port_cockpit}"), format!("http://localhost:{port_cockpit}"), format!("http://[::1]:{port_cockpit}")] {
                if let Some(reste) = valeur.strip_prefix(&hote) {
                    if reste.is_empty() || reste.starts_with('/') || reste.starts_with('?') {
                        v = format!("{ORIGINE_RELAIS}{}", if reste.is_empty() { "/" } else { reste });
                    }
                }
            }
        }
        o.push((nom.clone(), v));
    }
    o
}

/// Le decodeur du cadrage « chunked », en flux : chaque appel donne les octets decodes disponibles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Morceaux {
    etat: EtatMorceaux,
    reste: u64,
    ligne: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EtatMorceaux {
    Taille,
    Donnees,
    FinDeDonnees,
    Remorques,
    Fini,
}

impl Default for Morceaux {
    fn default() -> Self {
        Morceaux { etat: EtatMorceaux::Taille, reste: 0, ligne: vec![] }
    }
}

impl Morceaux {
    pub fn fini(&self) -> bool {
        self.etat == EtatMorceaux::Fini
    }
    /// Decode `entree` et ajoute les donnees a `sortie` ; rend le nombre d'octets consommes (apres la fin, le reste n'est pas consomme).
    pub fn avancer(&mut self, entree: &[u8], sortie: &mut Vec<u8>) -> Result<usize, &'static str> {
        let mut i = 0;
        while i < entree.len() && self.etat != EtatMorceaux::Fini {
            match self.etat {
                EtatMorceaux::Taille | EtatMorceaux::Remorques | EtatMorceaux::FinDeDonnees => {
                    self.ligne.push(entree[i]);
                    i += 1;
                    if self.ligne.len() > LIGNE_MORCEAU_MAX {
                        return Err(MESSAGE_RELAIS);
                    }
                    if !self.ligne.ends_with(b"\r\n") {
                        if self.ligne.contains(&b'\n') {
                            return Err(MESSAGE_RELAIS);
                        }
                        continue;
                    }
                    let ligne = std::mem::take(&mut self.ligne);
                    let ligne = &ligne[..ligne.len() - 2];
                    match self.etat {
                        EtatMorceaux::FinDeDonnees => {
                            if !ligne.is_empty() {
                                return Err(MESSAGE_RELAIS);
                            }
                            self.etat = EtatMorceaux::Taille;
                        }
                        EtatMorceaux::Remorques => {
                            if ligne.is_empty() {
                                self.etat = EtatMorceaux::Fini;
                            }
                        }
                        _ => {
                            let taille = ligne.split(|b| *b == b';').next().unwrap_or(&[]);
                            let taille = std::str::from_utf8(taille).map_err(|_| MESSAGE_RELAIS)?.trim();
                            if taille.is_empty() || taille.len() > 10 {
                                return Err(MESSAGE_RELAIS);
                            }
                            self.reste = u64::from_str_radix(taille, 16).map_err(|_| MESSAGE_RELAIS)?;
                            self.etat = if self.reste == 0 { EtatMorceaux::Remorques } else { EtatMorceaux::Donnees };
                        }
                    }
                }
                EtatMorceaux::Donnees => {
                    let n = ((entree.len() - i) as u64).min(self.reste) as usize;
                    sortie.extend_from_slice(&entree[i..i + n]);
                    i += n;
                    self.reste -= n as u64;
                    if self.reste == 0 {
                        self.etat = EtatMorceaux::FinDeDonnees;
                    }
                }
                EtatMorceaux::Fini => {}
            }
        }
        Ok(i)
    }
}

/// La requete de la preuve, sur la connexion qui servira ensuite (gardee ouverte).
pub fn requete_de_preuve_gardee(port_cockpit: u16, nonce: &str) -> String {
    format!("GET /theme.css HTTP/1.1\r\nHost: 127.0.0.1:{port_cockpit}\r\nX-Fitra-Nonce: {nonce}\r\nConnection: keep-alive\r\n\r\n")
}

/// Une reponse lue en flux sur une connexion au cockpit : sa tete, puis ses octets decodes, morceau par morceau.
pub struct Reponse {
    flux: std::net::TcpStream,
    lu: Vec<u8>,
    pub tete: Tete,
    reste: u64,
    morceaux: Morceaux,
    fin: bool,
}

impl Reponse {
    /// Lit la tete (au plus `delai` par lecture) ; `lu` : les octets deja recus sur cette connexion.
    pub fn lire(mut flux: std::net::TcpStream, mut lu: Vec<u8>, tete_seule: bool, delai: std::time::Duration) -> Result<Reponse, &'static str> {
        flux.set_read_timeout(Some(delai)).map_err(|_| MESSAGE_RELAIS)?;
        let mut tampon = [0u8; 8192];
        let (tete, n) = loop {
            if let Some(x) = tete_de_reponse(&lu, tete_seule)? {
                break x;
            }
            match flux.read(&mut tampon) {
                Ok(0) | Err(_) => return Err(MESSAGE_RELAIS),
                Ok(k) => lu.extend_from_slice(&tampon[..k]),
            }
        };
        lu.drain(..n);
        // le corps est un flux (SSE) : plus de delai par lecture ; la fenetre ferme la requete si elle n'en veut plus
        flux.set_read_timeout(None).map_err(|_| MESSAGE_RELAIS)?;
        let reste = if let Corps::Longueur(l) = tete.corps { l } else { 0 };
        Ok(Reponse { flux, lu, fin: tete.corps == Corps::Aucun || tete.corps == Corps::Longueur(0), tete, reste, morceaux: Morceaux::default() })
    }
    /// Les octets decodes suivants du corps ; `None` a la fin. Une lecture qui echoue ou une connexion coupee avant la fin : erreur.
    pub fn suivants(&mut self) -> Result<Option<Vec<u8>>, &'static str> {
        let mut tampon = [0u8; 8192];
        while !self.fin {
            if self.lu.is_empty() {
                match self.flux.read(&mut tampon) {
                    Ok(0) if self.tete.corps == Corps::JusquALaFin => {
                        self.fin = true;
                        return Ok(None);
                    }
                    Ok(0) | Err(_) => return Err(MESSAGE_RELAIS),
                    Ok(k) => self.lu.extend_from_slice(&tampon[..k]),
                }
            }
            let mut sortie = vec![];
            match self.tete.corps {
                Corps::Longueur(_) => {
                    let n = (self.lu.len() as u64).min(self.reste) as usize;
                    sortie.extend(self.lu.drain(..n));
                    self.reste -= n as u64;
                    self.fin = self.reste == 0;
                }
                Corps::Morceaux => {
                    let n = self.morceaux.avancer(&self.lu, &mut sortie)?;
                    self.lu.drain(..n);
                    self.fin = self.morceaux.fini();
                }
                Corps::JusquALaFin => sortie.append(&mut self.lu),
                Corps::Aucun => self.fin = true,
            }
            if !sortie.is_empty() {
                return Ok(Some(sortie));
            }
        }
        Ok(None)
    }
    /// La connexion, si la reponse est lue jusqu'au bout et qu'elle peut servir encore (avec les octets deja recus au-dela).
    pub fn rendre(self) -> Option<(std::net::TcpStream, Vec<u8>)> {
        if self.fin && self.tete.garder {
            Some((self.flux, self.lu))
        } else {
            None
        }
    }
}

/// Une connexion PROUVEE au cockpit : connexion, puis sur ELLE la preuve (GET /theme.css, nonce), puis la reponse lue en entier ; `Ok`
/// seulement pour un 200 qui porte EXACTEMENT `attendue` dans X-Fitra-Preuve et qui garde la connexion. Rien qui porte le jeton n'est envoye
/// avant ; un faux cockpit ne recoit que le nonce.
pub fn connexion_prouvee(adresse: std::net::SocketAddr, port_cockpit: u16, nonce: &str, attendue: &str, delai: std::time::Duration) -> Result<(std::net::TcpStream, Vec<u8>), &'static str> {
    use std::io::Write;
    let mut flux = std::net::TcpStream::connect_timeout(&adresse, delai).map_err(|_| MESSAGE_RELAIS)?;
    flux.set_write_timeout(Some(delai)).map_err(|_| MESSAGE_RELAIS)?;
    flux.write_all(requete_de_preuve_gardee(port_cockpit, nonce).as_bytes()).map_err(|_| MESSAGE_RELAIS)?;
    let mut r = Reponse::lire(flux, vec![], false, delai)?;
    let preuves: Vec<&String> = r.tete.entetes.iter().filter(|(n, _)| n.eq_ignore_ascii_case("x-fitra-preuve")).map(|(_, v)| v).collect();
    let bonne = r.tete.statut == 200 && preuves.len() == 1 && preuves[0].len() == attendue.len() && preuves[0].bytes().zip(attendue.bytes()).fold(0u8, |e, (a, b)| e | (a ^ b)) == 0;
    if !bonne {
        return Err(MESSAGE_RELAIS);
    }
    r.flux.set_read_timeout(Some(delai)).map_err(|_| MESSAGE_RELAIS)?;
    while r.suivants()?.is_some() {}
    r.rendre().ok_or(MESSAGE_RELAIS)
}

// ---------- 12. ou joindre le cockpit : l'IP de la VM en NAT, la boucle locale en miroir ----------

/// Le reseau de WSL pose par installer-fitra.ps1 (/etc/fitra/reseau.env : FITRA_OLLAMA_MODE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reseau {
    Nat,
    Miroir,
}

pub const RESEAU_ENV: &str = "/etc/fitra/reseau.env";
pub const MESSAGE_AMONT: &str = "Fitra ne sait pas ou joindre son cockpit dans la distribution (le reseau de WSL ou l'adresse de la VM est illisible) : relance l'installation de Fitra.";

/// `wsl.exe -d Fitra -u fitra --exec /bin/cat /etc/fitra/reseau.env` (aucun interprete, wsl.exe de System32).
pub fn commande_reseau(systemroot: Option<&str>) -> Commande {
    let mut c = commande_jeton(systemroot);
    c.arguments = ["-d", DISTRO, "-u", UTILISATEUR_WSL, "--exec", "/bin/cat", RESEAU_ENV].iter().map(|a| a.to_string()).collect();
    c
}

/// `wsl.exe -d Fitra -u fitra --exec /bin/ip -4 -o addr show dev eth0` : l'IPv4 de la VM (celle ou le cockpit ecoute AUSSI en NAT,
/// COCKPIT_ECOUTE_VM=1 : la premiere IPv4 d'eth0).
pub fn commande_ip_vm(systemroot: Option<&str>) -> Commande {
    let mut c = commande_jeton(systemroot);
    c.arguments = ["-d", DISTRO, "-u", UTILISATEUR_WSL, "--exec", "/bin/ip", "-4", "-o", "addr", "show", "dev", "eth0"].iter().map(|a| a.to_string()).collect();
    c
}

/// Le reseau dit par reseau.env : EXACTEMENT une ligne FITRA_OLLAMA_MODE=nat ou =miroir ; sinon rien.
pub fn reseau_de(reseau_env: &str) -> Option<Reseau> {
    let valeurs: Vec<&str> = reseau_env.lines().filter_map(|l| l.strip_suffix('\r').unwrap_or(l).strip_prefix("FITRA_OLLAMA_MODE=")).collect();
    match valeurs.as_slice() {
        ["nat"] => Some(Reseau::Nat),
        ["miroir"] => Some(Reseau::Miroir),
        _ => None,
    }
}

/// La premiere IPv4 de la sortie de `ip -4 -o addr show dev eth0` (« inet A.B.C.D/N ») ; ni boucle locale, ni adresse generique,
/// ni multidiffusion, ni diffusion.
pub fn ip_vm_de(sortie: &str) -> Option<std::net::Ipv4Addr> {
    let mut mots = sortie.split_whitespace();
    mots.find(|m| *m == "inet")?;
    let (adresse, masque) = mots.next()?.split_once('/')?;
    if masque.is_empty() || !masque.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ip: std::net::Ipv4Addr = adresse.parse().ok()?;
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        return None;
    }
    Some(ip)
}

/// L'adresse du cockpit pour le relais : en NAT, l'IP de la VM ; en miroir, 127.0.0.1 (la boucle est partagee). Jamais une autre.
pub fn adresse_amont(reseau: Reseau, ip_vm: Option<std::net::Ipv4Addr>, port_cockpit: u16) -> Option<std::net::SocketAddr> {
    match reseau {
        Reseau::Nat => ip_vm.map(|ip| std::net::SocketAddr::from((ip, port_cockpit))),
        Reseau::Miroir => Some(std::net::SocketAddr::from(([127, 0, 0, 1], port_cockpit))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    const PS: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
    const REG: &str = r"C:\Windows\System32\reg.exe";

    /// Un installation.json comme l'ecrit Windows PowerShell 5.1 (`ConvertTo-Json -Depth 8` d'un Hashtable : ordre des cles quelconque,
    /// deux espaces apres les deux-points, apostrophe en \u0027, chevrons en \u003c \u003e). Reconstitue d'apres fitra-commun.ps1 et
    /// installer-fitra.ps1 (Ecrire-Etat, Marquer, Etape-Fitra, Sortir, Demander-Redemarrage, Ports-Choisis) : jamais lu sur une vraie machine.
    const ETAT_10: &str = "{\r\n    \"redemarrage\":  {\r\n                        \"date\":  \"jour-essai 21:10:02\",\r\n                        \"raison\":  \"activation de WSL2\"\r\n                    },\r\n    \"etapes\":  {\r\n                   \"sauvegarde\":  {\r\n                                      \"statut\":  \"fait\",\r\n                                      \"date\":  \"jour-essai 21:09:58\",\r\n                                      \"detail\":  \"\"\r\n                                  },\r\n                   \"fonctions-wsl\":  {\r\n                                         \"statut\":  \"en_cours\",\r\n                                         \"groupe\":  \"wsl\",\r\n                                         \"date\":  \"jour-essai 21:10:00\",\r\n                                         \"detail\":  \"WSL2 : activer la plateforme\"\r\n                                     },\r\n                   \"copie-installateur\":  {\r\n                                              \"statut\":  \"fait\",\r\n                                              \"date\":  \"jour-essai 21:09:57\",\r\n                                              \"detail\":  \"deja en place\"\r\n                                          },\r\n                   \"minisign\":  {\r\n                                    \"statut\":  \"saute\",\r\n                                    \"date\":  \"jour-essai 21:09:59\",\r\n                                    \"detail\":  \"essai\"\r\n                                }\r\n               },\r\n    \"version\":  1,\r\n    \"parametres\":  {\r\n                       \"sources\":  \"C:\\\\Users\\\\\u{c9}lise O\\u0027Neil\\\\AppData\\\\Local\\\\Fitra\\\\installateur\\\\sources.json\",\r\n                       \"sansmodele\":  false,\r\n                       \"createur\":  \"\"\r\n                   },\r\n    \"ports\":  {\r\n                  \"ollama\":  11435,\r\n                  \"cockpit\":  4318\r\n              },\r\n    \"sortie\":  {\r\n                   \"message\":  \"Redemarre le PC maintenant (activation de WSL2) : l\\u0027installation reprendra \\u003ctoute seule\\u003e.\",\r\n                   \"code\":  10,\r\n                   \"date\":  \"jour-essai 21:10:02\"\r\n               }\r\n}\r\n";

    fn lue(o: &[u8]) -> Progression {
        match lire_etat(o) {
            Lecture::Lue(p) => p,
            Lecture::EnAttente => panic!("illisible : {}", String::from_utf8_lossy(o)),
        }
    }

    fn etape(id: &str, statut: Statut, date: &str) -> Etape {
        Etape { id: id.into(), statut, detail: String::new(), date: date.into() }
    }

    fn sortie(code: i64, date: &str) -> Sortie {
        Sortie { code, message: format!("message {code}"), date: date.into() }
    }

    // ---------- 1. l'appel du lanceur ----------

    #[test]
    fn le_lanceur_est_appele_par_powershell_avec_le_chemin_entier_en_un_seul_argument() {
        let c = commande_lanceur(PS, r"C:\Users\Élise O'Neil\AppData\Local\Programs\Fitra & co\ressources", Cible::Installer, &s(&["-Sources", r"D:\mes essais\l'été\sources.json", "-Coeur", "local"]));
        assert_eq!(c.programme, PS);
        assert_eq!(
            c.arguments,
            s(&["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", r"C:\Users\Élise O'Neil\AppData\Local\Programs\Fitra & co\ressources\lancer-en-admin.ps1", "installer", "-Sources", r"D:\mes essais\l'été\sources.json", "-Coeur", "local"])
        );
        assert_eq!(c.environnement, vec![("FITRA_LANCEUR_CI".to_string(), "1".to_string())], "sans pause, et le code du script revient");
    }

    #[test]
    fn le_lanceur_sait_desinstaller_et_ne_double_pas_le_separateur() {
        let c = commande_lanceur(PS, r"C:\Program Files\Fitra\", Cible::Desinstaller, &[]);
        assert_eq!(c.arguments, s(&["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", r"C:\Program Files\Fitra\lancer-en-admin.ps1", "desinstaller"]));
        let c = commande_lanceur(PS, "C:/Program Files/Fitra/", Cible::Installer, &[]);
        assert_eq!(c.arguments[4], r"C:\Program Files\Fitra\lancer-en-admin.ps1", "separateurs de Windows");
    }

    #[test]
    fn le_prefixe_long_de_windows_est_retire_du_chemin_du_lanceur() {
        // Tauri peut rendre son dossier de ressources en \\?\C:\... : Windows PowerShell 5.1 lit mal ce prefixe avec -File
        let c = commande_lanceur(PS, r"\\?\C:\Users\x\AppData\Local\Programs\Fitra", Cible::Installer, &[]);
        assert_eq!(c.arguments[4], r"C:\Users\x\AppData\Local\Programs\Fitra\lancer-en-admin.ps1");
        let c = commande_lanceur(PS, r"\\?\UNC\serveur\partage\Fitra", Cible::Installer, &[]);
        assert_eq!(c.arguments[4], r"\\serveur\partage\Fitra\lancer-en-admin.ps1");
    }

    #[test]
    fn les_arguments_du_ps1_passent_tels_quels_un_par_un_et_temoin() {
        let bizarres = s(&["-Createur", "Zoé d'Arc $env:X `n \"guillemets\"", "-Reprise", "", "a b"]);
        let c = commande_lanceur(PS, r"C:\R", Cible::Installer, &bizarres);
        assert_eq!(&c.arguments[6..], &bizarres[..], "rien n'est decoupe, rien n'est interprete (le lanceur les met en litteraux)");
        assert_eq!(c.arguments.len(), 6 + bizarres.len());
    }

    #[test]
    fn les_ressources_ne_sont_jamais_dans_le_dossier_fitra_et_temoin() {
        let f = r"C:\Users\x\AppData\Local\Fitra";
        assert!(ressources_permises(r"C:\Users\x\AppData\Local\Programs\Fitra", f).is_ok());
        assert!(ressources_permises(r"C:\Users\x\AppData\Local\Fitra-appli\ressources", f).is_ok(), "un voisin au meme debut n'est pas dedans");
        // le ps1 se copie dans <Fitra>\installateur (la reprise y pointe) et le desinstallateur efface <Fitra> en entier
        for r in [r"C:\Users\x\AppData\Local\Fitra\installateur", r"c:\users\X\appdata\local\fitra\Installateur\", r"C:\Users\x\AppData\Local\Fitra", r"C:/users/x/AppData/Local/Fitra/_up_/windows", r"\\?\C:\Users\x\AppData\Local\Fitra\_up_"] {
            assert!(ressources_permises(r, f).is_err(), "{r}");
        }
        assert!(ressources_permises(r"Programs\Fitra", f).is_err(), "relatif : refuse");
        assert!(ressources_permises(r"C:\Programs\Fitra", "").is_err(), "dossier Fitra inconnu : refuse");
    }

    #[test]
    fn installation_json_et_journal_log_sont_dans_le_dossier_fitra() {
        assert_eq!(fichier_etat(r"C:\Users\x\AppData\Local\Fitra"), r"C:\Users\x\AppData\Local\Fitra\installation.json");
        assert_eq!(fichier_journal(r"C:\Users\x\AppData\Local\Fitra\"), r"C:\Users\x\AppData\Local\Fitra\journal.log");
    }

    // ---------- 2. installation.json ----------

    #[test]
    fn installation_json_ecrit_par_powershell_se_lit_etapes_dans_l_ordre_du_script() {
        let p = lue(ETAT_10.as_bytes());
        let ids: Vec<&str> = p.etapes.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["copie-installateur", "sauvegarde", "minisign", "fonctions-wsl"], "l'ordre du script, pas celui du fichier");
        assert_eq!(p.etapes[0], Etape { id: "copie-installateur".into(), statut: Statut::Fait, detail: "deja en place".into(), date: "jour-essai 21:09:57".into() });
        assert_eq!(p.etapes[2].statut, Statut::Saute);
        assert_eq!(p.etapes[3].statut, Statut::EnCours);
        assert_eq!(p.faites(), 3, "fait et saute comptent");
        assert_eq!(p.en_cours().map(|e| e.id.as_str()), Some("fonctions-wsl"));
        assert_eq!(p.sortie, Some(Sortie { code: 10, message: "Redemarre le PC maintenant (activation de WSL2) : l'installation reprendra <toute seule>.".into(), date: "jour-essai 21:10:02".into() }));
        assert_eq!(p.redemarrage.as_deref(), Some("activation de WSL2"));
        assert_eq!(p.port_cockpit, Some(4318));
        assert_eq!(p.adresse_cockpit().as_deref(), Some("http://localhost:4318/"));
        assert!(!p.termine);
    }

    #[test]
    fn une_etape_inconnue_vient_apres_les_connues_et_un_echec_se_lit() {
        let j = r#"{"etapes":{"nouvelle-etape":{"statut":"fait","date":"d","detail":""},"linux":{"statut":"echoue","date":"d2","detail":"tar : code 2"},"x":{"statut":"bizarre"}},"termine":"jour-essai 22:00:00"}"#;
        let p = lue(j.as_bytes());
        let ids: Vec<&str> = p.etapes.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["linux", "nouvelle-etape", "x"]);
        assert_eq!(p.etapes[0].statut, Statut::Echoue);
        assert_eq!(p.etapes[0].detail, "tar : code 2");
        assert_eq!(p.etapes[2].statut, Statut::Autre("bizarre".into()));
        assert_eq!(p.faites(), 0, "seules les etapes connues comptent dans la progression");
        assert!(p.termine);
        assert_eq!(p.port_cockpit, None);
        assert_eq!(p.adresse_cockpit(), None);
    }

    #[test]
    fn la_marque_utf8_les_echappements_et_les_paires_utf16_se_lisent() {
        let mut o = vec![0xEF, 0xBB, 0xBF];
        o.extend_from_slice(br#"{"sortie":{"code":31,"message":"\u00e9t\u00E9 \ud83d\ude00 \"x\" \\ \/ \b\f\n\r\t","date":"d"}}"#);
        let p = lue(&o);
        assert_eq!(p.sortie.unwrap().message, "été \u{1F600} \"x\" \\ / \u{8}\u{c}\n\r\t");
        let p = lue(b"{\"sortie\":{\"code\":1,\"message\":\"a\tb\nc\"}}");
        assert_eq!(p.sortie.unwrap().message, "a\tb\nc", "un caractere de controle brut est tolere");
    }

    #[test]
    fn un_fichier_a_moitie_ecrit_vide_ou_illisible_donne_en_attente_sans_panique() {
        for o in [&b""[..], b"   ", b"{", b"{\"etapes\":{", b"null", b"[]", b"\"texte\"", b"{} {}", b"{\"a\":1,}", b"\xff\xfe{\x00", b"{\"a\":tru}", b"{\"a\":\"\\u12\"}", b"{\"a\":01x}"] {
            assert_eq!(lire_etat(o), Lecture::EnAttente, "{}", String::from_utf8_lossy(o));
        }
        // chaque debut du vrai fichier (ce que verrait une lecture pendant l'ecriture) : jamais de panique, jamais un faux etat
        let b = ETAT_10.as_bytes();
        for n in 0..b.len() {
            let r = lire_etat(&b[..n]);
            if n < b.trim_ascii_end().len() {
                assert_eq!(r, Lecture::EnAttente, "coupe a {n}");
            }
        }
        // et des octets au hasard (graine fixe)
        let mut x: u64 = 0x2545F4914F6CDD1D;
        for _ in 0..3000 {
            let mut v = Vec::new();
            for _ in 0..(x % 64) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let alphabet = b"{}[]\":,\\u0aetrfn1-. ";
                v.push(alphabet[(x % alphabet.len() as u64) as usize]);
            }
            let _ = lire_etat(&v);
        }
    }

    #[test]
    fn une_imbrication_trop_profonde_est_refusee_sans_debordement_de_pile() {
        let profond = "[".repeat(100_000);
        assert_eq!(lire_etat(profond.as_bytes()), Lecture::EnAttente);
        let objets = "{\"a\":".repeat(100_000);
        assert_eq!(lire_etat(objets.as_bytes()), Lecture::EnAttente);
    }

    #[test]
    fn des_types_inattendus_sont_ignores_sans_tout_rejeter() {
        let j = r#"{"etapes":[1,2],"sortie":{"code":"dix","message":3},"ports":{"cockpit":70000},"redemarrage":"oui"}"#;
        let p = lue(j.as_bytes());
        assert!(p.etapes.is_empty());
        assert_eq!(p.sortie, None, "une sortie sans code lisible n'est pas une sortie");
        assert_eq!(p.port_cockpit, None, "hors des ports");
        assert_eq!(p.redemarrage, None);
        let j = r#"{"sortie":{"code":0},"ports":{"cockpit":0}}"#;
        let p = lue(j.as_bytes());
        assert_eq!(p.sortie, Some(Sortie { code: 0, message: String::new(), date: String::new() }));
        assert_eq!(p.port_cockpit, None, "le port 0 n'est pas un port");
        let p = lue(br#"{"sortie":{"code":10.5}}"#);
        assert_eq!(p.sortie, None, "un code non entier n'est pas un code");
        let p = lue(br#"{"ports":{"cockpit":65535}}"#);
        assert_eq!(p.port_cockpit, Some(65535));
    }

    #[test]
    fn les_evenements_disent_ce_qui_a_change_depuis_la_lecture_precedente() {
        let mut avant = Progression::default();
        avant.etapes = vec![etape("copie-installateur", Statut::Fait, "1"), etape("sauvegarde", Statut::EnCours, "2")];
        avant.sortie = Some(sortie(10, "hier"));
        let mut apres = avant.clone();
        apres.etapes[1] = etape("sauvegarde", Statut::Fait, "3");
        apres.etapes.push(etape("minisign", Statut::EnCours, "4"));
        let ev = evenements(Some(&avant), &apres);
        assert_eq!(
            ev,
            vec![
                Evenement::Etape { id: "sauvegarde".into(), rang: 2, total: 11, statut: Statut::Fait, detail: String::new() },
                Evenement::Etape { id: "minisign".into(), rang: 3, total: 11, statut: Statut::EnCours, detail: String::new() },
            ],
            "la vieille sortie (avant le lancement) n'est pas un evenement"
        );
        assert!(evenements(Some(&apres), &apres).is_empty(), "rien de neuf : rien");
        let mut fin = apres.clone();
        fin.sortie = Some(sortie(0, "maintenant"));
        assert_eq!(evenements(Some(&apres), &fin), vec![Evenement::Sortie { code: 0, message: "message 0".into() }]);
        let mut redem = apres.clone();
        redem.redemarrage = Some("activation de WSL2".into());
        assert_eq!(evenements(Some(&apres), &redem), vec![Evenement::Redemarrage { raison: "activation de WSL2".into() }]);
        assert!(evenements(Some(&redem), &redem).is_empty(), "un redemarrage deja montre ne revient pas a chaque lecture");
    }

    #[test]
    fn sans_lecture_precedente_tout_est_neuf_et_une_etape_inconnue_a_le_rang_zero() {
        let mut p = Progression::default();
        p.etapes = vec![etape("modele", Statut::EnCours, "1"), etape("ajout", Statut::Fait, "2")];
        p.sortie = Some(sortie(1, "d"));
        assert_eq!(
            evenements(None, &p),
            vec![
                Evenement::Etape { id: "modele".into(), rang: 11, total: 11, statut: Statut::EnCours, detail: String::new() },
                Evenement::Etape { id: "ajout".into(), rang: 0, total: 11, statut: Statut::Fait, detail: String::new() },
                Evenement::Sortie { code: 1, message: "message 1".into() },
            ]
        );
    }

    #[test]
    fn une_sortie_n_est_nouvelle_que_si_elle_differe_de_celle_d_avant_le_lancement() {
        let mut avant = Progression::default();
        avant.sortie = Some(sortie(10, "hier"));
        let mut apres = avant.clone();
        assert_eq!(sortie_nouvelle(Some(&avant), &apres), None, "la sortie d'hier est encore la");
        apres.sortie = Some(sortie(10, "aujourd'hui"));
        assert_eq!(sortie_nouvelle(Some(&avant), &apres).map(|s| s.code), Some(10), "meme code, autre date : nouvelle");
        apres.sortie = Some(sortie(0, "hier"));
        assert_eq!(sortie_nouvelle(Some(&avant), &apres).map(|s| s.code), Some(0), "autre code, meme seconde : nouvelle");
        assert_eq!(sortie_nouvelle(None, &apres).map(|s| s.code), Some(0), "pas de fichier avant : toute sortie est nouvelle");
        apres.sortie = None;
        assert_eq!(sortie_nouvelle(None, &apres), None);
    }

    #[test]
    fn en_reprise_une_sortie_autre_que_10_est_deja_la_fin() {
        let mut p = Progression::default();
        assert_eq!(fin_deja_connue_en_reprise(&p), None, "rien d'ecrit : on attend");
        p.sortie = Some(sortie(10, "d"));
        assert_eq!(fin_deja_connue_en_reprise(&p), None, "10 : la reprise n'a pas encore fini");
        p.sortie = Some(sortie(0, "d"));
        assert_eq!(fin_deja_connue_en_reprise(&p).map(|s| s.code), Some(0));
        p.sortie = Some(sortie(31, "d"));
        assert_eq!(fin_deja_connue_en_reprise(&p).map(|s| s.code), Some(31));
    }

    // ---------- 3. journal.log ----------

    #[test]
    fn la_lecture_du_journal_commence_au_plus_max_octets_avant_la_fin() {
        assert_eq!(debut_lecture(10, 64), 0);
        assert_eq!(debut_lecture(64, 64), 0);
        assert_eq!(debut_lecture(1_000_000, 64), 1_000_000 - 64);
        assert_eq!(debut_lecture(0, 0), 0);
    }

    #[test]
    fn la_fin_du_journal_jette_la_ligne_coupee_les_retours_chariot_et_garde_les_dernieres() {
        let j = "jour-essai 21:09:57 [INFO] [copie-installateur] Copie\r\n   | sortie brute\r\njour-essai 21:10:02 [ERREUR] Redémarre le PC\r\n";
        assert_eq!(lignes_de_fin(j.as_bytes(), false, 10), s(&["jour-essai 21:09:57 [INFO] [copie-installateur] Copie", "   | sortie brute", "jour-essai 21:10:02 [ERREUR] Redémarre le PC"]));
        assert_eq!(lignes_de_fin(j.as_bytes(), false, 2), s(&["   | sortie brute", "jour-essai 21:10:02 [ERREUR] Redémarre le PC"]));
        assert_eq!(lignes_de_fin(&j.as_bytes()[5..], true, 10), s(&["   | sortie brute", "jour-essai 21:10:02 [ERREUR] Redémarre le PC"]), "le debut coupe est jete");
        assert_eq!(lignes_de_fin(j.as_bytes(), false, 0), Vec::<String>::new());
        // une coupe au milieu d'un caractere : jamais de panique, et la ligne coupee est jetee
        let e = "é\nfin\n".as_bytes();
        assert_eq!(lignes_de_fin(&e[1..], true, 10), s(&["fin"]));
        // une ligne en cours d'ecriture (sans fin de ligne) est montree
        assert_eq!(lignes_de_fin(b"a\nb", false, 10), s(&["a", "b"]));
        // la marque UTF-8 du debut de fichier
        assert_eq!(lignes_de_fin(b"\xEF\xBB\xBFa\n", false, 10), s(&["a"]));
        // coupe sans aucune fin de ligne : une seule ligne plus longue que la fenetre, on en montre la fin lisible
        assert_eq!(lignes_de_fin("\u{e9}abc".as_bytes()[1..].as_ref(), true, 10), s(&["abc"]));
        assert_eq!(lignes_de_fin(b"", true, 10), Vec::<String>::new());
    }

    #[test]
    fn le_journal_lu_sur_le_disque_est_borne_en_taille() {
        let d = std::env::temp_dir().join(format!("fitra-exe-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("journal.log");
        let mut t = String::new();
        for i in 0..10_000 {
            t.push_str(&format!("jour-essai 21:10:02 [INFO] ligne {i}\r\n"));
        }
        std::fs::write(&f, &t).unwrap();
        let l = lire_fin_journal(&f, 1024, 1000);
        assert_eq!(l.last().map(|x| x.as_str()), Some("jour-essai 21:10:02 [INFO] ligne 9999"));
        assert!(l.len() < 40, "1 Ko seulement : {} lignes", l.len());
        assert!(l.iter().all(|x| x.starts_with("jour-essai 21:10:02 [INFO] ligne ")), "aucune ligne coupee : {:?}", l.first());
        let l = lire_fin_journal(&f, 1024, 3);
        assert_eq!(l, s(&["jour-essai 21:10:02 [INFO] ligne 9997", "jour-essai 21:10:02 [INFO] ligne 9998", "jour-essai 21:10:02 [INFO] ligne 9999"]));
        std::fs::write(&f, "court\n").unwrap();
        assert_eq!(lire_fin_journal(&f, 1024, 10), s(&["court"]), "un petit fichier : lu du debut, rien de jete");
        assert_eq!(lire_fin_journal(&d.join("absent.log"), 1024, 10), Vec::<String>::new(), "pas de journal : rien");
        std::fs::remove_dir_all(&d).unwrap();
    }

    // ---------- 4. la ligne de commande ----------

    #[test]
    fn la_ligne_de_commande_reconnait_installer_reprise_et_la_fenetre() {
        assert_eq!(analyser_ligne(&[]), Ok(Mode::Fenetre));
        assert_eq!(analyser_ligne(&s(&["--installer"])), Ok(Mode::Installer(vec![])));
        assert_eq!(analyser_ligne(&s(&["--installer", "--"])), Ok(Mode::Installer(vec![])));
        assert_eq!(
            analyser_ligne(&s(&["--installer", "--", "-Sources", r"C:\essai\l'été\sources.json", "-Coeur", "local", "-Reseau", "nat", "--reprise", "--"])),
            Ok(Mode::Installer(s(&["-Sources", r"C:\essai\l'été\sources.json", "-Coeur", "local", "-Reseau", "nat", "--reprise", "--"]))),
            "apres --, tout est au ps1, meme ce qui ressemble a nos options"
        );
        assert_eq!(analyser_ligne(&s(&["--reprise"])), Ok(Mode::Reprise));
    }

    #[test]
    fn la_ligne_de_commande_refuse_ce_qu_elle_ne_connait_pas() {
        for a in [vec!["--installr"], vec!["--installer", "-Sources", "x"], vec!["--reprise", "--installer"], vec!["--installer", "--reprise"], vec!["--reprise", "x"], vec!["x"], vec!["--"], vec![""]] {
            let e = analyser_ligne(&s(&a)).unwrap_err();
            assert!(e.contains("--installer") && e.contains("--reprise"), "{a:?} : l'erreur montre l'usage : {e}");
        }
    }

    // ---------- 5. le retour de l'appli apres un redemarrage (RunOnce) ----------

    #[test]
    fn la_reprise_de_l_appli_se_pose_dans_runonce_de_l_utilisateur() {
        let c = poser_reprise_appli(REG, r"C:\Users\Élise O'Neil\AppData\Local\Programs\Fitra\fitra-logiciel.exe").unwrap();
        assert_eq!(c.programme, REG);
        assert_eq!(
            c.arguments,
            s(&["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce", "/v", "Fitra - appli", "/t", "REG_SZ", "/d", r#""C:\Users\Élise O'Neil\AppData\Local\Programs\Fitra\fitra-logiciel.exe" --reprise"#, "/f"])
        );
        assert!(c.environnement.is_empty());
        // le nom ne commence ni par « ! » (effacement differe) ni par « * » (mode sans echec) : Windows l'efface AVANT de lancer
        assert!(!VALEUR_APPLI.starts_with(['!', '*']));
        assert_eq!(retirer_reprise_appli(REG), Commande { programme: REG.into(), arguments: s(&["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce", "/v", "Fitra - appli", "/f"]), environnement: vec![] });
    }

    #[test]
    fn la_reprise_de_l_appli_refuse_un_chemin_trop_long_un_guillemet_ou_relatif() {
        let long = format!(r"C:\{}\fitra-logiciel.exe", "d".repeat(RUNONCE_MAX));
        assert!(poser_reprise_appli(REG, &long).unwrap_err().contains("260"));
        // la limite se compte en caracteres de Windows (UTF-16), pas en octets : des « é » passent
        let accents = format!(r"C:\{}\a.exe", "é".repeat(RUNONCE_MAX - 24));
        assert!(poser_reprise_appli(REG, &accents).is_ok());
        let juste = format!(r"C:\{}.exe", "d".repeat(RUNONCE_MAX - 19));
        assert_eq!(format!("\"{juste}\" --reprise").encode_utf16().count(), RUNONCE_MAX);
        assert!(poser_reprise_appli(REG, &juste).is_ok(), "260 tout juste : permis");
        let trop = format!(r"C:\{}.exe", "d".repeat(RUNONCE_MAX - 19 + 1));
        assert!(poser_reprise_appli(REG, &trop).is_err(), "261 : refuse");
        assert!(poser_reprise_appli(REG, r#"C:\a"b\x.exe"#).is_err(), "un guillemet casserait la commande");
        assert!(poser_reprise_appli(REG, r"fitra-logiciel.exe").is_err(), "un exe relatif ne se trouverait pas a l'ouverture de session");
        assert!(poser_reprise_appli(REG, "").is_err());
    }

    // ---------- 6. le code de sortie ----------

    #[test]
    fn le_code_0_ne_vaut_fin_que_si_installation_json_le_confirme() {
        // lancer-en-admin.ps1 fait `exit ([int]$p.ExitCode)` : un ExitCode perdu ($null) y deviendrait 0
        let ok = sortie(0, "d");
        assert_eq!(action(0, Some(&ok)), Action::Termine);
        assert_eq!(action(0, None), Action::Incertain);
        assert_eq!(action(0, Some(&sortie(1, "d"))), Action::Incertain);
        assert!(Action::Termine.retirer_reprise_appli() && !Action::Termine.poser_reprise_appli());
        assert_eq!(Action::Termine.code_ci(), 0);
        assert_eq!(Action::Incertain.code_ci(), 1);
        assert!(Action::Incertain.retirer_reprise_appli());
    }

    #[test]
    fn le_code_10_pose_la_reprise_et_ne_la_retire_pas() {
        for s10 in [None, Some(sortie(10, "d"))] {
            let a = action(10, s10.as_ref());
            assert_eq!(a, Action::Redemarrer);
            assert!(a.poser_reprise_appli() && !a.retirer_reprise_appli());
            assert_eq!(a.code_ci(), 10);
            assert!(a.message().contains("redémarre"), "{}", a.message());
        }
    }

    #[test]
    fn le_code_31_est_un_echec_ferme_avec_le_message_du_script() {
        let mut s31 = sortie(31, "d");
        s31.message = "Le juge du dictionnaire du filtre d'identite dit : absent".into();
        let a = action(31, Some(&s31));
        assert_eq!(a, Action::FiltreAbsent { message: s31.message.clone() });
        assert!(a.retirer_reprise_appli() && !a.poser_reprise_appli());
        assert_eq!(a.code_ci(), 31);
        assert!(a.message().contains("Le juge du dictionnaire"));
        let a = action(31, None);
        assert_eq!(a.code_ci(), 31);
        assert!(!a.message().is_empty(), "un message meme sans installation.json");
    }

    #[test]
    fn le_code_5_dit_qu_il_faut_un_compte_administrateur() {
        let a = action(5, None);
        assert_eq!(a, Action::CompteNonAdmin);
        assert_eq!(a.message(), "Fitra doit être installé depuis un compte administrateur : connecte-toi avec ce compte.");
        assert_eq!(a.code_ci(), 5);
        assert!(a.retirer_reprise_appli() && !a.poser_reprise_appli());
    }

    #[test]
    fn le_code_4_dit_que_l_uac_a_ete_refusee() {
        let a = action(4, None);
        assert_eq!(a, Action::UacRefusee);
        assert_eq!(a.code_ci(), 4);
        assert!(a.message().contains("réponds Oui"), "{}", a.message());
        assert!(a.retirer_reprise_appli() && !a.poser_reprise_appli());
    }

    #[test]
    fn le_code_13_dit_deja_en_cours_et_ne_touche_pas_a_la_reprise() {
        // le verrou des scripts (Global\Fitra-installation) : une autre installation ou desinstallation tourne. Comme le script, qui
        // ne retire pas sa tache de reprise sur 13, l'appli ne pose ni ne retire sa valeur RunOnce ; et elle le dit, sans parler d'echec.
        for s in [None, Some(sortie(13, "d"))] {
            let a = action(13, s.as_ref());
            assert_eq!(a, Action::DejaEnCours);
            assert_eq!(a.code_ci(), 13);
            assert!(!a.poser_reprise_appli() && !a.retirer_reprise_appli(), "13 ne touche pas a la reprise de l'appli");
            assert!(a.message().contains("déjà en cours"), "{}", a.message());
            assert!(!a.message().contains("journal"), "ce n'est pas une panne : {}", a.message());
        }
        assert_eq!(CODE_DEJA_EN_COURS, 13);
        // le temoin : les voisins restent ce qu'ils etaient
        assert_eq!(action(12, None), Action::Echec { code: 12, message: String::new() });
        assert!(action(12, None).retirer_reprise_appli());
        assert_eq!(action(14, None), Action::Echec { code: 14, message: String::new() });
    }

    #[test]
    fn chaque_code_du_lanceur_et_du_script_a_son_action_et_son_sens() {
        // (code, action attendue sans installation.json, sens) : les codes du lanceur 2 a 5, et le $Code de fitra-commun.ps1
        let e = |c: i32| Action::Echec { code: c, message: String::new() };
        let table: [(i32, Action, &str); 16] = [
            (0, Action::Incertain, "installation terminée"),
            (1, e(1), "erreur"),
            (2, Action::LanceurIncomplet { code: 2 }, "lanceur : usage"),
            (3, Action::LanceurIncomplet { code: 3 }, "lanceur : script absent à côté du lanceur"),
            (4, Action::UacRefusee, "lanceur : demande de Windows (UAC) refusée"),
            (5, Action::CompteNonAdmin, "lanceur : compte non administrateur"),
            (10, Action::Redemarrer, "redémarrage demandé"),
            (12, e(12), "une autre distribution WSL tourne"),
            (13, Action::DejaEnCours, "une installation ou une désinstallation de Fitra est déjà en cours"),
            (20, e(20), "virtualisation absente ou éteinte"),
            (30, e(30), "machine non prévue ou droits manquants"),
            (31, Action::FiltreAbsent { message: String::new() }, "dictionnaire du filtre d'identité absent"),
            (40, e(40), "sources.json refusé"),
            (41, e(41), "somme SHA-256 fausse"),
            (42, e(42), "signature minisign fausse"),
            (43, e(43), "version plus ancienne refusée"),
        ];
        for (code, attendue, sens) in table {
            let a = action(code, None);
            assert_eq!(a, attendue, "code {code}");
            assert_eq!(signification(code), Some(sens), "code {code}");
            assert_eq!(a.code_ci(), if code == 0 { 1 } else { code }, "code {code}");
            assert_eq!(a.poser_reprise_appli(), code == 10, "code {code}");
            assert_eq!(a.retirer_reprise_appli(), code != 10 && code != 13, "code {code}");
            if let Action::Echec { .. } = a {
                assert!(a.message().contains(sens), "sans raison du script, le sens du code est dit : {}", a.message());
            }
        }
        for code in [6, 11, 44, -1, 1223] {
            assert_eq!(signification(code), None, "code {code}");
            assert_eq!(action(code, None), e(code));
        }
    }

    #[test]
    fn les_codes_2_et_3_du_lanceur_disent_que_l_appli_est_incomplete() {
        for c in [2, 3] {
            let a = action(c, None);
            assert_eq!(a, Action::LanceurIncomplet { code: c });
            assert_eq!(a.code_ci(), c);
            assert!(a.message().contains("réinstalle"), "{}", a.message());
        }
    }

    #[test]
    fn un_autre_code_est_un_echec_avec_le_message_du_script_s_il_a_le_meme_code() {
        let mut s41 = sortie(41, "d");
        s41.message = "[ollama] la somme SHA-256 ne correspond pas".into();
        assert_eq!(action(41, Some(&s41)), Action::Echec { code: 41, message: s41.message.clone() });
        assert_eq!(action(41, Some(&s41)).code_ci(), 41);
        assert!(action(41, Some(&s41)).message().contains("la somme SHA-256"));
        // une sortie d'un autre code n'est pas la raison de celui-ci
        let a = action(1, Some(&s41));
        assert_eq!(a, Action::Echec { code: 1, message: String::new() });
        assert!(a.message().contains("journal"), "sans raison : renvoyer au journal : {}", a.message());
        for c in [1, 12, 20, 30, 40, 42, 43, -1, 1223] {
            let a = action(c, None);
            assert_eq!(a.code_ci(), c);
            assert!(a.retirer_reprise_appli() && !a.poser_reprise_appli());
        }
    }

    // ---------- 7. le branchement ----------

    #[test]
    fn l_aiguillage_prend_installer_et_reprise_et_laisse_le_reste_au_mac() {
        assert_eq!(aiguiller(&s(&["fitra.exe"])), Aiguillage::Suite);
        assert_eq!(aiguiller(&s(&["fitra.exe", "--etat"])), Aiguillage::Suite);
        assert_eq!(aiguiller(&s(&["fitra.exe", "--cockpit"])), Aiguillage::Suite);
        assert_eq!(aiguiller(&s(&[])), Aiguillage::Suite);
        assert_eq!(aiguiller(&s(&["fitra.exe", "--installer"])), Aiguillage::Installer(vec![]));
        assert_eq!(
            aiguiller(&s(&["fitra.exe", "--installer", "--", "-Sources", r"C:\essai\sources.json", "-Coeur", "local", "-Reseau", "nat"])),
            Aiguillage::Installer(s(&["-Sources", r"C:\essai\sources.json", "-Coeur", "local", "-Reseau", "nat"]))
        );
        assert_eq!(aiguiller(&s(&["fitra.exe", "--reprise"])), Aiguillage::Reprise);
        // « --installer » apres un autre argument n'est pas un mode de l'exe
        assert_eq!(aiguiller(&s(&["fitra.exe", "--etat", "--installer"])), Aiguillage::Suite);
    }

    #[test]
    fn un_installer_mal_forme_rend_l_usage_et_jamais_le_installer_du_mac() {
        // les options du --installer du Mac (--createur, --support...) ne doivent pas lancer l'installation du Mac sous Windows
        for argv in [&["f", "--installer", "--createur", "Lea"][..], &["f", "--installer", "-Coeur", "local"], &["f", "--reprise", "--installer"], &["f", "--reprise", "x"]] {
            match aiguiller(&s(argv)) {
                Aiguillage::Usage(m) => assert!(m.contains(USAGE), "{argv:?} : {m}"),
                autre => panic!("{argv:?} : {autre:?}"),
            }
        }
        assert_eq!(CODE_USAGE, 2);
    }

    #[test]
    fn les_scripts_sont_dans_le_sous_dossier_windows_des_ressources() {
        assert_eq!(ressources_windows(r"C:\Users\Lea\AppData\Local\Programs\Fitra"), r"C:\Users\Lea\AppData\Local\Programs\Fitra\windows");
        assert_eq!(ressources_windows(r"\\?\C:\Programs\Fitra\"), r"C:\Programs\Fitra\windows");
        let c = commande_lanceur(PS, &ressources_windows(r"C:\Programs\Fitra"), Cible::Installer, &[]);
        assert_eq!(c.arguments[4], r"C:\Programs\Fitra\windows\lancer-en-admin.ps1");
        assert!(ressources_permises(&ressources_windows(r"C:\Users\Lea\AppData\Local\Programs\Fitra"), r"C:\Users\Lea\AppData\Local\Fitra").is_ok());
    }

    #[test]
    fn la_fenetre_passe_le_prenom_au_script_et_rien_sans_prenom() {
        assert_eq!(arguments_fenetre("Léa"), s(&["-Createur", "Léa"]));
        assert_eq!(arguments_fenetre("  Jean Marc "), s(&["-Createur", "Jean Marc"]));
        assert_eq!(arguments_fenetre(""), Vec::<String>::new());
        assert_eq!(arguments_fenetre("   "), Vec::<String>::new());
        // le prenom reste UN argument, meme avec ce que PowerShell interpreterait
        assert_eq!(arguments_fenetre("$x'; Remove-Item C:\\"), s(&["-Createur", "$x'; Remove-Item C:\\"]));
    }

    #[test]
    fn installe_seulement_si_termine_sans_echec_depuis_et_avec_un_port() {
        let mut p = Progression { termine: true, port_cockpit: Some(4318), ..Default::default() };
        assert_eq!(port_si_installe(&p), Some(4318));
        p.sortie = Some(sortie(0, "d"));
        assert_eq!(port_si_installe(&p), Some(4318));
        p.sortie = Some(sortie(41, "d2"));
        assert_eq!(port_si_installe(&p), None, "une relance qui a echoue depuis");
        p.sortie = Some(sortie(10, "d3"));
        assert_eq!(port_si_installe(&p), None, "une relance en attente de redemarrage");
        p.sortie = None;
        p.termine = false;
        assert_eq!(port_si_installe(&p), None, "jamais termine");
        p.termine = true;
        p.port_cockpit = None;
        assert_eq!(port_si_installe(&p), None, "sans port, rien a ouvrir");
        // le vrai format : ETAT_10 n'est pas termine
        assert_eq!(port_si_installe(&lue(ETAT_10.as_bytes())), None);
        let fini = ETAT_10.replace("\"version\":  1,", "\"termine\":  \"jour-essai 22:00:00\",\r\n    \"version\":  1,").replace("\"code\":  10", "\"code\":  0");
        assert_eq!(port_si_installe(&lue(fini.as_bytes())), Some(4318));
    }

    #[test]
    fn chaque_etape_du_script_a_son_nom_montre() {
        assert_eq!(NOMS_ETAPES.len(), ETAPES.len());
        let mut vus = std::collections::HashSet::new();
        for n in NOMS_ETAPES {
            assert!(!n.is_empty() && vus.insert(n), "{n}");
        }
    }

    #[test]
    fn la_fraction_compte_les_etapes_connues_faites_ou_sautees() {
        assert_eq!(fraction(&Progression::default()), 0.0);
        let p = lue(ETAT_10.as_bytes());
        assert!((fraction(&p) - 3.0 / 11.0).abs() < 1e-9, "{}", fraction(&p));
        let toutes = Progression { etapes: ETAPES.iter().map(|id| etape(id, Statut::Fait, "d")).collect(), ..Default::default() };
        assert_eq!(fraction(&toutes), 1.0);
    }

    #[test]
    fn un_changement_d_etape_se_dit_dans_le_format_de_la_page() {
        let p = lue(ETAT_10.as_bytes());
        let ev = evenements(None, &p);
        let pas: Vec<Pas> = ev.iter().map(|e| pas_de(e, &p)).collect();
        let f = 3.0 / 11.0;
        let wsl = pas.iter().find(|x| x.etape == "fonctions-wsl").expect("fonctions-wsl");
        assert_eq!(wsl.etat, "debut");
        assert_eq!(wsl.texte, "Étape 4 sur 11 : Fonctions de Windows pour Linux (WSL) : WSL2 : activer la plateforme");
        assert!((wsl.fraction - f).abs() < 1e-9);
        let sv = pas.iter().find(|x| x.etape == "sauvegarde").unwrap();
        assert_eq!((sv.etat.as_str(), sv.texte.as_str()), ("fait", "Étape 2 sur 11 : Sauvegarde de ton profil et de ta mémoire"));
        assert_eq!(pas.iter().find(|x| x.etape == "minisign").unwrap().etat, "saute");
        let r = pas.iter().find(|x| x.etape == "redemarrage").expect("redemarrage");
        assert_eq!((r.etat.as_str(), r.texte.as_str()), ("debut", "Redémarrage demandé : activation de WSL2"));
        let so = pas.iter().find(|x| x.etape == "sortie").expect("sortie");
        assert_eq!(so.etat, "erreur", "une sortie 10 n'est pas une fin heureuse");
        assert!(so.texte.contains("Redemarre le PC"), "{}", so.texte);
        // un echec, une etape inconnue, une sortie 0
        let ech = Evenement::Etape { id: "linux".into(), rang: 8, total: 11, statut: Statut::Echoue, detail: String::new() };
        assert_eq!(pas_de(&ech, &p).etat, "erreur");
        assert_eq!(pas_de(&ech, &p).texte, "Étape 8 sur 11 : Fitra dans Linux");
        let inc = Evenement::Etape { id: "nouvelle".into(), rang: 0, total: 11, statut: Statut::Autre("bizarre".into()), detail: "x".into() };
        assert_eq!((pas_de(&inc, &p).etat.as_str(), pas_de(&inc, &p).texte.as_str()), ("debut", "nouvelle : x"));
        let ok = Evenement::Sortie { code: 0, message: String::new() };
        assert_eq!((pas_de(&ok, &p).etat.as_str(), pas_de(&ok, &p).texte.as_str()), ("fait", "installation terminée"));
        let inconnu = Evenement::Sortie { code: 77, message: String::new() };
        assert_eq!(pas_de(&inconnu, &p).texte, "code 77");
    }

    #[test]
    fn seule_une_nouvelle_ligne_du_journal_se_montre_sous_l_etape_en_cours() {
        let l = s(&["jour-essai a", "jour-essai b", ""]);
        assert_eq!(ligne_neuve(None, &l), Some("jour-essai b".into()));
        assert_eq!(ligne_neuve(Some("jour-essai b"), &l), None);
        assert_eq!(ligne_neuve(Some("jour-essai a"), &l), Some("jour-essai b".into()));
        assert_eq!(ligne_neuve(None, &[]), None);
        assert_eq!(ligne_neuve(None, &s(&["", "  "])), None);
        let p = lue(ETAT_10.as_bytes());
        let j = pas_journal("jour-essai b", &p);
        assert_eq!((j.etape.as_str(), j.etat.as_str(), j.texte.as_str()), ("fonctions-wsl", "debut", "jour-essai b"));
        let j2 = pas_journal("x", &Progression::default());
        assert_eq!((j2.etape.as_str(), j2.fraction), ("journal", 0.0));
    }

    #[test]
    fn repond_voit_un_port_qui_ecoute_et_pas_un_port_ferme() {
        let ecoute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let adresse = ecoute.local_addr().unwrap();
        assert!(repond(adresse, std::time::Duration::from_secs(2)));
        drop(ecoute);
        let debut = std::time::Instant::now();
        assert!(!repond(adresse, std::time::Duration::from_millis(600)), "temoin : plus personne n'ecoute");
        assert!(debut.elapsed() >= std::time::Duration::from_millis(500), "il attend jusqu'au delai");
        assert!(debut.elapsed() < std::time::Duration::from_secs(3), "et pas au-dela");
        assert!(!repond(std::net::SocketAddr::from(([127, 0, 0, 1], 0)), std::time::Duration::from_millis(100)));
        // l'adresse donnee, pas la boucle : un ecouteur sur 127.0.0.1 ne repond pas pour 127.0.0.2 (Linux et Windows : toute la 127/8 est
        // locale, mais le port n'est tenu que sur 127.0.0.1)
        let ecoute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ailleurs = std::net::SocketAddr::from(([127, 0, 0, 2], ecoute.local_addr().unwrap().port()));
        assert!(!repond(ailleurs, std::time::Duration::from_millis(300)), "temoin : il ne regarde pas la boucle de Windows a la place de l'adresse");
    }

    #[test]
    fn lire_en_ligne_ouvre_la_page_par_l_explorateur_de_systemroot_et_un_seul_argument() {
        for page in ["https://fitra.life/charte/", "https://fitra.life/en/charte/", "https://fitra.life/ar/charte/"] {
            let c = commande_navigateur(Some(r"C:\Windows"), page).unwrap();
            assert_eq!(c.programme, r"C:\Windows\explorer.exe");
            assert_eq!(c.arguments, s(&[page]), "la page, seule, en un argument");
            assert!(c.environnement.is_empty());
        }
        assert_eq!(commande_navigateur(Some(r"D:\WINNT\"), "https://fitra.life/charte/").unwrap().programme, r"D:\WINNT\explorer.exe");
        assert_eq!(commande_navigateur(None, "https://fitra.life/charte/").unwrap().programme, r"C:\Windows\explorer.exe");
        assert_eq!(commande_navigateur(Some("Windows"), "https://fitra.life/charte/").unwrap().programme, r"C:\Windows\explorer.exe", "un SystemRoot relatif est ignore");
        assert_eq!(commande_navigateur(Some(""), "https://fitra.life/charte/").unwrap().programme, r"C:\Windows\explorer.exe");
    }

    #[test]
    fn lire_en_ligne_refuse_toute_autre_adresse_et_tout_caractere_qui_couperait_l_argument() {
        for mauvaise in [
            "", "http://fitra.life/charte/", "HTTPS://fitra.life/charte/", "https://fitra.life", "https://fitra.life.mauvais.example/charte/",
            "https://fitra.life@mauvais.example/", "https://mauvais.example/https://fitra.life/", "/select,C:\\Windows", "https://fitra.life/a,b",
            "https://fitra.life/a b", "https://fitra.life/a\"b", "https://fitra.life/a&b", "https://fitra.life/a^b", "https://fitra.life/a|b",
            "https://fitra.life/%2C", "https://fitra.life/a?b=1", "https://fitra.life/a#b", "https://fitra.life/a:b", "https://fitra.life/é",
            "https://fitra.life/a\nb", "https://fitra.life/a\\b",
        ] {
            assert!(commande_navigateur(Some(r"C:\Windows"), mauvaise).is_err(), "{mauvaise:?}");
        }
        assert!(commande_navigateur(Some(r"C:\Windows"), "https://fitra.life/a-b_c.d~e/").is_ok(), "temoin : le jeu permis passe");
    }

    #[test]
    fn retour_pendant_une_installation_de_windows_dit_qu_elle_continue_et_sinon_laisse_le_mac() {
        assert_eq!(reponse_arret(false, false), None, "rien ne tourne : la reponse du Mac");
        for (en_cours, reprise) in [(true, false), (false, true), (true, true)] {
            let (arretee, message) = reponse_arret(en_cours, reprise).unwrap();
            assert!(!arretee, "jamais « arretee » : le script eleve continue");
            assert!(message.starts_with("L'installation continue"), "{message}");
        }
        assert!(MESSAGE_PAS_D_ARRET.contains("désinstaller"), "la personne sait quoi faire ensuite");
    }
    // ---------- 9. le jeton du cockpit ----------

    const JETON_FICTIF: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn le_jeton_se_lit_par_le_wsl_de_system32_sans_interprete_ni_secret_dans_la_ligne() {
        let c = commande_jeton(Some(r"D:\Win"));
        assert_eq!(c.programme, r"D:\Win\System32\wsl.exe");
        assert_eq!(c.arguments, s(&["-d", "Fitra", "-u", "fitra", "--cd", "~", "--exec", "/bin/cat", ".config/fitra-jeton/cockpit"]));
        assert!(c.environnement.is_empty(), "rien a ajouter a l'environnement : {:?}", c.environnement);
        assert_eq!(commande_jeton(None).programme, r"C:\Windows\System32\wsl.exe");
        assert_eq!(commande_jeton(Some("Windows")).programme, r"C:\Windows\System32\wsl.exe", "un SystemRoot relatif est ignore");
        assert_eq!(commande_jeton(Some(r"C:\Windows\")).programme, r"C:\Windows\System32\wsl.exe");
    }

    #[test]
    fn le_jeton_lu_suit_la_regle_du_cockpit_64_a_128_hexadecimaux_et_une_seule_fin_de_ligne() {
        let long: String = JETON_FICTIF.repeat(2);
        for (nom, bon, attendu) in [("fin LF", format!("{JETON_FICTIF}\n"), JETON_FICTIF), ("sans fin", JETON_FICTIF.to_string(), JETON_FICTIF), ("fin CRLF", format!("{JETON_FICTIF}\r\n"), JETON_FICTIF), ("128", format!("{long}\n"), long.as_str())] {
            assert_eq!(lire_jeton(Some(0), bon.as_bytes()).as_deref(), Ok(attendu), "{nom}");
        }
        let ancien = format!("COCKPIT_JETON={JETON_FICTIF}\n");
        let maj = format!("{}\n", JETON_FICTIF.to_uppercase());
        let court = format!("{}\n", &JETON_FICTIF[..63]);
        let trop = format!("{long}0\n");
        let deux = format!("{JETON_FICTIF}\n\n");
        let cr = format!("{JETON_FICTIF}\r");
        let deux_lignes = format!("{JETON_FICTIF}\n{JETON_FICTIF}\n");
        let espace = format!(" {}\n", &JETON_FICTIF[..63]);
        let g = format!("{}g\n", &JETON_FICTIF[..63]);
        for (nom, mauvais) in [("vide", ""), ("fin seule", "\n"), ("l'ancien format", ancien.as_str()), ("majuscules", maj.as_str()), ("63", court.as_str()), ("129", trop.as_str()), ("deux fins", deux.as_str()), ("CR seul", cr.as_str()), ("deux lignes", deux_lignes.as_str()), ("espace", espace.as_str()), ("g", g.as_str())] {
            assert_eq!(lire_jeton(Some(0), mauvais.as_bytes()), Err(MESSAGE_JETON_ILLISIBLE), "{nom}");
        }
        let enorme = format!("{JETON_FICTIF}\n{}", "a".repeat(JETON_MAX_OCTETS));
        assert_eq!(lire_jeton(Some(0), enorme.as_bytes()), Err(MESSAGE_JETON_ILLISIBLE), "plus de 256 octets");
    }

    #[test]
    fn un_wsl_en_echec_dit_le_jeton_absent_et_jamais_ce_qu_il_a_ecrit() {
        let bon = format!("{JETON_FICTIF}\n");
        for code in [Some(1), Some(-1), Some(4294967295u32 as i32), None] {
            assert_eq!(lire_jeton(code, bon.as_bytes()), Err(MESSAGE_JETON_ABSENT), "{code:?} : meme une bonne ligne ne vaut rien sans un code 0");
        }
        for m in [MESSAGE_JETON_ABSENT, MESSAGE_JETON_ILLISIBLE, MESSAGE_JETON_DELAI] {
            assert!(m.contains("reste fermée"), "la personne sait que la fenetre reste fermee : {m}");
            assert!(!m.contains("COCKPIT_JETON"), "{m}");
        }
        assert!(MESSAGE_JETON_ABSENT.contains("relance l'installation") && MESSAGE_JETON_ILLISIBLE.contains("relance l'installation"), "ce qu'il faut faire");
    }

    #[test]
    fn le_nonce_est_64_hexadecimaux_minuscules_de_ses_32_octets() {
        let mut o = [0u8; 32];
        for (i, b) in o.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37) ^ 0xa5;
        }
        let n = nonce_hexa(&o);
        assert_eq!(n.len(), 64);
        assert!(n.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{n}");
        assert_eq!(&n[..6], "a580ef", "{n}");
        assert_ne!(nonce_hexa(&[0u8; 32]), nonce_hexa(&[1u8; 32]));
    }

    #[test]
    fn le_message_de_la_preuve_dit_que_la_fenetre_reste_fermee_et_que_le_jeton_n_est_donne_a_personne() {
        assert!(MESSAGE_PREUVE.starts_with("Le cockpit n'a pas prouvé qui il est"));
        assert!(MESSAGE_PREUVE.contains("reste fermée") && MESSAGE_PREUVE.contains("n'est donné à personne"));
    }
    // ---------- 11. le relais de la fenetre ----------

    const NONCE_FICTIF: &str = "abababababababababababababababababababababababababababababababab";

    /// SHA-256 et HMAC-SHA256 de TEST (pour jouer un faux cockpit qui sait, ou non, prouver) : l'appli prend cockpit::preuve_attendue.
    fn sha256_de_test(d: &[u8]) -> [u8; 32] {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ];
        let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
        let mut m = d.to_vec();
        m.push(0x80);
        while m.len() % 64 != 56 {
            m.push(0);
        }
        m.extend_from_slice(&((d.len() as u64) * 8).to_be_bytes());
        for bloc in m.chunks(64) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([bloc[4 * i], bloc[4 * i + 1], bloc[4 * i + 2], bloc[4 * i + 3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
            }
            let mut v = h;
            for i in 0..64 {
                let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
                let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
                let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
                let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
                let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
                v = [t1.wrapping_add(s0.wrapping_add(maj)), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
            }
            for i in 0..8 {
                h[i] = h[i].wrapping_add(v[i]);
            }
        }
        let mut o = [0u8; 32];
        for i in 0..8 {
            o[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
        }
        o
    }
    fn preuve_de_test(jeton: &str, port: u16, nonce: &str) -> String {
        let mut k = [0u8; 64];
        k[..jeton.len()].copy_from_slice(jeton.as_bytes());
        let mut i: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
        i.extend_from_slice(format!("fitra-preuve:{port}:{nonce}").as_bytes());
        let mut o: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
        o.extend_from_slice(&sha256_de_test(&i));
        sha256_de_test(&o).iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn la_preuve_de_test_est_celle_du_cockpit() {
        // calculee par le crypto de Node : createHmac("sha256", jeton).update("fitra-preuve:4871:" + "ab" * 16)
        assert_eq!(preuve_de_test("0123456789abcdef".repeat(4).as_str(), 4871, &"ab".repeat(16)), "700f6eaafc7c7b4a2946d960e8386000ed480f9c00a239b4ed879def39fe3f42");
    }

    #[test]
    fn le_relais_ne_prend_que_son_origine() {
        assert_eq!(chemin_relaye("http://fitra-cockpit.localhost/").as_deref(), Some("/"));
        assert_eq!(chemin_relaye("http://fitra-cockpit.localhost/parler?x=1&y=2").as_deref(), Some("/parler?x=1&y=2"));
        assert_eq!(chemin_relaye("http://fitra-cockpit.localhost/parler#ancre").as_deref(), Some("/parler"), "sans le fragment");
        for mauvaise in [
            "", "http://fitra-cockpit.localhost", "https://fitra-cockpit.localhost/", "http://fitra-cockpit.localhost:80/", "http://fitra-cockpit.localhost.exemple.org/",
            "http://x@fitra-cockpit.localhost/", "http://127.0.0.1:4871/", "http://tauri.localhost/", "fitra-cockpit.localhost/", "http://fitra-cockpit.localhost/a b",
            "http://fitra-cockpit.localhost/a\r\nX-Jeton: 1", "http://fitra-cockpit.localhost/a\u{7f}",
        ] {
            assert_eq!(chemin_relaye(mauvaise), None, "{mauvaise:?}");
        }
    }

    fn entetes(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn la_requete_amont_porte_le_jeton_de_l_appli_et_jamais_celui_de_la_page() {
        let page = entetes(&[
            ("Accept", "text/html"), ("Cookie", "verrou=abc"), ("Content-Type", "application/json"), ("X-Jeton", "le-jeton-de-la-page"), ("x-fitra-appareil", "faux"),
            ("X-Fitra-Nonce", "n"), ("Host", "fitra-cockpit.localhost"), ("Origin", "http://fitra-cockpit.localhost"), ("Referer", "http://fitra-cockpit.localhost/parler"),
            ("Connection", "close"), ("Transfer-Encoding", "chunked"), ("Content-Length", "999"), ("Upgrade", "websocket"), ("Proxy-Authorization", "x"),
        ]);
        let r = String::from_utf8(requete_amont("POST", "/api/jarvis?a=1", &page, b"{\"m\":1}", 4871, JETON_FICTIF).unwrap()).unwrap();
        let (tete, corps) = r.split_once("\r\n\r\n").unwrap();
        let lignes: Vec<&str> = tete.split("\r\n").collect();
        assert_eq!(lignes[0], "POST /api/jarvis?a=1 HTTP/1.1");
        assert_eq!(lignes[1], "Host: 127.0.0.1:4871", "le Host que le cockpit accepte");
        assert_eq!(corps, "{\"m\":1}");
        for garde in ["Accept: text/html", "Cookie: verrou=abc", "Content-Type: application/json", &format!("X-Jeton: {JETON_FICTIF}"), "Content-Length: 7", "Connection: keep-alive"] {
            assert_eq!(lignes.iter().filter(|l| **l == garde).count(), 1, "{garde} : {tete}");
        }
        let bas = tete.to_ascii_lowercase();
        for retire in ["le-jeton-de-la-page", "x-fitra-appareil", "x-fitra-nonce", "origin:", "referer:", "transfer-encoding", "upgrade", "proxy-authorization", "connection: close", "999", "fitra-cockpit.localhost"] {
            assert!(!bas.contains(retire), "{retire} passe : {tete}");
        }
        assert_eq!(bas.matches("x-jeton:").count(), 1, "un seul X-Jeton : celui de l'appli");
        let get = String::from_utf8(requete_amont("GET", "/parler", &[], b"", 4871, JETON_FICTIF).unwrap()).unwrap();
        assert!(!get.contains("Content-Length"), "un GET sans corps n'a pas de longueur : {get}");
        for (m, c, e) in [("GE T", "/", vec![]), ("", "/", vec![]), ("GET", "parler", vec![]), ("GET", "/a b", vec![]), ("GET", "/a\r\nX: 1", vec![]), ("GET", "/", entetes(&[("X-A", "1\r\nX-Jeton: 2")])), ("GET", "/", entetes(&[("X A", "1")])), ("GET", "/", entetes(&[("X-A", "1\n")]))] {
            assert!(requete_amont(m, c, &e, b"", 4871, JETON_FICTIF).is_err(), "{m:?} {c:?} {e:?}");
        }
        assert!(requete_amont("GET", "/", &[], b"", 4871, "pas un jeton").is_err(), "un jeton mal forme n'est jamais envoye");
    }

    #[test]
    fn la_tete_de_reponse_dit_son_cadrage() {
        let t = |s: &str| tete_de_reponse(s.as_bytes(), false);
        let (a, n) = t("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 12\r\n\r\ncorps").unwrap().unwrap();
        assert_eq!((a.statut, a.raison.as_str(), a.corps, a.garder, n), (200, "OK", Corps::Longueur(12), true, 64));
        let (b, _) = t("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap().unwrap();
        assert_eq!((b.corps, b.garder), (Corps::Morceaux, true));
        let (c, _) = t("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap().unwrap();
        assert_eq!((c.corps, c.garder), (Corps::JusquALaFin, false));
        let (d, _) = t("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: Close\r\n\r\n").unwrap().unwrap();
        assert!(!d.garder, "Connection: close");
        let (e, _) = t("HTTP/1.0 200 OK\r\nContent-Length: 3\r\n\r\n").unwrap().unwrap();
        assert!(!e.garder, "HTTP/1.0");
        for (s, corps) in [("HTTP/1.1 204 No Content\r\n\r\n", Corps::Aucun), ("HTTP/1.1 304 Not Modified\r\nContent-Length: 50\r\n\r\n", Corps::Aucun)] {
            assert_eq!(t(s).unwrap().unwrap().0.corps, corps, "{s}");
        }
        assert_eq!(tete_de_reponse(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n", true).unwrap().unwrap().0.corps, Corps::Aucun, "HEAD");
        assert_eq!(t("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n").unwrap(), None, "pas encore entiere");
        assert_eq!(t("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\n").unwrap().unwrap().0.corps, Corps::Longueur(3), "deux fois la meme");
        for mauvaise in ["HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Length: -3\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Length: 3a\r\n\r\n", "HTTP/2 200\r\n\r\n", "SSH-2.0\r\n\r\n", "HTTP/1.1 2000 OK\r\n\r\n", "HTTP/1.1 OK\r\n\r\n", "HTTP/1.1 200 OK\r\nsans-deux-points\r\n\r\n", "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n"] {
            assert!(t(mauvaise).is_err(), "{mauvaise:?}");
        }
        let longue = format!("HTTP/1.1 200 OK\r\nX: {}", "a".repeat(ENTETES_MAX_OCTETS));
        assert!(t(&longue).is_err(), "des en-tetes sans fin");
    }

    #[test]
    fn les_morceaux_se_decodent_en_flux_meme_octet_par_octet() {
        let fil = b"4\r\nWiki\r\n6;ext=1\r\npedia \r\nE\r\nin \r\n\r\nchunks.\r\n0\r\nRemorque: x\r\n\r\nSUITE";
        let mut d = Morceaux::default();
        let mut sortie = vec![];
        let n = d.avancer(fil, &mut sortie).unwrap();
        assert_eq!(String::from_utf8(sortie).unwrap(), "Wikipedia in \r\n\r\nchunks.");
        assert!(d.fini());
        assert_eq!(&fil[n..], b"SUITE", "la suite (la reponse suivante) n'est pas mangee");
        let mut d = Morceaux::default();
        let mut sortie = vec![];
        let mut i = 0;
        while !d.fini() {
            i += d.avancer(&fil[i..i + 1], &mut sortie).unwrap();
        }
        assert_eq!(String::from_utf8(sortie).unwrap(), "Wikipedia in \r\n\r\nchunks.", "octet par octet");
        assert_eq!(&fil[i..], b"SUITE");
        for mauvais in [&b"g\r\n"[..], b"4\r\nWikiX\r\n", b"4\nWiki\r\n", b"ffffffffffffffffffff\r\n"] {
            assert!(Morceaux::default().avancer(mauvais, &mut vec![]).is_err(), "{:?}", String::from_utf8_lossy(mauvais));
        }
        let longue = format!("1;{}\r\n", "e".repeat(LIGNE_MORCEAU_MAX));
        assert!(Morceaux::default().avancer(longue.as_bytes(), &mut vec![]).is_err(), "une ligne de taille sans fin");
    }

    #[test]
    fn les_entetes_rendus_a_la_fenetre_sans_cadrage_ni_preuve_et_les_redirections_vers_le_relais() {
        let tete = |e: &[(&str, &str)], corps: Corps| Tete { statut: 302, raison: "Found".into(), entetes: entetes(e), corps, garder: true };
        let r = entetes_pour_la_fenetre(&tete(&[("Content-Type", "text/html"), ("Set-Cookie", "verrou=s; Path=/; HttpOnly; Secure; SameSite=Lax"), ("Transfer-Encoding", "chunked"), ("Connection", "keep-alive"), ("Keep-Alive", "timeout=5"), ("X-Fitra-Preuve", "p"), ("Content-Length", "9")], Corps::Morceaux), 4871);
        assert_eq!(r, entetes(&[("Content-Type", "text/html"), ("Set-Cookie", "verrou=s; Path=/; HttpOnly; Secure; SameSite=Lax")]));
        assert_eq!(entetes_pour_la_fenetre(&tete(&[("Content-Length", "9")], Corps::Longueur(9)), 4871), entetes(&[("Content-Length", "9")]), "la longueur, quand elle est connue");
        for (avant, apres) in [("http://127.0.0.1:4871/parler", "http://fitra-cockpit.localhost/parler"), ("http://localhost:4871/a?b", "http://fitra-cockpit.localhost/a?b"), ("http://[::1]:4871/", "http://fitra-cockpit.localhost/"), ("/parler", "/parler"), ("http://127.0.0.1:4872/x", "http://127.0.0.1:4872/x"), ("http://127.0.0.1:48710/x", "http://127.0.0.1:48710/x"), ("https://exemple.org/", "https://exemple.org/")] {
            assert_eq!(entetes_pour_la_fenetre(&tete(&[("Location", avant)], Corps::Aucun), 4871), entetes(&[("Location", apres)]), "{avant}");
        }
    }

    /// Un faux cockpit d'une connexion : il repond a la preuve (bien, mal, ou pas), puis a `requetes` requetes sur la MEME connexion.
    /// Rend son port et ce qu'il a recu.
    fn faux_cockpit(repondre_preuve: fn(&str, u16) -> Option<String>, reponses: Vec<Vec<&'static [u8]>>) -> (u16, std::thread::JoinHandle<Vec<u8>>) {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let fil = std::thread::spawn(move || {
            use std::io::Write;
            let mut recu = vec![];
            let Ok((mut s, _)) = l.accept() else { return recu };
            s.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
            let lire_tete = |s: &mut std::net::TcpStream, recu: &mut Vec<u8>| -> String {
                let debut = recu.len();
                let mut t = [0u8; 1];
                while !recu[debut..].ends_with(b"\r\n\r\n") {
                    match s.read(&mut t) {
                        Ok(1) => recu.push(t[0]),
                        _ => break,
                    }
                }
                String::from_utf8_lossy(&recu[debut..]).to_string()
            };
            let q = lire_tete(&mut s, &mut recu);
            let nonce = q.lines().find_map(|l| l.strip_prefix("X-Fitra-Nonce: ")).unwrap_or("").to_string();
            match repondre_preuve(&nonce, port) {
                Some(r) => {
                    let _ = s.write_all(r.as_bytes());
                }
                None => return recu,
            }
            for morceaux in reponses {
                let q = lire_tete(&mut s, &mut recu);
                if let Some(n) = q.lines().find_map(|l| l.strip_prefix("Content-Length: ")) {
                    let mut c = vec![0u8; n.trim().parse().unwrap()];
                    let _ = s.read_exact(&mut c);
                    recu.extend_from_slice(&c);
                }
                for m in morceaux {
                    let _ = s.write_all(m);
                    let _ = s.flush();
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
            }
            recu
        });
        (port, fil)
    }

    fn bonne_preuve(nonce: &str, port: u16) -> Option<String> {
        Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 4\r\n\r\nbody", preuve_de_test(JETON_FICTIF, port, nonce)))
    }

    #[test]
    fn seule_une_connexion_prouvee_porte_le_jeton_et_elle_sert_encore() {
        let delai = std::time::Duration::from_millis(1500);
        let (port, f) = faux_cockpit(bonne_preuve, vec![vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"], vec![b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", b"5\r\nmonde\r\n", b"0\r\n\r\n"]]);
        let adresse = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let attendue = preuve_de_test(JETON_FICTIF, port, NONCE_FICTIF);
        let (mut s, lu) = connexion_prouvee(adresse, port, NONCE_FICTIF, &attendue, delai).expect("le vrai cockpit");
        let corps_lu = |s: std::net::TcpStream, lu: Vec<u8>, chemin: &str| {
            let mut s = s;
            use std::io::Write;
            s.write_all(&requete_amont("GET", chemin, &[], b"", port, JETON_FICTIF).unwrap()).unwrap();
            let mut r = Reponse::lire(s, lu, false, delai).unwrap();
            let mut c = vec![];
            while let Some(m) = r.suivants().unwrap() {
                c.extend_from_slice(&m);
            }
            (String::from_utf8(c).unwrap(), r.rendre())
        };
        let (c1, rendu) = corps_lu(s.try_clone().unwrap(), lu, "/a");
        assert_eq!(c1, "hello");
        let (s2, lu2) = rendu.expect("la connexion sert encore");
        drop(s);
        s = s2;
        let (c2, _) = corps_lu(s, lu2, "/b");
        assert_eq!(c2, "monde", "le meme cockpit, la meme connexion prouvee, le corps en morceaux decode");
        let recu = String::from_utf8(f.join().unwrap()).unwrap();
        assert_eq!(recu.matches("X-Fitra-Nonce: ").count(), 1, "une preuve par connexion");
        assert_eq!(recu.matches(&format!("X-Jeton: {JETON_FICTIF}")).count(), 2, "le jeton apres la preuve, a chaque requete : {recu}");
        assert!(recu.find("X-Fitra-Nonce").unwrap() < recu.find("X-Jeton").unwrap(), "la preuve AVANT le jeton");
    }

    /// LE FAUX COCKPIT sur le port : il ne recoit jamais le jeton (ni rien d'autre que la question de la preuve).
    #[test]
    fn un_faux_cockpit_ne_recoit_jamais_le_jeton() {
        let delai = std::time::Duration::from_millis(800);
        let faux: [(&str, fn(&str, u16) -> Option<String>); 7] = [
            ("sans preuve", |_, _| Some("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into())),
            ("une preuve inventee", |_, _| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", "0".repeat(64)))),
            ("la preuve d'un autre port (relayee)", |n, p| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", preuve_de_test(JETON_FICTIF, p.wrapping_add(1), n)))),
            ("un autre jeton", |n, p| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", preuve_de_test(&"1".repeat(64), p, n)))),
            ("la bonne preuve mais pas un 200", |n, p| Some(format!("HTTP/1.1 401 Unauthorized\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", preuve_de_test(JETON_FICTIF, p, n)))),
            ("la bonne preuve puis la connexion fermee", |n, p| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n", preuve_de_test(JETON_FICTIF, p, n)))),
            ("muet", |_, _| None),
        ];
        for (nom, repondre) in faux {
            let (port, f) = faux_cockpit(repondre, vec![]);
            let adresse = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let r = connexion_prouvee(adresse, port, NONCE_FICTIF, &preuve_de_test(JETON_FICTIF, port, NONCE_FICTIF), delai);
            assert_eq!(r.map(|_| ()), Err(MESSAGE_RELAIS), "{nom}");
            let recu = String::from_utf8(f.join().unwrap()).unwrap();
            assert!(!recu.contains(JETON_FICTIF) && !recu.to_ascii_lowercase().contains("x-jeton"), "{nom} : {recu}");
        }
        let libre = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let personne = std::net::SocketAddr::from(([127, 0, 0, 1], libre));
        assert_eq!(connexion_prouvee(personne, libre, NONCE_FICTIF, "x", delai).map(|_| ()), Err(MESSAGE_RELAIS), "personne n'ecoute");
    }

    /// Le flux (SSE) : chaque morceau arrive a la fenetre des qu'il est la, sans attendre la fin de la reponse.
    #[test]
    fn un_flux_sse_arrive_morceau_par_morceau() {
        let delai = std::time::Duration::from_millis(1500);
        let (port, f) = faux_cockpit(bonne_preuve, vec![vec![b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n", b"f\r\ndata: premier\n\n\r\n", b"e\r\ndata: second\n\n\r\n", b"0\r\n\r\n"]]);
        let adresse = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let (mut s, lu) = connexion_prouvee(adresse, port, NONCE_FICTIF, &preuve_de_test(JETON_FICTIF, port, NONCE_FICTIF), delai).unwrap();
        use std::io::Write;
        s.write_all(&requete_amont("GET", "/api/stream", &[], b"", port, JETON_FICTIF).unwrap()).unwrap();
        let mut r = Reponse::lire(s, lu, false, delai).unwrap();
        let t0 = std::time::Instant::now();
        let premier = r.suivants().unwrap().unwrap();
        let quand = t0.elapsed();
        assert_eq!(String::from_utf8(premier).unwrap(), "data: premier\n\n");
        let mut reste = vec![];
        while let Some(m) = r.suivants().unwrap() {
            reste.extend_from_slice(&m);
        }
        assert_eq!(String::from_utf8(reste).unwrap(), "data: second\n\n");
        assert!(quand < t0.elapsed(), "le premier evenement avant la fin du flux");
        assert!(quand.as_millis() < 280, "le premier evenement est rendu des qu'il est la ({} ms ; le second vient 150 ms apres)", quand.as_millis());
        f.join().unwrap();
    }

    #[test]
    fn une_reponse_coupee_avant_sa_fin_est_une_erreur() {
        let delai = std::time::Duration::from_millis(800);
        let (port, f) = faux_cockpit(bonne_preuve, vec![vec![b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\ncinq "]]);
        let adresse = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let (mut s, lu) = connexion_prouvee(adresse, port, NONCE_FICTIF, &preuve_de_test(JETON_FICTIF, port, NONCE_FICTIF), delai).unwrap();
        use std::io::Write;
        s.write_all(&requete_amont("GET", "/a", &[], b"", port, JETON_FICTIF).unwrap()).unwrap();
        let mut r = Reponse::lire(s, lu, false, delai).unwrap();
        assert_eq!(r.suivants().unwrap().as_deref(), Some(&b"cinq "[..]));
        f.join().unwrap();
        assert!(r.suivants().is_err(), "45 octets manquent : une erreur, pas une fin");
    }
    // ---------- 12. ou joindre le cockpit ----------

    #[test]
    fn le_reseau_et_l_ip_de_la_vm_se_lisent_par_le_wsl_de_system32_sans_interprete() {
        let r = commande_reseau(Some(r"C:\Windows"));
        assert_eq!(r.programme, r"C:\Windows\System32\wsl.exe");
        assert_eq!(r.arguments, s(&["-d", "Fitra", "-u", "fitra", "--exec", "/bin/cat", "/etc/fitra/reseau.env"]));
        let i = commande_ip_vm(None);
        assert_eq!(i.programme, r"C:\Windows\System32\wsl.exe");
        assert_eq!(i.arguments, s(&["-d", "Fitra", "-u", "fitra", "--exec", "/bin/ip", "-4", "-o", "addr", "show", "dev", "eth0"]));
    }

    #[test]
    fn le_reseau_est_nat_ou_miroir_et_rien_d_autre() {
        assert_eq!(reseau_de("FITRA_COEUR=local\nFITRA_OLLAMA_MODE=nat\nFITRA_OLLAMA_PORT=11500\n"), Some(Reseau::Nat));
        assert_eq!(reseau_de("FITRA_OLLAMA_MODE=miroir\n"), Some(Reseau::Miroir));
        assert_eq!(reseau_de("FITRA_OLLAMA_MODE=miroir\r\n"), Some(Reseau::Miroir), "une fin CRLF");
        for mauvais in ["", "FITRA_OLLAMA_MODE=\n", "FITRA_OLLAMA_MODE=auto\n", "FITRA_OLLAMA_MODE=nat\nFITRA_OLLAMA_MODE=miroir\n", "FITRA_OLLAMA_MODE=nat\nFITRA_OLLAMA_MODE=nat\n", "X_FITRA_OLLAMA_MODE=nat\n", "FITRA_OLLAMA_MODE=NAT\n", " FITRA_OLLAMA_MODE=nat\n"] {
            assert_eq!(reseau_de(mauvais), None, "{mauvais:?}");
        }
    }

    #[test]
    fn l_ip_de_la_vm_est_la_premiere_ipv4_d_eth0_et_jamais_une_adresse_generique() {
        let ligne = "2: eth0    inet 172.29.48.12/20 brd 172.29.63.255 scope global eth0\\       valid_lft forever preferred_lft forever\n";
        assert_eq!(ip_vm_de(ligne), Some(std::net::Ipv4Addr::new(172, 29, 48, 12)));
        let deux = format!("{ligne}2: eth0    inet 10.0.0.5/8 scope global secondary eth0\n");
        assert_eq!(ip_vm_de(&deux), Some(std::net::Ipv4Addr::new(172, 29, 48, 12)), "la premiere");
        for mauvaise in ["", "Device \"eth0\" does not exist.\n", "2: eth0    inet 0.0.0.0/0 scope global eth0\n", "2: eth0    inet 127.0.0.1/8 scope host eth0\n", "2: eth0    inet 224.0.0.1/4 scope global eth0\n", "2: eth0    inet 255.255.255.255/32 scope global eth0\n", "2: eth0    inet 172.29.48/20 scope global eth0\n", "2: eth0    inet6 fe80::1/64 scope link\n", "2: eth0    inet 172.29.48.12 scope global eth0\n", "2: eth0    inet 172.29.48.12/ scope global eth0\n", "2: eth0    inet 172.29.48.12/2x scope global eth0\n"] {
            assert_eq!(ip_vm_de(mauvaise), None, "{mauvaise:?}");
        }
    }

    #[test]
    fn le_relais_joint_l_ip_de_la_vm_en_nat_et_la_boucle_locale_en_miroir() {
        let vm = std::net::Ipv4Addr::new(172, 29, 48, 12);
        assert_eq!(adresse_amont(Reseau::Nat, Some(vm), 4871), Some(std::net::SocketAddr::from(([172, 29, 48, 12], 4871))));
        assert_eq!(adresse_amont(Reseau::Nat, None, 4871), None, "en NAT, jamais la boucle locale (wslrelay la republie) a la place");
        assert_eq!(adresse_amont(Reseau::Miroir, Some(vm), 4871), Some(std::net::SocketAddr::from(([127, 0, 0, 1], 4871))));
        assert_eq!(adresse_amont(Reseau::Miroir, None, 4871), Some(std::net::SocketAddr::from(([127, 0, 0, 1], 4871))));
    }
}
