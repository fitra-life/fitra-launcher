//! Un telechargement verifie et reprenable. On utilise `/usr/bin/curl` (present dans macOS, https avec les certificats du
//! systeme, reprise par `Range`) : aucune bibliotheque reseau de plus dans l'appli.
//!
//! Garanties :
//!  - le fichier final n'existe QUE s'il a la bonne taille et la bonne somme SHA-256 (ecriture dans un `.part`, puis renommage) ;
//!  - un fichier final deja correct n'est pas retelecharge (idempotent) ;
//!  - une coupure laisse le `.part` (taille inferieure a l'attendue) : le prochain essai REPREND ; un fichier de la bonne taille
//!    mais de la mauvaise somme est jete (jamais « repris » en boucle) ;
//!  - https seulement (redirections comprises), sauf http vers la boucle locale pour les essais.
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Copy)]
pub struct Gardes {
    pub somme: bool,
    pub taille: bool,
}
impl Default for Gardes {
    fn default() -> Self {
        Gardes { somme: true, taille: true }
    }
}

#[derive(Debug, PartialEq)]
pub enum ErreurTel {
    Reseau { code: i32, message: String },
    /// Le fichier s'est arrete trop tot : le `.part` est GARDE pour reprendre.
    Incomplet { attendu: u64, recu: u64 },
    SommeFausse,
    Annule,
    Disque(String),
}
impl std::fmt::Display for ErreurTel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

