//! La page « Façonner mon IA » (faconner) sous Windows : le LOGICIEL trouve le claude.exe de la personne, le lance avec des arguments FIGES
//! et relaie son flux au cockpit de WSL par un canal prouve (voie B du design, choisie par le proprietaire ; la logique et le
//! protocole sont dans faconner_logique.rs).
//!
//! - Trouver : faconner_logique::candidats_claude, puis chaque candidat est OUVERT sans partage d'ecriture (FILE_SHARE_READ : personne ne
//!   le remplace ni ne le renomme tant que le logiciel le tient), et sa signature Authenticode est verifiee sur CE fichier
//!   (WinVerifyTrust, puis le nom du signataire : exactement « Anthropic, PBC »). Le fichier reste tenu jusqu'au lancement.
//! - Lancer : l'environnement efface puis la liste blanche, le dossier (le chantier DONNE par le cockpit, revalide : sous `\\wsl$\Fitra\`, dans
//!   `jarvis` de la maison dite par la distribution), la consigne et la configuration MCP par fichiers (`<dossier Fitra>\faconner\`), sans console ; l'enfant entre aussitot dans un objet Job a lui
//!   (KILL_ON_JOB_CLOSE : si le logiciel meurt, claude.exe et ses enfants, wsl.exe du MCP compris, meurent aussi).
//! - Arreter (« fermer ») : l'interruption est deja passee par stdin (un ordre `ecrire` du cockpit) ; stdin est FERME ; claude.exe a
//!   faconner_logique::ARRET_MS pour finir ; puis TerminateJobObject (tout l'arbre). Le SIGTERM au groupe du Mac n'existe pas ici.
//! - Le canal : `demarrer` (une fois, depuis relais::ouvrir) tient un fil qui se reconnecte au cockpit ; un fil « facteur » porte les
//!   messages au cockpit (POST), sur des connexions prouvees.
//!
//! Les fonctions de WinTrust et de crypt32 sont DECLAREES ICI (raw-dylib, comme ProcessPrng dans jeton.rs) : ajouter leurs fonctions a la
//! ligne windows-sys de Cargo.toml changerait une ligne que le verificateur du Mac interdit de changer. Leur disposition et leurs
//! signatures sont controlees contre les vraies declarations de windows-sys 0.61.2 par le controle de types des tests (windows/tests/).
//!
//! RIEN ici n'a tourne sur le Mac qui l'a ecrit : sa compilation et ses essais se prouvent sous Windows (CI), ou pas du tout. Ses tests
//! ne font rien sans leurs variables d'essai (FITRA_ESSAI_FACONNER_*), posees seulement par la preuve CI (windows/tests/).

use super::exe;
use super::faconner_logique as m;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

// FFI-DEBUT (controle par le controle de types de windows/tests/ : ne rien declarer d'autre entre ces deux marques)
#[repr(C)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}
#[repr(C)]
pub struct WintrustFileInfo {
    pub cb_struct: u32,
    pub pcwsz_file_path: *const u16,
    pub h_file: *mut c_void,
    pub pg_known_subject: *mut Guid,
}
#[repr(C)]
pub struct WintrustData {
    pub cb_struct: u32,
    pub p_policy_callback_data: *mut c_void,
    pub p_sip_client_data: *mut c_void,
    pub dw_ui_choice: u32,
    pub fdw_revocation_checks: u32,
    pub dw_union_choice: u32,
    pub p_file: *mut WintrustFileInfo,
    pub dw_state_action: u32,
    pub h_wvt_state_data: *mut c_void,
    pub pwsz_url_reference: *mut u16,
    pub dw_prov_flags: u32,
    pub dw_ui_context: u32,
    pub p_signature_settings: *mut c_void,
}
#[repr(C)]
pub struct CryptProviderCert {
    pub cb_struct: u32,
    pub p_cert: *const c_void,
}
#[repr(C)]
pub struct CryptProviderSgnr {
    pub cb_struct: u32,
    pub sft_verify_as_of: [u32; 2],
    pub cs_cert_chain: u32,
    pub pas_cert_chain: *mut CryptProviderCert,
}
#[link(name = "wintrust", kind = "raw-dylib")]
extern "system" {
    pub fn WinVerifyTrust(hwnd: *mut c_void, pgactionid: *mut Guid, pwvtdata: *mut c_void) -> i32;
    pub fn WTHelperProvDataFromStateData(hstatedata: *mut c_void) -> *mut c_void;
    pub fn WTHelperGetProvSignerFromChain(pprovdata: *mut c_void, idxsigner: u32, fcountersigner: i32, idxcountersigner: u32) -> *mut CryptProviderSgnr;
}
#[link(name = "crypt32", kind = "raw-dylib")]
extern "system" {
    pub fn CertGetNameStringW(pcertcontext: *const c_void, dwtype: u32, dwflags: u32, pvtypepara: *const c_void, psznamestring: *mut u16, cchnamestring: u32) -> u32;
}
pub const WINTRUST_ACTION_GENERIC_VERIFY_V2: Guid = Guid { data1: 0x00aa_c56b, data2: 0xcd44, data3: 0x11d0, data4: [0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee] };
pub const WTD_UI_NONE: u32 = 2;
pub const WTD_REVOKE_NONE: u32 = 0;
pub const WTD_CHOICE_FILE: u32 = 1;
pub const WTD_STATEACTION_VERIFY: u32 = 1;
pub const WTD_STATEACTION_CLOSE: u32 = 2;
pub const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 4096;
pub const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
// FFI-FIN

