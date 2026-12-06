//! La mise a jour automatique sous Windows : la logique PURE (du texte et des decisions, aucun appel au systeme).
//!
//! Ce fichier se compile SEUL (il ne cite ni `crate::` ni `super::`) : on le teste sur un Mac sans cible Windows,
//! `rustc --edition 2021 --test src-tauri/src/windows/maj_logique.rs -o <dossier>/maj_logique && <dossier>/maj_logique`.
//! Dans l'appli, il n'est compile que pour Windows (`crate::windows::maj_logique`) ; les appels au systeme sont dans `maj.rs`.
//! Ce qui est COMMUN au Mac (quand chercher, le reglage, l'annonce une fois par periode, la verification du manifeste et du setup par
//! minisign) reste dans `maj_auto.rs`, `maj.rs` et `lib.rs` : rien n'en est recopie ici.
//!
//! Gardes (chacune a son temoin dans les tests) :
//!  1. le setup n'est demande qu'a l'adresse `<base>/<version annoncee>/<fichier>.exe`, en https, et seulement avec une taille annoncee
//!     (1 octet a 64 Mio) : curl s'arrete au-dela, et la taille lue doit etre EXACTEMENT celle annoncee ;
//!  2. la signature Authenticode : WinVerifyTrust a 0, un horodatage verifie, l'emetteur Certum, et le SUJET egal a celui de l'appli EN
//!     COURS (lu de la meme facon sur son propre exe) ; une appli en cours non signee refuse tout ; une revocation injoignable n'est pas
//!     une acceptation (on reessaie plus tard) ;
//!  3. la pose seulement au calme (aucune installation, aucun script, la reponse du cockpit lue et fausse, aucun travail) ;
//!  4. la marque de pose : la nouvelle version ne se dit demarree que si elle est la version annoncee ; un retour ecarte la version ;
//!  5. la garde revient en arriere si la nouvelle appli meurt ou se tait au-dela du delai ; un setup qui rate n'est jamais « reussi » ;
//!  6. les chemins : un dossier de mise a jour absolu, une appli `fitra-logiciel.exe` hors du dossier des donnees de Fitra.

#[path = "logique.rs"]
#[allow(dead_code)]
mod logique;

/// L'adresse de base des mises a jour Windows (A CONFIRMER par le proprietaire du projet) : `<base>/latest.json` et `latest.json.sig`.
pub const BASE: &str = "https://fitra.life/telechargements/windows";
/// La taille la plus grande permise pour un setup (le setup 0.1.5 fait 1,4 Mo).
pub const TAILLE_MAX: u64 = 64 * 1024 * 1024;
/// L'attente de la fin de l'ancienne appli, du setup, puis du demarrage de la nouvelle (secondes).
pub const DELAI_FIN_APPLI_S: u64 = 60;
pub const DELAI_SETUP_S: u64 = 600;
pub const DELAI_DEMARRAGE_S: u64 = 180;
/// Le nom de l'executable de l'appli (celui que le setup de Tauri pose).
pub const EXE: &str = "fitra-logiciel.exe";

// ---------- 1. le setup annonce ----------

/// L'adresse du setup a demander : `url` du manifeste (absolue, ou relative a la base) doit etre `<base>/<version>/<fichier>.exe`, avec
/// un nom de fichier fait de lettres, chiffres, `.`, `_`, `-` seulement. Rien d'autre n'est jamais demande.
pub fn url_du_setup(base: &str, version: &str, url: &str) -> Result<String, String> {
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'+') {
        return Err(format!("version illisible : {version}"));
    }
    let base = base.trim_end_matches('/');
    // https, ou la boucle locale en http (le faux serveur des essais : seule une compilation d'essai peut la viser, et curl.exe n'y
    // parle qu'en essai) ; l'adresse du setup est TOUJOURS sous la base, donc du meme schema
    if !base.starts_with("https://") && !base.starts_with("http://127.0.0.1:") {
        return Err(format!("l'adresse des mises a jour doit etre en https : {base}"));
    }
    let absolue = if url.starts_with("https://") || url.starts_with("http://") { url.to_string() } else { format!("{base}/{}", url.trim_start_matches('/')) };
    let prefixe = format!("{base}/{version}/");
    let fichier = absolue.strip_prefix(&prefixe).ok_or_else(|| format!("le setup n'est pas sous {prefixe} : {absolue}"))?;
    let bon = fichier.len() > 4 && fichier.to_ascii_lowercase().ends_with(".exe") && fichier.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-') && !fichier.starts_with('.');
    if !bon {
        return Err(format!("nom de setup refuse : {fichier}"));
    }
    Ok(absolue)
}

/// La taille annoncee : presente, de 1 octet a `TAILLE_MAX`.
pub fn taille_annoncee(taille: Option<u64>) -> Result<u64, String> {
    match taille {
        Some(t) if t >= 1 && t <= TAILLE_MAX => Ok(t),
        Some(t) => Err(format!("taille annoncee refusee : {t} octets")),
        None => Err("le manifeste n'annonce pas la taille du setup".into()),
    }
}

/// La taille lue doit etre exactement celle annoncee.
pub fn taille_exacte(annoncee: u64, lue: u64) -> Result<(), String> {
    if annoncee == lue {
        Ok(())
    } else {
        Err(format!("le setup fait {lue} octets, {annoncee} annonces"))
    }
}

