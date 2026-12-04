//! Verification d'une mise a jour signee (fitra.life en https ; un serveur LOCAL pour les essais).
//! Meme format que le module de mise a jour de Tauri (minisign, Ed25519). Les gardes :
//!  1. le fichier de versions (latest.json) est signe par nous : on verifie `latest.json.sig` AVANT de le lire ;
//!  2. une version egale ou plus ancienne est refusee (pas de descente) ;
//!  3. la somme SHA-256 de l'artefact doit etre celle du fichier de versions (artefact modifie) ;
//!  4. la signature de l'artefact doit etre valide pour la cle publique (signature fausse) ;
//!  5. l'adresse de base des mises a jour est REGLEE A LA CONSTRUCTION (`FITRA_MAJ_BASE` a la compilation ; par defaut
//!     https://fitra.life/telechargements, jamais les Releases GitHub : le depot reste prive jusqu'au lancement) et elle est TOUJOURS en
//!     https (refusee a la construction par build.rs, et refusee a l'execution par `base_valide`) ;
//!  6. le fichier de versions et sa signature sont poses en dernier sur le serveur (nom temporaire puis renommage) : un ecart court
//!     entre les deux (signature d'une autre version, fichier pointe pas encore la) est TOLERE par des reessais espaces, jamais par
//!     une acceptation : ce qui ne verifie pas n'est JAMAIS installe, meme apres les reessais ;
//!  7. le test sur la boucle locale (http://127.0.0.1) reste reserve aux essais (compilation « essai ») ;
//!  8. DEUX cles publiques au plus (cles_maj.rs) : la PRINCIPALE et celle de SECOURS, gardee hors ligne. Une signature valide
//!     pour l'UNE ou l'AUTRE est acceptee, pour `latest.json.sig` comme pour la signature de l'artefact (chacune a part) ; une
//!     troisieme cle n'ouvre rien ; une liste vide, rien n'est propose ; une liste fautive fait echouer la construction (build.rs).
//! La pose (verification de l'appli sortie du DMG, echange, retour en arriere) est dans pose.rs ; la planification dans maj_auto.rs.
#[path = "cles_maj.rs"]
pub mod cles_maj;
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Clone, Copy)]
pub struct Gardes {
    pub manifeste_signe: bool,
    pub pas_de_descente: bool,
    pub somme: bool,
    pub signature_artefact: bool,
    pub boucle_locale: bool,
}
impl Default for Gardes {
    fn default() -> Self {
        Gardes { manifeste_signe: true, pas_de_descente: true, somme: true, signature_artefact: true, boucle_locale: true }
    }
}

#[derive(Debug, PartialEq)]
pub enum ErreurMaj {
    ReseauRefuse(String),
    Reseau(String),
    ManifesteNonSigne,
    ManifesteIllisible(String),
    VersionIllisible(String),
    VersionNonPlusRecente { courante: String, proposee: String },
    ArtefactModifie,
    SignatureFausse,
}
impl std::fmt::Display for ErreurMaj {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// L'adresse de base par defaut des mises a jour : le fichier de versions est `{base}/latest.json` (+ `.sig`), les versions sont
/// dans `{base}/<version>/`. Chemin confirme par la session du site.
pub const BASE_PAR_DEFAUT: &str = "https://fitra.life/telechargements";

/// L'adresse de base de CETTE construction : `FITRA_MAJ_BASE` lu a la COMPILATION (option_env : le nom n'est pas dans le binaire),
/// sinon `BASE_PAR_DEFAUT`. build.rs refuse a la compilation une valeur qui n'est pas en https.
pub fn base_de_construction() -> &'static str {
    match option_env!("FITRA_MAJ_BASE") {
        Some(b) if !b.trim().is_empty() => b,
        _ => BASE_PAR_DEFAUT,
    }
}

/// Les cles PUBLIQUES minisign des mises a jour de CETTE construction (`FITRA_MAJ_CLE`, lue a la compilation : deux au plus, la
/// principale et celle de secours ; build.rs refuse une liste fautive) ; `None` = aucune cle : aucune mise a jour ne peut alors etre
/// verifiee, donc aucune n'est proposee (echec ferme).
pub fn cle_de_construction() -> Option<&'static str> {
    liste_utilisable(option_env!("FITRA_MAJ_CLE"))
}

/// Une liste de construction utilisable : au moins une cle, bien formee ; une variable vide ou absente = aucune cle.
fn liste_utilisable(c: Option<&str>) -> Option<&str> {
    c.filter(|c| cles_maj::analyser(c).map(|v| !v.is_empty()).unwrap_or(false))
}

/// Les cles de la liste (une ou deux), decodees ; une liste vide ou fautive est une erreur : rien ne passe.
fn cles_publiques(liste: &str) -> Result<Vec<PublicKey>, ErreurMaj> {
    let lignes = cles_maj::analyser(liste).map_err(|e| ErreurMaj::ManifesteIllisible(format!("cle publique : {e}")))?;
    if lignes.is_empty() {
        return Err(ErreurMaj::ManifesteIllisible("cle publique : aucune".into()));
    }
    lignes.iter().map(|l| PublicKey::from_base64(l).map_err(|e| ErreurMaj::ManifesteIllisible(format!("cle publique : {e}")))).collect()
}