/// Ouvrir un fichier en lecture sans partage d'ecriture ni de suppression (FILE_SHARE_READ = 1).
const PARTAGE_LECTURE: u32 = 1;
/// L'attente maximale de `wsl.exe` (il peut avoir a demarrer la distribution), celle du jeton.
const DELAI_WSL: Duration = Duration::from_secs(exe::DELAI_JETON_S);
/// Les connexions au cockpit (connexion, preuve, tete de reponse).
const DELAI: Duration = Duration::from_millis(exe::DELAI_PREUVE_MS);
/// Entre deux essais du canal : apres une coupure, puis quand le cockpit ne connait pas encore la route (un cockpit plus ancien).
const REESSAI: Duration = Duration::from_secs(5);
const REESSAI_SANS_ROUTE: Duration = Duration::from_secs(60);

/// Le nom du signataire Authenticode du fichier tenu par `f` (son chemin, pour WinVerifyTrust) ; `None` si la signature n'est pas valide.
fn signataire(f: &File, chemin: &str) -> Option<String> {
    let large: Vec<u16> = chemin.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = WintrustFileInfo { cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32, pcwsz_file_path: large.as_ptr(), h_file: f.as_raw_handle() as *mut c_void, pg_known_subject: std::ptr::null_mut() };
    let mut donnees = WintrustData {
        cb_struct: std::mem::size_of::<WintrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null_mut(),
        dw_prov_flags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY : `donnees`, `info`, `large` et `action` vivent jusqu'a la fermeture de l'etat ci-dessous ; la chaine de certificats est
    // lue pendant que l'etat est ouvert, jamais apres.
    let mut nom = None;
    unsafe {
        let r = WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut donnees as *mut WintrustData as *mut c_void);
        if r == 0 {
            let prov = WTHelperProvDataFromStateData(donnees.h_wvt_state_data);
            let sgnr = if prov.is_null() { std::ptr::null_mut() } else { WTHelperGetProvSignerFromChain(prov, 0, 0, 0) };
            if !sgnr.is_null() && (*sgnr).cs_cert_chain > 0 && !(*sgnr).pas_cert_chain.is_null() {
                let cert = (*(*sgnr).pas_cert_chain).p_cert;
                if !cert.is_null() {
                    let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), std::ptr::null_mut(), 0);
                    if (2..=512).contains(&n) {
                        let mut tampon = vec![0u16; n as usize];
                        let k = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), tampon.as_mut_ptr(), n);
                        if k == n {
                            nom = Some(String::from_utf16_lossy(&tampon[..(n - 1) as usize]));
                        }
                    }
                }
            }
        }
        donnees.dw_state_action = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut donnees as *mut WintrustData as *mut c_void);
    }
    nom
}

/// Un claude.exe VERIFIE : son chemin, et le fichier tenu ouvert sans partage d'ecriture jusqu'au lancement.
pub struct Claude {
    pub chemin: String,
    _tenu: File,
}

/// Ouvre et verifie un candidat : `Ok` s'il est signe « Anthropic, PBC » ; `Err(true)` s'il existe mais n'est pas signe ainsi ; `Err(false)`
/// s'il n'existe pas (ou n'est pas un fichier).
pub fn verifier(chemin: &str) -> Result<Claude, bool> {
    let f = OpenOptions::new().read(true).share_mode(PARTAGE_LECTURE).open(chemin).map_err(|e| e.kind() != std::io::ErrorKind::NotFound)?;
    if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err(false);
    }
    match signataire(&f, chemin) {
        Some(n) if m::signataire_permis(&n) => Ok(Claude { chemin: chemin.to_string(), _tenu: f }),
        _ => Err(true),
    }
}

fn variable(n: &str) -> Option<String> {
    std::env::var(n).ok()
}

/// Le premier candidat signe « Anthropic, PBC », ou ce qui manque (aucun claude.exe, ou aucun qui soit signe ainsi).
pub fn trouver() -> Result<Claude, m::EtatClaude> {
    let mut vu = false;
    for c in m::candidats_claude(variable("USERPROFILE").as_deref(), variable("LOCALAPPDATA").as_deref(), variable("APPDATA").as_deref(), variable("PATH").as_deref()) {
        match verifier(&c) {
            Ok(x) => return Ok(x),
            Err(existe) => vu |= existe,
        }
    }
    Err(if vu { m::EtatClaude::NonSigne } else { m::EtatClaude::Absent })
}

