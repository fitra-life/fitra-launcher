//! La fenetre du cockpit sous Windows, par le RELAIS de l'appli : aucun port de la boucle locale n'y sert, aucun jeton dans la page.
//!
//! Un autre compte de Windows peut s'asseoir sur un port que wslrelay republie (mesure : SO_REUSEADDR passe par-dessus wslrelay). La
//! fenetre ne joint donc plus le cockpit par un port : elle charge http://fitra-cockpit.localhost/..., et WebView2 donne CHAQUE requete
//! a l'appli (WebResourceRequested, un filtre pose AVANT la premiere navigation). L'appli la relaie au cockpit de WSL (exe.rs, section 11) :
//! en NAT, par l'IP de la VM (le cockpit y ecoute aussi, COCKPIT_ECOUTE_VM=1) ; en miroir, par 127.0.0.1. Chaque connexion amont est
//! PROUVEE (la preuve HMAC du jeton, pour un nonce neuf, sur cette connexion) avant tout octet qui porte le jeton ; le jeton est ajoute
//! ici, en en-tete. La reponse revient a la fenetre EN FLUX (les SSE du cockpit) par un IStream a nous, alimente par un fil a part.
//!
//! RIEN ici n'a tourne sur le Mac qui l'a ecrit : sa compilation et la fenetre se prouvent sous Windows (CI windows-2025), ou pas du tout.
//! Non prouve a l'ecriture : que WebView2 lise ce flux sur un fil a lui (s'il le lisait sur celui de l'interface, une attente de SSE la
//! figerait), et le cookie du verrou (Secure, SameSite=Lax) sous http://fitra-cockpit.localhost.

use crate::windows::exe::{self, Reponse};
use std::collections::VecDeque;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Deferral, ICoreWebView2Environment, ICoreWebView2WebResourceRequest, ICoreWebView2WebResourceRequestedEventArgs, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
};
use webview2_com::{take_pwstr, WebResourceRequestedEventHandler};
use windows::core::{implement, Ref, BOOL, HRESULT, HSTRING, PWSTR};
use windows::Win32::Foundation::{E_NOTIMPL, E_POINTER, STG_E_ACCESSDENIED, S_FALSE, S_OK};
use windows::Win32::System::Com::{ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_SET};

/// Le tampon d'une reponse entre le fil qui lit le cockpit et WebView2 qui lit le flux : au plus TAMPON_MAX octets en attente.
const TAMPON_MAX: usize = 4 * 1024 * 1024;
/// L'attente d'une connexion, d'une preuve et d'une tete de reponse (la boucle locale ou le reseau de la VM : quelques millisecondes).
const DELAI: Duration = Duration::from_millis(exe::DELAI_PREUVE_MS);

#[derive(Default)]
struct Etat {
    octets: VecDeque<u8>,
    fin: bool,
    abandonne: bool,
}

#[derive(Default)]
struct Tuyau {
    etat: Mutex<Etat>,
    signal: Condvar,
}

impl Tuyau {
    fn verrou(&self) -> std::sync::MutexGuard<'_, Etat> {
        self.etat.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Ajoute des octets ; attend si WebView2 est en retard ; faux si personne ne lit plus (la fenetre a ferme la requete).
    fn pousser(&self, o: &[u8]) -> bool {
        let mut e = self.verrou();
        while e.octets.len() > TAMPON_MAX && !e.abandonne {
            e = self.signal.wait(e).unwrap_or_else(|x| x.into_inner());
        }
        if e.abandonne {
            return false;
        }
        e.octets.extend(o.iter().copied());
        self.signal.notify_all();
        true
    }
    fn finir(&self) {
        self.verrou().fin = true;
        self.signal.notify_all();
    }
}

/// Le flux rendu a WebView2 : `Read` attend les octets du cockpit (jamais plus que ce qui est arrive), puis la fin.
#[implement(IStream)]
struct FluxDeReponse {
    tuyau: Arc<Tuyau>,
    lu: Mutex<u64>,
}