/// Signe par l'UNE des cles ?
fn signe_par_l_une(cles: &[PublicKey], donnees: &[u8], sig: &Signature) -> bool {
    cles.iter().any(|pk| pk.verify(donnees, sig, false).is_ok())
}

/// Garde « toujours https » : une adresse de base valide commence par https://, a un hote, sans identifiant (`user@`), sans espace,
/// sans parametres ni fragment, et ne finit pas par un `/`.
pub fn base_valide(base: &str) -> Result<(), String> {
    let reste = base.strip_prefix("https://").ok_or_else(|| format!("l'adresse des mises a jour doit etre en https : {base}"))?;
    if base.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'"' || b == b'\'' || b == b'\\') {
        return Err("caracteres interdits dans l'adresse des mises a jour".into());
    }
    let hote = reste.split(['/', '?', '#']).next().unwrap_or("");
    if hote.is_empty() || hote.contains('@') {
        return Err(format!("hote absent ou identifiant dans l'adresse des mises a jour : {base}"));
    }
    if reste.contains('?') || reste.contains('#') || base.ends_with('/') {
        return Err(format!("l'adresse de base ne porte ni parametres, ni fragment, ni « / » final : {base}"));
    }
    Ok(())
}

#[derive(Deserialize, Debug)]
pub struct Manifeste {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub url: String,
    pub sha256: String,
    pub signature: String,
    /// Lus, jamais obeis : ils ne declenchent RIEN (voir le test dedie).
    #[serde(default)]
    pub urgence: bool,
    #[serde(default)]
    pub minimum: Option<String>,
}

pub struct Trouvee {
    pub version: String,
    pub notes: String,
    pub octets: usize,
    pub urgence: bool,
    /// L'adresse de l'artefact telle que latest.json la donne.
    pub url: String,
    /// L'artefact (le DMG) VERIFIE : somme et signature. C'est lui, et seulement lui, qui est pose.
    pub artefact: Vec<u8>,
}
impl std::fmt::Debug for Trouvee {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trouvee").field("version", &self.version).field("octets", &self.octets).field("url", &self.url).field("urgence", &self.urgence).finish()
    }
}

pub fn somme_hex(octets: &[u8]) -> String {
    let h = Sha256::digest(octets);
    h.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Le coeur, sans reseau : testable avec des octets.
pub fn verifier(
    cle_publique: &str,
    version_courante: &str,
    manifeste: &[u8],
    manifeste_sig: &str,
    artefact: &[u8],
    g: Gardes,
) -> Result<Trouvee, ErreurMaj> {
    let cles = cles_publiques(cle_publique)?;
    if g.manifeste_signe {
        let sig = Signature::decode(manifeste_sig).map_err(|_| ErreurMaj::ManifesteNonSigne)?;
        if !signe_par_l_une(&cles, manifeste, &sig) {
            return Err(ErreurMaj::ManifesteNonSigne);
        }
    }
    let m: Manifeste = serde_json::from_slice(manifeste).map_err(|e| ErreurMaj::ManifesteIllisible(e.to_string()))?;
    let proposee = semver::Version::parse(&m.version).map_err(|e| ErreurMaj::VersionIllisible(format!("{} ({e})", m.version)))?;
    let courante = semver::Version::parse(version_courante).map_err(|e| ErreurMaj::VersionIllisible(format!("{version_courante} ({e})")))?;
    if g.pas_de_descente && proposee <= courante {
        return Err(ErreurMaj::VersionNonPlusRecente { courante: courante.to_string(), proposee: proposee.to_string() });
    }
    if g.somme && somme_hex(artefact) != m.sha256.to_lowercase() {
        return Err(ErreurMaj::ArtefactModifie);
    }
    if g.signature_artefact {
        let sig = Signature::decode(&m.signature).map_err(|_| ErreurMaj::SignatureFausse)?;
        if !signe_par_l_une(&cles, artefact, &sig) {
            return Err(ErreurMaj::SignatureFausse);
        }
    }
    Ok(Trouvee { version: m.version, notes: m.notes, octets: artefact.len(), urgence: m.urgence, url: m.url, artefact: artefact.to_vec() })
}

// ---- un GET HTTP minimal, boucle locale seulement ----
fn decouper(url: &str) -> Result<(String, u16, String), ErreurMaj> {
    let reste = url.strip_prefix("http://").ok_or_else(|| ErreurMaj::ReseauRefuse(format!("seul http://127.0.0.1 est permis dans cette version : {url}")))?;
    let (hote_port, chemin) = match reste.find('/') {
        Some(i) => (&reste[..i], &reste[i..]),
        None => (reste, "/"),
    };
    let (hote, port) = match hote_port.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| ErreurMaj::Reseau(format!("port illisible : {url}")))?),
        None => (hote_port, 80),
    };
    Ok((hote.to_string(), port, chemin.to_string()))
}

pub fn est_boucle_locale(hote: &str) -> bool {
    hote == "127.0.0.1" || hote == "localhost" || hote == "[::1]"
}