/// L'objet Job d'une seance : TerminateJobObject tue l'arbre ; KILL_ON_JOB_CLOSE le tue aussi si le logiciel meurt.
struct Job(HANDLE);
// SAFETY : une poignee du noyau vaut dans tout le processus.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}
impl Job {
    fn pour(enfant: &Child) -> Option<Job> {
        // SAFETY : appels du systeme sur des poignees valides ; la structure est initialisee a zero puis remplie.
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let job = Job(h);
            let mut limites: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limites.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let taille = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &limites as *const _ as *const c_void, taille) == 0 {
                return None;
            }
            if AssignProcessToJobObject(job.0, enfant.as_raw_handle() as HANDLE) == 0 {
                return None;
            }
            Some(job)
        }
    }
    fn terminer(&self) {
        // SAFETY : la poignee est a nous et ouverte.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY : fermer notre poignee (KILL_ON_JOB_CLOSE emporte ce qui restait de l'arbre).
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Une commande de wsl.exe (sans console ni entree), sa sortie lue au plus `max` octets, arretee si elle depasse le delai.
fn executer(c: &exe::Commande, max: u64) -> Option<(Option<i32>, Vec<u8>)> {
    let mut enfant = Command::new(&c.programme).args(&c.arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn().ok()?;
    let sortie = enfant.stdout.take()?;
    let (envoi, reception) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = sortie.take(max + 1).read_to_end(&mut v);
        let _ = envoi.send(v);
    });
    let fin = Instant::now() + DELAI_WSL;
    let code = loop {
        match enfant.try_wait() {
            Ok(Some(etat)) => break etat.code(),
            Ok(None) if Instant::now() < fin => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = enfant.kill();
                let _ = enfant.wait();
                return None;
            }
        }
    };
    Some((code, reception.recv_timeout(Duration::from_secs(2)).unwrap_or_default()))
}

/// Ecrit un fichier du logiciel d'un coup (un fichier voisin, puis renomme).
fn ecrire_atomique(f: &str, contenu: &[u8]) -> std::io::Result<()> {
    let tmp = format!("{f}.{}.tmp", std::process::id());
    std::fs::write(&tmp, contenu)?;
    std::fs::rename(&tmp, f)
}

/// Le dossier de travail de claude.exe : le chantier DONNE PAR LE COCKPIT (l'ordre « ouvrir »), revalide contre la maison de l'utilisateur de
/// Fitra (dite par la distribution elle-meme), vu sous `\\wsl$\` ; il doit exister (la page du cockpit le prepare avant d'ouvrir une seance).
fn chantier(linux: &str) -> Result<String, &'static str> {
    const MANQUE: &str = "le dossier de travail (le chantier de la page) manque dans la distribution Fitra, ou n'est pas sous sa maison";
    let (code, sortie) = executer(&m::commande_maison(variable("SystemRoot").as_deref()), 256).ok_or(MANQUE)?;
    let c = m::maison_wsl(code, &sortie).and_then(|maison| m::chantier_unc(&maison, linux)).ok_or(MANQUE)?;
    if std::fs::metadata(&c).map(|x| x.is_dir()).unwrap_or(false) {
        Ok(c)
    } else {
        Err(MANQUE)
    }
}

/// Ce qu'une seance garde pour etre commandee depuis le canal.
struct EnCours {
    seance: String,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    fermer: Arc<AtomicBool>,
}

/// Le canal et ses fils : ou joindre le cockpit, et comment prouver chaque connexion.
#[derive(Clone)]
pub struct Canal {
    pub adresse: SocketAddr,
    pub port: u16,
    pub jeton: String,
    /// cockpit::preuve_attendue (jeton, port, nonce)
    pub preuve: fn(&str, u16, &str) -> String,
    /// jeton::nonce
    pub nonce: fn() -> Result<String, String>,
    /// trouver (les essais y mettent un faux claude)
    pub claude: fn() -> Result<Claude, m::EtatClaude>,
    /// la recherche du chantier (les essais y mettent le leur)
    pub chantier: fn(&str) -> Result<String, &'static str>,
}

impl Canal {
    fn connexion(&self) -> Result<(TcpStream, Vec<u8>), String> {
        let n = (self.nonce)()?;
        let attendue = (self.preuve)(&self.jeton, self.port, &n);
        exe::connexion_prouvee(self.adresse, self.port, &n, &attendue, DELAI).map_err(|e| e.to_string())
    }
}

