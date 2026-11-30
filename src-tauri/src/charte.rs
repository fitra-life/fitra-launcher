//! La charte : l'appli ne l'EMBARQUE pas, elle la LIT sur fitra.life (decision de la coordination : le texte valide est celui que
//! le site publie ; le premier lancement a de toute facon besoin d'Internet pour le telechargement).
//!
//! `ui/charte.json` ne porte que des metadonnees : la version, et pour chaque langue l'adresse du texte, son SHA-256 attendu et la
//! page du site. La lecture :
//!   - https seulement, l'hote `fitra.life` EXACT (ni port, ni identifiant, ni sous-domaine), un chemin ;
//!   - AUCUNE redirection suivie (curl sans `--location`, `--max-redirs 0`) : une reponse 3xx est refusee, quel que soit l'hote ;
//!   - 64 Kio au plus, un delai de connexion et un delai total ;
//!   - le SHA-256 du texte recu doit etre celui de la table : sinon rien n'est affiche et rien ne peut etre accepte
//!     (« La charte a changé : mets Fitra à jour. »).
//! Hors ligne : « Il faut Internet pour lire la charte et installer Fitra. » (la page propose « Réessayer »).
//! Le client est celui des mises a jour (`maj::executer_curl`, le curl du systeme et ses certificats).
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// La table de la charte (metadonnees seules) : le MEME fichier que celui que la page lit.
pub const META_JSON: &str = include_str!("../../ui/charte.json");
/// Le seul hote d'ou la charte peut venir.
pub const HOTE: &str = "fitra.life";
/// La taille maximale d'un texte de la charte (la 1.0 fait de 15 a 22 Ko selon la langue).
pub const TAILLE_MAX: usize = 64 * 1024;

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Langue {
    pub url: String,
    pub sha256: String,
    pub page: String,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Meta {
    pub version: String,
    pub provisoire: bool,
    pub source: String,
    pub langues: BTreeMap<String, Langue>,
}

/// La table de cette construction (illisible : `None`, et rien ne peut etre accepte).
pub fn meta() -> Option<Meta> {
    serde_json::from_str(META_JSON).ok()
}

/// La version de la charte que cette appli presente.
pub fn version() -> String {
    meta().map(|m| m.version).unwrap_or_default()
}

/// Le SHA-256 attendu du texte de cette langue (`None` : langue inconnue).
pub fn empreinte_attendue(langue: &str) -> Option<String> {
    meta().and_then(|m| m.langues.get(langue).map(|l| l.sha256.clone()))
}

#[derive(Debug, PartialEq, Clone)]
pub enum ErreurCharte {
    LangueInconnue(String),
    /// L'adresse de la table n'est pas une adresse https de fitra.life (une construction fautive).
    Adresse(String),
    /// Pas de reseau, delai depasse, serveur injoignable ou en erreur.
    HorsLigne(String),
    /// Une redirection (3xx) : jamais suivie, jamais acceptee.
    Redirection(String),
    TropGrande(usize),
    /// Le texte recu n'est pas celui que cette appli connait.
    Changee { attendue: String, recue: String },
}
impl std::fmt::Display for ErreurCharte {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}
impl ErreurCharte {
    /// Vrai quand reessayer peut suffire (le reseau) ; faux quand il faut une autre version de Fitra.
    pub fn hors_ligne(&self) -> bool {
        matches!(self, ErreurCharte::HorsLigne(_))
    }
    /// La phrase de l'ecran (la page la donne dans la langue choisie, selon `hors_ligne`).
    pub fn message(&self) -> String {
        if self.hors_ligne() {
            "Il faut Internet pour lire la charte et installer Fitra.".into()
        } else {
            "La charte a changé : mets Fitra à jour.".into()
        }
    }
}

/// L'adresse doit etre `https://fitra.life/<chemin>` : l'hote exact, sans port ni identifiant, sans caractere douteux.
pub fn adresse_permise(url: &str) -> Result<(), ErreurCharte> {
    let refus = || ErreurCharte::Adresse(url.to_string());
    if url.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'"' || b == b'\'' || b == b'\\') {
        return Err(refus());
    }
    let reste = url.strip_prefix("https://").ok_or_else(refus)?;
    let autorite = reste.split(['/', '?', '#']).next().unwrap_or("");
    if autorite != HOTE || !reste[autorite.len()..].starts_with('/') || reste.contains('?') || reste.contains('#') {
        return Err(refus());
    }
    Ok(())
}