fn obtenir(url: &str, g: Gardes) -> Result<Vec<u8>, ErreurMaj> {
    let (hote, port, chemin) = decouper(url)?;
    if g.boucle_locale && !est_boucle_locale(&hote) {
        return Err(ErreurMaj::ReseauRefuse(format!("hote refuse (pas la boucle locale) : {hote}")));
    }
    let adr = (hote.as_str(), port).to_socket_addrs().map_err(|e| ErreurMaj::Reseau(e.to_string()))?.next().ok_or_else(|| ErreurMaj::Reseau("pas d'adresse".into()))?;
    let mut s = TcpStream::connect_timeout(&adr, Duration::from_secs(3)).map_err(|e| ErreurMaj::Reseau(e.to_string()))?;
    s.set_read_timeout(Some(Duration::from_secs(10))).ok();
    write!(s, "GET {chemin} HTTP/1.1\r\nHost: {hote}:{port}\r\nUser-Agent: Fitra-preuve/0.0.1\r\nConnection: close\r\n\r\n").map_err(|e| ErreurMaj::Reseau(e.to_string()))?;
    let mut tout = Vec::new();
    s.take(64 * 1024 * 1024).read_to_end(&mut tout).map_err(|e| ErreurMaj::Reseau(e.to_string()))?;
    let sep = tout.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| ErreurMaj::Reseau("reponse sans entetes".into()))?;
    let tete = String::from_utf8_lossy(&tout[..sep]).to_string();
    if !tete.starts_with("HTTP/1.1 200") && !tete.starts_with("HTTP/1.0 200") {
        return Err(ErreurMaj::Reseau(format!("{} sur {url}", tete.lines().next().unwrap_or(""))));
    }
    Ok(tout[sep + 4..].to_vec())
}

/// Interroge `base` par le transport donne, verifie, renvoie la version trouvee. Le transport est injectable : la production passe
/// par curl en https, l'essai par la boucle locale en http, les tests par une fausse reponse.
pub fn chercher_via(base: &str, cle_publique: &str, version_courante: &str, g: Gardes, obtenir: &dyn Fn(&str) -> Result<Vec<u8>, ErreurMaj>) -> Result<Trouvee, ErreurMaj> {
    let base = base.trim_end_matches('/');
    let man = obtenir(&format!("{base}/latest.json"))?;
    let sig = String::from_utf8(obtenir(&format!("{base}/latest.json.sig"))?).map_err(|_| ErreurMaj::ManifesteNonSigne)?;
    // on lit l'adresse de l'artefact dans le manifeste SEULEMENT apres avoir verifie sa signature (verifier le refait avec l'artefact)
    if g.manifeste_signe {
        let cles = cles_publiques(cle_publique)?;
        let s = Signature::decode(&sig).map_err(|_| ErreurMaj::ManifesteNonSigne)?;
        if !signe_par_l_une(&cles, &man, &s) {
            return Err(ErreurMaj::ManifesteNonSigne);
        }
    }
    let m: Manifeste = serde_json::from_slice(&man).map_err(|e| ErreurMaj::ManifesteIllisible(e.to_string()))?;
    // la version AVANT le telechargement de l'artefact : sans version plus recente, le DMG n'est pas demande (une connexion de moins
    // chaque jour) ; `verifier` refait ce controle, sur les memes octets
    if g.pas_de_descente {
        let proposee = semver::Version::parse(&m.version).map_err(|e| ErreurMaj::VersionIllisible(format!("{} ({e})", m.version)))?;
        let courante = semver::Version::parse(version_courante).map_err(|e| ErreurMaj::VersionIllisible(format!("{version_courante} ({e})")))?;
        if proposee <= courante {
            return Err(ErreurMaj::VersionNonPlusRecente { courante: courante.to_string(), proposee: proposee.to_string() });
        }
    }
    let url = if m.url.starts_with("http") { m.url.clone() } else { format!("{base}{}", if m.url.starts_with('/') { m.url.clone() } else { format!("/{}", m.url) }) };
    let art = obtenir(&url)?;
    verifier(cle_publique, version_courante, &man, &sig, &art, g)
}

/// Interroge `base` (ex. http://127.0.0.1:4880, boucle locale, pour les essais), verifie, renvoie la version trouvee.
pub fn chercher(base: &str, cle_publique: &str, version_courante: &str, g: Gardes) -> Result<Trouvee, ErreurMaj> {
    chercher_via(base, cle_publique, version_courante, g, &|u| obtenir(u, g))
}

/// Un echec qui peut n'etre qu'un ecart de quelques secondes entre le fichier de versions et sa signature (poses en dernier sur le
/// serveur, par renommage), ou un fichier pointe pas encore la : on reessaie. Une version pas plus recente, un manifeste illisible,
/// une signature d'artefact fausse ou une politique reseau refusee ne sont PAS des ecarts : aucun reessai.
pub fn ecart_possible(e: &ErreurMaj) -> bool {
    matches!(e, ErreurMaj::ManifesteNonSigne | ErreurMaj::ArtefactModifie | ErreurMaj::Reseau(_))
}

/// Comme `chercher_via`, avec jusqu'a `essais` tentatives separees de `pause` quand l'echec peut n'etre qu'un ecart (voir
/// `ecart_possible`). Apres la derniere tentative l'erreur est rendue telle quelle : ce qui ne verifie pas n'est JAMAIS accepte.
pub fn chercher_patiemment(base: &str, cle_publique: &str, version_courante: &str, g: Gardes, obtenir: &dyn Fn(&str) -> Result<Vec<u8>, ErreurMaj>, essais: u32, pause: Duration) -> Result<Trouvee, ErreurMaj> {
    let mut tentative = 1;
    loop {
        match chercher_via(base, cle_publique, version_courante, g, obtenir) {
            Err(e) if ecart_possible(&e) && tentative < essais => {
                tentative += 1;
                std::thread::sleep(pause);
            }
            autre => return autre,
        }
    }
}