/// Lance claude.exe pour une seance : les fichiers du logiciel, le chantier, la ligne figee, l'environnement blanc, l'objet Job ; puis
/// les fils qui lisent sa sortie, et celui qui le veille et dit sa fin.
fn lancer(canal: &Canal, claude: Claude, seance: &str, session: Option<&str>, consigne: &str, chantier_linux: &str, envoi: &mpsc::Sender<String>) -> Result<EnCours, String> {
    let dossier_fitra = super::logique::dossier_fitra(variable("LOCALAPPDATA").as_deref(), variable("USERPROFILE").as_deref());
    if dossier_fitra.is_empty() {
        return Err("le dossier de Fitra est introuvable (LOCALAPPDATA)".into());
    }
    let (dossier, f_mcp, f_consigne) = m::fichiers_faconner(&dossier_fitra);
    std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
    ecrire_atomique(&f_mcp, m::mcp_json(variable("SystemRoot").as_deref()).as_bytes()).map_err(|e| e.to_string())?;
    ecrire_atomique(&f_consigne, consigne.as_bytes()).map_err(|e| e.to_string())?;
    let cwd = (canal.chantier)(chantier_linux)?;
    let vars: Vec<(String, String)> = std::env::vars_os().filter_map(|(n, v)| Some((n.into_string().ok()?, v.into_string().ok()?))).collect();
    let mut enfant = Command::new(&claude.chemin)
        .args(m::arguments_claude(&f_mcp, &f_consigne, session))
        .env_clear()
        .envs(m::environnement_claude(&vars))
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| e.to_string())?;
    drop(claude); // le fichier n'est plus tenu : le processus l'a ouvert
    let Some(job) = Job::pour(&enfant) else {
        let _ = enfant.kill();
        let _ = enfant.wait();
        return Err("l'objet Job de la seance n'a pas pu etre pose : rien n'est lance".into());
    };
    let stdin = Arc::new(Mutex::new(enfant.stdin.take()));
    let fermer = Arc::new(AtomicBool::new(false));
    let (sortie, erreurs) = (enfant.stdout.take(), enfant.stderr.take());
    let s = seance.to_string();
    let e2 = envoi.clone();
    let lecteur = std::thread::spawn(move || {
        let Some(mut sortie) = sortie else { return };
        let mut l = m::Lignes::default();
        let mut tampon = vec![0u8; 64 * 1024];
        loop {
            match sortie.read(&mut tampon) {
                Ok(0) | Err(_) => break,
                Ok(k) => {
                    let (lignes, ecartees) = l.pousser(&tampon[..k]);
                    if !lignes.is_empty() {
                        let _ = e2.send(m::message_sortie(&s, &lignes));
                    }
                    if ecartees > 0 {
                        let _ = e2.send(m::message_refus(Some(&s), "une ligne de claude trop longue a été écartée"));
                    }
                }
            }
        }
    });
    let fin_erreurs = Arc::new(Mutex::new(String::new()));
    let fe = fin_erreurs.clone();
    let lecteur_erreurs = std::thread::spawn(move || {
        let Some(mut erreurs) = erreurs else { return };
        let mut tampon = vec![0u8; 8192];
        while let Ok(k) = erreurs.read(&mut tampon) {
            if k == 0 {
                break;
            }
            let mut t = fe.lock().unwrap_or_else(|x| x.into_inner());
            t.push_str(&String::from_utf8_lossy(&tampon[..k]));
            *t = m::fin_de_texte(&t, m::ERREURS_MAX);
        }
    });
    let (s, st, fe2, e3) = (seance.to_string(), stdin.clone(), fermer.clone(), envoi.clone());
    std::thread::spawn(move || {
        let mut limite: Option<Instant> = None;
        let code = loop {
            if let Ok(Some(etat)) = enfant.try_wait() {
                break etat.code();
            }
            if fe2.load(Ordering::SeqCst) && limite.is_none() {
                // fermer : stdin ferme (claude finit son tour et sort), puis le delai
                st.lock().unwrap_or_else(|x| x.into_inner()).take();
                limite = Some(Instant::now() + Duration::from_millis(m::ARRET_MS));
            }
            if limite.is_some_and(|l| Instant::now() >= l) {
                job.terminer();
                break enfant.wait().ok().and_then(|e| e.code());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // la fin de l'arbre (des petits-enfants restes), puis les dernieres lignes avant « ferme »
        job.terminer();
        drop(job);
        let _ = lecteur.join();
        let _ = lecteur_erreurs.join();
        let t = fin_erreurs.lock().unwrap_or_else(|x| x.into_inner()).clone();
        if !t.trim().is_empty() {
            let _ = e3.send(m::message_erreurs(&s, &t));
        }
        // la seance est rendue AVANT « ferme » : le cockpit peut en rouvrir une des qu'il le lit
        let mut g = SEANCE.lock().unwrap_or_else(|x| x.into_inner());
        if g.as_ref().is_some_and(|e| e.seance == s) {
            *g = None;
        }
        drop(g);
        let _ = e3.send(m::message_ferme(&s, code));
    });
    let _ = envoi.send(m::message_ouvert(seance));
    Ok(EnCours { seance: seance.to_string(), stdin, fermer })
}

/// La seance qui tourne (une seule).
static SEANCE: Mutex<Option<EnCours>> = Mutex::new(None);
static DEMARRE: AtomicBool = AtomicBool::new(false);

fn etat_seance() -> m::Seance {
    match SEANCE.lock().unwrap_or_else(|x| x.into_inner()).as_ref() {
        Some(e) => m::Seance::Ouverte(e.seance.clone()),
        None => m::Seance::Libre,
    }
}

/// Fermer la seance qui tourne (un ordre « fermer », ou le canal perdu : jamais une seance sans cockpit).
fn fermer_seance() {
    if let Some(e) = SEANCE.lock().unwrap_or_else(|x| x.into_inner()).as_ref() {
        e.fermer.store(true, Ordering::SeqCst);
    }
}

/// Applique un ordre du cockpit.
fn obeir(canal: &Canal, ligne: &str, envoi: &mpsc::Sender<String>) {
    let ordre = match m::ordre_du_cockpit(ligne) {
        Ok(o) => o,
        Err(r) => {
            let _ = envoi.send(m::message_refus(None, r));
            return;
        }
    };
    match m::decider(&etat_seance(), ordre) {
        m::Decision::Rien => {}
        m::Decision::Refus(r) => {
            let _ = envoi.send(m::message_refus(None, r));
        }
        m::Decision::Fermer => fermer_seance(),
        m::Decision::Ecrire(l) => {
            if let Some(e) = SEANCE.lock().unwrap_or_else(|x| x.into_inner()).as_ref() {
                if let Some(stdin) = e.stdin.lock().unwrap_or_else(|x| x.into_inner()).as_mut() {
                    let _ = stdin.write_all(format!("{l}\n").as_bytes()).and_then(|_| stdin.flush());
                }
            }
        }
        m::Decision::Lancer { seance, session, consigne, chantier } => {
            let r = (canal.claude)().map_err(|e| match e {
                m::EtatClaude::NonSigne => "aucun claude.exe signé « Anthropic, PBC » n'a été trouvé".to_string(),
                _ => "Claude Code pour Windows est introuvable sur cet ordinateur".to_string(),
            });
            // le verrou de la seance est tenu PENDANT le lancement : un claude qui finirait aussitot attend, pour se retirer, d'avoir ete
            // inscrit (sinon une seance morte resterait « ouverte » et refuserait toute autre)
            let mut g = SEANCE.lock().unwrap_or_else(|x| x.into_inner());
            match r.and_then(|c| lancer(canal, c, &seance, session.as_deref(), &consigne, &chantier, envoi)) {
                Ok(e) => *g = Some(e),
                Err(raison) => {
                    let _ = envoi.send(m::message_refus(Some(&seance), &raison));
                    let _ = envoi.send(m::message_ferme(&seance, None));
                }
            }
        }
    }
}

/// Le facteur : porte au cockpit les messages, par lots (POST /api/faconner/lanceur/sortie), sur une connexion prouvee gardee.
fn facteur(canal: Canal, reception: mpsc::Receiver<String>) {
    let mut gardee: Option<(TcpStream, Vec<u8>)> = None;
    while let Ok(premier) = reception.recv() {
        let mut corps = premier.into_bytes();
        while corps.len() < 1024 * 1024 {
            match reception.try_recv() {
                Ok(x) => corps.extend_from_slice(x.as_bytes()),
                Err(_) => break,
            }
        }
        let Ok(requete) = m::requete_sortie(canal.port, &canal.jeton, &corps) else { continue };
        for neuve in [false, true] {
            let c = if neuve { None } else { gardee.take() };
            let Some((mut flux, lu)) = c.or_else(|| canal.connexion().ok()) else { break };
            if flux.write_all(&requete).is_err() {
                continue;
            }
            let Ok(mut r) = exe::Reponse::lire(flux, lu, false, DELAI) else { continue };
            let mut fini = true;
            loop {
                match r.suivants() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        fini = false;
                        break;
                    }
                }
            }
            if fini {
                gardee = r.rendre();
            }
            break;
        }
    }
}