/// Les arguments de curl.exe pour le setup : ceux du manifeste (`base`, https seulement, redirections en https) avec `--max-filesize` a
/// la taille annoncee (curl s'arrete AVANT de lire davantage quand le serveur annonce plus, et en cours de route sinon).
pub fn arguments_curl_setup(base: &[String], taille: u64) -> Vec<String> {
    let mut a = base.to_vec();
    if let Some(i) = a.iter().position(|x| x == "--max-filesize") {
        if i + 1 < a.len() {
            a[i + 1] = taille.to_string();
        }
    }
    a
}

/// curl.exe s'arrete en code 63 (« Maximum file size exceeded ») quand le setup servi depasse `--max-filesize`, c'est-a-dire la
/// taille ANNONCEE par latest.json (`arguments_curl_setup`) : ce setup n'est pas celui qui est annonce. C'est un refus, et non une
/// panne du reseau a retenter une heure plus tard. Sans taille annoncee (le manifeste), rien ne change.
pub fn depasse_la_taille_annoncee(code_curl: Option<i32>, taille_annoncee: bool) -> bool {
    taille_annoncee && code_curl == Some(63)
}

// ---------- 2. la signature Authenticode ----------

/// Ce que WinVerifyTrust et le certificat signataire disent d'un fichier (lu par `maj.rs`, jamais dans le texte d'un outil).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lue {
    /// Le code rendu par WinVerifyTrust (0 = signature valide, chaine de confiance, non revoquee).
    pub statut: i32,
    /// Le CN du sujet du certificat signataire.
    pub sujet: Option<String>,
    /// Le CN de l'emetteur du certificat signataire.
    pub emetteur: Option<String>,
    /// La contre-signature d'horodatage : `None` = aucune ; `Some(0)` = verifiee ; `Some(e)` = son erreur.
    pub horodatage: Option<u32>,
    /// L'empreinte SHA-1 du certificat signataire (pour le journal seulement : elle change au renouvellement).
    pub empreinte: Option<String>,
}

