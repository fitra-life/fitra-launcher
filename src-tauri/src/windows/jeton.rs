//! Le jeton du cockpit sous Windows : lu dans la distribution WSL, garde en memoire, donne a la SEULE fenetre du cockpit.
//!
//! Le cockpit de WSL est lance par systemd (naissance-cockpit.service), pas par l'appli : son jeton est tire une fois par
//! installer-cousin.sh, dans la distribution, et donne au seul service du cockpit en fichier ouvert (OpenFile=, jamais par son environnement). Le cockpit ne le met plus dans ses
//! pages. L'appli le lit ici par `wsl.exe -d Fitra -u fitra --exec /bin/cat <fichier>` (exe::commande_jeton) : la distribution et son
//! disque sont au compte de la personne, la sortie standard est un tube de ce seul processus, et la ligne de commande ne porte que le
//! chemin du fichier. Le jeton n'est jamais ecrit du cote de Windows, ni dit dans un message.
//!
//! Deux temps : `charger` (hors du fil principal : wsl.exe peut avoir a demarrer la distribution) puis `script_de_la_fenetre` (dans le
//! fil principal, au moment de construire la fenetre : la memoire seulement). Sans jeton charge, la fenetre ne s'ouvre pas
//! (`fenetre_permise`, en tete de `ouvrir_cockpit`) : jamais de repli sur une page qui porterait le jeton. Et a CHAQUE ouverture (montrer
//! une fenetre deja la compris), le cockpit doit d'abord PROUVER qu'il connait le jeton, pour un nonce neuf (cockpit::preuve_avec_nonce,
//! la fonction commune a toutes les plateformes) : un autre programme assis sur son port ne recoit ni fenetre ni jeton.
//!
//! RIEN ici n'a tourne sur le Mac qui l'a ecrit : sa compilation est prouvee par la CI windows-2025 (job `tauri`), ou pas du tout. La
//! logique (la commande, la lecture de la sortie, le script) est dans exe.rs, testee sur le Mac par `rustc --test`.

use super::exe;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Le jeton lu dans la distribution, pour les fenetres a venir. Remplace a chaque lecture reussie (une reinstallation peut en tirer un neuf).
static JETON: Mutex<Option<String>> = Mutex::new(None);
/// Le reseau de WSL et l'IP de la VM (en NAT), lus avec le jeton : ou le relais joint le cockpit.
static AMONT: Mutex<Option<(exe::Reseau, Option<std::net::Ipv4Addr>)>> = Mutex::new(None);

/// Lit le jeton, le reseau et l'IP de la VM dans la distribution, et les garde en memoire. A appeler HORS du fil principal (jusqu'a
/// exe::DELAI_JETON_S secondes par lecture).
pub fn charger() -> Result<(), String> {
    let systemroot = std::env::var("SystemRoot").ok();
    let (code, octets) = executer(&exe::commande_jeton(systemroot.as_deref())).map_err(|m| m.to_string())?;
    let j = exe::lire_jeton(code, &octets).map_err(|m| m.to_string())?;
    let (code, octets) = executer(&exe::commande_reseau(systemroot.as_deref())).map_err(|m| m.to_string())?;
    let reseau = if code == Some(0) { exe::reseau_de(&String::from_utf8_lossy(&octets)) } else { None }.ok_or_else(|| exe::MESSAGE_AMONT.to_string())?;
    let ip = if reseau == exe::Reseau::Nat {
        let (code, octets) = executer(&exe::commande_ip_vm(systemroot.as_deref())).map_err(|m| m.to_string())?;
        Some(if code == Some(0) { exe::ip_vm_de(&String::from_utf8_lossy(&octets)) } else { None }.ok_or_else(|| exe::MESSAGE_AMONT.to_string())?)
    } else {
        None
    };
    *JETON.lock().unwrap_or_else(|e| e.into_inner()) = Some(j);
    *AMONT.lock().unwrap_or_else(|e| e.into_inner()) = Some((reseau, ip));
    Ok(())
}