/// Une session du canal : connexion prouvee, GET des ordres, « bonjour », puis chaque ordre jusqu'a la coupure. Rend le temps d'attente
/// avant le prochain essai.
fn une_connexion(canal: &Canal, envoi: &mpsc::Sender<String>) -> Duration {
    let Ok((mut flux, lu)) = canal.connexion() else { return REESSAI };
    let Ok(requete) = m::requete_canal(canal.port, &canal.jeton) else { return REESSAI_SANS_ROUTE };
    if flux.write_all(&requete).is_err() {
        return REESSAI;
    }
    let Ok(mut r) = exe::Reponse::lire(flux, lu, false, DELAI) else { return REESSAI };
    if r.tete.statut != 200 {
        return REESSAI_SANS_ROUTE;
    }
    let etat = match (canal.claude)() {
        Ok(_) => m::EtatClaude::Trouve,
        Err(e) => e,
    };
    let _ = envoi.send(m::message_bonjour(etat));
    let mut tampon: Vec<u8> = vec![];
    while let Ok(Some(octets)) = r.suivants() {
        tampon.extend_from_slice(&octets);
        while let Some(i) = tampon.iter().position(|b| *b == b'\n') {
            let ligne: Vec<u8> = tampon.drain(..=i).collect();
            let ligne = String::from_utf8_lossy(&ligne[..ligne.len() - 1]).trim_end_matches('\r').to_string();
            if !ligne.is_empty() {
                obeir(canal, &ligne, envoi);
            }
        }
        if tampon.len() > m::ORDRE_MAX_OCTETS {
            let _ = envoi.send(m::message_refus(None, "ordre refusé"));
            break;
        }
    }
    REESSAI
}

/// Demarre le canal (une seule fois par logiciel) : appele par relais::ouvrir, une fois le cockpit prouve. Le canal vit autant que le
/// logiciel ; une seance ne survit jamais a la perte du canal.
pub fn demarrer(canal: Canal) {
    if DEMARRE.swap(true, Ordering::SeqCst) {
        return;
    }
    let (envoi, reception) = mpsc::channel::<String>();
    let c2 = canal.clone();
    std::thread::spawn(move || facteur(c2, reception));
    std::thread::spawn(move || loop {
        let attente = une_connexion(&canal, &envoi);
        fermer_seance();
        std::thread::sleep(attente);
    });
}

/// Le canal de production : la preuve de cockpit.rs, le nonce de jeton.rs, la vraie recherche et le vrai chantier.
pub fn canal_de_production(adresse: SocketAddr, port: u16, jeton: String, preuve: fn(&str, u16, &str) -> String, nonce: fn() -> Result<String, String>) -> Canal {
    Canal { adresse, port, jeton, preuve, nonce, claude: trouver, chantier }
}

/// LES ESSAIS, sous Windows seulement, et seulement avec leurs variables (posees par la preuve CI de windows/tests/). Jamais le claude de
/// quelqu'un : un faux claude (compile par cette preuve), ou un claude.exe telecharge sur la machine d'essai, jamais lance ici.
#[cfg(test)]
mod tests {
    use super::*;

