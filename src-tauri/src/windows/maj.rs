//! La mise a jour automatique sous Windows : les appels au systeme (Authenticode, curl.exe, le cockpit de WSL, la garde, la sauvegarde).
//!
//! La logique est dans `maj_logique.rs` (testee sur le Mac par `rustc --test`) ; ce qui est COMMUN au Mac (quand chercher, le reglage,
//! l'annonce une fois par periode, la verification minisign) est dans `maj_auto.rs`, `maj.rs` et `lib.rs`. Chaque entree est appelee
//! par une jumelle `#[cfg(windows)]` en fin de lib.rs, par `installateur::cli` ou par `installateur::fenetre` : le code du Mac ne bouge
//! pas d'une ligne.
//!
//! RIEN ici n'a tourne sur le Mac qui l'a ecrit : sa compilation et son execution se prouvent sous Windows (CI), ou pas du tout. Les
//! declarations de wintrust.dll et crypt32.dll ci-dessous sont a nous (la ligne windows-sys de Cargo.toml ne bouge pas) : elles sont
//! controlees contre les vraies declarations de windows-sys 0.61.2 (windows/tests/controle-ffi-maj.sh).

use super::exe;
use super::maj_logique::{self as logique, Attendu, AuDemarrage, Lue, Pas, Signaux, Verdict};
use crate::maj::{self, ErreurMaj, Gardes};
use crate::{essai, maj_auto, Appli, VERSION};
use std::ffi::c_void;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::{WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};

// ---------- 1. Authenticode : WinVerifyTrust et le certificat signataire ----------

#[repr(C)]
pub(crate) struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}
/// WINTRUST_ACTION_GENERIC_VERIFY_V2 {00AAC56B-CD44-11d0-8CC2-00C04FC295EE}
const ACTION_VERIFY_V2: Guid = Guid { data1: 0x00aa_c56b, data2: 0xcd44, data3: 0x11d0, data4: [0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee] };

#[repr(C)]
pub(crate) struct WintrustFileInfo {
    pub cb_struct: u32,
    pub pcwsz_file_path: *const u16,
    pub h_file: *mut c_void,
    pub pg_known_subject: *mut Guid,
}
#[repr(C)]
pub(crate) struct WintrustData {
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
pub(crate) struct Filetime {
    pub lo: u32,
    pub hi: u32,
}
#[repr(C)]
pub(crate) struct CryptProviderSgnr {
    pub cb_struct: u32,
    pub sft_verify_as_of: Filetime,
    pub cs_cert_chain: u32,
    pub pas_cert_chain: *mut CryptProviderCert,
    pub dw_signer_type: u32,
    pub ps_signer: *mut c_void,
    pub dw_error: u32,
    pub cs_counter_signers: u32,
    pub pas_counter_signers: *mut CryptProviderSgnr,
    pub p_chain_context: *mut c_void,
}
#[repr(C)]
pub(crate) struct CryptProviderCert {
    pub cb_struct: u32,
    pub p_cert: *const c_void,
    pub f_commercial: i32,
    pub f_trusted_root: i32,
    pub f_self_signed: i32,
    pub f_test_cert: i32,
    pub dw_revoked_reason: u32,
    pub dw_confidence: u32,
    pub dw_error: u32,
    pub p_trust_list_context: *mut c_void,
    pub f_trust_list_signer_cert: i32,
    pub p_ctl_context: *mut c_void,
    pub dw_ctl_error: u32,
    pub f_is_cyclic: i32,
    pub p_chain_element: *mut c_void,
}

const WTD_UI_NONE: u32 = 2;
const WTD_REVOKE_NONE: u32 = 0;
const WTD_REVOKE_WHOLECHAIN: u32 = 1;
const WTD_CHOICE_FILE: u32 = 1;
const WTD_STATEACTION_VERIFY: u32 = 1;
const WTD_STATEACTION_CLOSE: u32 = 2;
const WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x80;
const WTD_DISABLE_MD2_MD4: u32 = 0x2000;
const CERT_NAME_ATTR_TYPE: u32 = 3;
const CERT_NAME_ISSUER_FLAG: u32 = 1;
const CERT_SHA1_HASH_PROP_ID: u32 = 3;
const OID_COMMON_NAME: &[u8] = b"2.5.4.3\0";

#[link(name = "wintrust", kind = "raw-dylib")]
extern "system" {
    fn WinVerifyTrust(hwnd: *mut c_void, pgactionid: *mut Guid, pwvtdata: *mut c_void) -> i32;
    fn WTHelperProvDataFromStateData(hstatedata: *mut c_void) -> *mut c_void;
    fn WTHelperGetProvSignerFromChain(pprovdata: *mut c_void, idxsigner: u32, fcountersigner: i32, idxcountersigner: u32) -> *mut CryptProviderSgnr;
    fn WTHelperGetProvCertFromChain(psgnr: *mut CryptProviderSgnr, idxcert: u32) -> *mut CryptProviderCert;
}
#[link(name = "crypt32", kind = "raw-dylib")]
extern "system" {
    fn CertGetNameStringW(pcertcontext: *const c_void, dwtype: u32, dwflags: u32, pvtypepara: *const c_void, psznamestring: *mut u16, cchnamestring: u32) -> u32;
    fn CertGetCertificateContextProperty(pcertcontext: *const c_void, dwpropid: u32, pvdata: *mut c_void, pcbdata: *mut u32) -> i32;
}

fn large(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Un CN du certificat (sujet, ou emetteur avec CERT_NAME_ISSUER_FLAG), lu par CertGetNameStringW.
unsafe fn cn(cert: *const c_void, drapeaux: u32) -> Option<String> {
    let mut tampon = vec![0u16; 1024];
    let n = unsafe { CertGetNameStringW(cert, CERT_NAME_ATTR_TYPE, drapeaux, OID_COMMON_NAME.as_ptr() as *const c_void, tampon.as_mut_ptr(), tampon.len() as u32) };
    // n compte le zero final ; 1 = aucun nom
    if n <= 1 || n as usize > tampon.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&tampon[..n as usize - 1]))
}

