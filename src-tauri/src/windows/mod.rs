//! La moitie Windows de Fitra, compilee SEULEMENT pour Windows (`#[cfg(windows)] pub mod windows;` a la fin de lib.rs).
//!
//! Convention du portage (WIN-2) : le code compile pour macOS ne bouge pas d'une ligne. Dans les fichiers existants, une
//! partie Unix est marquee par un attribut pose SUR sa ligne (`#[cfg(unix)] fn ...`), et sa jumelle Windows est ajoutee en FIN de
//! fichier, ou ici. Les numeros de ligne et de colonne du code macOS restent donc les memes (les messages de panique les portent dans
//! le binaire) : `scripts/verifier-mac-inchange.js` le verifie sur le texte, une double construction macOS (cmp) le prouvera.
//!
//! RIEN de ce fichier n'a tourne sur le Mac qui l'a ecrit (aucune cible Windows n'y est installee) : sa compilation et ses tests sont
//! prouves par la CI windows-2025 (`.github/workflows/windows-preuves.yml`, job `tauri`), ou pas du tout. Seule `logique.rs` (du texte,
//! sans appel au systeme) est testee sur le Mac.
//!
//! L'installation et le demarrage du cockpit passent par `installateur` (le lanceur windows/lancer-en-admin.ps1, puis
//! windows/installer-fitra.ps1 ; le cockpit tourne dans WSL, la distribution `Fitra`). Ce qui n'est PAS pris en charge par l'appli sous
//! Windows (chacun le dit en clair, `PAS_SOUS_WINDOWS`) : l'examen de la machine du Mac (le script examine le PC lui-meme) et la
//! desinstallation depuis la page (c'est le desinstalleur de l'appli, qui lance windows/desinstaller-fitra.ps1).

pub mod exe;
pub mod installateur;
pub mod jeton;
pub mod logique;
pub mod maj;
pub mod maj_logique;
pub mod faconner;
pub mod faconner_logique;
pub mod relais;

use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, GetConsoleProcessList, CTRL_BREAK_EVENT};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE,
};

/// La phrase rendue par ce que l'appli ne fait pas (encore) sous Windows.
pub const PAS_SOUS_WINDOWS: &str = "Sous Windows, la machine est examinee par le script d'installation (windows/installer-fitra.ps1), et Fitra se desinstalle par le desinstalleur de l'appli dans les Applications installees de Windows (il lance windows/desinstaller-fitra.ps1) : l'appli ne le fait pas depuis cette page.";

/// Une poignee du systeme a nous, fermee quand elle tombe.
pub struct Poignee(HANDLE);
// une poignee du noyau est un numero valable dans tout le processus : elle peut passer d'un fil a l'autre
unsafe impl Send for Poignee {}
impl Drop for Poignee {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Ouvre un processus par son numero (`None` s'il n'existe pas ou s'il n'est pas a cet utilisateur).
pub fn ouvrir_processus(pid: u32, droits: u32) -> Option<Poignee> {
    let h = unsafe { OpenProcess(droits, 0, pid) };
    if h.is_null() {
        None
    } else {
        Some(Poignee(h))
    }
}

/// Le chemin COMPLET de l'executable d'un processus (format Win32), lu par sa poignee.
pub fn chemin_executable(p: &Poignee) -> Option<String> {
    let mut tampon = vec![0u16; 32_768];
    let mut n = tampon.len() as u32;
    if unsafe { QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, tampon.as_mut_ptr(), &mut n) } == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&tampon[..n as usize]))
}