    fn essai(n: &str) -> Option<String> {
        std::env::var(format!("FITRA_ESSAI_FACONNER_{n}")).ok().filter(|v| !v.is_empty())
    }

    /// Un faux claude, SANS verification de signature (seulement ici, dans les essais).
    fn faux_claude(chemin: &str) -> Claude {
        Claude { chemin: chemin.to_string(), _tenu: File::open(chemin).expect("le faux claude") }
    }

    #[test]
    fn les_claude_exe_installes_sont_signes_anthropic_et_les_temoins_refuses() {
        let Some(liste) = essai("CLAUDES") else { return };
        for c in liste.split(';').filter(|c| !c.is_empty()) {
            assert!(verifier(c).is_ok(), "{c} : un vrai claude.exe n'est pas reconnu signe « Anthropic, PBC »");
        }
        let temoins = essai("TEMOINS").expect("FITRA_ESSAI_FACONNER_TEMOINS");
        for t in temoins.split(';').filter(|c| !c.is_empty()) {
            assert!(matches!(verifier(t), Err(true)), "{t} : un temoin (copie alteree, autre signataire, non signe) est accepte");
        }
        assert!(matches!(verifier(r"C:\nexiste\pas\claude.exe"), Err(false)));
    }

    #[test]
    fn trouver_saute_un_claude_signe_par_un_autre_et_prend_le_suivant() {
        // un profil PIEGE pose par la preuve CI elle-meme : %USERPROFILE%\.local\bin\claude.exe, en tete de la liste, est un exe signe par un
        // AUTRE (le PING de Windows, signe Microsoft) ; une copie d'un vrai claude.exe (« Anthropic, PBC ») est plus loin, seul dossier du PATH ;
        // WinGet et npm pointent dans le piege (vides) : aucun claude installe ne repond a sa place. La trace PIEGE-JOUE n'est ecrite qu'apres.
        let (Some(attendu), Some(piege)) = (essai("TROUVER"), essai("PROFIL_PIEGE")) else { return };
        let leurre = format!(r"{piege}\.local\bin\claude.exe");
        assert!(matches!(verifier(&leurre), Err(true)), "{leurre} : le piege n'est pas pose ou n'est pas refuse");
        let noms = ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH"];
        let avant: Vec<Option<String>> = noms.iter().map(|n| std::env::var(n).ok()).collect();
        std::env::set_var("USERPROFILE", &piege);
        std::env::set_var("LOCALAPPDATA", format!(r"{piege}\local"));
        std::env::set_var("APPDATA", format!(r"{piege}\roaming"));
        std::env::set_var("PATH", format!(r"{piege}\vrai"));
        let r = trouver().map(|c| c.chemin);
        for (n, v) in noms.iter().zip(avant) {
            match v {
                Some(v) => std::env::set_var(n, v),
                None => std::env::remove_var(n),
            }
        }
        assert_eq!(r.ok().as_deref(), Some(attendu.as_str()));
        println!("PIEGE-JOUE : {leurre} refuse, {attendu} trouve");
    }

    #[test]
    fn le_chantier_de_production_est_sous_wsl_dollar_et_existe() {
        // le chantier de la page, tel que le cockpit le donne (un chemin de la distribution), pose par la preuve CI
        let Some(linux) = essai("CHANTIER_WSL") else { return };
        let c = chantier(&linux).expect("le chantier de la distribution Fitra");
        assert!(c.starts_with(r"\\wsl$\Fitra\home\") && c.ends_with(r"\chantier"), "{c}");
        // la maison est celle du chantier de la distribution (jamais ecrite ici) : son dossier du jeton est refuse
        let maison = &linux[..linux.find("/AIOS/").expect("un chantier sous la maison")];
        assert!(chantier(&format!("{maison}/.config/fitra-jeton")).is_err(), "jamais le dossier du jeton");
    }

    /// Pour la preuve des bornes (le vrai claude.exe devant un faux serveur) : la ligne de PRODUCTION, et les fichiers du logiciel, ecrits par
    /// le code du logiciel lui-meme (le script de preuve ne recopie rien).
    #[test]
    fn ecrire_la_ligne_de_production_pour_la_preuve_des_bornes() {
        let Some(sortie) = essai("LIGNE") else { return };
        let dossier_fitra = super::super::logique::dossier_fitra(variable("LOCALAPPDATA").as_deref(), variable("USERPROFILE").as_deref());
        let (dossier, f_mcp, f_consigne) = m::fichiers_faconner(&dossier_fitra);
        std::fs::create_dir_all(&dossier).unwrap();
        ecrire_atomique(&f_mcp, m::mcp_json(variable("SystemRoot").as_deref()).as_bytes()).unwrap();
        ecrire_atomique(&f_consigne, "Tu es un essai de Fitra : fais ce que le serveur te dit.".as_bytes()).unwrap();
        let vars: Vec<(String, String)> = std::env::vars_os().filter_map(|(n, v)| Some((n.into_string().ok()?, v.into_string().ok()?))).collect();
        let mut t = String::new();
        for a in m::arguments_claude(&f_mcp, &f_consigne, None) {
            t.push_str(&format!("arg={a}\n"));
        }
        for (n, v) in m::environnement_claude(&vars) {
            t.push_str(&format!("env={n}={v}\n"));
        }
        if let Some(Ok(c)) = essai("CHANTIER_WSL").map(|l| chantier(&l)) {
            t.push_str(&format!("cwd={c}\n"));
        }
        std::fs::write(sortie, t).unwrap();
    }

    #[test]
    fn le_fichier_verifie_est_tenu_sans_partage_d_ecriture() {
        let Some(liste) = essai("CLAUDES") else { return };
        let c = liste.split(';').next().unwrap().to_string();
        let tenu = verifier(&c).expect("signe");
        assert!(OpenOptions::new().write(true).open(&c).is_err(), "le fichier verifie peut etre reecrit pendant qu'il est tenu");
        drop(tenu);
    }

    // ---- le canal de bout en bout : un FAUX COCKPIT dans ce processus (une preuve d'essai, les ordres en NDJSON), le faux claude ----

    fn nonce_essai() -> Result<String, String> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(format!("{:064x}", N.fetch_add(1, Ordering::SeqCst)))
    }
    fn preuve_essai(jeton: &str, port: u16, nonce: &str) -> String {
        format!("essai-{}-{port}-{nonce}", &jeton[..8])
    }
    fn claude_essai() -> Result<Claude, m::EtatClaude> {
        Ok(faux_claude(&essai("FAUX_CLAUDE").ok_or(m::EtatClaude::Absent)?))
    }
    fn chantier_essai(_linux: &str) -> Result<String, &'static str> {
        essai("CHANTIER").ok_or("FITRA_ESSAI_FACONNER_CHANTIER")
    }
    const JETON: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    /// Le chantier que le faux cockpit donne dans « ouvrir » : une maison d'essai NEUTRE (`/home/` et un nom, jamais celui d'une machine) ;
    /// chantier_essai ne le suit pas (il rend le dossier local de l'essai), ordre_du_cockpit en valide la forme.
    const CHANTIER_COCKPIT: &str = concat!("/home/", "essai", "/AIOS/jarvis/page/chantier");