unsafe fn empreinte(cert: *const c_void) -> Option<String> {
    let mut o = [0u8; 20];
    let mut n = o.len() as u32;
    if unsafe { CertGetCertificateContextProperty(cert, CERT_SHA1_HASH_PROP_ID, o.as_mut_ptr() as *mut c_void, &mut n) } == 0 || n != 20 {
        return None;
    }
    Some(o.iter().map(|b| format!("{b:02X}")).collect())
}

/// Ce que Windows dit de la signature d'un fichier : WinVerifyTrust (sans interface ; revocation de toute la chaine sauf la racine si
/// `revocation`), puis, dans SES structures (jamais le texte d'un outil), le sujet et l'emetteur du signataire et la contre-signature
/// d'horodatage. `fichier` : une poignee deja ouverte sur ce fichier (la meme que celle qui le lancera).
pub fn lire_signature(chemin: &Path, fichier: Option<&std::fs::File>, revocation: bool) -> Lue {
    let nom = large(chemin);
    let mut info = WintrustFileInfo { cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32, pcwsz_file_path: nom.as_ptr(), h_file: fichier.map(|f| f.as_raw_handle() as *mut c_void).unwrap_or(std::ptr::null_mut()), pg_known_subject: std::ptr::null_mut() };
    let mut d = WintrustData {
        cb_struct: std::mem::size_of::<WintrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: if revocation { WTD_REVOKE_WHOLECHAIN } else { WTD_REVOKE_NONE },
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null_mut(),
        dw_prov_flags: WTD_DISABLE_MD2_MD4 | if revocation { WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT } else { 0 },
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };
    let mut action = ACTION_VERIFY_V2;
    let statut = unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut d as *mut WintrustData as *mut c_void) };
    let mut lue = Lue { statut, ..Lue::default() };
    if !d.h_wvt_state_data.is_null() {
        unsafe {
            let prov = WTHelperProvDataFromStateData(d.h_wvt_state_data);
            if !prov.is_null() {
                let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
                if !sgnr.is_null() {
                    let c = WTHelperGetProvCertFromChain(sgnr, 0);
                    if !c.is_null() && !(*c).p_cert.is_null() {
                        lue.sujet = cn((*c).p_cert, 0);
                        lue.emetteur = cn((*c).p_cert, CERT_NAME_ISSUER_FLAG);
                        lue.empreinte = empreinte((*c).p_cert);
                    }
                    if (*sgnr).cs_counter_signers >= 1 && !(*sgnr).pas_counter_signers.is_null() {
                        lue.horodatage = Some((*(*sgnr).pas_counter_signers).dw_error);
                    }
                }
            }
        }
        d.dw_state_action = WTD_STATEACTION_CLOSE;
        unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut d as *mut WintrustData as *mut c_void) };
    }
    lue
}

/// Le signataire attendu : en production, celui de l'exe EN COURS (sa propre signature, lue de la meme facon) ; en essai seulement,
/// `FITRA_MAJ_SUJET` et `FITRA_MAJ_EMETTEUR` (un certificat d'essai jetable de la CI).
fn attendu() -> Attendu {
    if let (Some(sujet), Some(emetteur)) = (essai::var("FITRA_MAJ_SUJET"), essai::var("FITRA_MAJ_EMETTEUR")) {
        return Attendu::Essai { sujet, emetteur };
    }
    let exe = std::env::current_exe().unwrap_or_default();
    Attendu::CommeLAppli(lire_signature(&exe, None, false))
}

/// La revocation est lue en production ; en essai seulement, `FITRA_MAJ_SANS_REVOCATION=1` la saute (un certificat d'essai n'a pas
/// d'adresse de revocation). La CI prouve la lecture de la revocation sur le VRAI setup publie (`--juger-signature`).
fn avec_revocation() -> bool {
    essai::var("FITRA_MAJ_SANS_REVOCATION").as_deref() != Some("1")
}

// ---------- 2. le dossier, le reseau ----------

/// `%LOCALAPPDATA%\life.fitra.logiciel\maj` (a defaut, sous `%USERPROFILE%\AppData\Local`) ; vide si aucun des deux n'est absolu.
pub fn dossier() -> PathBuf {
    let profil = std::env::var("USERPROFILE").ok().map(|u| format!("{}\\AppData\\Local", u.trim_end_matches('\\')));
    logique::dossier_maj(std::env::var("LOCALAPPDATA").ok().as_deref(), crate::demarrage::ETIQUETTE)
        .or_else(|| logique::dossier_maj(profil.as_deref(), crate::demarrage::ETIQUETTE))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn texte(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

fn curl() -> String {
    super::logique::outil_systeme(std::env::var("SystemRoot").ok().as_deref(), "curl.exe")
}

/// Un GET par le curl.exe de Windows (System32) : https seulement (en essai, la boucle locale en http), redirections en https, sortie
/// bornee. Rend le corps (code 200) ou une erreur de reseau.
fn obtenir(url: &str, taille: Option<u64>) -> Result<Vec<u8>, ErreurMaj> {
    let local = essai::ACTIF && url.starts_with("http://127.0.0.1:");
    if !url.starts_with("https://") && !local {
        return Err(ErreurMaj::ReseauRefuse(format!("seul https est permis pour les mises a jour : {url}")));
    }
    let mut a = maj::arguments_curl_https(url);
    if let Some(t) = taille {
        a = logique::arguments_curl_setup(&a, t);
    }
    if local {
        for x in a.iter_mut() {
            if x == "=https" {
                *x = "=http".into();
            }
        }
    }
    let o = Command::new(curl()).args(&a).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| ErreurMaj::Reseau(format!("curl : {e}")))?;
    if !o.status.success() {
        if logique::depasse_la_taille_annoncee(o.status.code(), taille.is_some()) {
            return Err(ErreurMaj::ArtefactModifie);
        }
        return Err(ErreurMaj::Reseau(format!("curl code {} : {}", o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stderr).trim())));
    }
    let n = o.stdout.len();
    if n < 3 {
        return Err(ErreurMaj::Reseau("reponse vide".into()));
    }
    let code = String::from_utf8_lossy(&o.stdout[n - 3..]).to_string();
    if code != "200" {
        return Err(ErreurMaj::Reseau(format!("HTTP {code} sur {url}")));
    }
    Ok(o.stdout[..n - 3].to_vec())
}

