//! Superviseur d'un processus de fond : le demarre, le surveille, le relance s'il tombe,
//! l'arrete proprement PAR SON PID (jamais par un motif de nom).
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Les gardes qu'un temoin peut couper (un test doit alors echouer ailleurs : il prouve que la garde sert).
#[derive(Clone, Copy)]
pub struct Gardes {
    pub relancer: bool,
    pub limite_relances: bool,
}
impl Default for Gardes {
    fn default() -> Self {
        Gardes { relancer: true, limite_relances: true }
    }
}

#[derive(Clone)]
pub struct Config {
    pub programme: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub max_relances: usize,
    pub fenetre: Duration,
    pub delai_relance: Duration,
    pub gardes: Gardes,
    /// Dossier de travail du processus (le cockpit veut etre lance depuis son dossier).
    pub cwd: Option<PathBuf>,
    /// Si present : sortie et erreurs du processus ajoutees a ce fichier (sinon jetees).
    pub journal: Option<PathBuf>,
    /// Vrai : le processus ne herite d'AUCUNE variable de l'appli (seules celles de `env`) : jamais le HOME ni les reglages d'un autre.
    pub isole: bool,
    /// Si present : le PID courant y est ecrit apres chaque lancement (pour arreter un orphelin au prochain demarrage).
    pub pid_fichier: Option<PathBuf>,
    /// (0.1.3) Les sockets d'ecoute que l'appli tient et que l'enfant herite, aux MEMES numeros (le cockpit : COCKPIT_FDS). Gardees ici, elles vivent autant que
    /// le superviseur : une pause ou une relance ne libere jamais le port. Vide : rien n'est herite (comme avant).
    pub herite: Vec<Herite>,
}

/// (0.1.3) Ce que l'enfant herite : une socket d'ecoute, ou un fichier (le jeton du cockpit, dans un fichier anonyme : jamais dans l'environnement).
#[derive(Clone)]
pub enum Herite {
    Socket(Arc<std::net::TcpListener>),
    Fichier(Arc<std::fs::File>),
}

struct Etat {
    enfant: Option<Child>,
    pause: bool,
    relances: VecDeque<Instant>,
    total_relances: u32,
    abandonne: bool,
    prochain: Option<Instant>,
    lancements: u32,
}

pub struct Superviseur {
    etat: Arc<Mutex<Etat>>,
    stop: Arc<AtomicBool>,
    fil: Mutex<Option<JoinHandle<()>>>,
}