    /// Lit une requete HTTP entiere (tete et corps par Content-Length).
    fn requete(flux: &mut TcpStream) -> String {
        let mut lu = vec![];
        let mut b = [0u8; 4096];
        loop {
            if let Some(f) = lu.windows(4).position(|w| w == b"\r\n\r\n") {
                let tete = String::from_utf8_lossy(&lu[..f]).to_string();
                let n: usize = tete.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                while lu.len() < f + 4 + n {
                    let k = flux.read(&mut b).unwrap();
                    assert!(k > 0);
                    lu.extend_from_slice(&b[..k]);
                }
                return String::from_utf8_lossy(&lu).to_string();
            }
            let k = flux.read(&mut b).unwrap();
            if k == 0 {
                return String::from_utf8_lossy(&lu).to_string();
            }
            lu.extend_from_slice(&b[..k]);
        }
    }
    /// La preuve (GET /theme.css, nonce), puis la requete suivante sur la meme connexion.
    fn prouver_puis_lire(flux: &mut TcpStream, port: u16) -> String {
        let p = requete(flux);
        let nonce = p.lines().find_map(|l| l.strip_prefix("X-Fitra-Nonce: ")).expect("un nonce").to_string();
        flux.write_all(format!("HTTP/1.1 200 OK\r\nX-Fitra-Preuve: {}\r\nContent-Length: 0\r\n\r\n", preuve_essai(JETON, port, &nonce)).as_bytes()).unwrap();
        requete(flux)
    }

    fn messages(rx: &mpsc::Receiver<String>, jusqu_a: &str, delai: Duration) -> Vec<String> {
        let fin = Instant::now() + delai;
        let mut o = vec![];
        while Instant::now() < fin {
            if let Ok(x) = rx.recv_timeout(Duration::from_millis(100)) {
                let fini = x.contains(jusqu_a);
                o.push(x);
                if fini {
                    break;
                }
            }
        }
        o
    }