/// Les arguments de curl : https seulement, AUCUNE redirection suivie (pas de `--location`, et `--max-redirs 0`), 64 Kio au plus,
/// des delais. La reponse est le corps suivi du code HTTP sur trois chiffres (`--write-out`).
pub fn arguments_curl(url: &str) -> Vec<String> {
    let max = TAILLE_MAX.to_string();
    ["-q", "--silent", "--show-error", "--proto", "=https", "--max-redirs", "0", "--connect-timeout", "10", "--max-time", "20", "--max-filesize", &max, "-H", "Cache-Control: no-cache", "--write-out", "%{http_code}", "--", url]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Ce que la personne a sous les yeux : le texte verifie, et ce qu'on gardera de son acceptation.
#[derive(Debug, Clone, PartialEq)]
pub struct Lue {
    pub version: String,
    pub langue: String,
    pub sha256: String,
    pub texte: String,
    pub page: String,
}

fn hex(o: &[u8]) -> String {
    Sha256::digest(o).iter().map(|b| format!("{b:02x}")).collect()
}

/// Lit la charte de cette langue par le transport donne (`obtenir` rend le code HTTP et le corps) et la verifie.
pub fn lire_via(langue: &str, obtenir: &dyn Fn(&str) -> Result<(String, Vec<u8>), ErreurCharte>) -> Result<Lue, ErreurCharte> {
    let m = meta().ok_or_else(|| ErreurCharte::Adresse("ui/charte.json illisible".into()))?;
    let l = m.langues.get(langue).ok_or_else(|| ErreurCharte::LangueInconnue(langue.to_string()))?;
    lire_selon(&m.version, langue, l, obtenir)
}

/// La lecture et ses gardes, pour une entree de table donnee (`lire_via` lui passe celle de `ui/charte.json`).
pub fn lire_selon(version: &str, langue: &str, l: &Langue, obtenir: &dyn Fn(&str) -> Result<(String, Vec<u8>), ErreurCharte>) -> Result<Lue, ErreurCharte> {
    adresse_permise(&l.url)?;
    let (code, corps) = obtenir(&l.url)?;
    if code.starts_with('3') {
        return Err(ErreurCharte::Redirection(format!("HTTP {code} sur {}", l.url)));
    }
    if code != "200" {
        return Err(ErreurCharte::HorsLigne(format!("HTTP {code} sur {}", l.url)));
    }
    if corps.len() > TAILLE_MAX {
        return Err(ErreurCharte::TropGrande(corps.len()));
    }
    let recue = hex(&corps);
    if recue != l.sha256 {
        return Err(ErreurCharte::Changee { attendue: l.sha256.clone(), recue });
    }
    let texte = String::from_utf8(corps).map_err(|_| ErreurCharte::Changee { attendue: l.sha256.clone(), recue: "pas de l'UTF-8".into() })?;
    Ok(Lue { version: version.to_string(), langue: langue.to_string(), sha256: recue, texte, page: l.page.clone() })
}

/// Le transport de production : le curl du systeme (le client des mises a jour). Un echec de curl est « hors ligne », sauf la
/// taille depassee (code 63).
fn obtenir_curl(url: &str) -> Result<(String, Vec<u8>), ErreurCharte> { #[cfg(windows)] return obtenir_curl_windows(url);
    crate::maj::executer_curl(&arguments_curl(url)).map_err(|(code, m)| if code == 63 { ErreurCharte::TropGrande(TAILLE_MAX + 1) } else { ErreurCharte::HorsLigne(m) })
}

/// La lecture de production.
pub fn lire(langue: &str) -> Result<Lue, ErreurCharte> {
    lire_via(langue, &obtenir_curl)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un faux serveur : le texte dont le SHA-256 est celui de la table n'existe pas ici (le texte n'est pas embarque) ; les tests
    /// fabriquent donc une table d'essai a partir d'un texte connu, et la comparent comme le fait `lire_via`.
    fn reponse(code: &'static str, corps: &'static [u8]) -> impl Fn(&str) -> Result<(String, Vec<u8>), ErreurCharte> {
        move |_| Ok((code.to_string(), corps.to_vec()))
    }

    #[test]
    fn la_table_ne_porte_que_des_metadonnees_de_la_charte_1_0() {
        let m = meta().expect("ui/charte.json lisible");
        assert_eq!(m.version, "1.0");
        assert!(!m.provisoire);
        assert_eq!(m.source, "fitra.life/charte 1.0");
        assert_eq!(m.langues.keys().map(|s| s.as_str()).collect::<Vec<_>>(), ["ar", "en", "fr"]);
        for (l, d) in &m.langues {
            assert_eq!(d.url, format!("https://fitra.life/charte/1.0/{l}.md"));
            assert!(d.sha256.len() == 64 && d.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{l}");
            assert_eq!(d.page, if l == "fr" { "https://fitra.life/charte/".to_string() } else { format!("https://fitra.life/{l}/charte/") });
            assert_eq!(adresse_permise(&d.url), Ok(()), "{l}");
        }
        // aucune phrase de la charte : la table est courte, et elle n'a ni « points », ni « texte », ni avis « provisoire »
        assert!(META_JSON.len() < 2048, "{} octets", META_JSON.len());
        let v: serde_json::Value = serde_json::from_str(META_JSON).unwrap();
        for l in ["fr", "en", "ar"] {
            let cles: Vec<&String> = v["langues"][l].as_object().unwrap().keys().collect();
            assert_eq!(cles, ["page", "sha256", "url"], "{l}");
        }
    }

    #[test]
    fn seule_une_adresse_https_de_fitra_life_exactement_est_permise_et_temoin() {
        for mauvaise in [
            "http://fitra.life/charte/1.0/fr.md", "https://fitra.life.mauvais.example/charte/1.0/fr.md", "https://mauvais.example/charte/1.0/fr.md",
            "https://fitra.life@mauvais.example/charte/1.0/fr.md", "https://fitra.life:8443/charte/1.0/fr.md", "https://www.fitra.life/charte/1.0/fr.md",
            "https://fitra.life", "https://fitra.life/charte/1.0/fr.md?x=1", "https://fitra.life/charte/1.0/fr.md#a", "https://fitra.life/charte 1.0/fr.md",
            "HTTPS://fitra.life/charte/1.0/fr.md", "",
        ] {
            assert!(adresse_permise(mauvaise).is_err(), "{mauvaise:?}");
        }
        assert_eq!(adresse_permise("https://fitra.life/charte/1.0/fr.md"), Ok(()), "temoin");
    }

    #[test]
    fn curl_ne_suit_aucune_redirection_et_plafonne_la_taille() {
        let a = arguments_curl("https://fitra.life/charte/1.0/fr.md");
        assert!(!a.iter().any(|x| x == "-L" || x == "--location" || x == "--location-trusted"), "aucune redirection suivie : {a:?}");
        let i = a.iter().position(|x| x == "--max-redirs").unwrap();
        assert_eq!(a[i + 1], "0");
        let p = a.iter().position(|x| x == "--proto").unwrap();
        assert_eq!(a[p + 1], "=https");
        let t = a.iter().position(|x| x == "--max-filesize").unwrap();
        assert_eq!(a[t + 1], "65536");
        assert!(a.iter().any(|x| x == "--max-time") && a.iter().any(|x| x == "--connect-timeout"));
        assert_eq!(a.last().unwrap(), "https://fitra.life/charte/1.0/fr.md");
    }

    #[test]
    fn une_redirection_vers_un_autre_hote_est_refusee_et_rien_n_est_lu() {
        // curl ne la suit pas : il rend le 3xx ; lire_via le refuse, quelle que soit la destination annoncee
        for code in ["301", "302", "303", "307", "308"] {
            let r = lire_via("fr", &reponse(code, b"<a href=\"https://mauvais.example/\">ailleurs</a>"));
            assert!(matches!(&r, Err(ErreurCharte::Redirection(_))), "{code} : {r:?}");
            let e = r.unwrap_err();
            assert!(!e.hors_ligne() && e.message() == "La charte a changé : mets Fitra à jour.");
        }
    }

    #[test]
    fn une_empreinte_fausse_est_refusee_et_rien_n_est_affiche() {
        // un texte qui n'est pas celui de la table (meme s'il ressemble a une charte)
        let r = lire_via("fr", &reponse("200", b"# La charte de Fitra\n\n*Version 1.0.*\n\nUn autre texte.\n"));
        match &r {
            Err(ErreurCharte::Changee { attendue, recue }) => {
                assert_eq!(Some(attendue.clone()), empreinte_attendue("fr"));
                assert_ne!(attendue, recue);
            }
            autre => panic!("{autre:?}"),
        }
        assert_eq!(r.unwrap_err().message(), "La charte a changé : mets Fitra à jour.");
        // trop grand : refuse avant meme de calculer l'empreinte
        let gros: &'static [u8] = Box::leak(vec![b'a'; TAILLE_MAX + 1].into_boxed_slice());
        assert!(matches!(lire_via("fr", &reponse("200", gros)), Err(ErreurCharte::TropGrande(_))));
        assert!(matches!(lire_via("de", &reponse("200", b"x")), Err(ErreurCharte::LangueInconnue(_))));
    }

    #[test]
    fn hors_ligne_le_message_dit_qu_il_faut_internet_et_on_peut_reessayer() {
        let sans_reseau = |_: &str| -> Result<(String, Vec<u8>), ErreurCharte> { Err(ErreurCharte::HorsLigne("Could not resolve host".into())) };
        let e = lire_via("ar", &sans_reseau).unwrap_err();
        assert!(e.hors_ligne());
        assert_eq!(e.message(), "Il faut Internet pour lire la charte et installer Fitra.");
        // un serveur en erreur (5xx, 404) : pareil, on peut reessayer
        for code in ["500", "503", "404"] {
            assert!(lire_via("en", &reponse(code, b"")).unwrap_err().hors_ligne(), "{code}");
        }
    }

    #[test]
    fn le_texte_dont_l_empreinte_est_celle_de_la_table_est_lu_et_un_octet_change_est_refuse() {
        // une entree de table d'essai, faite sur un texte connu : le chemin « bon » (le vrai texte est verifie en ligne, voir
        // connexions-sortantes-mac.md), puis le temoin : un seul octet change, et plus rien n'est lu
        let texte: &'static [u8] = "# La charte\n\n1. Un **point**.\n".as_bytes();
        let l = Langue { url: "https://fitra.life/charte/1.0/fr.md".into(), sha256: hex(texte), page: "https://fitra.life/charte/".into() };
        let lue = lire_selon("1.0", "fr", &l, &reponse("200", texte)).unwrap();
        assert_eq!((lue.version.as_str(), lue.langue.as_str(), lue.sha256.as_str(), lue.texte.as_bytes()), ("1.0", "fr", l.sha256.as_str(), texte));
        assert_eq!(lue.page, "https://fitra.life/charte/");
        let change: &'static [u8] = "# La charte\n\n1. Un **point**!\n".as_bytes();
        assert!(matches!(lire_selon("1.0", "fr", &l, &reponse("200", change)), Err(ErreurCharte::Changee { .. })));
        // et une entree de table dont l'adresse n'est pas de fitra.life n'appelle meme pas le transport
        let ailleurs = Langue { url: "https://mauvais.example/fr.md".into(), ..l.clone() };
        let appele = std::cell::Cell::new(false);
        let r = lire_selon("1.0", "fr", &ailleurs, &|_| { appele.set(true); Ok(("200".into(), texte.to_vec())) });
        assert!(matches!(r, Err(ErreurCharte::Adresse(_))) && !appele.get());
        assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "le SHA-256 du vide (valeur connue)");
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------

/// Sous Windows, la charte se lit par le curl.exe DU SYSTEME (`%SystemRoot%\System32\curl.exe`, livre avec Windows 10 1803 et apres ;
/// jamais un curl du PATH), avec les MEMES arguments et la meme lecture de la reponse que `maj::executer_curl`, sans fenetre de
/// console. Seule la charte y passe : les mises a jour (maj.rs) gardent `/usr/bin/curl`, absent sous Windows, donc restent fermees
/// tant qu'il n'y a pas de latest.json pour Windows. Non compile ici (pas de cible Windows sur le Mac), non verifie sur une vraie machine.
#[cfg(windows)]
fn obtenir_curl_windows(url: &str) -> Result<(String, Vec<u8>), ErreurCharte> {
    use std::os::windows::process::CommandExt;
    let systeme = std::env::var("SystemRoot").unwrap_or_else(|_| String::from("C:\\Windows"));
    let curl = std::path::Path::new(&systeme).join("System32").join("curl.exe");
    let o = std::process::Command::new(&curl)
        .args(arguments_curl(url))
        .stdin(std::process::Stdio::null())
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .output()
        .map_err(|e| ErreurCharte::HorsLigne(format!("curl : {e}")))?;
    if !o.status.success() {
        if o.status.code() == Some(63) {
            return Err(ErreurCharte::TropGrande(TAILLE_MAX + 1));
        }
        return Err(ErreurCharte::HorsLigne(String::from_utf8_lossy(&o.stderr).trim().to_string()));
    }
    let n = o.stdout.len();
    if n < 3 {
        return Err(ErreurCharte::HorsLigne("reponse vide".into()));
    }
    Ok((String::from_utf8_lossy(&o.stdout[n - 3..]).to_string(), o.stdout[..n - 3].to_vec()))
}