fn lancer(c: &Config) -> std::io::Result<Child> {
    #[cfg(unix)] use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(&c.programme); #[cfg(windows)] crate::windows::preparer(&mut cmd);
    cmd.args(&c.args);
    if c.isole {
        cmd.env_clear();
    }
    cmd.envs(c.env.iter().map(|(k, v)| (k, v)));
    if let Some(d) = &c.cwd {
        cmd.current_dir(d);
    }
    cmd.stdin(Stdio::null());
    match &c.journal {
        Some(j) => {
            if let Some(p) = j.parent() {
                std::fs::create_dir_all(p)?;
            }
            let f = std::fs::OpenOptions::new().create(true).append(true).open(j)?;
            let f2 = f.try_clone()?;
            cmd.stdout(Stdio::from(f)).stderr(Stdio::from(f2));
        }
        None => {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    #[cfg(unix)] heriter(&mut cmd, &c.herite);
    #[cfg(unix)] cmd.process_group(0); // son propre groupe : on peut balayer ses petits-enfants a l'arret, sans jamais viser un nom
    let enfant = cmd.spawn()?; #[cfg(windows)] crate::windows::rattacher(&enfant);
    if let Some(p) = &c.pid_fichier {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, format!("{}\n", enfant.id()));
    }
    Ok(enfant)
}

/// Arret propre par PID : SIGTERM, attente de 3 s, puis SIGKILL du MEME pid, puis recolte (pas de zombie) ; enfin les
/// petits-enfants restes dans son groupe (le groupe porte le numero du processus : on vise un numero, jamais un nom).
#[cfg(unix)] fn arreter_enfant(mut e: Child) {
    let pid = e.id() as i32;
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let debut = Instant::now();
    let mut fini = false;
    while debut.elapsed() < Duration::from_secs(3) {
        if let Ok(Some(_)) = e.try_wait() {
            fini = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if !fini {
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = e.wait();
    }
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    thread::sleep(Duration::from_millis(60));
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}

impl Superviseur {
    pub fn demarrer(c: Config) -> std::io::Result<Superviseur> {
        let premier = lancer(&c)?;
        let etat = Arc::new(Mutex::new(Etat {
            enfant: Some(premier),
            pause: false,
            relances: VecDeque::new(),
            total_relances: 0,
            abandonne: false,
            prochain: None,
            lancements: 1,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (e2, s2) = (etat.clone(), stop.clone());
        let fil = thread::spawn(move || boucle(c, e2, s2));
        Ok(Superviseur { etat, stop, fil: Mutex::new(Some(fil)) })
    }
    pub fn pid(&self) -> Option<u32> {
        self.etat.lock().unwrap().enfant.as_ref().map(|e| e.id())
    }
    pub fn relances(&self) -> u32 {
        self.etat.lock().unwrap().total_relances
    }
    pub fn lancements(&self) -> u32 {
        self.etat.lock().unwrap().lancements
    }
    pub fn abandonne(&self) -> bool {
        self.etat.lock().unwrap().abandonne
    }
    pub fn en_pause(&self) -> bool {
        self.etat.lock().unwrap().pause
    }
    /// Pause : arrete le processus et ne le relance plus tant qu'on ne reprend pas.
    pub fn pause(&self) {
        let e = {
            let mut s = self.etat.lock().unwrap();
            s.pause = true;
            s.enfant.take()
        };
        if let Some(e) = e {
            arreter_enfant(e);
        }
    }
    pub fn reprendre(&self) {
        let mut s = self.etat.lock().unwrap();
        s.pause = false;
        s.abandonne = false;
        s.relances.clear();
        s.prochain = Some(Instant::now());
    }
    /// Arret definitif (idempotent) : coupe la surveillance, tue le processus par son PID, attend la fin du fil.
    pub fn arreter(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(f) = self.fil.lock().unwrap().take() {
            let _ = f.join();
        }
        let e = self.etat.lock().unwrap().enfant.take();
        if let Some(e) = e {
            arreter_enfant(e);
        }
    }
}
impl Drop for Superviseur {
    fn drop(&mut self) {
        self.arreter();
    }
}

fn boucle(c: Config, etat: Arc<Mutex<Etat>>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(25));
        let mut s = etat.lock().unwrap();
        if let Some(e) = s.enfant.as_mut() {
            if let Ok(Some(_)) = e.try_wait() {
                s.enfant = None; // recolte : pas de zombie
                if c.gardes.relancer && !s.pause {
                    s.prochain = Some(Instant::now() + c.delai_relance);
                }
            }
        }
        if s.enfant.is_none() && !s.pause && !s.abandonne {
            if let Some(t) = s.prochain {
                if Instant::now() >= t {
                    let now = Instant::now();
                    while let Some(&p) = s.relances.front() {
                        if now.duration_since(p) > c.fenetre {
                            s.relances.pop_front();
                        } else {
                            break;
                        }
                    }
                    if c.gardes.limite_relances && s.relances.len() >= c.max_relances {
                        s.abandonne = true; // boucle de plantages : on s'arrete et on le dit
                        s.prochain = None;
                        continue;
                    }
                    match lancer(&c) {
                        Ok(n) => {
                            s.enfant = Some(n);
                            s.relances.push_back(now);
                            s.total_relances += 1;
                            s.lancements += 1;
                            s.prochain = None;
                        }
                        Err(_) => s.prochain = Some(Instant::now() + c.delai_relance),
                    }
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn vivant(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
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
            thread::sleep(Duration::from_millis(20));
        }
        f()
    }

    #[test]
    fn demarre_un_processus_vivant() {
        let s = Superviseur::demarrer(cfg("/bin/sleep", &["600"])).unwrap();
        let pid = s.pid().unwrap();
        assert!(vivant(pid));
        s.arreter();
        assert!(!vivant(pid));
    }

    #[test]
    fn relance_un_processus_tue_de_l_exterieur() {
        let s = Superviseur::demarrer(cfg("/bin/sleep", &["600"])).unwrap();
        let p1 = s.pid().unwrap();
        unsafe { libc::kill(p1 as i32, libc::SIGKILL) };
        assert!(attendre(|| s.pid().map_or(false, |p| p != p1), 3000), "pas relance");
        let p2 = s.pid().unwrap();
        assert!(vivant(p2));
        assert_eq!(s.relances(), 1);
        s.arreter();
        assert!(!vivant(p2));
    }

    #[test]
    fn temoin_sans_la_garde_relancer_rien_ne_revient() {
        let mut c = cfg("/bin/sleep", &["600"]);
        c.gardes.relancer = false;
        let s = Superviseur::demarrer(c).unwrap();
        let p1 = s.pid().unwrap();
        unsafe { libc::kill(p1 as i32, libc::SIGKILL) };
        thread::sleep(Duration::from_millis(600));
        assert!(s.pid().is_none(), "temoin : sans la garde, le test de relance doit echouer");
        assert_eq!(s.relances(), 0);
    }

    #[test]
    fn la_boucle_de_plantages_s_arrete() {
        let s = Superviseur::demarrer(cfg("/usr/bin/false", &[])).unwrap();
        assert!(attendre(|| s.abandonne(), 4000));
        assert_eq!(s.relances(), 3, "3 relances puis abandon");
        assert!(s.pid().is_none());
    }

    #[test]
    fn temoin_sans_limite_la_boucle_continue() {
        let mut c = cfg("/usr/bin/false", &[]);
        c.gardes.limite_relances = false;
        let s = Superviseur::demarrer(c).unwrap();
        thread::sleep(Duration::from_millis(900));
        assert!(!s.abandonne());
        assert!(s.relances() > 3, "temoin : sans la limite, on depasse 3 relances ({})", s.relances());
        s.arreter();
    }

    #[test]
    fn pause_arrete_et_ne_relance_pas_puis_reprise() {
        let s = Superviseur::demarrer(cfg("/bin/sleep", &["600"])).unwrap();
        let p1 = s.pid().unwrap();
        s.pause();
        assert!(!vivant(p1));
        thread::sleep(Duration::from_millis(500));
        assert!(s.pid().is_none(), "en pause, rien ne doit repartir");
        s.reprendre();
        assert!(attendre(|| s.pid().is_some(), 3000));
        let p2 = s.pid().unwrap();
        assert!(vivant(p2) && p2 != p1);
        s.arreter();
        assert!(!vivant(p2));
    }

    #[test]
    fn l_arret_n_est_pas_suivi_d_une_relance_et_se_repete_sans_mal() {
        let s = Superviseur::demarrer(cfg("/bin/sleep", &["600"])).unwrap();
        let p = s.pid().unwrap();
        s.arreter();
        s.arreter();
        thread::sleep(Duration::from_millis(300));
        assert!(!vivant(p));
        assert!(s.pid().is_none());
    }

    #[test]
    fn un_processus_qui_ignore_sigterm_finit_par_sigkill() {
        // sh ignore TERM (trap vide) et dort : l'arret doit passer par SIGKILL apres 3 s, et recolter le processus
        let s = Superviseur::demarrer(cfg("/bin/sh", &["-c", "trap '' TERM; while true; do sleep 1; done"])).unwrap();
        thread::sleep(Duration::from_millis(300));
        let p = s.pid().unwrap();
        let debut = Instant::now();
        s.arreter();
        assert!(!vivant(p), "le processus tetu doit mourir");
        assert!(debut.elapsed() >= Duration::from_secs(2), "SIGTERM d'abord, SIGKILL apres l'attente");
    }
    #[test]
    fn les_petits_enfants_du_groupe_sont_balayes_a_l_arret() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("petit.pid");
        let script = format!("sleep 600 & echo $! > '{}'; wait", f.display());
        let s = Superviseur::demarrer(cfg("/bin/sh", &["-c", &script])).unwrap();
        assert!(attendre(|| f.exists() && !std::fs::read_to_string(&f).unwrap_or_default().trim().is_empty(), 3000));
        let petit: u32 = std::fs::read_to_string(&f).unwrap().trim().parse().unwrap();
        assert!(vivant(petit));
        s.arreter();
        assert!(attendre(|| !vivant(petit), 3000), "le petit-enfant ne doit pas rester orphelin");
    }

    #[test]
    fn dossier_journal_isolation_et_pid_sont_respectes() {
        let d = tempfile::tempdir().unwrap();
        let mut c = cfg("/bin/sh", &["-c", "echo \"ici=$(pwd) maison=$HOME secret=${FITRA_SECRET:-absent}\"; sleep 600"]);
        c.cwd = Some(d.path().to_path_buf());
        c.journal = Some(d.path().join("journaux/cockpit.log"));
        c.isole = true;
        c.env = vec![("HOME".into(), "/tmp/maison-virtuelle".into())];
        c.pid_fichier = Some(d.path().join("pid/cockpit.pid"));
        std::env::set_var("FITRA_SECRET", "ne-doit-pas-passer");
        let s = Superviseur::demarrer(c).unwrap();
        let pid = s.pid().unwrap();
        assert!(attendre(|| std::fs::read_to_string(d.path().join("journaux/cockpit.log")).map(|t| t.contains("ici=")).unwrap_or(false), 3000));
        let log = std::fs::read_to_string(d.path().join("journaux/cockpit.log")).unwrap();
        let reel = std::fs::canonicalize(d.path()).unwrap();
        assert!(log.contains(&format!("ici={}", reel.display())), "{log}");
        assert!(log.contains("maison=/tmp/maison-virtuelle"), "{log}");
        assert!(log.contains("secret=absent"), "isole : rien n'est herite de l'appli : {log}");
        assert_eq!(std::fs::read_to_string(d.path().join("pid/cockpit.pid")).unwrap().trim(), pid.to_string());
        s.arreter();
        std::env::remove_var("FITRA_SECRET");
    }
}

/// (0.1.3) L'enfant herite des sockets `sockets` (aux memes numeros) : apres le fork, FD_CLOEXEC est retire de CHACUNE (fcntl, sur ; aucune allocation).
#[cfg(unix)]
fn heriter(cmd: &mut Command, herites: &[Herite]) {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    if herites.is_empty() {
        return;
    }
    let fds: Vec<i32> = herites.iter().map(|h| match h { Herite::Socket(s) => s.as_raw_fd(), Herite::Fichier(f) => f.as_raw_fd() }).collect();
    unsafe {
        cmd.pre_exec(move || {
            for &fd in &fds {
                let f = libc::fcntl(fd, libc::F_GETFD);
                if f < 0 || libc::fcntl(fd, libc::F_SETFD, f & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------
// Le meme superviseur ; seul l'arret change de voie : l'objet Job de l'enfant (crate::windows). Tests : crate::windows::tests (CI).
#[cfg(windows)]
use crate::windows::arreter_enfant;

/// Sous Windows, le cockpit tourne dans WSL (sa tache planifiee et systemd le surveillent) : l'appli n'y a aucun processus a elle. Un
/// superviseur vide : pas de PID, rien a mettre en pause, a relancer ni a arreter (crate::windows::installateur).
#[cfg(windows)]
impl Superviseur {
    pub fn exterieur() -> Superviseur {
        let etat = Etat { enfant: None, pause: false, relances: VecDeque::new(), total_relances: 0, abandonne: false, prochain: None, lancements: 0 };
        Superviseur { etat: Arc::new(Mutex::new(etat)), stop: Arc::new(AtomicBool::new(true)), fil: Mutex::new(None) }
    }
}