    fn vivant(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut c = 0u32;
            let ok = GetExitCodeProcess(h, &mut c) != 0 && c == 259;
            CloseHandle(h);
            ok
        }
    }

    #[test]
    fn le_canal_ouvre_ecrit_interrompt_et_ferme_avec_un_faux_claude_puis_l_arret_tue_l_arbre() {
        let (Some(faux), Some(chantier)) = (essai("FAUX_CLAUDE"), essai("CHANTIER")) else { return };
        let trace = std::path::Path::new(&faux).with_file_name("faux-claude-trace.txt");
        let ecoute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = ecoute.local_addr().unwrap().port();
        let canal = Canal { adresse: ecoute.local_addr().unwrap(), port, jeton: JETON.into(), preuve: preuve_essai, nonce: nonce_essai, claude: claude_essai, chantier: chantier_essai };
        std::env::set_var("ANTHROPIC_API_KEY", "canari-ne-passe-pas");
        std::env::set_var("WSLENV", "ANTHROPIC_API_KEY");
        for tetu in [false, true] {
            let _ = std::fs::remove_file(std::path::Path::new(&chantier).join("tetu"));
            if tetu {
                std::fs::write(std::path::Path::new(&chantier).join("tetu"), b"").unwrap();
            }
            let _ = std::fs::remove_file(&trace);
            let (envoi, rx) = mpsc::channel::<String>();
            let c2 = canal.clone();
            let fil = std::thread::spawn(move || une_connexion(&c2, &envoi));
            let (mut flux, _) = ecoute.accept().unwrap();
            let get = prouver_puis_lire(&mut flux, port);
            assert!(get.starts_with("GET /api/faconner/lanceur HTTP/1.1\r\n") && get.contains(&format!("X-Jeton: {JETON}\r\n")) && get.contains("X-Fitra-Lanceur: 1\r\n"), "{get}");
            flux.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n").unwrap();
            let bonjour = messages(&rx, "bonjour", Duration::from_secs(5));
            assert!(bonjour.iter().any(|x| x.contains("\"claude\":\"trouve\"")), "{bonjour:?}");
            // un ordre inconnu : refuse, rien de lance
            flux.write_all(b"{\"t\":\"lancer\",\"programme\":\"cmd.exe\"}\n").unwrap();
            assert!(messages(&rx, "refus", Duration::from_secs(5)).iter().any(|x| x.contains("refus")));
            let s = if tetu { "s-essai-0002" } else { "s-essai-0001" };
            flux.write_all(format!("{{\"t\":\"ouvrir\",\"seance\":\"{s}\",\"session\":null,\"consigne\":\"Consigne « essai »\",\"chantier\":\"{CHANTIER_COCKPIT}\"}}\n").as_bytes()).unwrap();
            assert!(messages(&rx, "ouvert", Duration::from_secs(20)).iter().any(|x| x.contains("\"t\":\"ouvert\"")), "pas ouvert");
            // une deuxieme seance pendant la premiere : refusee
            flux.write_all(format!("{{\"t\":\"ouvrir\",\"seance\":\"s-essai-9999\",\"session\":null,\"consigne\":\"c\",\"chantier\":\"{CHANTIER_COCKPIT}\"}}\n").as_bytes()).unwrap();
            assert!(messages(&rx, "refus", Duration::from_secs(5)).iter().any(|x| x.contains(m::MESSAGE_DEJA)));
            flux.write_all(format!("{{\"t\":\"ecrire\",\"seance\":\"{s}\",\"ligne\":{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"bonjour é\"}}}}}}\n").as_bytes()).unwrap();
            let tout = messages(&rx, "result", Duration::from_secs(10));
            let recu = tout.iter().filter_map(|x| exe::json(x.trim_end())).any(|v| format!("{v:?}").contains("bonjour é"));
            assert!(recu, "le message de la personne n'est pas revenu dans la sortie : {tout:?}");
            flux.write_all(format!("{{\"t\":\"ecrire\",\"seance\":\"{s}\",\"ligne\":{{\"type\":\"control_request\",\"request_id\":\"arret-1\",\"request\":{{\"subtype\":\"interrupt\"}}}}}}\n").as_bytes()).unwrap();
            let debut = Instant::now();
            flux.write_all(format!("{{\"t\":\"fermer\",\"seance\":\"{s}\"}}\n").as_bytes()).unwrap();
            let fin = messages(&rx, "ferme", Duration::from_millis(m::ARRET_MS + 10_000));
            assert!(fin.iter().any(|x| x.contains("\"t\":\"ferme\"")), "pas de fin : {fin:?}");
            let duree = debut.elapsed();
            let t = std::fs::read_to_string(&trace).expect("la trace du faux claude");
            // les arguments figes, l'environnement blanc, le dossier
            let (_, f_mcp, f_consigne) = m::fichiers_faconner(&super::super::logique::dossier_fitra(variable("LOCALAPPDATA").as_deref(), variable("USERPROFILE").as_deref()));
            let args: Vec<String> = t.lines().filter_map(|l| l.strip_prefix("arg=")).map(|x| x.to_string()).collect();
            assert_eq!(args, m::arguments_claude(&f_mcp, &f_consigne, None));
            assert_eq!(std::fs::read_to_string(&f_consigne).unwrap(), "Consigne « essai »");
            assert!(t.lines().any(|l| l == format!("cwd={chantier}")), "{t}");
            assert!(!t.contains("canari-ne-passe-pas") && !t.contains("env=WSLENV=") && !t.to_ascii_uppercase().contains("ENV=ANTHROPIC_"), "une variable hors de la liste blanche est passee : {t}");
            assert!(t.contains("env=CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1"));
            if tetu {
                // le faux claude ignore la fin de stdin et a lance un petit-enfant : l'objet Job les tue tous deux, apres le delai
                let petit: u32 = t.lines().find_map(|l| l.strip_prefix("petit=")).expect("le petit-enfant").parse().unwrap();
                assert!(duree >= Duration::from_millis(m::ARRET_MS - 500), "l'objet Job est venu avant le delai : {duree:?}");
                std::thread::sleep(Duration::from_millis(500));
                assert!(!vivant(petit), "le petit-enfant du faux claude a survecu a l'arret");
            } else {
                assert!(duree < Duration::from_millis(m::ARRET_MS), "stdin ferme aurait du suffire : {duree:?}");
                assert!(fin.iter().any(|x| x.contains("\"code\":0")), "{fin:?}");
            }
            drop(flux);
            let _ = fil.join();
            assert_eq!(etat_seance(), m::Seance::Libre, "la seance n'est pas rendue");
        }
        let _ = std::fs::remove_file(std::path::Path::new(&chantier).join("tetu"));
    }

}