pub fn somme_fichier(chemin: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(chemin)?;
    let mut h = Sha256::new();
    let mut tampon = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut tampon)?;
        if n == 0 {
            break;
        }
        h.update(&tampon[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{:02x}", b)).collect())
}

pub fn chemin_final(dossier: &Path, id: &str, somme: &str) -> PathBuf {
    let id_sain: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    dossier.join(format!("{}-{}.tel", id_sain, &somme[..12.min(somme.len())]))
}

fn taille_de(p: &Path) -> u64 {
    fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn lancer_curl(url: &str, part: &Path, taille: u64, reprendre: bool, annuler: &AtomicBool, progres: &dyn Fn(u64)) -> Result<(), ErreurTel> {
    let https = url.starts_with("https://");
    let mut c = Command::new("/usr/bin/curl");
    c.args(["-q", "--fail", "--silent", "--show-error", "--connect-timeout", "20", "--speed-time", "60", "--speed-limit", "1024", "--retry", "0"]);
    c.arg("--max-filesize").arg(taille.to_string());
    if https {
        c.args(["--location", "--proto", "=https", "--proto-redir", "=https", "--max-redirs", "5"]);
    } else {
        c.args(["--proto", "=http"]);
    }
    if reprendre {
        c.args(["-C", "-"]);
    }
    c.arg("-o").arg(part).arg("--").arg(url);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut enfant = c.spawn().map_err(|e| ErreurTel::Reseau { code: -1, message: format!("curl : {e}") })?;
    loop {
        if annuler.load(Ordering::SeqCst) {
            let _ = enfant.kill(); // par son PID : le .part reste pour la reprise
            let _ = enfant.wait();
            return Err(ErreurTel::Annule);
        }
        match enfant.try_wait() {
            Ok(Some(st)) => {
                let mut msg = String::new();
                if let Some(mut e) = enfant.stderr.take() {
                    let _ = e.read_to_string(&mut msg);
                }
                let code = st.code().unwrap_or(-1);
                if code == 0 {
                    return Ok(());
                }
                return Err(ErreurTel::Reseau { code, message: msg.trim().lines().last().unwrap_or("").to_string() });
            }
            Ok(None) => {
                progres(taille_de(part));
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(ErreurTel::Reseau { code: -1, message: e.to_string() }),
        }
    }
}

/// Telecharge `url` dans `dossier`, verifie taille et somme, rend le chemin du fichier verifie.
pub fn telecharger(url: &str, id: &str, somme: &str, taille: u64, dossier: &Path, g: Gardes, annuler: &AtomicBool, progres: &dyn Fn(u64)) -> Result<PathBuf, ErreurTel> {
    fs::create_dir_all(dossier).map_err(|e| ErreurTel::Disque(e.to_string()))?;
    let final_ = chemin_final(dossier, id, somme);
    // idempotent : un fichier deja verifie n'est pas retelecharge
    if final_.exists() {
        if taille_de(&final_) == taille && somme_fichier(&final_).map(|s| s == somme).unwrap_or(false) {
            progres(taille);
            return Ok(final_);
        }
        let _ = fs::remove_file(&final_);
    }
    let part = final_.with_extension("part");
    let mut dernier = None;
    for essai in 0..2 {
        if taille_de(&part) > taille {
            let _ = fs::remove_file(&part); // plus gros que prevu : on repart de zero
        }
        // le .part est deja complet (coupure juste apres le dernier octet) : rien a telecharger
        if taille_de(&part) != taille {
            let reprendre = taille_de(&part) > 0 && essai == 0;
            if !reprendre {
                let _ = fs::remove_file(&part);
            }
            match lancer_curl(url, &part, taille, reprendre, annuler, progres) {
                Ok(()) => {}
                Err(ErreurTel::Reseau { code: 33, .. }) if essai == 0 => {
                    // le serveur ne sait pas reprendre : on repart de zero, une fois
                    let _ = fs::remove_file(&part);
                    dernier = Some(ErreurTel::Reseau { code: 33, message: "reprise impossible".into() });
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        break;
    }
    let _ = dernier;
    let recu = taille_de(&part);
    if g.taille {
        if recu < taille {
            return Err(ErreurTel::Incomplet { attendu: taille, recu }); // le .part reste : le prochain essai reprend
        }
    }
    if g.somme {
        let s = somme_fichier(&part).map_err(|e| ErreurTel::Disque(e.to_string()))?;
        if s != somme {
            let _ = fs::remove_file(&part); // jamais « repris » : il serait faux a nouveau
            return Err(ErreurTel::SommeFausse);
        }
    }
    fs::rename(&part, &final_).map_err(|e| ErreurTel::Disque(e.to_string()))?;
    progres(taille);
    Ok(final_)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    pub fn somme_octets(o: &[u8]) -> String {
        Sha256::digest(o).iter().map(|b| format!("{:02x}", b)).collect()
    }

    /// Un petit serveur HTTP de test : sert `octets` sur `/f`, sait reprendre (Range), peut couper la premiere reponse.
    pub struct Serveur {
        pub port: u16,
        pub requetes: Arc<AtomicUsize>,
        pub avec_range: Arc<AtomicUsize>,
    }
    pub fn serveur(octets: Vec<u8>, coupe_premiere_apres: Option<usize>, ignore_range: bool) -> Serveur {
        serveur_complet(octets, coupe_premiere_apres, ignore_range, false)
    }
    /// `sans_longueur` : aucune longueur annoncee (la fin du fichier est la fermeture) : une coupure ressemble alors a une fin.
    pub fn serveur_complet(octets: Vec<u8>, coupe_premiere_apres: Option<usize>, ignore_range: bool, sans_longueur: bool) -> Serveur {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let requetes = Arc::new(AtomicUsize::new(0));
        let avec_range = Arc::new(AtomicUsize::new(0));
        let (r2, a2) = (requetes.clone(), avec_range.clone());
        std::thread::spawn(move || {
            for flux in l.incoming() {
                let Ok(mut s) = flux else { continue };
                let n = r2.fetch_add(1, Ordering::SeqCst);
                let mut lecteur = BufReader::new(s.try_clone().unwrap());
                let mut debut = 0usize;
                let mut ligne = String::new();
                loop {
                    ligne.clear();
                    if lecteur.read_line(&mut ligne).unwrap_or(0) == 0 || ligne.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = ligne.to_lowercase().strip_prefix("range: bytes=") {
                        a2.fetch_add(1, Ordering::SeqCst);
                        if !ignore_range {
                            debut = v.trim().trim_end_matches('-').parse().unwrap_or(0);
                        }
                    }
                }
                let reste = &octets[debut.min(octets.len())..];
                let longueur = if sans_longueur { String::new() } else { format!("Content-Length: {}\r\n", reste.len()) };
                let entete = if debut > 0 {
                    format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\n{}Connection: close\r\n\r\n", debut, octets.len() - 1, octets.len(), longueur)
                } else {
                    format!("HTTP/1.1 200 OK\r\n{}Connection: close\r\n\r\n", longueur)
                };
                let _ = s.write_all(entete.as_bytes());
                match coupe_premiere_apres {
                    Some(k) if n == 0 => {
                        let _ = s.write_all(&reste[..k.min(reste.len())]);
                        let _ = s.flush();
                    } // ferme sans finir : coupure
                    _ => {
                        let _ = s.write_all(reste);
                    }
                }
            }
        });
        Serveur { port, requetes, avec_range }
    }
    /// Un serveur lent : la PREMIERE reponse envoie `apres` octets puis reste ouverte, sans rien envoyer, jusqu'a ce que le client
    /// ferme la connexion (ou 10 s au plus) ; les suivantes sont normales, Range compris. Chaque connexion a son fil : la reprise
    /// est servie pendant que la premiere attend encore.
    pub fn serveur_qui_attend(octets: Vec<u8>, apres: usize) -> Serveur {
        use std::io::Read;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let requetes = Arc::new(AtomicUsize::new(0));
        let avec_range = Arc::new(AtomicUsize::new(0));
        let (r2, a2) = (requetes.clone(), avec_range.clone());
        std::thread::spawn(move || {
            for flux in l.incoming() {
                let Ok(mut s) = flux else { continue };
                let n = r2.fetch_add(1, Ordering::SeqCst);
                let (octets, a2) = (octets.clone(), a2.clone());
                std::thread::spawn(move || {
                    let mut lecteur = BufReader::new(s.try_clone().unwrap());
                    let mut debut = 0usize;
                    let mut ligne = String::new();
                    loop {
                        ligne.clear();
                        if lecteur.read_line(&mut ligne).unwrap_or(0) == 0 || ligne.trim().is_empty() {
                            break;
                        }
                        if let Some(v) = ligne.to_lowercase().strip_prefix("range: bytes=") {
                            a2.fetch_add(1, Ordering::SeqCst);
                            debut = v.trim().trim_end_matches('-').parse().unwrap_or(0);
                        }
                    }
                    let reste = &octets[debut.min(octets.len())..];
                    let entete = if debut > 0 {
                        format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", debut, octets.len() - 1, octets.len(), reste.len())
                    } else {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reste.len())
                    };
                    let _ = s.write_all(entete.as_bytes());
                    if n == 0 {
                        let _ = s.write_all(&reste[..apres.min(reste.len())]);
                        let _ = s.flush();
                        // on attend que le client ferme (lecture a 0 octet) : c'est lui qui nous arrete
                        let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(50)));
                        let mut tampon = [0u8; 64];
                        for _ in 0..200 {
                            if matches!(s.read(&mut tampon), Ok(0)) {
                                break;
                            }
                        }
                    } else {
                        let _ = s.write_all(reste);
                    }
                });
            }
        });
        Serveur { port, requetes, avec_range }
    }
    pub fn url(s: &Serveur) -> String {
        format!("http://127.0.0.1:{}/f", s.port)
    }

    fn contenu(n: usize) -> Vec<u8> {
        (0..n).map(|i| ((i * 31 + 7) % 251) as u8).collect()
    }
    fn non() -> AtomicBool {
        AtomicBool::new(false)
    }
    fn rien(_: u64) {}

    #[test]
    fn un_bon_telechargement_passe_et_le_fichier_final_est_verifie() {
        let o = contenu(200_000);
        let s = serveur(o.clone(), None, false);
        let d = tempfile::tempdir().unwrap();
        let f = telecharger(&url(&s), "node", &somme_octets(&o), o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        assert_eq!(fs::read(&f).unwrap(), o);
        assert!(!f.with_extension("part").exists());
    }

    #[test]
    fn une_somme_fausse_est_refusee_et_rien_n_est_garde_et_temoin() {
        let o = contenu(50_000);
        let s = serveur(o.clone(), None, false);
        let d = tempfile::tempdir().unwrap();
        let fausse = somme_octets(b"autre chose");
        let r = telecharger(&url(&s), "node", &fausse, o.len() as u64, d.path(), Gardes::default(), &non(), &rien);
        assert_eq!(r, Err(ErreurTel::SommeFausse));
        assert!(!chemin_final(d.path(), "node", &fausse).exists());
        assert!(!chemin_final(d.path(), "node", &fausse).with_extension("part").exists(), "le .part faux doit etre jete");
        // temoin : sans la garde, le fichier faux est accepte (le test ci-dessus prouve donc la garde)
        let g = Gardes { somme: false, taille: true };
        let d2 = tempfile::tempdir().unwrap();
        assert!(telecharger(&url(&s), "node", &fausse, o.len() as u64, d2.path(), g, &non(), &rien).is_ok());
    }

    #[test]
    fn plus_gros_que_prevu_est_refuse_et_jete() {
        let o = contenu(50_000);
        let s = serveur(o.clone(), None, false);
        let d = tempfile::tempdir().unwrap();
        let r = telecharger(&url(&s), "node", &somme_octets(&o), 40_000, d.path(), Gardes::default(), &non(), &rien);
        assert!(r.is_err(), "{r:?}");
        let f = chemin_final(d.path(), "node", &somme_octets(&o));
        assert!(!f.exists() && !f.with_extension("part").exists());
    }

    #[test]
    fn une_coupure_laisse_le_part_et_le_prochain_essai_reprend_sans_tout_refaire() {
        let o = contenu(300_000);
        let s = serveur(o.clone(), Some(120_000), false);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        let r = telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien);
        assert!(r.is_err(), "la premiere reponse est coupee : {r:?}");
        let part = chemin_final(d.path(), "deps", &sum).with_extension("part");
        let gardes = taille_de(&part);
        assert!(gardes > 0 && gardes < o.len() as u64, "le .part partiel doit rester ({gardes} octets)");
        // deuxieme essai : le serveur ne coupe plus, la reprise demande la fin seulement
        let f = telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        assert_eq!(fs::read(&f).unwrap(), o);
        assert_eq!(s.avec_range.load(Ordering::SeqCst), 1, "la reprise doit passer par un Range");
    }

    #[test]
    fn un_serveur_qui_ne_sait_pas_reprendre_fait_repartir_de_zero() {
        let o = contenu(150_000);
        let s = serveur(o.clone(), Some(60_000), true);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        assert!(telecharger(&url(&s), "x", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).is_err());
        let f = telecharger(&url(&s), "x", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        assert_eq!(fs::read(&f).unwrap(), o);
    }

    #[test]
    fn une_coupure_silencieuse_sans_longueur_annoncee_garde_le_part_et_reprend() {
        // pas de Content-Length : curl croit a une fin normale (code 0). Seule la garde de taille voit que c'est trop court.
        let o = contenu(300_000);
        let s = serveur_complet(o.clone(), Some(120_000), false, true);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        let r = telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien);
        assert!(matches!(r, Err(ErreurTel::Incomplet { .. })), "{r:?}");
        let part = chemin_final(d.path(), "deps", &sum).with_extension("part");
        assert!(part.exists() && taille_de(&part) == 120_000, "le .part partiel reste pour la reprise");
        let f = telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        assert_eq!(fs::read(&f).unwrap(), o);
        assert_eq!(s.avec_range.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn temoin_sans_la_garde_de_taille_la_coupure_silencieuse_detruit_la_reprise() {
        let o = contenu(300_000);
        let s = serveur_complet(o.clone(), Some(120_000), false, true);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        let g = Gardes { somme: true, taille: false };
        let r = telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), g, &non(), &rien);
        assert_eq!(r, Err(ErreurTel::SommeFausse));
        let part = chemin_final(d.path(), "deps", &sum).with_extension("part");
        assert!(!part.exists(), "sans la garde, la coupure jette le .part (donc le test precedent prouve la garde)");
    }

    #[test]
    fn un_fichier_deja_verifie_n_est_pas_retelecharge() {
        let o = contenu(80_000);
        let s = serveur(o.clone(), None, false);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        telecharger(&url(&s), "node", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        let avant = s.requetes.load(Ordering::SeqCst);
        telecharger(&url(&s), "node", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        assert_eq!(s.requetes.load(Ordering::SeqCst), avant, "aucune requete de plus");
    }

    #[test]
    fn un_fichier_final_abime_est_refait() {
        let o = contenu(80_000);
        let s = serveur(o.clone(), None, false);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        let f = telecharger(&url(&s), "node", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        let mut abime = o.clone();
        abime[10] ^= 0xff;
        fs::write(&f, &abime).unwrap();
        let f2 = telecharger(&url(&s), "node", &sum, o.len() as u64, d.path(), Gardes::default(), &non(), &rien).unwrap();
        assert_eq!(fs::read(&f2).unwrap(), o);
    }

    #[test]
    fn un_serveur_absent_est_une_erreur_reseau_nette() {
        let d = tempfile::tempdir().unwrap();
        let r = telecharger("http://127.0.0.1:1/f", "node", &somme_octets(b"x"), 10, d.path(), Gardes::default(), &non(), &rien);
        assert!(matches!(r, Err(ErreurTel::Reseau { .. })), "{r:?}");
    }

    #[test]
    fn annuler_pendant_le_telechargement_arrete_curl_laisse_un_part_et_la_reprise_le_termine() {
        let o = contenu(400_000);
        let s = serveur_qui_attend(o.clone(), 100_000);
        let d = tempfile::tempdir().unwrap();
        let sum = somme_octets(&o);
        let part = chemin_final(d.path(), "deps", &sum).with_extension("part");
        let drapeau = AtomicBool::new(false);
        let r = std::thread::scope(|sc| {
            // la personne demande l'arret une fois une partie du fichier recue
            sc.spawn(|| {
                for _ in 0..200 {
                    if taille_de(&part) > 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                drapeau.store(true, Ordering::SeqCst);
            });
            telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), Gardes::default(), &drapeau, &rien)
        });
        assert_eq!(r, Err(ErreurTel::Annule), "l'arret demande en plein telechargement rend « annule », pas une erreur de reseau");
        let gardes = taille_de(&part);
        assert!(gardes > 0 && gardes < o.len() as u64, "le .part partiel reste pour la reprise ({gardes} octets)");
        assert!(!chemin_final(d.path(), "deps", &sum).exists(), "rien n'est dit « telecharge »");
        // la reprise : le drapeau est a zero, la fin seulement est demandee (Range), et le fichier est complet et verifie
        let f = telecharger(&url(&s), "deps", &sum, o.len() as u64, d.path(), Gardes::default(), &AtomicBool::new(false), &rien).unwrap();
        assert_eq!(fs::read(&f).unwrap(), o);
        assert_eq!(s.avec_range.load(Ordering::SeqCst), 1, "la reprise passe par un Range : ce qui etait garde n'est pas retelecharge");
    }

    #[test]
    fn annuler_arrete_curl_et_garde_le_part() {
        let o = contenu(1000);
        let s = serveur(o.clone(), None, false);
        let d = tempfile::tempdir().unwrap();
        let oui = AtomicBool::new(true);
        let r = telecharger(&url(&s), "node", &somme_octets(&o), o.len() as u64, d.path(), Gardes::default(), &oui, &rien);
        assert_eq!(r, Err(ErreurTel::Annule));
    }
}