/// La base et les cles : en essai, `FITRA_MAJ_URL` (la boucle locale) et le fichier `FITRA_MAJ_CLE` ; sinon la base Windows en https et
/// les deux cles de CETTE construction (`FITRA_MAJ_CLE` lu a la compilation, comme sur le Mac).
fn base_et_cles() -> Result<(String, String), ErreurMaj> {
    if let (Some(base), Some(f)) = (essai::var("FITRA_MAJ_URL"), essai::var("FITRA_MAJ_CLE")) {
        let cle = std::fs::read_to_string(&f).map_err(|e| ErreurMaj::ManifesteIllisible(e.to_string()))?;
        return Ok((base, cle));
    }
    maj::base_valide(logique::BASE).map_err(ErreurMaj::ReseauRefuse)?;
    let cle = maj::cle_de_construction().ok_or_else(|| ErreurMaj::ManifesteIllisible("aucune cle publique de mise a jour dans cette version".into()))?;
    Ok((logique::BASE.to_string(), cle.to_string()))
}

/// Le manifeste et sa signature, verifies (l'une des deux cles), et la version strictement plus recente : AVANT tout telechargement du
/// setup. Un ecart court entre les deux fichiers (poses en dernier sur le serveur) : jusqu'a 4 tentatives a 5 s, jamais une acceptation.
fn manifeste(base: &str, cle: &str) -> Result<(Vec<u8>, String, maj::Trouvee), ErreurMaj> {
    let base = base.trim_end_matches('/');
    let sans_setup = Gardes { somme: false, signature_artefact: false, ..Gardes::default() };
    let mut tentative = 1;
    loop {
        let r = obtenir(&format!("{base}/latest.json"), None).and_then(|man| {
            let sig = String::from_utf8(obtenir(&format!("{base}/latest.json.sig"), None)?).map_err(|_| ErreurMaj::ManifesteNonSigne)?;
            let t = maj::verifier(cle, VERSION, &man, &sig, &[], sans_setup)?;
            Ok((man, sig, t))
        });
        match r {
            Err(e) if maj::ecart_possible(&e) && tentative < 4 => {
                tentative += 1;
                std::thread::sleep(Duration::from_secs(if essai::ACTIF { 1 } else { 5 }));
            }
            autre => return autre,
        }
    }
}

// ---------- 3. chercher et preparer ----------

/// La version prete : sa version, la somme et la taille du setup verifie (pose sous `setup-pret.exe`).
static PRETE: Mutex<Option<(String, String, u64)>> = Mutex::new(None);

fn somme_du_fichier(f: &mut std::fs::File) -> std::io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    use std::io::Seek;
    f.seek(std::io::SeekFrom::Start(0))?;
    let mut h = Sha256::new();
    let mut tampon = vec![0u8; 1 << 16];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut tampon)?;
        if k == 0 {
            break;
        }
        h.update(&tampon[..k]);
        n += k as u64;
    }
    Ok((h.finalize().iter().map(|b| format!("{b:02x}")).collect(), n))
}

/// Le setup ouvert en lecture SANS partage d'ecriture ni de suppression : tant que cette poignee vit, personne ne le remplace (la
/// verification, puis le lancement, portent sur les memes octets).
fn ouvrir_tenu(chemin: &Path) -> std::io::Result<std::fs::File> {
    const FILE_SHARE_READ: u32 = 1;
    std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(chemin)
}

/// Pourquoi un setup ne passe pas : le reseau (la revocation n'a pas pu etre lue : on reessaie plus tard) ou un refus.
enum Echec {
    Reseau(String),
    Refus(String),
}
impl std::fmt::Display for Echec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Echec::Reseau(m) | Echec::Refus(m) => f.write_str(m),
        }
    }
}

/// Le setup verifie a nouveau sur le disque : somme, taille, signature, signataire. Rend la poignee tenue.
fn reverifier(chemin: &Path, sha: &str, taille: u64) -> Result<std::fs::File, Echec> {
    let mut f = ouvrir_tenu(chemin).map_err(|e| Echec::Refus(format!("le setup pret est illisible : {e}")))?;
    let (s, n) = somme_du_fichier(&mut f).map_err(|e| Echec::Refus(format!("le setup pret est illisible : {e}")))?;
    if s != sha || n != taille {
        return Err(Echec::Refus("le setup pret a change".into()));
    }
    match logique::juger_signature(&lire_signature(chemin, Some(&f), avec_revocation()), &attendu()) {
        Verdict::Accepte => Ok(f),
        Verdict::Reseau(m) => Err(Echec::Reseau(m)),
        Verdict::Refuse(m) => Err(Echec::Refus(m)),
    }
}

