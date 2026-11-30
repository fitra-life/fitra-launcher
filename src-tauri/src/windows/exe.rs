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
enum Valeur {
    Nul,
    Booleen(bool),
    Nombre(f64),
    Texte(String),
    Liste(Vec<Valeur>),
    Objet(Vec<(String, Valeur)>),
}

fn champ<'a>(o: &'a [(String, Valeur)], nom: &str) -> Option<&'a Valeur> {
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
fn json(t: &str) -> Option<Valeur> {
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

/// Vrai si quelque chose ecoute sur `127.0.0.1:port` avant `delai` (le cockpit dans WSL, joint par la redirection de localhost).
pub fn repond(port: u16, delai: std::time::Duration) -> bool {
    let adresse = std::net::SocketAddr::from(([127, 0, 0, 1], port));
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
        let port = ecoute.local_addr().unwrap().port();
        assert!(repond(port, std::time::Duration::from_secs(2)));
        drop(ecoute);
        let debut = std::time::Instant::now();
        assert!(!repond(port, std::time::Duration::from_millis(600)), "temoin : plus personne n'ecoute");
        assert!(debut.elapsed() >= std::time::Duration::from_millis(500), "il attend jusqu'au delai");
        assert!(debut.elapsed() < std::time::Duration::from_secs(3), "et pas au-dela");
        assert!(!repond(0, std::time::Duration::from_millis(100)));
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
}