/// Un GET en https par `curl` (present dans macOS, certificats du systeme) : https seulement, redirections comprises ; la reponse
/// est le corps suivi du code HTTP sur trois chiffres (`--write-out`).
pub fn arguments_curl_https(url: &str) -> Vec<String> {
    ["-q", "--silent", "--show-error", "--proto", "=https", "--proto-redir", "=https", "--max-redirs", "3", "--connect-timeout", "10", "--max-time", "60", "--max-filesize", "67108864", "-H", "Cache-Control: no-cache", "--write-out", "%{http_code}", "--", url]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

pub fn obtenir_https(url: &str) -> Result<Vec<u8>, ErreurMaj> {
    if !url.starts_with("https://") {
        return Err(ErreurMaj::ReseauRefuse(format!("seul https est permis pour les mises a jour : {url}")));
    }
    let (code, corps) = executer_curl(&arguments_curl_https(url)).map_err(|(c, m)| match c {
        CURL_PAS_LANCE | CURL_VIDE => ErreurMaj::Reseau(m),
        c => ErreurMaj::Reseau(format!("curl code {c} : {m}")),
    })?;
    if code != "200" {
        return Err(ErreurMaj::Reseau(format!("HTTP {code} sur {url}")));
    }
    Ok(corps)
}

/// Deux echecs sans code de sortie de curl : curl ne s'est pas lance, ou la reponse est vide.
pub const CURL_PAS_LANCE: i32 = i32::MIN;
pub const CURL_VIDE: i32 = i32::MIN + 1;
/// Lance le curl du systeme avec ces arguments (ils finissent par `--write-out %{http_code}` puis l'adresse) : rend le code HTTP et le
/// corps, ou le code de sortie de curl (ou CURL_PAS_LANCE, CURL_VIDE) et son message. Aussi pour la charte (charte.rs).
pub fn executer_curl(arguments: &[String]) -> Result<(String, Vec<u8>), (i32, String)> {
    let o = std::process::Command::new("/usr/bin/curl").args(arguments).stdin(std::process::Stdio::null()).output().map_err(|e| (CURL_PAS_LANCE, format!("curl : {e}")))?;
    if !o.status.success() {
        return Err((o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stderr).trim().to_string()));
    }
    let n = o.stdout.len();
    if n < 3 {
        return Err((CURL_VIDE, "reponse vide".into()));
    }
    Ok((String::from_utf8_lossy(&o.stdout[n - 3..]).to_string(), o.stdout[..n - 3].to_vec()))
}