/// La jumelle Windows de `preparer_maj` (lib.rs) : chercher, verifier, telecharger le setup seulement s'il est plus recent, le verifier
/// (taille, sha256, minisign, Authenticode, signataire). Rien n'est pose ici.
pub fn preparer(appli: &Appli, automatique: bool) -> (maj_auto::Resultat, String) {
    use maj_auto::Resultat;
    let d = dossier();
    if d.as_os_str().is_empty() {
        return (Resultat::Refusee, "refusee".into());
    }
    let reglages = maj_auto::lire(&d);
    let (base, cle) = match base_et_cles() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("FITRA maj : {e}");
            return (Resultat::Refusee, "refusee".into());
        }
    };
    let (man, sig, t) = match manifeste(&base, &cle) {
        Ok(x) => x,
        Err(ErreurMaj::VersionNonPlusRecente { .. }) => return (Resultat::AJour, "a_jour".into()),
        Err(ErreurMaj::Reseau(e)) => {
            eprintln!("FITRA maj : reseau : {e}");
            return (Resultat::Reseau, "reseau".into());
        }
        Err(e) => {
            eprintln!("FITRA maj : refusee : {e}");
            return (Resultat::Refusee, "refusee".into());
        }
    };
    if !maj_auto::a_proposer(&t.version, &reglages, automatique) {
        return (Resultat::AJour, "a_jour".into());
    }
    appli.maj.lock().unwrap().version = t.version.clone();
    let exe = std::env::current_exe().map(|e| texte(&e)).unwrap_or_default();
    if let Err(e) = logique::dossier_appli(&exe, &texte(&crate::support_par_defaut()), &texte(&d)) {
        eprintln!("FITRA maj : {} ne peut pas etre posee ici : {e}", t.version);
        appli.maj.lock().unwrap().telecharger = true;
        return (Resultat::Trouvee, "emplacement".into());
    }
    let extras: serde_json::Value = serde_json::from_slice(&man).unwrap_or_default();
    let annonce = logique::url_du_setup(base.trim_end_matches('/'), &t.version, &t.url).and_then(|u| logique::taille_annoncee(extras.get("taille").and_then(|x| x.as_u64())).map(|n| (u, n)));
    let (url, taille) = match annonce {
        Ok(x) => x,
        Err(e) => {
            eprintln!("FITRA maj : refusee : {e}");
            return (Resultat::Refusee, "refusee".into());
        }
    };
    let setup = match obtenir(&url, Some(taille)) {
        Ok(o) => o,
        Err(ErreurMaj::Reseau(e)) => {
            eprintln!("FITRA maj : reseau : {e}");
            return (Resultat::Reseau, "reseau".into());
        }
        Err(e) => {
            eprintln!("FITRA maj : refusee : {e}");
            return (Resultat::Refusee, "refusee".into());
        }
    };
    if let Err(e) = logique::taille_exacte(taille, setup.len() as u64).map_err(|e| e.to_string()).and_then(|_| maj::verifier(&cle, VERSION, &man, &sig, &setup, Gardes::default()).map(|_| ()).map_err(|e| e.to_string())) {
        eprintln!("FITRA maj : refusee : {e}");
        return (Resultat::Refusee, "refusee".into());
    }
    let chemin = PathBuf::from(logique::fichier_setup(&texte(&d)));
    let ecrit = std::fs::create_dir_all(&d).and_then(|_| {
        let tmp = chemin.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, &setup)?;
        std::fs::rename(&tmp, &chemin)
    });
    if let Err(e) = ecrit {
        eprintln!("FITRA maj : {} : {e}", chemin.display());
        return (Resultat::Refusee, "refusee".into());
    }
    let sha = maj::somme_hex(&setup);
    match reverifier(&chemin, &sha, taille) {
        Ok(_) => {
            *PRETE.lock().unwrap_or_else(|e| e.into_inner()) = Some((t.version.clone(), sha, taille));
            let mut m = appli.maj.lock().unwrap();
            m.prete = Some(t.version.clone());
            m.telecharger = false;
            (Resultat::Trouvee, "prete".into())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&chemin);
            eprintln!("FITRA maj : {} refusee a la verification de la signature : {e}", t.version);
            match e {
                Echec::Reseau(_) => (Resultat::Reseau, "reseau".into()),
                Echec::Refus(_) => (Resultat::Refusee, "refusee".into()),
            }
        }
    }
}

// ---------- 4. le calme ----------

fn cockpit_installe_et_etat(support: &Path) -> (Option<u16>, bool) {
    let dossier = texte(support);
    let octets = std::fs::read(exe::fichier_etat(&dossier)).unwrap_or_default();
    let ancien = std::fs::metadata(exe::fichier_etat(&dossier)).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|e| e > Duration::from_secs(3600)).unwrap_or(true);
    match exe::lire_etat(&octets) {
        exe::Lecture::Lue(p) => {
            let script = !p.termine && p.sortie.is_none() && !p.etapes.is_empty() && !ancien;
            (exe::port_si_installe(&p), script)
        }
        exe::Lecture::EnAttente => (None, false),
    }
}

/// `GET /api/jarvis/etat` → `en_cours`, sur une connexion PROUVEE au cockpit de WSL (la preuve du jeton pour un nonce neuf, puis le
/// jeton en en-tete) : un cockpit a jeton ne repond pas sans lui, et un squatteur ne recoit jamais le jeton.
fn reponse_du_cockpit(port: u16) -> Option<bool> {
    super::jeton::charger().ok()?;
    let jeton = super::jeton::jeton_charge().ok()?;
    let adresse = super::jeton::adresse_amont(port).ok()?;
    let n = super::jeton::nonce().ok()?;
    let attendue = crate::cockpit::preuve_attendue(&jeton, port, &n);
    let delai = Duration::from_millis(exe::DELAI_PREUVE_MS);
    let (mut flux, lu) = exe::connexion_prouvee(adresse, port, &n, &attendue, delai).ok()?;
    flux.write_all(&exe::requete_amont("GET", "/api/jarvis/etat", &[], &[], port, &jeton).ok()?).ok()?;
    let mut r = exe::Reponse::lire(flux, lu, false, delai).ok()?;
    if r.tete.statut != 200 {
        return None;
    }
    let mut corps = Vec::new();
    while let Ok(Some(o)) = r.suivants() {
        corps.extend_from_slice(&o);
        if corps.len() > 1 << 20 {
            return None;
        }
    }
    serde_json::from_slice::<serde_json::Value>(&corps).ok()?.get("en_cours")?.as_bool()
}