/// Ce qu'on attend du signataire. En production : le sujet de l'appli en cours, un emetteur Certum. En essai seulement (compilation
/// « essai », variables d'essai) : un sujet et un emetteur donnes (un certificat d'essai jetable).
#[derive(Clone, Debug, PartialEq)]
pub enum Attendu {
    /// Le sujet de l'appli en cours (sa propre signature, lue comme celle du setup).
    CommeLAppli(Lue),
    /// Essai : ce sujet et cet emetteur exacts.
    Essai { sujet: String, emetteur: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Accepte,
    /// Le reseau manque (la revocation n'a pas pu etre lue) : on reessaie plus tard, rien n'est accepte.
    Reseau(String),
    Refuse(String),
}

pub const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;
pub const CERT_E_REVOCATION_FAILURE: i32 = 0x800B_010Eu32 as i32;
pub const CRYPT_E_REVOCATION_OFFLINE: i32 = 0x8009_2013u32 as i32;
pub const CRYPT_E_NO_REVOCATION_CHECK: i32 = 0x8009_2012u32 as i32;
/// Le prefixe du CN des emetteurs permis en production.
pub const EMETTEUR_PREFIXE: &str = "Certum ";

fn cn_utilisable(c: &Option<String>) -> Option<&str> {
    c.as_deref().filter(|s| !s.trim().is_empty() && !s.chars().any(|c| c.is_control()))
}

/// Le jugement de la signature d'un setup.
pub fn juger_signature(setup: &Lue, attendu: &Attendu) -> Verdict {
    match setup.statut {
        0 => {}
        TRUST_E_NOSIGNATURE => return Verdict::Refuse("le setup n'est pas signe".into()),
        CERT_E_REVOCATION_FAILURE | CRYPT_E_REVOCATION_OFFLINE | CRYPT_E_NO_REVOCATION_CHECK => return Verdict::Reseau(format!("la revocation du certificat n'a pas pu etre lue ({:#010x})", setup.statut as u32)),
        s => return Verdict::Refuse(format!("signature refusee par Windows ({:#010x})", s as u32)),
    }
    if setup.horodatage != Some(0) {
        return Verdict::Refuse(format!("pas d'horodatage verifie ({:?})", setup.horodatage));
    }
    let (Some(sujet), Some(emetteur)) = (cn_utilisable(&setup.sujet), cn_utilisable(&setup.emetteur)) else {
        return Verdict::Refuse("sujet ou emetteur du certificat illisible".into());
    };
    let (sujet_attendu, emetteur_ok) = match attendu {
        Attendu::CommeLAppli(appli) => {
            if appli.statut != 0 {
                return Verdict::Refuse(format!("l'appli en cours n'a pas de signature valide ({:#010x}) : aucune mise a jour automatique", appli.statut as u32));
            }
            let Some(s) = cn_utilisable(&appli.sujet) else {
                return Verdict::Refuse("le sujet de l'appli en cours est illisible".into());
            };
            (s.to_string(), emetteur.starts_with(EMETTEUR_PREFIXE))
        }
        Attendu::Essai { sujet, emetteur: e } => (sujet.clone(), !e.is_empty() && emetteur == e),
    };
    if !emetteur_ok {
        return Verdict::Refuse(format!("emetteur refuse : {emetteur}"));
    }
    if sujet != sujet_attendu {
        return Verdict::Refuse(format!("signataire refuse : {sujet}"));
    }
    Verdict::Accepte
}

// ---------- 3. le calme ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signaux {
    /// Une installation de l'appli (fenetre, reprise, travail que « Retour » attend).
    pub installation_appli: bool,
    /// installation.json dit qu'un script tourne (commence, ni termine, ni sorti).
    pub script_en_cours: bool,
    /// Fitra est installe (un cockpit existe dans WSL) : alors il faut sa reponse.
    pub cockpit_installe: bool,
    /// `GET /api/jarvis/etat` → `en_cours` sur une connexion prouvee ; `None` = pas de reponse.
    pub reponse_en_cours: Option<bool>,
    /// Le code de `travail-en-cours.js` dans la distribution (0 = rien) ; `None` = non lu.
    pub travail: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Occupe {
    Installation,
    Script,
    Reponse,
    CockpitMuet,
    Travail(i32),
}

/// Calme ? Un cockpit installe qui ne repond pas compte OCCUPE (echec ferme), et un travail non lu aussi.
pub fn calme(s: &Signaux) -> Result<(), Occupe> {
    if s.installation_appli {
        return Err(Occupe::Installation);
    }
    if s.script_en_cours {
        return Err(Occupe::Script);
    }
    if !s.cockpit_installe {
        return Ok(());
    }
    match s.reponse_en_cours {
        None => return Err(Occupe::CockpitMuet),
        Some(true) => return Err(Occupe::Reponse),
        Some(false) => {}
    }
    match s.travail {
        Some(0) => Ok(()),
        Some(c) => Err(Occupe::Travail(c)),
        None => Err(Occupe::Travail(-1)),
    }
}

/// La commande lancee dans la distribution pour `travail-en-cours.js` (un texte FIXE, sans aucune donnee venue d'ailleurs) : absent,
/// il rend 0 (comme sur le Mac, ou un script absent est ignore) ; present, avec l'environnement du cockpit.
pub const COMMANDE_TRAVAIL: &str = "cd \"$HOME/AIOS/cockpit\" 2>/dev/null || exit 0; [ -f travail-en-cours.js ] || exit 0; set -a; [ -f \"$HOME/.config/naissance/env\" ] && . \"$HOME/.config/naissance/env\"; set +a; N=\"${FITRA_PROGRAMMES:-$HOME/.fitra/programmes}/node/bin/node\"; [ -x \"$N\" ] || N=node; if [ -x \"$HOME/.fitra/bin/fitra-service\" ]; then exec \"$HOME/.fitra/bin/fitra-service\" \"$N\" travail-en-cours.js; else exec \"$N\" travail-en-cours.js; fi";

// ---------- 4. la marque de pose ----------

pub const POSEE: &str = "posee";
pub const LANCEE: &str = "lancee";
pub const DEMARREE: &str = "demarree";
pub const GARDE_FINIE: &str = "garde_finie";
pub const REVENUE: &str = "revenue";

/// Ce que l'appli fait de la marque au tout debut de `run()`.
#[derive(Clone, Debug, PartialEq)]
pub enum AuDemarrage {
    Rien,
    /// Je suis la version annoncee, lancee par la garde : j'ecris « demarree ».
    Demarree,
    /// Je suis l'ancienne, revenue (ou restee en plan) : j'ecarte cette version et je le dis.
    Revenue { ecartee: String },
    /// La garde a fini : la marque peut partir.
    Effacer,
}

pub fn au_demarrage(etat: &str, neuve: &str, ancienne: &str, version: &str) -> AuDemarrage {
    match etat {
        LANCEE if neuve == version => AuDemarrage::Demarree,
        GARDE_FINIE if neuve == version => AuDemarrage::Effacer,
        REVENUE if ancienne == version => AuDemarrage::Revenue { ecartee: neuve.to_string() },
        // une pose restee en plan (coupure avant que la garde ne lance quoi que ce soit) : l'ancienne redemarre, c'est un retour
        POSEE if ancienne == version && neuve != version => AuDemarrage::Revenue { ecartee: neuve.to_string() },
        _ => AuDemarrage::Rien,
    }
}

/// Ce que fait la garde apres un regard sur la marque et la nouvelle appli.
#[derive(Clone, Debug, PartialEq)]
pub enum Pas {
    Attendre,
    Fini,
    Revenir(String),
}

pub fn pas_de_garde(etat: Option<&str>, neuve_vivante: bool, ecoule_s: u64, delai_s: u64) -> Pas {
    if matches!(etat, Some(DEMARREE) | Some(GARDE_FINIE)) {
        return Pas::Fini;
    }
    if !neuve_vivante {
        return Pas::Revenir("la nouvelle version s'est arretee avant de demarrer".into());
    }
    if ecoule_s >= delai_s {
        return Pas::Revenir(format!("la nouvelle version n'a pas demarre en {delai_s} s"));
    }
    Pas::Attendre
}

/// L'issue du setup : reussi seulement si son code est 0 ET que l'appli est la apres lui.
pub fn issue_setup(code: Option<i32>, appli_presente: bool) -> Result<(), String> {
    match (code, appli_presente) {
        (Some(0), true) => Ok(()),
        (Some(0), false) => Err("le setup rend 0 mais l'appli n'est pas la".into()),
        (Some(c), _) => Err(format!("le setup rend {c}")),
        (None, _) => Err("le setup n'a pas fini dans le delai (arrete)".into()),
    }
}

/// Les arguments du setup NSIS de Tauri : silencieux, dans le dossier de l'installation precedente (celui de la cle de desinstallation).
pub fn arguments_setup() -> Vec<String> {
    vec!["/S".to_string()]
}

/// Les arguments de la garde : `--garde-maj <pid>` (la marque est toujours celle du dossier de la mise a jour, jamais un chemin).
pub fn arguments_garde(pid: u32) -> Vec<String> {
    vec!["--garde-maj".to_string(), pid.to_string()]
}

// ---------- 5. les chemins ----------

/// `%LOCALAPPDATA%\life.fitra.logiciel\maj` (le dossier de Tauri pour cette appli), ou `None` sans LOCALAPPDATA absolu.
pub fn dossier_maj(localappdata: Option<&str>, identifiant: &str) -> Option<String> {
    let l = localappdata.filter(|l| logique::est_absolu(l))?;
    if identifiant.is_empty() || identifiant.contains(['\\', '/']) || identifiant.contains("..") {
        return None;
    }
    Some(format!("{}\\{identifiant}\\maj", l.trim_end_matches(['\\', '/'])))
}

pub fn fichier_marque(dossier: &str) -> String {
    format!("{dossier}\\pose.json")
}
pub fn fichier_setup(dossier: &str) -> String {
    format!("{dossier}\\setup-pret.exe")
}
pub fn fichier_garde(dossier: &str) -> String {
    format!("{dossier}\\garde.exe")
}
pub fn dossier_sauvegarde(dossier: &str) -> String {
    format!("{dossier}\\ancienne")
}
pub fn fichier_verrou(dossier: &str) -> String {
    format!("{dossier}\\instance.verrou")
}

/// Le dossier de l'appli (celui que le setup remplace) depuis son exe : absolu, `fitra-logiciel.exe`, sans `..`, et JAMAIS dans le
/// dossier des donnees de Fitra (`%LOCALAPPDATA%\Fitra`) ni dans celui de la mise a jour.
pub fn dossier_appli(exe: &str, dossier_fitra: &str, dossier_maj: &str) -> Result<String, String> {
    let n = logique::normaliser(exe);
    if !logique::est_absolu(&n) || n.split('\\').any(|c| c == ".." || c == ".") {
        return Err(format!("exe illisible : {exe}"));
    }
    let (dossier, nom) = n.rsplit_once('\\').ok_or_else(|| format!("exe illisible : {exe}"))?;
    if nom != EXE {
        return Err(format!("ce n'est pas l'appli Fitra : {nom}"));
    }
    for interdit in [dossier_fitra, dossier_maj] {
        let i = logique::normaliser(interdit);
        if i.is_empty() || dossier == i || dossier.starts_with(&format!("{i}\\")) {
            return Err(format!("l'appli est dans un dossier refuse : {dossier}"));
        }
    }
    let (d, _) = exe.rsplit_once(['\\', '/']).ok_or_else(|| format!("exe illisible : {exe}"))?;
    Ok(d.to_string())
}

// ---------- 6. la mise a niveau du code ----------

/// Le code installe dans WSL (installation.json : `code_version`) n'est pas celui de la table de l'appli : la fenetre de
/// l'installateur rejoue le script (idempotent, la memoire gardee). Rien a faire tant que Fitra n'est pas installe.
pub fn mise_a_niveau_requise(installe: bool, code_version: Option<&str>, version_table: &str) -> bool {
    installe && !version_table.is_empty() && code_version != Some(version_table)
}

// ---------- 7. les phrases propres a Windows (A VALIDER par le proprietaire du projet) ----------

/// Elles REMPLACENT, sous Windows, les phrases du Mac de meme cle (maj_auto::TEXTES) qui parlent du Mac. Ordre : fr, en, ar.
pub const TEXTES_WINDOWS: &[(&str, [&str; 3])] = &[
    (
        "emplacement",
        [
            "Je ne peux pas remplacer Fitra là où elle se trouve. Télécharge la nouvelle version sur fitra.life et lance-la.",
            "I cannot replace Fitra where it is. Download the new version from fitra.life and run it.",
            "لا يمكنني استبدال Fitra في مكانه الحالي. نزّل الإصدار الجديد من fitra.life وشغّله.",
        ],
    ),
    (
        "revenue",
        [
            "Fitra {v} n'a pas démarré sur ce PC : Fitra est revenue à la version {a}. Rien n'est perdu.",
            "Fitra {v} did not start on this PC: Fitra went back to version {a}. Nothing is lost.",
            "لم يبدأ Fitra {v} على هذا الحاسوب: عاد Fitra إلى الإصدار {a}. لم يُفقد شيء.",
        ],
    ),
];

/// La phrase Windows de cette cle, si elle existe (langue inconnue : fr).
pub fn texte_windows(cle: &str, langue: &str) -> Option<&'static str> {
    let i = ["fr", "en", "ar"].iter().position(|l| *l == langue).unwrap_or(0);
    TEXTES_WINDOWS.iter().find(|(k, _)| *k == cle).map(|(_, t)| t[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "0.1.6";

    fn bonne() -> Lue {
        Lue { statut: 0, sujet: Some("Open Source Developer X".into()), emetteur: Some("Certum Code Signing 2021 CA".into()), horodatage: Some(0), empreinte: Some("AB".into()) }
    }

    // ---- 1. le setup annonce

    #[test]
    fn le_setup_n_est_demande_que_sous_la_base_et_la_version_annoncees_et_temoin() {
        let ok = format!("{BASE}/0.1.6/Fitra_0.1.6_x64-setup.exe");
        assert_eq!(url_du_setup(BASE, V, &ok), Ok(ok.clone()), "temoin : l'adresse attendue passe");
        assert_eq!(url_du_setup(BASE, V, "0.1.6/Fitra_0.1.6_x64-setup.exe"), Ok(ok.clone()), "relative a la base");
        assert_eq!(url_du_setup(&format!("{BASE}/"), V, "/0.1.6/Fitra_0.1.6_x64-setup.exe"), Ok(ok));
        for mauvaise in [
            format!("{BASE}/0.1.7/Fitra_0.1.6_x64-setup.exe"),
            format!("https://ailleurs.example/telechargements/windows/0.1.6/Fitra_0.1.6_x64-setup.exe"),
            format!("{}/0.1.6/Fitra_0.1.6_x64-setup.exe", BASE.replace("https://", "http://")),
            format!("{BASE}/0.1.6/../0.1.5/Fitra_0.1.5_x64-setup.exe"),
            format!("{BASE}/0.1.6/sous/Fitra.exe"),
            format!("{BASE}/0.1.6/Fitra_0.1.6_x64-setup.msi"),
            format!("{BASE}/0.1.6/.exe"),
            format!("{BASE}/0.1.6/Fitra setup.exe"),
            format!("{BASE}/0.1.6/Fitra.exe?x=1"),
        ] {
            assert!(url_du_setup(BASE, V, &mauvaise).is_err(), "{mauvaise}");
        }
    }

    #[test]
    fn une_version_ou_une_base_illisibles_ne_donnent_aucune_adresse() {
        assert!(url_du_setup(BASE, "0.1.6/../x", "Fitra.exe").is_err());
        assert!(url_du_setup(BASE, "", "Fitra.exe").is_err());
        // une version qui porte un chemin, meme quand l'adresse suit ce chemin
        assert!(url_du_setup(BASE, "0.1.6/x", &format!("{BASE}/0.1.6/x/Fitra.exe")).is_err());
        assert!(url_du_setup(BASE, "0.1.6 x", &format!("{BASE}/0.1.6 x/Fitra.exe")).is_err());
        assert!(url_du_setup("http://fitra.life/telechargements/windows", V, "0.1.6/Fitra.exe").is_err(), "jamais http");
        // le faux serveur des essais (boucle locale) : son setup sous lui, jamais ailleurs
        assert_eq!(url_du_setup("http://127.0.0.1:4880", V, "0.1.6/Fitra.exe").as_deref(), Ok("http://127.0.0.1:4880/0.1.6/Fitra.exe"));
        assert!(url_du_setup("http://127.0.0.1:4880", V, "https://fitra.life/telechargements/windows/0.1.6/Fitra.exe").is_err());
        assert!(url_du_setup("http://127.0.0.10:4880", V, "0.1.6/Fitra.exe").is_err(), "127.0.0.10 n'est pas la boucle attendue");
        assert!(url_du_setup(BASE, V, "http://127.0.0.1:4880/0.1.6/Fitra.exe").is_err(), "une base https ne mene jamais a la boucle locale");
    }

    #[test]
    fn la_taille_doit_etre_annoncee_bornee_et_exacte() {
        assert_eq!(taille_annoncee(Some(1_474_640)), Ok(1_474_640));
        assert_eq!(taille_annoncee(Some(TAILLE_MAX)), Ok(TAILLE_MAX), "temoin : la borne passe");
        assert!(taille_annoncee(Some(TAILLE_MAX + 1)).is_err());
        assert!(taille_annoncee(Some(0)).is_err());
        assert!(taille_annoncee(None).is_err(), "sans taille annoncee, aucun telechargement");
        assert_eq!(taille_exacte(10, 10), Ok(()));
        assert!(taille_exacte(10, 11).is_err());
        assert!(taille_exacte(10, 9).is_err());
    }

    #[test]
    fn curl_s_arrete_a_la_taille_annoncee() {
        let base: Vec<String> = ["--proto", "=https", "--max-filesize", "67108864", "--", "https://x"].iter().map(|s| s.to_string()).collect();
        let a = arguments_curl_setup(&base, 1234);
        assert_eq!(a, ["--proto", "=https", "--max-filesize", "1234", "--", "https://x"]);
    }

    #[test]
    fn un_setup_plus_gros_qu_annonce_est_un_refus_pas_une_panne_du_reseau() {
        assert!(depasse_la_taille_annoncee(Some(63), true), "curl 63 sur le setup : plus gros que la taille de latest.json");
        // temoins : sans taille annoncee (le manifeste), ou un autre code de curl (6 resolution, 7 connexion, 28 delai, 35 TLS), ou
        // aucun code (curl tue) : une panne du reseau, comme avant
        assert!(!depasse_la_taille_annoncee(Some(63), false));
        for c in [Some(6), Some(7), Some(28), Some(35), Some(0), Some(-1), None] {
            assert!(!depasse_la_taille_annoncee(c, true), "{c:?}");
        }
    }

    // ---- 2. la signature

    #[test]
    fn un_setup_signe_horodate_par_le_meme_sujet_qu_l_appli_et_un_emetteur_certum_est_accepte() {
        assert_eq!(juger_signature(&bonne(), &Attendu::CommeLAppli(bonne())), Verdict::Accepte);
        // un certificat renouvele (autre empreinte, meme sujet, meme emetteur) passe : c'est la raison de ne pas figer l'empreinte
        let renouvele = Lue { empreinte: Some("CD".into()), ..bonne() };
        assert_eq!(juger_signature(&renouvele, &Attendu::CommeLAppli(bonne())), Verdict::Accepte);
    }

    #[test]
    fn un_autre_sujet_est_refuse() {
        let autre = Lue { sujet: Some("Open Source Developer Y".into()), ..bonne() };
        assert!(matches!(juger_signature(&autre, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(m) if m.contains("signataire")));
        let casse = Lue { sujet: Some("open source developer x".into()), ..bonne() };
        assert!(matches!(juger_signature(&casse, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(_)), "egalite exacte");
    }

    #[test]
    fn un_emetteur_qui_n_est_pas_certum_est_refuse() {
        let autre = Lue { emetteur: Some("Autre Code Signing CA".into()), ..bonne() };
        assert!(matches!(juger_signature(&autre, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(m) if m.contains("emetteur")));
        let colle = Lue { emetteur: Some("CertumX CA".into()), ..bonne() };
        assert!(matches!(juger_signature(&colle, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(_)), "« Certum » suivi d'une espace");
    }

    #[test]
    fn sans_horodatage_verifie_le_setup_est_refuse() {
        for h in [None, Some(1u32), Some(0x8009_6005)] {
            let s = Lue { horodatage: h, ..bonne() };
            assert!(matches!(juger_signature(&s, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(m) if m.contains("horodatage")), "{h:?}");
        }
    }

    #[test]
    fn windows_doit_dire_zero_un_setup_non_signe_ou_invalide_est_refuse() {
        let non = Lue { statut: TRUST_E_NOSIGNATURE, ..Lue::default() };
        assert!(matches!(juger_signature(&non, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(m) if m.contains("pas signe")));
        // TRUST_E_BAD_DIGEST (fichier modifie apres la signature), CERT_E_UNTRUSTEDROOT, CERT_E_REVOKED
        for s in [0x8009_6010u32 as i32, 0x800B_0109u32 as i32, 0x800B_010Cu32 as i32, 1] {
            let l = Lue { statut: s, ..bonne() };
            assert!(matches!(juger_signature(&l, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(_)), "{s:#x}");
        }
    }

    #[test]
    fn une_revocation_injoignable_n_est_pas_une_acceptation_on_reessaie() {
        for s in [CERT_E_REVOCATION_FAILURE, CRYPT_E_REVOCATION_OFFLINE, CRYPT_E_NO_REVOCATION_CHECK] {
            let l = Lue { statut: s, ..bonne() };
            assert!(matches!(juger_signature(&l, &Attendu::CommeLAppli(bonne())), Verdict::Reseau(_)), "{s:#x}");
        }
    }

    #[test]
    fn une_appli_en_cours_non_signee_refuse_toute_mise_a_jour() {
        let appli = Lue { statut: TRUST_E_NOSIGNATURE, ..Lue::default() };
        assert!(matches!(juger_signature(&bonne(), &Attendu::CommeLAppli(appli)), Verdict::Refuse(m) if m.contains("appli en cours")));
        // une signature de l'appli que Windows refuse (revoquee, chaine cassee) meme si son sujet se lit : refus
        let revoquee = Lue { statut: 0x800B_010Cu32 as i32, ..bonne() };
        assert!(matches!(juger_signature(&bonne(), &Attendu::CommeLAppli(revoquee)), Verdict::Refuse(m) if m.contains("appli en cours")));
        let sans_sujet = Lue { sujet: None, ..bonne() };
        assert!(matches!(juger_signature(&bonne(), &Attendu::CommeLAppli(sans_sujet)), Verdict::Refuse(_)));
        let vide = Lue { sujet: Some(" ".into()), ..bonne() };
        assert!(matches!(juger_signature(&bonne(), &Attendu::CommeLAppli(vide.clone())), Verdict::Refuse(_)), "un sujet vide n'egale rien");
        assert!(matches!(juger_signature(&Lue { sujet: Some(" ".into()), ..bonne() }, &Attendu::CommeLAppli(vide)), Verdict::Refuse(_)), "deux sujets vides ne s'egalent pas");
    }

    #[test]
    fn un_sujet_ou_un_emetteur_illisibles_sont_refuses() {
        for s in [Lue { sujet: None, ..bonne() }, Lue { emetteur: None, ..bonne() }, Lue { sujet: Some("Open Source Developer X\n".into()), ..bonne() }] {
            assert!(matches!(juger_signature(&s, &Attendu::CommeLAppli(bonne())), Verdict::Refuse(_)), "{s:?}");
        }
        // un sujet a caractere de controle est illisible, meme egal a celui de l'appli
        let controle = Lue { sujet: Some("Open Source Developer X\u{7}".into()), ..bonne() };
        assert!(matches!(juger_signature(&controle, &Attendu::CommeLAppli(controle.clone())), Verdict::Refuse(m) if m.contains("illisible")));
    }

    #[test]
    fn en_essai_le_sujet_et_l_emetteur_sont_exacts() {
        let essai = Lue { sujet: Some("Essai signataire".into()), emetteur: Some("Essai racine".into()), ..bonne() };
        let a = Attendu::Essai { sujet: "Essai signataire".into(), emetteur: "Essai racine".into() };
        assert_eq!(juger_signature(&essai, &a), Verdict::Accepte);
        let autre = Lue { sujet: Some("Essai autre".into()), ..essai.clone() };
        assert!(matches!(juger_signature(&autre, &a), Verdict::Refuse(_)));
        let mauvais_emetteur = Lue { emetteur: Some("Essai racine 2".into()), ..essai.clone() };
        assert!(matches!(juger_signature(&mauvais_emetteur, &a), Verdict::Refuse(_)));
        let vide = Attendu::Essai { sujet: "Essai signataire".into(), emetteur: String::new() };
        assert!(matches!(juger_signature(&essai, &vide), Verdict::Refuse(_)), "un emetteur d'essai vide n'ouvre rien");
    }

    // ---- 3. le calme

    #[test]
    fn calme_seulement_sans_installation_sans_script_avec_la_reponse_fausse_et_aucun_travail() {
        let ok = Signaux { cockpit_installe: true, reponse_en_cours: Some(false), travail: Some(0), ..Signaux::default() };
        assert_eq!(calme(&ok), Ok(()), "temoin");
        assert_eq!(calme(&Signaux { installation_appli: true, ..ok.clone() }), Err(Occupe::Installation));
        assert_eq!(calme(&Signaux { script_en_cours: true, ..ok.clone() }), Err(Occupe::Script));
        assert_eq!(calme(&Signaux { reponse_en_cours: Some(true), ..ok.clone() }), Err(Occupe::Reponse));
        assert_eq!(calme(&Signaux { reponse_en_cours: None, ..ok.clone() }), Err(Occupe::CockpitMuet), "un cockpit muet compte occupe");
        assert_eq!(calme(&Signaux { travail: Some(1), ..ok.clone() }), Err(Occupe::Travail(1)));
        assert_eq!(calme(&Signaux { travail: Some(2), ..ok.clone() }), Err(Occupe::Travail(2)));
        assert_eq!(calme(&Signaux { travail: None, ..ok.clone() }), Err(Occupe::Travail(-1)), "un travail non lu compte occupe");
        assert_eq!(calme(&Signaux::default()), Ok(()), "rien d'installe : rien a attendre");
        assert_eq!(calme(&Signaux { installation_appli: true, ..Signaux::default() }), Err(Occupe::Installation), "meme sans cockpit, une installation bloque");
    }

    #[test]
    fn la_commande_du_travail_est_fixe_et_ignore_un_script_absent() {
        assert!(COMMANDE_TRAVAIL.contains("[ -f travail-en-cours.js ] || exit 0"));
        assert!(COMMANDE_TRAVAIL.contains("$HOME/AIOS/cockpit"));
        assert!(!COMMANDE_TRAVAIL.contains("{}"), "aucune donnee inseree");
    }

    // ---- 4. la marque

    #[test]
    fn la_nouvelle_ne_se_dit_demarree_que_si_elle_est_la_version_annoncee() {
        assert_eq!(au_demarrage(LANCEE, "0.1.6", "0.1.5", "0.1.6"), AuDemarrage::Demarree);
        assert_eq!(au_demarrage(LANCEE, "0.1.7", "0.1.6", "0.1.6"), AuDemarrage::Rien, "temoin : une autre version ne confirme pas (la garde decide)");
        assert_eq!(au_demarrage(POSEE, "0.1.6", "0.1.5", "0.1.6"), AuDemarrage::Rien, "posee : la garde n'a pas encore lance le setup");
        assert_eq!(au_demarrage(GARDE_FINIE, "0.1.6", "0.1.5", "0.1.6"), AuDemarrage::Effacer);
        assert_eq!(au_demarrage(DEMARREE, "0.1.6", "0.1.5", "0.1.6"), AuDemarrage::Rien);
    }

    #[test]
    fn l_ancienne_revenue_ou_restee_en_plan_ecarte_la_version() {
        assert_eq!(au_demarrage(REVENUE, "0.1.6", "0.1.5", "0.1.5"), AuDemarrage::Revenue { ecartee: "0.1.6".into() });
        assert_eq!(au_demarrage(POSEE, "0.1.6", "0.1.5", "0.1.5"), AuDemarrage::Revenue { ecartee: "0.1.6".into() });
        assert_eq!(au_demarrage(REVENUE, "0.1.6", "0.1.5", "0.1.4"), AuDemarrage::Rien, "une autre appli ne touche a rien");
        assert_eq!(au_demarrage(LANCEE, "0.1.6", "0.1.5", "0.1.5"), AuDemarrage::Rien, "lancee : la garde tient la decision");
        assert_eq!(au_demarrage("inconnu", "0.1.6", "0.1.5", "0.1.6"), AuDemarrage::Rien);
    }

    #[test]
    fn la_garde_revient_si_la_nouvelle_meurt_ou_se_tait_et_finit_si_elle_demarre() {
        assert_eq!(pas_de_garde(Some(DEMARREE), true, 5, 180), Pas::Fini);
        assert_eq!(pas_de_garde(Some(DEMARREE), false, 500, 180), Pas::Fini, "demarree puis quittee : fini");
        assert_eq!(pas_de_garde(Some(GARDE_FINIE), true, 5, 180), Pas::Fini);
        assert_eq!(pas_de_garde(Some(LANCEE), true, 179, 180), Pas::Attendre);
        assert!(matches!(pas_de_garde(Some(LANCEE), true, 180, 180), Pas::Revenir(_)), "le delai");
        assert!(matches!(pas_de_garde(Some(LANCEE), false, 1, 180), Pas::Revenir(_)), "morte avant de demarrer");
        assert!(matches!(pas_de_garde(None, true, 200, 180), Pas::Revenir(_)), "marque illisible : au delai, retour");
        assert!(matches!(pas_de_garde(Some(REVENUE), true, 1, 180), Pas::Attendre), "revenue ne vaut pas demarree");
    }

    #[test]
    fn un_setup_qui_rate_n_est_jamais_reussi() {
        assert_eq!(issue_setup(Some(0), true), Ok(()));
        assert!(issue_setup(Some(0), false).is_err(), "code 0 sans appli");
        assert!(issue_setup(Some(1), true).is_err());
        assert!(issue_setup(Some(2), true).is_err());
        assert!(issue_setup(None, true).is_err(), "arrete au delai");
    }

    #[test]
    fn les_arguments_du_setup_et_de_la_garde() {
        assert_eq!(arguments_setup(), ["/S"]);
        assert_eq!(arguments_garde(4242), ["--garde-maj", "4242"]);
    }

    // ---- 5. les chemins

    #[test]
    fn le_dossier_de_la_mise_a_jour_est_sous_localappdata_et_absolu() {
        assert_eq!(dossier_maj(Some(r"C:\Users\a\AppData\Local"), "life.fitra.logiciel").as_deref(), Some(r"C:\Users\a\AppData\Local\life.fitra.logiciel\maj"));
        assert_eq!(dossier_maj(Some(r"C:\Users\a\AppData\Local\"), "life.fitra.logiciel").as_deref(), Some(r"C:\Users\a\AppData\Local\life.fitra.logiciel\maj"));
        assert_eq!(dossier_maj(Some("AppData"), "life.fitra.logiciel"), None, "relatif : rien");
        assert_eq!(dossier_maj(None, "life.fitra.logiciel"), None);
        assert_eq!(dossier_maj(Some(r"C:\L"), r"..\x"), None);
        assert_eq!(dossier_maj(Some(r"C:\L"), ""), None);
        assert_eq!(dossier_maj(Some(r"C:\L"), ".."), None, "jamais le parent de LOCALAPPDATA");
        let d = r"C:\L\life.fitra.logiciel\maj";
        assert_eq!(fichier_marque(d), r"C:\L\life.fitra.logiciel\maj\pose.json");
        assert_eq!(fichier_setup(d), r"C:\L\life.fitra.logiciel\maj\setup-pret.exe");
        assert_eq!(fichier_garde(d), r"C:\L\life.fitra.logiciel\maj\garde.exe");
        assert_eq!(dossier_sauvegarde(d), r"C:\L\life.fitra.logiciel\maj\ancienne");
        assert_eq!(fichier_verrou(d), r"C:\L\life.fitra.logiciel\maj\instance.verrou");
    }

    #[test]
    fn le_dossier_de_l_appli_est_celui_de_fitra_logiciel_exe_hors_des_donnees() {
        let (f, m) = (r"C:\U\AppData\Local\Fitra", r"C:\U\AppData\Local\life.fitra.logiciel\maj");
        assert_eq!(dossier_appli(r"C:\U\AppData\Local\Programs\Fitra\fitra-logiciel.exe", f, m).as_deref(), Ok(r"C:\U\AppData\Local\Programs\Fitra"));
        assert_eq!(dossier_appli(r"C:\U\AppData\Local\Programs\Fitra\Fitra-Logiciel.EXE", f, m).as_deref(), Ok(r"C:\U\AppData\Local\Programs\Fitra"), "la casse de Windows");
        assert!(dossier_appli(r"C:\U\AppData\Local\Fitra\fitra-logiciel.exe", f, m).is_err(), "jamais dans les donnees");
        assert!(dossier_appli(r"C:\U\AppData\Local\Fitra\programmes\fitra-logiciel.exe", f, m).is_err());
        assert!(dossier_appli(r"C:\U\AppData\Local\life.fitra.logiciel\maj\fitra-logiciel.exe", f, m).is_err(), "jamais la garde elle-meme");
        assert!(dossier_appli(r"C:\U\AppData\Local\Programs\Fitra\garde.exe", f, m).is_err());
        assert!(dossier_appli(r"fitra-logiciel.exe", f, m).is_err());
        assert!(dossier_appli(r"C:\U\..\Fitra\fitra-logiciel.exe", f, m).is_err());
        assert!(dossier_appli(r"C:\U\AppData\Local\Programs\Fitra\fitra-logiciel.exe", "", m).is_err(), "un dossier Fitra inconnu : refus");
        assert_eq!(dossier_appli(r"C:\U\AppData\Local\Fitra-ancien\fitra-logiciel.exe", f, m).as_deref(), Ok(r"C:\U\AppData\Local\Fitra-ancien"), "temoin : un voisin au nom proche n'est pas le dossier des donnees");
    }

    // ---- 6. la mise a niveau

    #[test]
    fn la_mise_a_niveau_vient_quand_le_code_installe_n_est_pas_celui_de_la_table() {
        assert!(mise_a_niveau_requise(true, Some("0.1.5"), "0.1.6"));
        assert!(mise_a_niveau_requise(true, None, "0.1.6"), "code inconnu : on rejoue");
        assert!(!mise_a_niveau_requise(true, Some("0.1.6"), "0.1.6"), "temoin : le meme code");
        assert!(!mise_a_niveau_requise(false, Some("0.1.5"), "0.1.6"), "rien d'installe : l'installation normale");
        assert!(!mise_a_niveau_requise(true, Some("0.1.5"), ""), "table illisible : rien");
    }

    // ---- 7. les phrases

    #[test]
    fn les_phrases_windows_existent_dans_les_trois_langues_et_ne_parlent_pas_du_mac() {
        for (cle, t) in TEXTES_WINDOWS {
            assert!(t.iter().all(|s| !s.trim().is_empty()), "{cle}");
            assert!(t.iter().all(|s| !s.contains("Mac") && !s.contains("Applications")), "{cle}");
            assert!(t[2].chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)), "{cle} : l'arabe est en arabe");
            let marques = |s: &str| (s.contains("{v}"), s.contains("{a}"));
            assert!(t.iter().all(|s| marques(s) == marques(t[0])), "{cle}");
        }
        assert!(texte_windows("revenue", "fr").unwrap().contains("PC"));
        assert_eq!(texte_windows("revenue", "xx"), texte_windows("revenue", "fr"));
        assert_eq!(texte_windows("prete", "fr"), None, "les autres phrases restent les communes");
        assert!(texte_windows("emplacement", "en").unwrap().contains("Download"));
    }
}