impl Drop for FluxDeReponse {
    fn drop(&mut self) {
        // WebView2 a lache le flux (requete finie ou abandonnee) : le fil qui lit le cockpit s'arrete
        self.tuyau.verrou().abandonne = true;
        self.tuyau.signal.notify_all();
    }
}

impl ISequentialStream_Impl for FluxDeReponse_Impl {
    fn Read(&self, pv: *mut core::ffi::c_void, cb: u32, pcbread: *mut u32) -> HRESULT {
        if pv.is_null() {
            return E_POINTER;
        }
        let mut e = self.tuyau.verrou();
        while e.octets.is_empty() && !e.fin && !e.abandonne {
            e = self.tuyau.signal.wait(e).unwrap_or_else(|x| x.into_inner());
        }
        let n = (cb as usize).min(e.octets.len());
        let dest = unsafe { std::slice::from_raw_parts_mut(pv as *mut u8, n) };
        for (d, o) in dest.iter_mut().zip(e.octets.drain(..n)) {
            *d = o;
        }
        drop(e);
        self.tuyau.signal.notify_all();
        *self.lu.lock().unwrap_or_else(|x| x.into_inner()) += n as u64;
        if !pcbread.is_null() {
            unsafe { *pcbread = n as u32 };
        }
        if n == 0 {
            S_FALSE
        } else {
            S_OK
        }
    }
    fn Write(&self, _pv: *const core::ffi::c_void, _cb: u32, _pcbwritten: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FluxDeReponse_Impl {
    fn Seek(&self, dlibmove: i64, dworigin: STREAM_SEEK, plibnewposition: *mut u64) -> windows::core::Result<()> {
        // un flux ne recule pas : seulement « ou en suis-je » (0 depuis ici, ou depuis le debut tant que rien n'est lu)
        let lu = *self.lu.lock().unwrap_or_else(|x| x.into_inner());
        let ok = dlibmove == 0 && (dworigin == STREAM_SEEK_CUR || (dworigin == STREAM_SEEK_SET && lu == 0));
        if !ok {
            return Err(E_NOTIMPL.into());
        }
        if !plibnewposition.is_null() {
            unsafe { *plibnewposition = lu };
        }
        Ok(())
    }
    fn SetSize(&self, _libnewsize: u64) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn CopyTo(&self, _pstm: Ref<IStream>, _cb: u64, _pcbread: *mut u64, _pcbwritten: *mut u64) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Commit(&self, _grfcommitflags: &STGC) -> windows::core::Result<()> {
        Ok(())
    }
    fn Revert(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: &LOCKTYPE) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn UnlockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Stat(&self, pstatstg: *mut STATSTG, _grfstatflag: &STATFLAG) -> windows::core::Result<()> {
        if pstatstg.is_null() {
            return Err(E_POINTER.into());
        }
        // la taille n'est pas connue (un flux) : 0 ; type 2 = STGTY_STREAM
        unsafe { *pstatstg = STATSTG { r#type: 2, ..Default::default() } };
        Ok(())
    }
    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

/// Le cockpit amont : son adresse (exe::adresse_amont), son port (celui de la preuve et du Host), le jeton, et les connexions PROUVEES
/// libres (gardees pour la requete suivante ; une connexion n'est jamais rendue avant la fin de sa reponse).
struct Amont {
    adresse: SocketAddr,
    port: u16,
    jeton: String,
    libres: Mutex<Vec<(TcpStream, Vec<u8>)>>,
}

impl Amont {
    /// Une connexion prouvee : une libre, ou une neuve (un nonce neuf, la preuve attendue de cockpit::preuve_attendue).
    fn connexion(&self, neuve: bool) -> Result<(TcpStream, Vec<u8>), String> {
        if !neuve {
            if let Some(c) = self.libres.lock().unwrap_or_else(|e| e.into_inner()).pop() {
                return Ok(c);
            }
        }
        let n = crate::windows::jeton::nonce()?;
        let attendue = crate::cockpit::preuve_attendue(&self.jeton, self.port, &n);
        exe::connexion_prouvee(self.adresse, self.port, &n, &attendue, DELAI).map_err(|m| m.to_string())
    }
    /// Envoie la requete sur une connexion prouvee et lit la tete de la reponse ; une connexion gardee peut avoir ete fermee par le
    /// cockpit entre-temps : alors UNE nouvelle tentative, sur une connexion neuve (donc prouvee a nouveau).
    fn envoyer(&self, requete: &[u8], tete_seule: bool) -> Result<Reponse, String> {
        for neuve in [false, true] {
            let (mut flux, lu) = self.connexion(neuve)?;
            if flux.write_all(requete).is_err() {
                continue;
            }
            match Reponse::lire(flux, lu, tete_seule, DELAI) {
                Ok(r) => return Ok(r),
                Err(m) if neuve => return Err(m.to_string()),
                Err(_) => continue,
            }
        }
        Err(exe::MESSAGE_RELAIS.to_string())
    }
}

/// Les objets de WebView2 d'une requete, passes au fil qui lit le cockpit et rendus au fil principal SEULEMENT (ils n'y sont utilises
/// que dans une fermeture de `run_on_main_thread`) : comme wry le fait pour ses protocoles.
struct DuFilPrincipal(ICoreWebView2WebResourceRequestedEventArgs, ICoreWebView2Deferral, ICoreWebView2Environment);
// SAFETY : ces objets COM ne sont touches que sur le fil principal (le fil de l'interface, celui qui les a recus).
unsafe impl Send for DuFilPrincipal {}

/// Lit la requete de WebView2 : methode, adresse, en-tetes, corps.
unsafe fn lire_requete(q: &ICoreWebView2WebResourceRequest) -> windows::core::Result<(String, String, Vec<(String, String)>, Vec<u8>)> {
    unsafe {
        let mut m = PWSTR::null();
        q.Method(&mut m)?;
        let methode = take_pwstr(m);
        let mut u = PWSTR::null();
        q.Uri(&mut u)?;
        let uri = take_pwstr(u);
        let mut entetes = vec![];
        let it = q.Headers()?.GetIterator()?;
        let mut encore = BOOL::default();
        it.HasCurrentHeader(&mut encore)?;
        while encore.as_bool() {
            let (mut k, mut v) = (PWSTR::null(), PWSTR::null());
            it.GetCurrentHeader(&mut k, &mut v)?;
            entetes.push((take_pwstr(k), take_pwstr(v)));
            it.MoveNext(&mut encore)?;
        }
        let mut corps = vec![];
        if let Ok(c) = q.Content() {
            let mut tampon = [0u8; 8192];
            loop {
                let mut n = 0u32;
                let r = c.Read(tampon.as_mut_ptr() as *mut _, tampon.len() as u32, Some(&mut n));
                if r.is_err() || n == 0 {
                    break;
                }
                corps.extend_from_slice(&tampon[..n as usize]);
            }
        }
        Ok((methode, uri, entetes, corps))
    }
}

/// Une reponse d'erreur a la fenetre (le cockpit ne repond pas ou ne prouve pas qui il est) : jamais une autre page.
fn repondre_erreur(app: &AppHandle, objets: DuFilPrincipal, message: &str) {
    let corps = format!("<!doctype html><meta charset=\"utf-8\"><title>Fitra</title><p>{message}</p>");
    let _ = app.run_on_main_thread(move || {
        // la fermeture doit emporter le paquet ENTIER (Send), pas ses champs un par un (capture disjointe de Rust 2021 : les objets COM
        // seuls ne sont pas Send). `let objets = objets;` force la capture de tout le paquet.
        let objets = objets;
        let DuFilPrincipal(args, deferral, env) = objets;
        let tuyau = Arc::new(Tuyau::default());
        tuyau.pousser(corps.as_bytes());
        tuyau.finir();
        let flux: IStream = FluxDeReponse { tuyau, lu: Mutex::new(0) }.into();
        unsafe {
            if let Ok(r) = env.CreateWebResourceResponse(&flux, 502, &HSTRING::from("Bad Gateway"), &HSTRING::from("Content-Type: text/html; charset=utf-8")) {
                let _ = args.SetResponse(&r);
            }
            let _ = deferral.Complete();
        }
    });
}

/// Le relais d'UNE requete, sur un fil a part : la reponse du cockpit, sa tete rendue a WebView2 par le fil principal, puis son corps en
/// flux dans le tuyau, jusqu'a la fin (ou jusqu'a ce que WebView2 lache le flux).
fn relayer(app: AppHandle, amont: Arc<Amont>, objets: DuFilPrincipal, methode: String, chemin: String, entetes: Vec<(String, String)>, corps: Vec<u8>) {
    let requete = match exe::requete_amont(&methode, &chemin, &entetes, &corps, amont.port, &amont.jeton) {
        Ok(r) => r,
        Err(m) => return repondre_erreur(&app, objets, m),
    };
    let mut reponse = match amont.envoyer(&requete, methode.eq_ignore_ascii_case("HEAD")) {
        Ok(r) => r,
        Err(m) => return repondre_erreur(&app, objets, &m),
    };
    let tuyau = Arc::new(Tuyau::default());
    let (t, statut, raison) = (tuyau.clone(), reponse.tete.statut, reponse.tete.raison.clone());
    let entetes: String = exe::entetes_pour_la_fenetre(&reponse.tete, amont.port).iter().map(|(n, v)| format!("{n}: {v}\n")).collect();
    let _ = app.run_on_main_thread(move || {
        // la fermeture doit emporter le paquet ENTIER (Send), pas ses champs un par un (capture disjointe de Rust 2021 : les objets COM
        // seuls ne sont pas Send). `let objets = objets;` force la capture de tout le paquet.
        let objets = objets;
        let DuFilPrincipal(args, deferral, env) = objets;
        let flux: IStream = FluxDeReponse { tuyau: t, lu: Mutex::new(0) }.into();
        unsafe {
            match env.CreateWebResourceResponse(&flux, statut as i32, &HSTRING::from(raison), &HSTRING::from(entetes)) {
                Ok(r) => {
                    let _ = args.SetResponse(&r);
                }
                Err(_) => {
                    // jamais sans reponse : la requete partirait alors au reseau (http://fitra-cockpit.localhost, avec ses cookies)
                    if let Ok(r) = env.CreateWebResourceResponse(None::<&IStream>, 502, &HSTRING::from("Bad Gateway"), &HSTRING::from("")) {
                        let _ = args.SetResponse(&r);
                    }
                }
            }
            let _ = deferral.Complete();
        }
    });
    loop {
        match reponse.suivants() {
            Ok(Some(o)) => {
                if !tuyau.pousser(&o) {
                    return; // la fenetre ne lit plus : la connexion (peut-etre au milieu d'un SSE) est fermee, jamais rendue
                }
            }
            Ok(None) => break,
            Err(_) => {
                tuyau.finir();
                return;
            }
        }
    }
    tuyau.finir();
    if let Some(c) = reponse.rendre() {
        amont.libres.lock().unwrap_or_else(|e| e.into_inner()).push(c);
    }
}

/// Ouvre (ou montre) la fenetre du cockpit, par le relais. Le filtre de WebView2 et son gestionnaire sont poses AVANT la premiere
/// navigation vers le relais (la fenetre nait sur about:blank) : aucune requete du relais ne part jamais au reseau.
pub fn ouvrir(app: &AppHandle, port_cockpit: u16) -> Result<(), String> {
    if let Some(f) = app.get_webview_window("cockpit") {
        let _ = f.show();
        let _ = f.set_focus();
        return Ok(());
    }
    let jeton = crate::windows::jeton::jeton_charge()?;
    let adresse = crate::windows::jeton::adresse_amont(port_cockpit)?;
    let amont = Arc::new(Amont { adresse, port: port_cockpit, jeton, libres: Mutex::new(vec![]) });
    // la preuve d'abord, avant toute fenetre : un cockpit qui ne prouve pas qui il est n'en recoit aucune
    let premiere = amont.connexion(true)?;
    amont.libres.lock().unwrap_or_else(|e| e.into_inner()).push(premiere);
    // la page « Façonner mon IA » : le canal du lanceur de claude.exe (une seule fois par logiciel), vers ce meme cockpit prouve
    super::faconner::demarrer(super::faconner::canal_de_production(adresse, port_cockpit, amont.jeton.clone(), crate::cockpit::preuve_attendue, crate::windows::jeton::nonce));
    let blanc: tauri::Url = "about:blank".parse().map_err(|_| exe::MESSAGE_RELAIS.to_string())?;
    let fenetre = WebviewWindowBuilder::new(app, "cockpit", WebviewUrl::External(blanc)).title("Fitra").inner_size(900.0, 640.0).build().map_err(|e| e.to_string())?;
    let h = app.clone();
    fenetre
        .with_webview(move |w| {
            let r: windows::core::Result<()> = (|| unsafe {
                let env = w.environment();
                let vue = w.controller().CoreWebView2()?;
                vue.AddWebResourceRequestedFilter(&HSTRING::from(format!("{}/*", exe::ORIGINE_RELAIS)), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
                let (h2, amont2, env2) = (h.clone(), amont.clone(), env.clone());
                let mut jeton_evenement = 0i64;
                vue.add_WebResourceRequested(
                    &WebResourceRequestedEventHandler::create(Box::new(move |_, args| unsafe {
                        let Some(args) = args else { return Ok(()) };
                        let (methode, uri, entetes, corps) = lire_requete(&args.Request()?)?;
                        let Some(chemin) = exe::chemin_relaye(&uri) else {
                            // une adresse du relais mal formee : refusee ICI, jamais laissee au reseau (*.localhost, avec ses cookies)
                            if uri.starts_with(exe::ORIGINE_RELAIS) {
                                let r = env2.CreateWebResourceResponse(None::<&IStream>, 400, &HSTRING::from("Bad Request"), &HSTRING::from(""))?;
                                args.SetResponse(&r)?;
                            }
                            return Ok(());
                        };
                        // le canal du lanceur de claude.exe (page « Façonner mon IA ») : jamais depuis la page, quelle que soit son ecriture
                        if super::faconner_logique::reserve_au_lanceur(&chemin) {
                            let r = env2.CreateWebResourceResponse(None::<&IStream>, 403, &HSTRING::from("Forbidden"), &HSTRING::from(""))?;
                            args.SetResponse(&r)?;
                            return Ok(());
                        }
                        let deferral = args.GetDeferral()?;
                        let objets = DuFilPrincipal(args, deferral, env2.clone());
                        let (h3, a3) = (h2.clone(), amont2.clone());
                        std::thread::spawn(move || relayer(h3, a3, objets, methode, chemin, entetes, corps));
                        Ok(())
                    })),
                    &mut jeton_evenement,
                )?;
                vue.Navigate(&HSTRING::from(format!("{}/", exe::ORIGINE_RELAIS)))?;
                Ok(())
            })();
            if let Err(e) = r {
                eprintln!("FITRA le relais de la fenetre du cockpit ne s'est pas pose : {e}");
            }
        })
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le tuyau seul (sans WebView2) : les octets passent dans l'ordre, la fin est dite, et un lecteur parti arrete le fil du cockpit.
    #[test]
    fn le_tuyau_passe_les_octets_dans_l_ordre_et_s_arrete_si_personne_ne_lit() {
        let t = Arc::new(Tuyau::default());
        assert!(t.pousser(b"data: un\n\n"));
        assert!(t.pousser(b"data: deux\n\n"));
        t.finir();
        let flux = FluxDeReponse { tuyau: t.clone(), lu: Mutex::new(0) };
        let o: Vec<u8> = t.verrou().octets.iter().copied().collect();
        assert_eq!(o, b"data: un\n\ndata: deux\n\n");
        drop(flux);
        assert!(!t.pousser(b"x"), "le flux lache : plus rien n'est pousse");
    }
}