/// Une commande de wsl.exe (exe::commande_*), sans console ni entree ; sa sortie lue au plus exe::JETON_MAX_OCTETS (+1 pour voir un
/// trop-plein) ; arretee par sa poignee si elle ne rend pas la main dans le delai. Sa sortie d'erreur n'est pas lue : les messages
/// viennent de exe.rs.
fn executer(c: &exe::Commande) -> Result<(Option<i32>, Vec<u8>), &'static str> {
    let mut enfant = Command::new(&c.programme)
        .args(&c.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| exe::MESSAGE_JETON_ABSENT)?;
    let sortie = enfant.stdout.take().ok_or(exe::MESSAGE_JETON_ABSENT)?;
    let (envoi, reception) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = sortie.take(exe::JETON_MAX_OCTETS as u64 + 1).read_to_end(&mut v);
        let _ = envoi.send(v);
    });
    let fin = Instant::now() + Duration::from_secs(exe::DELAI_JETON_S);
    let code = loop {
        match enfant.try_wait() {
            Ok(Some(etat)) => break etat.code(),
            Ok(None) if Instant::now() < fin => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = enfant.kill();
                let _ = enfant.wait();
                return Err(exe::MESSAGE_JETON_DELAI);
            }
        }
    };
    let octets = reception.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    Ok((code, octets))
}

/// Le jeton DEJA charge (la memoire seulement : aucun appel a wsl.exe ici, le fil principal).
pub(super) fn jeton_charge() -> Result<String, String> {
    JETON.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(|| exe::MESSAGE_JETON_ABSENT.to_string())
}

/// L'adresse du cockpit pour le relais (exe::adresse_amont) : l'IP de la VM en NAT, 127.0.0.1 en miroir ; deja chargee.
pub(super) fn adresse_amont(port_cockpit: u16) -> Result<std::net::SocketAddr, String> {
    let a = *AMONT.lock().unwrap_or_else(|e| e.into_inner());
    a.and_then(|(reseau, ip)| exe::adresse_amont(reseau, ip, port_cockpit)).ok_or_else(|| exe::MESSAGE_AMONT.to_string())
}

/// Sous Windows, le jeton n'est JAMAIS dans la page : aucun script d'initialisation ne le porte (le relais l'ajoute en en-tete). La jumelle
/// Windows de `fenetre_du_cockpit` (lib.rs) n'en recoit donc aucun.
pub fn script_de_la_fenetre(_url: &str) -> Result<String, String> {
    Err("sous Windows, le jeton n'est jamais dans la page (le relais de l'appli l'ajoute en en-tete)".to_string())
}

// L'alea du systeme (celui de la bibliotheque standard de Rust sous Windows) : bcryptprimitives.dll, sans dependance de plus.
#[link(name = "bcryptprimitives", kind = "raw-dylib")]
extern "system" {
    fn ProcessPrng(pbdata: *mut u8, cbdata: usize) -> i32;
}

/// Un nonce neuf : 32 octets de l'alea du systeme, en hexadecimal (une preuve par connexion amont, relais.rs).
pub(super) fn nonce() -> Result<String, String> {
    let mut o = [0u8; 32];
    let ok = unsafe { ProcessPrng(o.as_mut_ptr(), o.len()) };
    if ok == 0 {
        return Err(exe::MESSAGE_PREUVE.to_string());
    }
    Ok(exe::nonce_hexa(&o))
}

/// En tete de `ouvrir_cockpit` (lib.rs, suffixe `#[cfg(windows)]`), a CHAQUE ouverture : sous Windows, la fenetre du cockpit est TOUJOURS
/// celle du relais (relais::ouvrir : la preuve du cockpit d'abord, puis la fenetre sur http://fitra-cockpit.localhost/). Rend toujours
/// faux : `ouvrir_cockpit` ne construit jamais lui-meme une fenetre vers un port de la boucle locale. Une erreur (pas de jeton, pas de
/// preuve, pas d'adresse) va a la page d'installation (`fitra-windows-erreur`) et au journal de l'appli, sans jamais le jeton.
pub fn fenetre_permise(app: &AppHandle, url: &str) -> bool {
    let r = crate::url_cockpit_permise(url).and_then(|port| super::relais::ouvrir(app, port));
    if let Err(m) = r {
        eprintln!("FITRA la fenetre du cockpit reste fermee : {m}");
        let _ = app.emit("fitra-windows-erreur", m);
    }
    false
}