/// La verification de production : la base et la cle de CETTE construction, en https, avec reessais (4 tentatives, 5 s entre elles).
pub fn chercher_production(version_courante: &str) -> Result<Trouvee, ErreurMaj> {
    let base = base_de_construction();
    base_valide(base).map_err(ErreurMaj::ReseauRefuse)?;
    let cle = cle_de_construction().ok_or_else(|| ErreurMaj::ManifesteIllisible("aucune cle publique de mise a jour dans cette version : rien ne peut etre verifie".into()))?;
    chercher_patiemment(base, cle, version_courante, Gardes::default(), &obtenir_https, 4, Duration::from_secs(5))
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::KeyPair;
    use std::io::Cursor;

    struct Cle {
        pk: String,
        sk: minisign::SecretKey,
        pkb: minisign::PublicKey,
    }
    fn cle() -> Cle {
        let KeyPair { pk, sk } = KeyPair::generate_unencrypted_keypair().unwrap();
        Cle { pk: pk.to_box().unwrap().into_string(), sk, pkb: pk }
    }
    fn signer(c: &Cle, data: &[u8]) -> String {
        minisign::sign(Some(&c.pkb), &c.sk, Cursor::new(data), Some("test"), Some("test")).unwrap().into_string()
    }
    struct Paquet {
        man: Vec<u8>,
        man_sig: String,
        art: Vec<u8>,
    }
    fn paquet(c: &Cle, version: &str, extra: &str) -> Paquet {
        let art = b"contenu de l'appli 0.0.2".to_vec();
        let sig_art = signer(c, &art);
        let man = format!(
            r#"{{"version":"{version}","notes":"essai","url":"/Fitra_test.tar.gz","sha256":"{}","signature":{}{extra}}}"#,
            somme_hex(&art),
            serde_json::to_string(&sig_art).unwrap()
        )
        .into_bytes();
        let man_sig = signer(c, &man);
        Paquet { man, man_sig, art }
    }

    #[test]
    fn une_bonne_mise_a_jour_passe() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        let t = verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap();
        assert_eq!(t.version, "0.0.2");
    }

    #[test]
    fn signature_fausse_refusee_et_temoin() {
        let (c, autre) = (cle(), cle());
        let mut p = paquet(&c, "0.0.2", "");
        // l'artefact est signe par UNE AUTRE cle, mais le manifeste (signe par la bonne) le declare
        let faux = signer(&autre, &p.art);
        p.man = format!(r#"{{"version":"0.0.2","url":"/a","sha256":"{}","signature":{}}}"#, somme_hex(&p.art), serde_json::to_string(&faux).unwrap()).into_bytes();
        p.man_sig = signer(&c, &p.man);
        assert_eq!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::SignatureFausse);
        let g = Gardes { signature_artefact: false, ..Gardes::default() };
        assert!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, g).is_ok(), "temoin : sans la garde, la fausse signature passe");
    }

    #[test]
    fn version_plus_ancienne_ou_egale_refusee_et_temoin() {
        let c = cle();
        for v in ["0.0.1", "0.0.0", "0.9.0"] {
            let p = paquet(&c, v, "");
            let courante = if v == "0.9.0" { "1.0.0" } else { "0.0.1" };
            let e = verifier(&c.pk, courante, &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err();
            assert!(matches!(e, ErreurMaj::VersionNonPlusRecente { .. }), "{v} : {e:?}");
        }
        let p = paquet(&c, "0.0.0", "");
        let g = Gardes { pas_de_descente: false, ..Gardes::default() };
        assert!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, g).is_ok(), "temoin : sans la garde, la descente passe");
    }

    #[test]
    fn artefact_modifie_refuse_et_temoin() {
        let c = cle();
        let mut p = paquet(&c, "0.0.2", "");
        p.art.push(b'!');
        assert_eq!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::ArtefactModifie);
        // sans la garde de somme, la signature de l'artefact attrape quand meme (defense en profondeur)...
        let g = Gardes { somme: false, ..Gardes::default() };
        assert_eq!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, g).unwrap_err(), ErreurMaj::SignatureFausse);
        // ... et sans les deux, l'artefact modifie passe : le temoin montre que ce sont elles qui protegent
        let g = Gardes { somme: false, signature_artefact: false, ..Gardes::default() };
        assert!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, g).is_ok());
    }

    #[test]
    fn manifeste_modifie_refuse_et_temoin() {
        let c = cle();
        let mut p = paquet(&c, "0.0.2", "");
        p.man = String::from_utf8(p.man).unwrap().replace("0.0.2", "9.9.9").into_bytes();
        assert_eq!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::ManifesteNonSigne);
        let g = Gardes { manifeste_signe: false, ..Gardes::default() };
        assert!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, g).is_ok(), "temoin : sans la garde, un manifeste trafique est lu");
    }

    #[test]
    fn manifeste_signe_par_une_autre_cle_refuse() {
        let (c, autre) = (cle(), cle());
        let p = paquet(&autre, "0.0.2", "");
        assert_eq!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::ManifesteNonSigne);
    }

    // ---------- DEUX cles de mise a jour (decision des sessions 1, 3 et 4) : la PRINCIPALE et celle de SECOURS (hors ligne)

    /// La ligne base64 « RW… » d'une cle (sans sa ligne de commentaire).
    fn ligne(c: &Cle) -> String {
        c.pk.lines().find(|l| l.starts_with("RW")).unwrap().to_string()
    }
    /// Un paquet dont le fichier de versions est signe par `m` et l'artefact par `a`.
    fn paquet_mixte(m: &Cle, a: &Cle) -> Paquet {
        let art = b"contenu de l'appli 0.0.2".to_vec();
        let man = format!(r#"{{"version":"0.0.2","notes":"essai","url":"/Fitra_test.tar.gz","sha256":"{}","signature":{}}}"#,
                          somme_hex(&art), serde_json::to_string(&signer(a, &art)).unwrap()).into_bytes();
        let man_sig = signer(m, &man);
        Paquet { man, man_sig, art }
    }

    #[test]
    fn deux_cles_la_principale_et_le_secours_sont_acceptees_une_troisieme_est_refusee() {
        let (principale, secours, troisieme) = (cle(), cle(), cle());
        // la liste telle que le proprietaire la donnera : deux boites minisign l'une apres l'autre, ou deux lignes « RW… » separees par une virgule
        for liste in [format!("{}\n{}", principale.pk, secours.pk), format!("{},{}", ligne(&principale), ligne(&secours))] {
            for (qui, c) in [("principale", &principale), ("secours", &secours)] {
                let p = paquet(c, "0.0.2", "");
                let t = verifier(&liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default());
                assert!(t.is_ok(), "signe par la cle {qui} : accepte ({t:?})");
            }
            let p = paquet(&troisieme, "0.0.2", "");
            assert_eq!(verifier(&liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::ManifesteNonSigne,
                       "signe par une 3e cle : refuse");
            // chaque signature compte a part : le fichier de versions par l'une, l'artefact par l'autre
            let p = paquet_mixte(&principale, &secours);
            assert!(verifier(&liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).is_ok(), "versions par la principale, artefact par le secours");
            let p = paquet_mixte(&secours, &principale);
            assert!(verifier(&liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).is_ok(), "et l'inverse");
            let p = paquet_mixte(&principale, &troisieme);
            assert_eq!(verifier(&liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::SignatureFausse,
                       "l'artefact signe par une 3e cle : refuse, meme si le fichier de versions est bon");
            let p = paquet_mixte(&troisieme, &secours);
            assert_eq!(verifier(&liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::ManifesteNonSigne);
        }
    }

    #[test]
    fn par_le_reseau_aussi_la_cle_de_secours_ouvre_la_porte_et_une_troisieme_non() {
        let (principale, secours, troisieme) = (cle(), cle(), cle());
        let liste = format!("{},{}", ligne(&principale), ligne(&secours));
        for (c, attendu) in [(&secours, true), (&principale, true), (&troisieme, false)] {
            let p = paquet(c, "0.0.2", "");
            let servir = |u: &str| -> Result<Vec<u8>, ErreurMaj> {
                Ok(if u.ends_with("latest.json") { p.man.clone() } else if u.ends_with(".sig") { p.man_sig.clone().into_bytes() } else { p.art.clone() })
            };
            let r = chercher_via("http://127.0.0.1:4880", &liste, "0.0.1", Gardes::default(), &servir);
            assert_eq!(r.is_ok(), attendu, "{r:?}");
        }
    }

    #[test]
    fn la_liste_de_construction_vide_ou_absente_c_est_aucune_cle() {
        let (a, b) = (cle(), cle());
        let deux = format!("{},{}", ligne(&a), ligne(&b));
        assert_eq!(liste_utilisable(None), None);
        assert_eq!(liste_utilisable(Some("")), None, "une variable posee mais vide : aucune cle, rien n'est propose");
        assert_eq!(liste_utilisable(Some("  \n")), None);
        assert_eq!(liste_utilisable(Some(deux.as_str())), Some(deux.as_str()));
        assert_eq!(liste_utilisable(Some("pas une cle")), None);
    }

    #[test]
    fn une_liste_vide_ou_fautive_ne_laisse_rien_passer() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        for liste in ["", "   ", "\n"] {
            assert!(matches!(verifier(liste, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()), Err(ErreurMaj::ManifesteIllisible(_))), "« {liste} »");
        }
        let trois = format!("{},{},{}", ligne(&c), ligne(&cle()), ligne(&cle()));
        assert!(matches!(verifier(&trois, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()), Err(ErreurMaj::ManifesteIllisible(_))),
                "trois cles : refuse, meme si la bonne y est");
    }

    #[test]
    fn urgence_et_minimum_ne_contournent_aucune_garde() {
        let c = cle();
        // urgence + minimum NE font rien : une descente reste refusee, un artefact modifie aussi
        let p = paquet(&c, "0.0.1", r#","urgence":true,"minimum":"0.0.0""#);
        assert!(matches!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::VersionNonPlusRecente { .. }));
        let mut q = paquet(&c, "0.0.2", r#","urgence":true"#);
        q.art.push(1);
        assert_eq!(verifier(&c.pk, "0.0.1", &q.man, &q.man_sig, &q.art, Gardes::default()).unwrap_err(), ErreurMaj::ArtefactModifie);
        let ok = paquet(&c, "0.0.2", r#","urgence":true"#);
        let t = verifier(&c.pk, "0.0.1", &ok.man, &ok.man_sig, &ok.art, Gardes::default()).unwrap();
        assert!(t.urgence, "lu, jamais obei");
    }

    #[test]
    fn une_version_pas_plus_recente_ne_fait_pas_telecharger_le_dmg_et_temoin() {
        let c = cle();
        let demandes = std::cell::RefCell::new(Vec::<String>::new());
        for (v, attendu_artefact) in [("0.0.1", false), ("0.0.0", false), ("0.0.2", true)] {
            demandes.borrow_mut().clear();
            let p = paquet(&c, v, "");
            let servir = |u: &str| -> Result<Vec<u8>, ErreurMaj> {
                demandes.borrow_mut().push(u.to_string());
                Ok(if u.ends_with("latest.json") { p.man.clone() } else if u.ends_with(".sig") { p.man_sig.clone().into_bytes() } else { p.art.clone() })
            };
            let r = chercher_via("http://127.0.0.1:4880", &c.pk, "0.0.1", Gardes::default(), &servir);
            assert_eq!(r.is_ok(), attendu_artefact, "{v} : {r:?}");
            let art = demandes.borrow().iter().any(|u| u.ends_with("/Fitra_test.tar.gz"));
            assert_eq!(art, attendu_artefact, "{v} : le DMG n'est demande que pour une version plus recente ({:?})", demandes.borrow());
        }
    }

    #[test]
    fn la_version_trouvee_porte_l_artefact_verifie_et_son_adresse() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        let t = verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap();
        assert_eq!(t.artefact, p.art);
        assert_eq!(t.url, "/Fitra_test.tar.gz");
        assert!(!format!("{t:?}").contains("contenu de l'appli"), "le Debug ne deverse pas l'artefact");
    }

    #[test]
    fn version_illisible_refusee() {
        let c = cle();
        let p = paquet(&c, "pas-une-version", "");
        assert!(matches!(verifier(&c.pk, "0.0.1", &p.man, &p.man_sig, &p.art, Gardes::default()).unwrap_err(), ErreurMaj::VersionIllisible(_)));
    }

    #[test]
    fn le_reseau_est_refuse_hors_boucle_locale_et_temoin() {
        for u in ["http://example.com/latest.json", "http://192.168.1.5:80/x", "http://10.0.0.1/x"] {
            assert!(matches!(obtenir(u, Gardes::default()).unwrap_err(), ErreurMaj::ReseauRefuse(_)), "{u}");
        }
        assert!(matches!(obtenir("https://127.0.0.1/x", Gardes::default()).unwrap_err(), ErreurMaj::ReseauRefuse(_)), "https refuse aussi dans cette version");
        // temoin : sans la garde, la tentative va jusqu'a la connexion (adresse de documentation, jamais joignable : echec Reseau, pas ReseauRefuse)
        let g = Gardes { boucle_locale: false, ..Gardes::default() };
        let e = obtenir("http://127.0.0.1:1/x", g).unwrap_err();
        assert!(matches!(e, ErreurMaj::Reseau(_)), "{e:?}");
        assert!(!est_boucle_locale("127.0.0.1.evil.com"));
    }

    // ---------- l'adresse de base : reglable a la construction, toujours https, fitra.life par defaut

    #[test]
    fn la_base_par_defaut_est_en_https_sur_fitra_life_jamais_github() {
        assert_eq!(BASE_PAR_DEFAUT, "https://fitra.life/telechargements");
        assert_eq!(base_valide(BASE_PAR_DEFAUT), Ok(()));
        assert!(!BASE_PAR_DEFAUT.contains("github"));
        // la base de CETTE construction (par defaut, ou FITRA_MAJ_BASE a la compilation) est valide, donc en https
        assert_eq!(base_valide(base_de_construction()), Ok(()), "{}", base_de_construction());
        assert!(base_de_construction().starts_with("https://") && !base_de_construction().contains(concat!("github.com/", "fitra-life")));
    }

    #[test]
    fn une_base_qui_n_est_pas_en_https_ou_qui_ressemble_a_un_piege_est_refusee_et_temoin() {
        for mauvaise in [
            "http://fitra.life/telechargements", "ftp://fitra.life/x", "fitra.life/telechargements", "", "https://", "https:///x",
            "https://utilisateur:mdp@fitra.example/x", "https://fitra.life@mauvais.example/x", "https://fitra.life/x/", "https://fitra.life/x y",
            "https://fitra.life/x?a=1", "https://fitra.life/x#f", "HTTPS://fitra.life/x", "https://fitra.life/\"x", "http://127.0.0.1:4880",
        ] {
            assert!(base_valide(mauvaise).is_err(), "{mauvaise:?}");
        }
        for bonne in ["https://fitra.life/telechargements", "https://exemple.org", "https://fitra.example/x", "https://127.0.0.1:8443/mises-a-jour/mac-arm64"] {
            assert_eq!(base_valide(bonne), Ok(()), "{bonne}");
        }
    }

    #[test]
    fn l_acces_de_production_ne_parle_qu_en_https_par_curl() {
        assert!(matches!(obtenir_https("http://fitra.life/telechargements/latest.json"), Err(ErreurMaj::ReseauRefuse(_))));
        assert!(matches!(obtenir_https("file:///etc/passwd"), Err(ErreurMaj::ReseauRefuse(_))));
        let a = arguments_curl_https("https://fitra.life/telechargements/latest.json");
        let pos = |x: &str| a.iter().position(|s| s == x).unwrap();
        assert_eq!(a[pos("--proto") + 1], "=https");
        assert_eq!(a[pos("--proto-redir") + 1], "=https", "une redirection ne peut pas redescendre en http");
        assert_eq!(a.last().unwrap(), "https://fitra.life/telechargements/latest.json");
        assert_eq!(a[a.len() - 2], "--", "l'adresse vient apres « -- » : jamais prise pour une option");
    }

    #[test]
    fn sans_cle_publique_de_construction_aucune_mise_a_jour_n_est_proposee_et_rien_n_est_demande_au_reseau() {
        if cle_de_construction().is_none() {
            let r = chercher_production("0.0.1");
            assert!(matches!(&r, Err(ErreurMaj::ManifesteIllisible(m)) if m.contains("aucune cle publique")), "{r:?}");
        }
    }

    // ---------- l'ecart entre latest.json et sa signature (poses en dernier, par renommage) : tolere, jamais accepte

    use std::cell::Cell;

    struct Serveur<'a> {
        nouveau: &'a Paquet,
        /// la signature d'une AUTRE version (l'ancienne) : ce que le serveur sert tant que le renommage n'est pas fini
        ancienne_sig: String,
        /// nombre de tentatives pendant lesquelles la signature servie est celle de l'ancienne version
        ecarts: u32,
        /// nombre de tentatives pendant lesquelles l'artefact pointe n'est pas encore la (404)
        artefact_absent: u32,
        tentatives: Cell<u32>,
    }
    impl<'a> Serveur<'a> {
        fn obtenir(&self, u: &str) -> Result<Vec<u8>, ErreurMaj> {
            if u.ends_with("/latest.json") {
                self.tentatives.set(self.tentatives.get() + 1);
                return Ok(self.nouveau.man.clone());
            }
            if u.ends_with("/latest.json.sig") {
                return Ok(if self.tentatives.get() <= self.ecarts { self.ancienne_sig.clone() } else { self.nouveau.man_sig.clone() }.into_bytes());
            }
            if u.ends_with("/Fitra_test.tar.gz") {
                if self.tentatives.get() <= self.artefact_absent {
                    return Err(ErreurMaj::Reseau(format!("HTTP 404 sur {u}")));
                }
                return Ok(self.nouveau.art.clone());
            }
            Err(ErreurMaj::Reseau(format!("HTTP 404 sur {u}")))
        }
    }
    fn serveur<'a>(c: &Cle, p: &'a Paquet, ecarts: u32, artefact_absent: u32) -> Serveur<'a> {
        Serveur { nouveau: p, ancienne_sig: paquet(c, "0.0.1", "").man_sig, ecarts, artefact_absent, tentatives: Cell::new(0) }
    }
    const BASE: &str = "https://fitra.life/telechargements";

    #[test]
    fn un_ecart_court_entre_le_manifeste_et_sa_signature_est_tolere_par_des_reessais_et_temoin() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        let sv = serveur(&c, &p, 2, 0); // deux tentatives voient la signature de l'ancienne version
        let r = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv.obtenir(u), 4, Duration::ZERO);
        assert_eq!(r.map(|t| t.version), Ok("0.0.2".to_string()), "reessaye puis verifie");
        assert_eq!(sv.tentatives.get(), 3);
        // temoin : sans reessai (une seule tentative), le meme ecart est refuse
        let sv2 = serveur(&c, &p, 2, 0);
        let r2 = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv2.obtenir(u), 1, Duration::ZERO);
        assert_eq!(r2.map(|t| t.version), Err(ErreurMaj::ManifesteNonSigne));
        assert_eq!(sv2.tentatives.get(), 1);
    }

    #[test]
    fn un_fichier_pointe_pas_encore_la_est_reessaye() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        let sv = serveur(&c, &p, 0, 1);
        let r = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv.obtenir(u), 4, Duration::ZERO);
        assert_eq!(r.map(|t| t.version), Ok("0.0.2".to_string()));
        assert_eq!(sv.tentatives.get(), 2, "une tentative pour rien (404), une qui passe");
    }

    #[test]
    fn un_ecart_qui_dure_est_refuse_apres_les_essais_et_ce_qui_ne_verifie_pas_n_est_jamais_accepte() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        let sv = serveur(&c, &p, 99, 0); // la signature ne correspond JAMAIS
        let r = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv.obtenir(u), 3, Duration::ZERO);
        assert_eq!(r.map(|t| t.version), Err(ErreurMaj::ManifesteNonSigne), "refuse, pas accepte");
        assert_eq!(sv.tentatives.get(), 3, "exactement trois tentatives, pas une de plus (pas de boucle sans fin)");
        // un manifeste signe par une AUTRE cle (une attaque) : meme sort, refuse apres les essais
        let autre = cle();
        let p_faux = paquet(&autre, "9.9.9", "");
        let sv_faux = Serveur { nouveau: &p_faux, ancienne_sig: p_faux.man_sig.clone(), ecarts: 0, artefact_absent: 0, tentatives: Cell::new(0) };
        let r2 = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv_faux.obtenir(u), 3, Duration::ZERO);
        assert_eq!(r2.map(|t| t.version), Err(ErreurMaj::ManifesteNonSigne));
        assert_eq!(sv_faux.tentatives.get(), 3);
    }

    #[test]
    fn ce_qui_n_est_pas_un_ecart_n_est_pas_reessaye() {
        let c = cle();
        // pas plus recent : aucun reessai
        let p = paquet(&c, "0.0.1", "");
        let sv = serveur(&c, &p, 0, 0);
        let r = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv.obtenir(u), 4, Duration::ZERO);
        assert!(matches!(r, Err(ErreurMaj::VersionNonPlusRecente { .. })), "{r:?}");
        assert_eq!(sv.tentatives.get(), 1);
        // signature de l'artefact fausse (manifeste bien signe, artefact signe par une autre cle) : aucun reessai
        let autre = cle();
        let art = b"contenu de l'appli 0.0.2".to_vec();
        let man = format!(r#"{{"version":"0.0.2","notes":"essai","url":"/Fitra_test.tar.gz","sha256":"{}","signature":{}}}"#, somme_hex(&art), serde_json::to_string(&signer(&autre, &art)).unwrap()).into_bytes();
        let p2 = Paquet { man_sig: signer(&c, &man), man, art };
        let sv2 = serveur(&c, &p2, 0, 0);
        let r2 = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv2.obtenir(u), 4, Duration::ZERO);
        assert_eq!(r2.map(|t| t.version), Err(ErreurMaj::SignatureFausse));
        assert_eq!(sv2.tentatives.get(), 1);
        // un manifeste illisible aussi
        assert!(!ecart_possible(&ErreurMaj::ManifesteIllisible("x".into())) && !ecart_possible(&ErreurMaj::ReseauRefuse("x".into())) && !ecart_possible(&ErreurMaj::SignatureFausse));
    }

    #[test]
    fn les_reessais_sont_espaces_par_la_pause_donnee() {
        let c = cle();
        let p = paquet(&c, "0.0.2", "");
        let sv = serveur(&c, &p, 2, 0);
        let debut = std::time::Instant::now();
        let r = chercher_patiemment(BASE, &c.pk, "0.0.1", Gardes::default(), &|u| sv.obtenir(u), 4, Duration::from_millis(120));
        assert!(r.is_ok());
        assert!(debut.elapsed() >= Duration::from_millis(240), "deux pauses de 120 ms : {:?}", debut.elapsed());
    }
}