/// `travail-en-cours.js` dans la distribution (maj_logique::COMMANDE_TRAVAIL, un texte fixe), 10 s au plus, arrete par sa poignee.
fn travail_dans_wsl() -> Option<i32> {
    let wsl = super::logique::outil_systeme(std::env::var("SystemRoot").ok().as_deref(), "wsl.exe");
    let mut c = Command::new(wsl);
    c.args(["-d", exe::DISTRO, "-u", exe::UTILISATEUR_WSL, "--cd", "~", "--exec", "/bin/bash", "-c", logique::COMMANDE_TRAVAIL]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    let mut e = c.spawn().ok()?;
    let debut = Instant::now();
    loop {
        match e.try_wait() {
            Ok(Some(s)) => return Some(s.code().unwrap_or(1)),
            Ok(None) if debut.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = e.kill();
                let _ = e.wait();
                return Some(1);
            }
        }
    }
}

pub fn signaux(appli: &Appli) -> Signaux {
    let (port, script) = cockpit_installe_et_etat(&appli.support);
    let installation_appli = appli.installation_en_cours.load(Ordering::SeqCst) || appli.travaux.load(Ordering::SeqCst) > 0 || super::installateur::arret_refuse().is_some();
    let mut s = Signaux { installation_appli, script_en_cours: script, cockpit_installe: port.is_some(), ..Signaux::default() };
    if let Some(p) = port {
        s.reponse_en_cours = reponse_du_cockpit(p);
        if s.reponse_en_cours == Some(false) {
            s.travail = travail_dans_wsl();
        }
    }
    s
}

// ---------- 5. la pose (« Maintenant ») ----------

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct Marque {
    version_neuve: String,
    version_ancienne: String,
    sha256: String,
    taille: u64,
    dossier_appli: String,
    etat: String,
    #[serde(default)]
    raison: Option<String>,
}

fn lire_marque(d: &Path) -> Option<Marque> {
    serde_json::from_slice(&std::fs::read(logique::fichier_marque(&texte(d))).ok()?).ok()
}
fn ecrire_marque(d: &Path, m: &Marque) -> std::io::Result<()> {
    crate::installation::ecrire_atomique(Path::new(&logique::fichier_marque(&texte(d))), &serde_json::to_string_pretty(m).unwrap_or_default())
}
fn marquer(d: &Path, etat: &str, raison: Option<String>) {
    if let Some(mut m) = lire_marque(d) {
        m.etat = etat.to_string();
        m.raison = raison;
        let _ = ecrire_marque(d, &m);
    }
}

/// Lance un programme detache (sans console, son groupe a lui) ; hors de l'objet Job de l'appli si Windows le permet.
fn lancer_detache(programme: &Path, arguments: &[String]) -> std::io::Result<std::process::Child> {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let essayer = |drapeaux: u32| Command::new(programme).args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(drapeaux).spawn();
    essayer(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| essayer(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP))
}

/// La jumelle Windows de `installer_maj` (lib.rs) : « Maintenant ». Revérifier, attendre le calme (10 min au plus), poser la marque,
/// copier l'exe en cours en `garde.exe`, la lancer (`--garde-maj <pid>`), quitter.
pub fn installer(app: &AppHandle, appli: &Arc<Appli>) -> Result<serde_json::Value, String> {
    let (version, sha, taille) = PRETE.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("aucune mise a jour prete")?;
    {
        let mut m = appli.maj.lock().unwrap();
        if m.pose_en_cours {
            return Err("une pose est deja en cours".into());
        }
        m.pose_en_cours = true;
    }
    let r = installer_seul(app, appli, &version, &sha, taille);
    appli.maj.lock().unwrap().pose_en_cours = false;
    r
}