/// Vrai si le processus de ce numero tourne encore (un processus fini garde son numero tant qu'une poignee le tient : on lit son code).
pub fn vivant(pid: u32) -> bool {
    let Some(p) = ouvrir_processus(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(p.0, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

/// Vrai si ce processus a une console (ligne de commande, CI) : un enfant qui la partage peut alors recevoir Ctrl+Pause.
fn console_partagee() -> bool {
    let mut liste = [0u32; 8];
    unsafe { GetConsoleProcessList(liste.as_mut_ptr(), liste.len() as u32) != 0 }
}

// ---------- le superviseur (processus.rs) ----------

/// Un objet Job par enfant du superviseur : `TerminateJobObject` tue l'arbre entier (l'enfant ET ses petits-enfants : l'equivalent du
/// groupe de processus Unix), et KILL_ON_JOB_CLOSE fait mourir l'arbre si l'appli elle-meme meurt (plus d'orphelin, meme apres un
/// arret brutal de l'appli).
struct Job {
    pid: u32,
    poignee: Poignee,
    /// l'enfant partage notre console (et a son propre groupe) : un arret poli par Ctrl+Pause peut lui parvenir
    poli: bool,
}
static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

/// Avant le lancement : un groupe de processus a lui (Ctrl+Pause ne vise que lui et les siens) et, sans console a partager (l'appli
/// fenetree), aucune fenetre de console qui s'ouvre.
pub fn preparer(cmd: &mut Command) {
    let fenetre = if console_partagee() { 0 } else { CREATE_NO_WINDOW };
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | fenetre);
}

/// Juste apres le lancement : l'enfant entre dans un objet Job a lui. Il reste une fenetre de quelques microsecondes entre le
/// lancement et le rattachement (un petit-enfant lance dans cet intervalle y echapperait) : `std::process` ne sait pas lancer un
/// processus suspendu. Sans objet Job (echec du systeme), l'arret retombe sur TerminateProcess de l'enfant seul.
pub fn rattacher(enfant: &Child) {
    let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if h.is_null() {
        return;
    }
    let job = Poignee(h);
    let mut limites = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limites.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let taille = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    let regle = unsafe { SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &limites as *const _ as *const core::ffi::c_void, taille) } != 0;
    if !regle || unsafe { AssignProcessToJobObject(job.0, enfant.as_raw_handle() as HANDLE) } == 0 {
        return;
    }
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    // un numero deja vu : l'ancien enfant est mort et recolte ; fermer son objet Job emporte ce qui restait de son arbre
    jobs.retain(|j| j.pid != enfant.id());
    jobs.push(Job { pid: enfant.id(), poignee: job, poli: console_partagee() });
}

/// L'arret par PID, comme sous Unix : d'abord poli (Ctrl+Pause a son groupe, SEULEMENT si on partage sa console : Windows n'a pas de
/// SIGTERM pour un processus sans console commune) avec 3 s d'attente, puis force (l'objet Job tue l'arbre entier ; sans lui,
/// TerminateProcess de l'enfant), la recolte, et enfin le balayage des petits-enfants restes dans l'objet Job. Jamais un nom vise.
pub fn arreter_enfant(mut e: Child) {
    let pid = e.id();
    let job = {
        let mut jobs = JOBS.lock().unwrap_or_else(|x| x.into_inner());
        jobs.iter().position(|j| j.pid == pid).map(|i| jobs.remove(i))
    };
    let mut fini = matches!(e.try_wait(), Ok(Some(_)));
    if !fini && job.as_ref().map(|j| j.poli).unwrap_or(false) {
        // le groupe porte le numero de l'enfant (CREATE_NEW_PROCESS_GROUP) : Ctrl+Pause ne touche ni nous ni personne d'autre
        unsafe {
            GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
        }
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(3) {
            if let Ok(Some(_)) = e.try_wait() {
                fini = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if !fini {
        match &job {
            Some(j) => unsafe {
                TerminateJobObject(j.poignee.0, 1);
            },
            None => {
                let _ = e.kill();
            }
        }
        let _ = e.wait();
    }
    if let Some(j) = job {
        unsafe {
            TerminateJobObject(j.poignee.0, 1);
        }
    }
}

// ---------- la garde 4 du cockpit (cockpit.rs) ----------

/// Le PID d'une session precedente n'est arrete QUE si l'executable de ce processus est sous `<dossier Fitra>\programmes\`. Le chemin
/// est lu et l'arret fait par la MEME poignee : entre les deux, le numero ne peut pas passer a un autre processus (Windows ne reutilise
/// pas un numero tant qu'une poignee le tient). Arret force (TerminateProcess) : on ne partage pas la console d'un orphelin, aucun arret
/// poli ne peut lui parvenir. Rend vrai si le processus etait a nous (et a ete arrete).
pub fn arreter_si_a_nous(pid: u32, dossier_fitra: &Path) -> bool {
    let Some(p) = ouvrir_processus(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) else { return false };
    let Some(exe) = chemin_executable(&p) else { return false };
    if !est_a_nous(&exe, dossier_fitra) {
        return false;
    }
    unsafe {
        TerminateProcess(p.0, 1);
        WaitForSingleObject(p.0, 3_000);
    }
    true
}

/// Les deux chemins sont resolus quand c'est possible (formes courtes comme `RUNNER~1`, majuscules), sinon compares tels quels ;
/// un doute rend faux (on n'arrete jamais un processus qui n'est peut-etre pas a nous).
pub fn est_a_nous(exe: &str, dossier_fitra: &Path) -> bool {
    let resolu = |p: &Path| std::fs::canonicalize(p).ok().map(|c| c.to_string_lossy().to_string());
    let exe_r = resolu(Path::new(exe)).unwrap_or_else(|| exe.to_string());
    let fitra_r = resolu(dossier_fitra).unwrap_or_else(|| dossier_fitra.to_string_lossy().to_string());
    logique::est_sous_programmes(&exe_r, &fitra_r)
}

// ---------- le demarrage a l'ouverture de session (demarrage.rs) ----------

/// Les taches planifiees que pose `windows/installer-fitra.ps1` (`$TachesNoms` de `fitra-commun.ps1`) : garder la distribution WSL
/// eveillee (donc le cockpit), et Ollama avec le coeur local. L'appli n'en cree aucune : elle les active ou les desactive.
pub const TACHES: [&str; 2] = ["Fitra - garder WSL", "Fitra - Ollama"];

fn schtasks() -> std::path::PathBuf {
    logique::outil_systeme(std::env::var("SystemRoot").ok().as_deref(), "schtasks.exe").into()
}

/// `None` : la tache n'existe pas (ou ne se lit pas) ; sinon son etat (activee ou non).
pub fn tache(nom: &str) -> Option<bool> {
    let o = Command::new(schtasks()).args(["/Query", "/TN", nom, "/XML"]).creation_flags(CREATE_NO_WINDOW).stdin(std::process::Stdio::null()).output().ok()?;
    if !o.status.success() {
        return None;
    }
    logique::tache_active(&o.stdout)
}

pub fn changer_tache(nom: &str, activer: bool) -> std::io::Result<()> {
    let o = Command::new(schtasks()).args(["/Change", "/TN", nom, if activer { "/ENABLE" } else { "/DISABLE" }]).creation_flags(CREATE_NO_WINDOW).stdin(std::process::Stdio::null()).output()?;
    if o.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("schtasks /Change {nom} : {}", String::from_utf8_lossy(&o.stderr).trim())))
    }
}

#[cfg(test)]
mod tests {
    //! Ces tests ne tournent QUE sous Windows (CI windows-2025) : ils n'ont jamais tourne sur le Mac qui les a ecrits.
    use super::*;
    use crate::processus::{Config, Gardes, Superviseur};
    use windows_sys::Win32::System::JobObjects::{JobObjectBasicProcessIdList, QueryInformationJobObject};

    fn systeme(nom: &str) -> String {
        logique::outil_systeme(std::env::var("SystemRoot").ok().as_deref(), nom)
    }
    fn ping() -> String {
        systeme("PING.EXE")
    }
    fn cmd_exe() -> String {
        systeme("cmd.exe")
    }
    fn cfg(prog: &str, args: &[&str]) -> Config {
        Config {
            programme: prog.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: vec![],
            max_relances: 3,
            fenetre: Duration::from_secs(10),
            delai_relance: Duration::from_millis(40),
            gardes: Gardes::default(),
            cwd: None,
            journal: None,
            isole: false,
            pid_fichier: None,
            herite: vec![],
        }
    }
    fn attendre(mut f: impl FnMut() -> bool, ms: u64) -> bool {
        let d = Instant::now();
        while d.elapsed() < Duration::from_millis(ms) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        f()
    }
    fn tuer(pid: u32) {
        if let Some(p) = ouvrir_processus(pid, PROCESS_TERMINATE) {
            unsafe {
                TerminateProcess(p.0, 9);
            }
        }
    }
    /// Les numeros des processus de l'objet Job d'un enfant du superviseur (l'enfant, ses petits-enfants, leur conhost).
    fn pids_du_job(pid: u32) -> Vec<u32> {
        #[repr(C)]
        struct Liste {
            assignes: u32,
            dans_la_liste: u32,
            pids: [usize; 64],
        }
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(j) = jobs.iter().find(|j| j.pid == pid) else { return vec![] };
        let mut l = Liste { assignes: 0, dans_la_liste: 0, pids: [0; 64] };
        let ok = unsafe { QueryInformationJobObject(j.poignee.0, JobObjectBasicProcessIdList, &mut l as *mut _ as *mut core::ffi::c_void, std::mem::size_of::<Liste>() as u32, std::ptr::null_mut()) } != 0;
        if !ok {
            return vec![];
        }
        let _ = l.assignes;
        l.pids[..(l.dans_la_liste as usize).min(64)].iter().map(|&p| p as u32).collect()
    }

    #[test]
    fn le_superviseur_demarre_un_processus_vivant_et_l_arrete() {
        let s = Superviseur::demarrer(cfg(&ping(), &["-n", "600", "127.0.0.1"])).unwrap();
        let pid = s.pid().unwrap();
        assert!(vivant(pid));
        s.arreter();
        assert!(!vivant(pid), "arrete par son objet Job");
    }

    #[test]
    fn un_processus_tue_de_l_exterieur_est_relance() {
        let s = Superviseur::demarrer(cfg(&ping(), &["-n", "600", "127.0.0.1"])).unwrap();
        let p1 = s.pid().unwrap();
        tuer(p1);
        assert!(attendre(|| s.pid().map_or(false, |p| p != p1), 3000), "pas relance");
        let p2 = s.pid().unwrap();
        assert!(vivant(p2));
        assert_eq!(s.relances(), 1);
        s.arreter();
        assert!(!vivant(p2));
    }

    #[test]
    fn la_boucle_de_plantages_s_arrete() {
        let s = Superviseur::demarrer(cfg(&cmd_exe(), &["/d", "/c", "exit 1"])).unwrap();
        assert!(attendre(|| s.abandonne(), 6000));
        assert_eq!(s.relances(), 3, "3 relances puis abandon");
        assert!(s.pid().is_none());
    }

    #[test]
    fn la_pause_arrete_et_ne_relance_pas_puis_la_reprise_relance() {
        let s = Superviseur::demarrer(cfg(&ping(), &["-n", "600", "127.0.0.1"])).unwrap();
        let p1 = s.pid().unwrap();
        s.pause();
        assert!(!vivant(p1));
        std::thread::sleep(Duration::from_millis(500));
        assert!(s.pid().is_none(), "en pause, rien ne doit repartir");
        s.reprendre();
        assert!(attendre(|| s.pid().is_some(), 3000));
        let p2 = s.pid().unwrap();
        assert!(vivant(p2) && p2 != p1);
        s.arreter();
        assert!(!vivant(p2));
    }

    #[test]
    fn les_petits_enfants_sont_dans_l_objet_job_et_meurent_a_l_arret() {
        let p = ping();
        let ligne = format!("start /b {p} -n 600 127.0.0.1 >nul & {p} -n 600 127.0.0.1 >nul");
        let s = Superviseur::demarrer(cfg(&cmd_exe(), &["/d", "/c", &ligne])).unwrap();
        let pid = s.pid().unwrap();
        // cmd.exe et ses deux ping (plus, peut-etre, leur conhost) : tous dans l'objet Job de l'enfant
        assert!(attendre(|| pids_du_job(pid).len() >= 3, 5000), "les petits-enfants ne sont pas dans l'objet Job : {:?}", pids_du_job(pid));
        let tous = pids_du_job(pid);
        s.arreter();
        for p in &tous {
            assert!(attendre(|| !vivant(*p), 3000), "le processus {p} de l'arbre est reste vivant");
        }
    }

    #[test]
    fn le_dossier_le_journal_l_isolation_et_le_pid_sont_respectes() {
        let d = tempfile::tempdir().unwrap();
        let mut c = cfg(&cmd_exe(), &["/d", "/c", &format!("echo ici=%CD% secret=[%FITRA_SECRET%] & {} -n 600 127.0.0.1 >nul", ping())]);
        c.cwd = Some(d.path().to_path_buf());
        c.journal = Some(d.path().join("journaux").join("cockpit.log"));
        c.isole = true;
        c.env = vec![("SystemRoot".into(), std::env::var("SystemRoot").unwrap_or_default())];
        c.pid_fichier = Some(d.path().join("pid").join("cockpit.pid"));
        std::env::set_var("FITRA_SECRET", "ne-doit-pas-passer");
        let s = Superviseur::demarrer(c).unwrap();
        let pid = s.pid().unwrap();
        let journal = d.path().join("journaux").join("cockpit.log");
        assert!(attendre(|| std::fs::read_to_string(&journal).map(|t| t.contains("ici=")).unwrap_or(false), 3000));
        let log = std::fs::read_to_string(&journal).unwrap();
        assert!(!log.contains("ne-doit-pas-passer"), "isole : rien n'est herite de l'appli : {log}");
        assert!(log.contains("secret=[%FITRA_SECRET%]"), "une variable absente reste telle quelle dans cmd : {log}");
        assert_eq!(std::fs::read_to_string(d.path().join("pid").join("cockpit.pid")).unwrap().trim(), pid.to_string());
        s.arreter();
        std::env::remove_var("FITRA_SECRET");
        assert!(!vivant(pid));
    }

    #[test]
    fn la_ligne_de_commande_d_un_pid_est_le_chemin_de_son_executable() {
        let mut enfant = Command::new(ping()).args(["-n", "600", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let (chemin, mots) = crate::cockpit::arguments_du_processus(enfant.id() as i32).expect("lisible");
        assert!(chemin.to_lowercase().ends_with(r"\system32\ping.exe"), "{chemin}");
        assert!(mots.is_empty(), "sous Windows, seul le chemin de l'executable est lu");
        let _ = enfant.kill();
        let _ = enfant.wait();
        assert_eq!(crate::cockpit::arguments_du_processus(99_999_999), None);
    }

    #[test]
    fn un_ancien_processus_n_est_arrete_que_si_son_executable_est_un_de_nos_programmes_et_temoin() {
        let s = tempfile::tempdir().unwrap();
        let d = crate::cockpit::Dossiers::nouveau(&s.path().join("Fitra"));
        std::fs::create_dir_all(d.pid()).unwrap();
        // une copie de PING.EXE sous <dossier Fitra>\programmes (a nous), une sous un dossier VOISIN au meme debut, et le vrai (etranger)
        let lancer_copie = |dossier: &Path| {
            let exe = dossier.join("programmes").join("outil").join("ping.exe");
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::copy(ping(), &exe).unwrap();
            Command::new(&exe).args(["-n", "600", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
        };
        let mut nous = lancer_copie(d.support.as_path());
        let voisin_dossier = s.path().join("Fitra-ancien");
        let mut voisin = lancer_copie(voisin_dossier.as_path());
        let mut etranger = Command::new(ping()).args(["-n", "600", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::fs::write(d.pid().join("cockpit.pid"), format!("{}\n", nous.id())).unwrap();
        std::fs::write(d.pid().join("ollama.pid"), format!("{}\n", etranger.id())).unwrap();
        let arretes = crate::cockpit::arreter_anciens(&d);
        assert_eq!(arretes, vec![nous.id() as i32]);
        assert!(!vivant(nous.id()), "le notre est arrete");
        assert!(vivant(etranger.id()), "un PID etranger n'est jamais touche");
        std::fs::write(d.pid().join("cockpit.pid"), format!("{}\n", voisin.id())).unwrap();
        assert!(crate::cockpit::arreter_anciens(&d).is_empty());
        assert!(vivant(voisin.id()), "un processus d'un dossier voisin au prefixe commun n'est jamais touche");
        assert!(!d.pid().join("cockpit.pid").exists() && !d.pid().join("ollama.pid").exists());
        for e in [&mut nous, &mut voisin, &mut etranger] {
            let _ = e.kill();
            let _ = e.wait();
        }
    }

    #[test]
    fn le_dossier_fitra_est_sous_localappdata() {
        let s = crate::support_par_defaut();
        let attendu = logique::dossier_fitra(std::env::var("LOCALAPPDATA").ok().as_deref(), std::env::var("USERPROFILE").ok().as_deref());
        assert_eq!(s, std::path::PathBuf::from(&attendu));
        assert!(s.ends_with("Fitra") && s.is_absolute(), "{s:?}");
        assert_eq!(crate::home_utilisateur(), std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()));
    }

    #[test]
    fn ce_que_l_appli_ne_fait_pas_sous_windows_est_dit_en_clair() {
        let t = tempfile::tempdir().unwrap();
        let d = crate::cockpit::Dossiers::nouveau(t.path());
        let r = crate::cockpit::demarrer(&d, &crate::sources::tests::table(), None, Duration::from_millis(100), None);
        assert!(matches!(r, Err(crate::cockpit::ErreurDemarrage::AcceptationAbsente)), "la porte des deux gestes passe d'abord");
        let r = crate::desinstaller::desinstaller(t.path(), Path::new(""), t.path(), &crate::desinstaller::Mode::Garder);
        assert!(r.unwrap_err().to_string().contains("installer-fitra.ps1"));
        assert!(t.path().exists() && std::fs::read_dir(t.path()).unwrap().count() == 0, "rien n'a ete ecrit ni efface");
    }

    #[test]
    fn sans_tache_de_l_installateur_le_demarrage_le_dit_et_ne_touche_a_rien() {
        // sur la machine de la CI, aucune tache « Fitra - ... » n'existe : on ne change rien, on le dit
        if tache(TACHES[0]).is_some() {
            return; // une vraie installation : ce test ne touche pas a ses taches
        }
        let rien = Path::new("");
        assert!(!crate::demarrage::actif(rien));
        assert!(crate::demarrage::desactiver(rien).is_ok(), "rien a desactiver : pas une erreur");
        let e = crate::demarrage::activer(rien, Path::new(r"C:\x\fitra-logiciel.exe")).unwrap_err();
        assert!(e.to_string().contains("installer-fitra.ps1"), "{e}");
        assert!(tache(TACHES[0]).is_none(), "aucune tache n'a ete creee");
    }
}