/// LE FAUX COCKPIT, sous Windows (la CI windows-2025 : `cargo test --lib`), avec les pieces de l'appli : le nonce de ProcessPrng, la preuve
/// de cockpit::preuve_attendue, la connexion prouvee de exe.rs (celle du relais). Seul un serveur qui connait le jeton passe ; un squatteur
/// (sans preuve, la preuve d'un autre port, d'un autre jeton, muet, personne) non ; le jeton ne lui est jamais envoye ; un nonce neuf a
/// chaque connexion.
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const JETON_FICTIF: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    fn serveur(repondre: fn(&str, u16) -> Option<String>) -> (u16, std::thread::JoinHandle<String>) {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let fil = std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return String::new() };
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            let mut v = Vec::new();
            let mut t = [0u8; 1024];
            while !v.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut t) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => v.extend_from_slice(&t[..n]),
                }
            }
            let q = String::from_utf8_lossy(&v).to_string();
            match repondre(&q, port) {
                Some(r) => {
                    let _ = s.write_all(r.as_bytes());
                }
                None => std::thread::sleep(Duration::from_millis(exe::DELAI_PREUVE_MS + 500)),
            }
            q
        });
        (port, fil)
    }

    fn nonce_de(q: &str) -> String {
        q.lines().find_map(|l| l.strip_prefix("X-Fitra-Nonce: ")).unwrap_or("").trim().to_string()
    }

    fn prouver(port: u16) -> Result<(), &'static str> {
        let n = nonce().map_err(|_| "alea")?;
        let attendue = crate::cockpit::preuve_attendue(JETON_FICTIF, port, &n);
        exe::connexion_prouvee(std::net::SocketAddr::from(([127, 0, 0, 1], port)), port, &n, &attendue, Duration::from_millis(exe::DELAI_PREUVE_MS)).map(|_| ())
    }

    #[test]
    fn seul_un_cockpit_qui_connait_le_jeton_ouvre_la_fenetre_avec_un_nonce_neuf_et_sans_recevoir_le_jeton() {
        let vrai = |q: &str, port: u16| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", crate::cockpit::preuve_attendue(JETON_FICTIF, port, &nonce_de(q))));
        let mut nonces = vec![];
        for _ in 0..2 {
            let (p, f) = serveur(vrai);
            assert_eq!(prouver(p), Ok(()), "temoin : le vrai cockpit");
            let q = f.join().unwrap();
            assert!(!q.contains(JETON_FICTIF), "le jeton envoye avec la preuve : {q}");
            nonces.push(nonce_de(&q));
        }
        assert_eq!(nonces[0].len(), 64);
        assert_ne!(nonces[0], nonces[1], "un nonce neuf a chaque connexion");
        let faux: [(&str, fn(&str, u16) -> Option<String>); 4] = [
            ("sans preuve (un squatteur qui repond 200)", |_, _| Some("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_string())),
            ("la preuve d'un autre port (une question relayee)", |q, port| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", crate::cockpit::preuve_attendue(JETON_FICTIF, port.wrapping_add(1), &nonce_de(q))))),
            ("un autre jeton", |q, port| Some(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", crate::cockpit::preuve_attendue(&"1".repeat(64), port, &nonce_de(q))))),
            ("muet", |_, _| None),
        ];
        for (nom, repondre) in faux {
            let (p, f) = serveur(repondre);
            assert_eq!(prouver(p), Err(exe::MESSAGE_RELAIS), "{nom}");
            assert!(!f.join().unwrap().contains(JETON_FICTIF), "{nom} : le jeton envoye au faux cockpit");
        }
        let libre = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        assert_eq!(prouver(libre), Err(exe::MESSAGE_RELAIS), "personne n'ecoute");
        assert!(script_de_la_fenetre("http://127.0.0.1:4871/").is_err(), "sous Windows, jamais de script de jeton");
    }

    /// P-APPLI-COCKPIT : CE QUE FAIT L'APPLI, SANS ECRAN, sur le vrai PC de la CI apres une installation complete. Joue SEULEMENT avec
    /// FITRA_CI_COCKPIT_REEL=1 (job installation-complete, binaire des tests du job tauri, `--exact`) ; partout ailleurs il ne fait rien.
    /// Le code de l'appli : installateur::demarrer (l'adresse lue dans la distribution, repond, le jeton relu), la connexion PROUVEE du
    /// relais (un nonce neuf de jeton::nonce), puis une page relayee (exe::requete_amont ; les redirections suivies comme la fenetre, 3 au
    /// plus) : 200 et une vraie page, sans le jeton. TEMOIN (le bug de repond) : en NAT, la meme chose vers 127.0.0.1 au meme port ECHOUE.
    #[test]
    fn ci_appli_cockpit_reel_demarrer_prouver_et_relayer_une_page() {
        if std::env::var("FITRA_CI_COCKPIT_REEL").ok().as_deref() != Some("1") {
            return;
        }
        println!("P-APPLI-COCKPIT joue");
        let delai = Duration::from_secs(15);
        let d = crate::cockpit::Dossiers::nouveau(&crate::support_par_defaut());
        let lance = match crate::windows::installateur::demarrer(&d, Duration::from_secs(120)) {
            Ok(l) => l,
            Err(e) => panic!("installateur::demarrer (le code de l'appli) : {e}"),
        };
        let port = lance.port;
        let adresse = adresse_amont(port).unwrap_or_else(|m| panic!("l'adresse du relais : {m}"));
        let jeton = jeton_charge().unwrap_or_else(|m| panic!("le jeton relu : {m}"));
        let amont = *AMONT.lock().unwrap_or_else(|e| e.into_inner());
        let reseau = amont.map(|(r, _)| r);
        println!("P-APPLI-COCKPIT reseau {reseau:?}, adresse du relais {adresse}");
        let mut chemin = String::from("/parler");
        let mut vus: Vec<String> = vec![];
        let mut fin: Option<(u16, String)> = None;
        for _ in 0..4 {
            let n = nonce().unwrap_or_else(|m| panic!("le nonce : {m}"));
            let attendue = crate::cockpit::preuve_attendue(&jeton, port, &n);
            let (mut flux, lu) = exe::connexion_prouvee(adresse, port, &n, &attendue, delai).unwrap_or_else(|m| panic!("la connexion prouvee du relais vers {adresse} : {m}"));
            let requete = exe::requete_amont("GET", &chemin, &[], &[], port, &jeton).unwrap_or_else(|m| panic!("la requete relayee : {m}"));
            flux.write_all(&requete).unwrap_or_else(|e| panic!("l'envoi de la requete relayee : {e}"));
            let mut r = exe::Reponse::lire(flux, lu, false, delai).unwrap_or_else(|m| panic!("la reponse relayee de {chemin} : {m}"));
            let statut = r.tete.statut;
            vus.push(format!("{chemin} -> {statut}"));
            if (300..400).contains(&statut) {
                let loc = r.tete.entetes.iter().find(|(nom, _)| nom.eq_ignore_ascii_case("location")).map(|(_, v)| v.clone()).unwrap_or_default();
                let suite = match loc.find("://") {
                    Some(i) => loc[i + 3..].find('/').map(|j| loc[i + 3 + j..].to_string()).unwrap_or_else(|| "/".to_string()),
                    None => loc.clone(),
                };
                assert!(suite.starts_with('/'), "une redirection hors du cockpit : {loc}");
                chemin = suite;
                continue;
            }
            let mut corps: Vec<u8> = vec![];
            while let Some(m) = r.suivants().unwrap_or_else(|m| panic!("le corps relaye de {chemin} : {m}")) {
                corps.extend_from_slice(&m);
                if corps.len() > (4 << 20) {
                    break;
                }
            }
            fin = Some((statut, String::from_utf8_lossy(&corps).to_string()));
            break;
        }
        let (statut, page) = fin.unwrap_or_else(|| panic!("trop de redirections : {vus:?}"));
        assert_eq!(statut, 200, "la page relayee : {vus:?}");
        assert!(page.contains("</head>"), "pas une vraie page : {vus:?}");
        assert!(!page.contains(jeton.as_str()), "le jeton est dans la page relayee");
        println!("P-APPLI-COCKPIT page relayee : {}", vus.join(", "));
        if reseau == Some(exe::Reseau::Nat) {
            let boucle = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            assert_ne!(boucle, adresse, "en NAT, le relais ne vise jamais la boucle de Windows");
            assert!(!exe::repond(boucle, Duration::from_secs(3)), "temoin : en NAT, quelque chose repond sur 127.0.0.1:{port}");
            let n = nonce().unwrap_or_else(|m| panic!("le nonce : {m}"));
            let attendue = crate::cockpit::preuve_attendue(&jeton, port, &n);
            assert!(exe::connexion_prouvee(boucle, port, &n, &attendue, Duration::from_secs(3)).is_err(), "temoin : en NAT, la connexion prouvee vers 127.0.0.1:{port} passe");
            println!("P-APPLI-COCKPIT temoin : 127.0.0.1:{port} ne repond pas et la connexion prouvee y echoue (l ancien bug de repond)");
        } else {
            println!("P-APPLI-COCKPIT temoin : non joue (reseau miroir, la boucle est le bon chemin)");
        }
    }
}