fn installer_seul(app: &AppHandle, appli: &Arc<Appli>, version: &str, sha: &str, taille: u64) -> Result<serde_json::Value, String> {
    let d = dossier();
    let setup = PathBuf::from(logique::fichier_setup(&texte(&d)));
    let tenu = match reverifier(&setup, sha, taille) {
        Ok(f) => f,
        Err(e) => {
            appli.maj.lock().unwrap().prete = None;
            *PRETE.lock().unwrap_or_else(|x| x.into_inner()) = None;
            let _ = std::fs::remove_file(&setup);
            return Err(format!("le setup pret ne passe plus les verifications ({e}) : rien n'est pose, cherche a nouveau"));
        }
    };
    let debut = Instant::now();
    loop {
        match logique::calme(&signaux(appli)) {
            Ok(()) => break,
            Err(o) => {
                if debut.elapsed() >= Duration::from_secs(600) {
                    appli.maj.lock().unwrap().cle = Some("occupee".into());
                    let _ = app.emit("fitra-maj", ());
                    return Ok(serde_json::json!({"pose": false, "occupe": format!("{o:?}")}));
                }
                appli.maj.lock().unwrap().cle = Some("attente".into());
                let _ = app.emit("fitra-maj", ());
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dossier_appli = logique::dossier_appli(&texte(&exe), &texte(&crate::support_par_defaut()), &texte(&d))?;
    let m = Marque { version_neuve: version.to_string(), version_ancienne: VERSION.to_string(), sha256: sha.to_string(), taille, dossier_appli, etat: logique::POSEE.into(), raison: None };
    ecrire_marque(&d, &m).map_err(|e| format!("la marque de pose : {e}"))?;
    let garde = PathBuf::from(logique::fichier_garde(&texte(&d)));
    let lancee = std::fs::copy(&exe, &garde).and_then(|_| lancer_detache(&garde, &logique::arguments_garde(std::process::id())));
    drop(tenu);
    if let Err(e) = lancee {
        let _ = std::fs::remove_file(logique::fichier_marque(&texte(&d)));
        return Err(format!("la garde ne demarre pas : {e}"));
    }
    app.exit(0);
    Ok(serde_json::json!({"pose": true}))
}

// ---------- 6. la garde (`--garde-maj <pid>`, depuis maj\garde.exe, une copie de l'ancienne appli) ----------

fn copier_dossier(de: &Path, vers: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(vers)?;
    for e in std::fs::read_dir(de)? {
        let e = e?;
        let t = e.file_type()?;
        // jamais un lien (ni un point de jonction) : seulement des fichiers et des dossiers a nous
        if t.is_symlink() {
            continue;
        }
        let cible = vers.join(e.file_name());
        if t.is_dir() {
            copier_dossier(&e.path(), &cible)?;
        } else if t.is_file() {
            std::fs::copy(e.path(), &cible)?;
        }
    }
    Ok(())
}

/// Le verrou d'instance tenu par la garde pendant la pose : une Fitra ouverte a la main pendant le setup quitte aussitot (elle ne
/// traite pas la pose en cours comme un retour, et ne tient pas les fichiers que le setup remplace). Rendu avant tout lancement.
static VERROU_GARDE: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn rendre_verrou() {
    *VERROU_GARDE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn relancer(dossier_appli: &str) {
    rendre_verrou();
    let _ = lancer_detache(&Path::new(dossier_appli).join(logique::EXE), &[]);
}

/// Revenir : la sauvegarde recopiee par-dessus le dossier de l'appli (NSIS n'a pas d'echange atomique : c'est une RECOPIE), la marque
/// « revenue », l'ancienne relancee. `setup_lance` : seulement si le setup a tourne (avant, le dossier de l'appli n'a pas change, et une
/// sauvegarde restee d'une autre pose serait une AUTRE version). Une recopie reussie efface la sauvegarde.
fn revenir(d: &Path, m: &Marque, raison: &str, setup_lance: bool) -> i32 {
    let sauvegarde = PathBuf::from(logique::dossier_sauvegarde(&texte(d)));
    let recopie = if setup_lance && sauvegarde.is_dir() { copier_dossier(&sauvegarde, Path::new(&m.dossier_appli)).map_err(|e| e.to_string()) } else { Ok(()) };
    if setup_lance && recopie.is_ok() {
        let _ = std::fs::remove_dir_all(&sauvegarde);
    }
    let raison = match recopie {
        Ok(()) => raison.to_string(),
        Err(e) => format!("{raison} ; recopie de l'ancienne version incomplete ({e}) : elle reste dans {}", sauvegarde.display()),
    };
    eprintln!("FITRA garde : retour a {} : {raison}", m.version_ancienne);
    marquer(d, logique::REVENUE, Some(raison.chars().take(300).collect()));
    relancer(&m.dossier_appli);
    1
}

/// La garde : attend la fin de l'ancienne appli, revérifie le setup (avec SA propre signature comme reference : elle est l'ancienne
/// appli), sauvegarde le dossier de l'appli, lance `setup /S`, lance la nouvelle et attend « demarree » ; sinon, revient.
pub fn garde(args: &[String]) -> i32 {
    let Some(pid) = args.get(2).and_then(|p| p.parse::<u32>().ok()) else {
        eprintln!("usage : --garde-maj <pid>");
        return 2;
    };
    let d = dossier();
    let Some(m) = lire_marque(&d).filter(|m| m.etat == logique::POSEE) else {
        eprintln!("FITRA garde : aucune pose a garder");
        return 1;
    };
    let exe_appli = Path::new(&m.dossier_appli).join(logique::EXE);
    // le dossier de la marque passe les memes gardes qu'a la pose (absolu, l'exe de Fitra, ni sous la distribution ni sous maj\)
    if let Err(e) = logique::dossier_appli(&texte(&exe_appli), &texte(&crate::support_par_defaut()), &texte(&d)) {
        eprintln!("FITRA garde : {e} : rien n'est pose");
        let _ = std::fs::remove_file(logique::fichier_marque(&texte(&d)));
        return 1;
    }
    // 1. l'ancienne appli quitte (sa poignee, et c'est bien notre exe : un numero recycle n'est pas attendu)
    if let Some(p) = super::ouvrir_processus(pid, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION) {
        let notre = super::chemin_executable(&p).map(|c| super::logique::normaliser(&c) == super::logique::normaliser(&texte(&exe_appli))).unwrap_or(false);
        if notre && unsafe { WaitForSingleObject(p.0, (logique::DELAI_FIN_APPLI_S * 1000) as u32) } != WAIT_OBJECT_0 {
            eprintln!("FITRA garde : l'appli n'a pas quitte : rien n'est pose");
            let _ = std::fs::remove_file(logique::fichier_marque(&texte(&d)));
            return 1;
        }
    }
    // le verrou d'instance, rendu avant chaque lancement (10 s : l'ancienne appli peut finir de fermer ses fichiers)
    let debut_verrou = Instant::now();
    loop {
        if let Some(v) = verrou_instance(&d) {
            *VERROU_GARDE.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            break;
        }
        if debut_verrou.elapsed() >= Duration::from_secs(10) {
            return revenir(&d, &m, "une autre instance de Fitra tourne : rien n'est pose", false);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // 2. le setup, revérifie et TENU (personne ne le remplace avant son lancement)
    let setup = PathBuf::from(logique::fichier_setup(&texte(&d)));
    let tenu = match reverifier(&setup, &m.sha256, m.taille) {
        Ok(f) => f,
        Err(e) => return revenir(&d, &m, &format!("le setup ne passe plus les verifications : {e}"), false),
    };
    // 3. la sauvegarde du dossier de l'appli
    let sauvegarde = PathBuf::from(logique::dossier_sauvegarde(&texte(&d)));
    let _ = std::fs::remove_dir_all(&sauvegarde);
    if let Err(e) = copier_dossier(Path::new(&m.dossier_appli), &sauvegarde) {
        let _ = std::fs::remove_dir_all(&sauvegarde);
        marquer(&d, logique::REVENUE, Some(format!("la sauvegarde de l'appli a echoue : {e}")));
        relancer(&m.dossier_appli);
        return 1;
    }
    // 4. setup /S (10 min au plus)
    let code = match Command::new(&setup).args(logique::arguments_setup()).stdin(Stdio::null()).spawn() {
        Err(e) => {
            drop(tenu);
            return revenir(&d, &m, &format!("le setup ne se lance pas : {e}"), false);
        }
        Ok(mut s) => {
            let debut = Instant::now();
            loop {
                match s.try_wait() {
                    Ok(Some(st)) => break st.code(),
                    Ok(None) if debut.elapsed() < Duration::from_secs(logique::DELAI_SETUP_S) => std::thread::sleep(Duration::from_millis(250)),
                    _ => {
                        let _ = s.kill();
                        let _ = s.wait();
                        break None;
                    }
                }
            }
        }
    };
    drop(tenu);
    if let Err(e) = logique::issue_setup(code, exe_appli.is_file()) {
        return revenir(&d, &m, &e, true);
    }
    // 5. la nouvelle appli, et « demarree » dans le delai
    marquer(&d, logique::LANCEE, None);
    rendre_verrou();
    let mut neuve = match lancer_detache(&exe_appli, &[]) {
        Ok(c) => c,
        Err(e) => return revenir(&d, &m, &format!("la nouvelle version ne se lance pas : {e}"), true),
    };
    let debut = Instant::now();
    loop {
        let etat = lire_marque(&d).map(|x| x.etat);
        let vivante = matches!(neuve.try_wait(), Ok(None));
        match logique::pas_de_garde(etat.as_deref(), vivante, debut.elapsed().as_secs(), logique::DELAI_DEMARRAGE_S) {
            Pas::Attendre => std::thread::sleep(Duration::from_millis(250)),
            Pas::Fini => {
                let _ = std::fs::remove_dir_all(&sauvegarde);
                marquer(&d, logique::GARDE_FINIE, None);
                println!("{}", serde_json::json!({"garde": "Confirmee"}));
                return 0;
            }
            Pas::Revenir(r) => {
                // arretee par SA poignee (aucun numero vise)
                let _ = neuve.kill();
                let _ = neuve.wait();
                return revenir(&d, &m, &r, true);
            }
        }
    }
}

// ---------- 7. au demarrage (la jumelle de `suite_de_pose`) ----------

/// Une seule instance : un fichier ouvert sans aucun partage, garde pour toute la vie du processus.
fn verrou_instance(d: &Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(d).ok()?;
    std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(logique::fichier_verrou(&texte(d))).ok()
}

/// Au tout debut de run() : une seule instance, puis ce que raconte la marque de pose.
pub fn au_demarrage(appli: &Arc<Appli>) {
    let d = dossier();
    if !d.as_os_str().is_empty() {
        match verrou_instance(&d) {
            Some(v) => std::mem::forget(v),
            None => {
                eprintln!("FITRA : une autre instance de Fitra tourne deja");
                std::process::exit(0);
            }
        }
    }
    let Some(m) = lire_marque(&d) else {
        // aucun reste d'une pose : le setup d'une version jamais posee ne sert plus
        if PRETE.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            let _ = std::fs::remove_file(logique::fichier_setup(&texte(&d)));
        }
        return;
    };
    match logique::au_demarrage(&m.etat, &m.version_neuve, &m.version_ancienne, VERSION) {
        AuDemarrage::Demarree => {
            marquer(&d, logique::DEMARREE, None);
            let mut e = appli.maj.lock().unwrap();
            e.cle = Some("installee".into());
            e.version = VERSION.into();
        }
        AuDemarrage::Effacer => {
            let _ = std::fs::remove_file(logique::fichier_marque(&texte(&d)));
            let _ = std::fs::remove_file(logique::fichier_setup(&texte(&d)));
        }
        AuDemarrage::Revenue { ecartee } => {
            let mut r = maj_auto::lire(&d);
            r.version_ecartee = Some(ecartee.clone());
            let _ = maj_auto::ecrire(&d, &r);
            let mut e = appli.maj.lock().unwrap();
            e.cle = Some("revenue".into());
            e.version = ecartee;
            e.version_avant = VERSION.into();
            eprintln!("FITRA maj : retour a {VERSION} ({})", m.raison.clone().unwrap_or_default());
            drop(e);
            let _ = std::fs::remove_file(logique::fichier_marque(&texte(&d)));
        }
        AuDemarrage::Rien => {}
    }
}

// ---------- 8. la mise a niveau du code (la fenetre de l'installateur) ----------

/// Le code installe dans WSL (installation.json : `code_version`) n'est pas celui de la table de cette appli (`windows\sources.json`
/// des ressources : `version_code`) : la fenetre de l'installateur rejoue le script.
pub fn mise_a_niveau_requise(support: &Path) -> bool {
    let json = |o: &[u8]| -> Option<serde_json::Value> { serde_json::from_slice(o.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(o)).ok() };
    let brut = std::fs::read(exe::fichier_etat(&texte(support))).unwrap_or_default();
    let etat = json(&brut);
    let table = std::fs::read(PathBuf::from(exe::ressources_windows(&texte(&crate::racine()))).join("sources.json")).ok().and_then(|o| json(&o));
    let (Some(etat), Some(table)) = (etat, table) else { return false };
    let installe = matches!(exe::lire_etat(&brut), exe::Lecture::Lue(ref p) if exe::port_si_installe(p).is_some());
    logique::mise_a_niveau_requise(installe, etat.get("code_version").and_then(|v| v.as_str()), table.get("version_code").and_then(|v| v.as_str()).unwrap_or(""))
}

// ---------- 9. l'etat de la fenetre et la ligne de commande ----------

/// La jumelle Windows de `etat_maj_json` : la meme, avec les phrases propres a Windows a la place de celles qui parlent du Mac.
pub fn etat_json(appli: &Appli) -> serde_json::Value {
    let langue = crate::langue_maj(appli);
    let m = appli.maj.lock().unwrap().clone();
    let r = maj_auto::lire(&dossier());
    let textes: serde_json::Map<String, serde_json::Value> = maj_auto::TEXTES
        .iter()
        .map(|(k, _)| {
            let t = match logique::texte_windows(k, &langue) {
                Some(w) => w.replace("{v}", &m.version).replace("{a}", &m.version_avant),
                None => maj_auto::texte(k, &langue, &m.version, &m.version_avant),
            };
            (k.to_string(), serde_json::Value::String(t))
        })
        .collect();
    serde_json::json!({"langue": langue, "dir": if langue == "ar" { "rtl" } else { "ltr" }, "auto": r.auto, "version_courante": VERSION, "etat": m, "textes": textes})
}

fn dire(v: serde_json::Value) {
    println!("{v}");
}

/// En tete de `installateur::cli` : `--garde-maj <pid>` (toutes les versions) ; en essai seulement : `--preparer-maj` (chercher,
/// verifier, ne rien poser), `--poser-maj` (chercher puis poser, sans fenetre), `--juger-signature <setup> <exe de reference>`
/// (le jugement de production, revocation comprise, avec la signature de l'exe donne comme reference).
pub fn cli(args: &[String]) -> Option<i32> {
    match args.get(1).map(|s| s.as_str())? {
        "--garde-maj" => Some(garde(args)),
        "--preparer-maj" if essai::ACTIF => {
            let appli = Appli::nouveau(crate::support_par_defaut());
            let (resultat, cle) = preparer(&appli, false);
            let m = appli.maj.lock().unwrap().clone();
            dire(serde_json::json!({"resultat": resultat.nom(), "cle": cle, "prete": m.prete}));
            Some(if m.prete.is_some() { 0 } else { 1 })
        }
        "--poser-maj" if essai::ACTIF => Some(poser_sans_fenetre()),
        "--juger-signature" if essai::ACTIF => {
            let (Some(s), Some(r)) = (args.get(2), args.get(3)) else {
                eprintln!("usage : --juger-signature <setup> <exe de reference>");
                return Some(2);
            };
            let setup = lire_signature(Path::new(s), None, true);
            let reference = lire_signature(Path::new(r), None, false);
            let v = logique::juger_signature(&setup, &Attendu::CommeLAppli(reference.clone()));
            dire(serde_json::json!({"verdict": format!("{v:?}"), "statut": format!("{:#010x}", setup.statut as u32), "horodatage": setup.horodatage, "emetteur": setup.emetteur, "empreinte": setup.empreinte, "meme_sujet": setup.sujet.is_some() && setup.sujet == reference.sujet, "reference_statut": format!("{:#010x}", reference.statut as u32)}));
            Some(if v == Verdict::Accepte { 0 } else { 1 })
        }
        _ => None,
    }
}

/// Essai seulement : la pose sans fenetre (la CI). Chercher et verifier, puis le meme chemin que « Maintenant » (calme, marque, garde),
/// sans quitter une appli Tauri (il n'y en a pas) : ce processus sort apres avoir lance la garde.
fn poser_sans_fenetre() -> i32 {
    let appli = Arc::new(Appli::nouveau(crate::support_par_defaut()));
    let (resultat, cle) = preparer(&appli, false);
    if cle != "prete" {
        dire(serde_json::json!({"pose": false, "resultat": resultat.nom(), "cle": cle}));
        return 1;
    }
    let Some((version, sha, taille)) = PRETE.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return 1 };
    let d = dossier();
    let setup = PathBuf::from(logique::fichier_setup(&texte(&d)));
    let tenu = match reverifier(&setup, &sha, taille) {
        Ok(f) => f,
        Err(e) => {
            dire(serde_json::json!({"pose": false, "erreur": e.to_string()}));
            return 1;
        }
    };
    if let Err(o) = logique::calme(&signaux(&appli)) {
        dire(serde_json::json!({"pose": false, "occupe": format!("{o:?}")}));
        return 1;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let dossier_appli = match logique::dossier_appli(&texte(&exe), &texte(&crate::support_par_defaut()), &texte(&d)) {
        Ok(x) => x,
        Err(e) => {
            dire(serde_json::json!({"pose": false, "erreur": e}));
            return 1;
        }
    };
    let m = Marque { version_neuve: version.clone(), version_ancienne: VERSION.to_string(), sha256: sha, taille, dossier_appli, etat: logique::POSEE.into(), raison: None };
    if ecrire_marque(&d, &m).is_err() {
        return 1;
    }
    let garde = PathBuf::from(logique::fichier_garde(&texte(&d)));
    let r = std::fs::copy(&exe, &garde).and_then(|_| lancer_detache(&garde, &logique::arguments_garde(std::process::id())));
    drop(tenu);
    dire(serde_json::json!({"pose": r.is_ok(), "version": version}));
    if r.is_ok() {
        0
    } else {
        1
    }
}
