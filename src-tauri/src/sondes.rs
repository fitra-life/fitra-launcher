//! Temoins issus de la relecture REVUE-MAC : ses sondes, reprises, plus celles de la correction. Chaque test
//! affirme le comportement SUR attendu ; il a ete ROUGE avant la correction (voir le rapport) et chaque garde qu'il protege a son
//! mutant dans `scripts/mutations.sh`.
use crate::cockpit::{self, Dossiers};
use crate::desinstaller::{nom_de_confirmation, ErreurDes, Mode, Rapport};
use crate::installation::tests::{lancer, monde, monde_avec};
use crate::installation::{installer, ErreurInstall, Entree};
use crate::sources::Paquet;
use crate::telecharger::tests::{serveur, somme_octets, url};
use crate::telecharger::{chemin_final, telecharger, ErreurTel, Gardes};
use std::fs;
use std::path::Path;

/// Les sondes de la relecture affirment la desinstallation COMPLETE : elles passent par « tout effacer » (le nom de l'IA tape tel qu'il est).
fn desinstaller(support: &Path, agents: &Path, home: &Path) -> Result<Rapport, ErreurDes> {
    crate::desinstaller::desinstaller(support, agents, home, &Mode::ToutEffacer { nom_tape: nom_de_confirmation(support) })
}
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const NOMMER: &str = r#"
import argparse, json, os, sys
a = argparse.ArgumentParser(); a.add_argument('--createur'); a.add_argument('--nom', default=''); a.add_argument('--metier', default='')
o = a.parse_args()
j = os.path.join(os.path.expanduser('~'), 'AIOS', 'jarvis'); os.makedirs(j, exist_ok=True)
json.dump({'paires': [], 'renommer': [['Origine', o.nom or 'IA']]}, open(os.path.join(j, 'filtre-identite.json'), 'w'))
json.dump({'nom': o.nom, 'createur': o.createur}, open(os.path.join(j, 'nom.json'), 'w'))
"#;

fn installer_dans(d: &Dossiers, table: &crate::sources::Table, createur: &str, home: &Path) -> Result<crate::installation::Installe, ErreurInstall> {
    let non = AtomicBool::new(false);
    crate::installation::tests::accepter_pour_essai(d, home);
    installer(&Entree { dossiers: d, table, createur, nom_ia: "", disque_libre_go: Some(50.0), annuler: &non, home }, &|_| {})
}

// ---------- 1. la base vivante : la desinstallation ne doit supprimer que ce qui est a Fitra (I-1, m1)

#[test]
fn sonde_p1_un_dossier_fitra_qui_existait_avec_les_donnees_d_un_autre_est_refuse_et_rien_n_est_efface() {
    let m = monde(true);
    // ~/Library/Application Support/Fitra existe deja (une autre appli nommee Fitra, ou l'utilisateur) et n'est pas a nous
    fs::create_dir_all(m.support()).unwrap();
    fs::write(m.support().join("donnees-d-une-autre-appli.txt"), "a eux").unwrap();
    let r = lancer(&m, "Camille", Some(50.0));
    assert!(matches!(&r, Err(ErreurInstall::Espace(t)) if t.contains("ne vient pas de moi")), "{r:?}");
    let home = m.racine.path();
    let rd = desinstaller(&m.support(), &home.join("agents"), home);
    assert!(matches!(rd, Err(ErreurDes::PasUnDossierFitra(_))), "{rd:?}");
    assert!(m.support().join("donnees-d-une-autre-appli.txt").exists(), "le fichier d'un autre, present AVANT l'installation, reste");
}

#[test]
fn sonde_p1b_un_dossier_fitra_qui_est_un_lien_vers_les_documents_est_refuse_et_les_documents_restent() {
    let m = monde(true);
    let documents = tempfile::tempdir().unwrap();
    fs::write(documents.path().join("important.txt"), "a garder").unwrap();
    std::os::unix::fs::symlink(documents.path(), m.support()).unwrap();
    let r = lancer(&m, "Camille", Some(50.0));
    assert!(matches!(&r, Err(ErreurInstall::Espace(t)) if t.contains("est un lien")), "{r:?}");
    let rd = desinstaller(&m.support(), &m.racine.path().join("agents"), m.racine.path());
    assert!(matches!(rd, Err(ErreurDes::Lien(_))), "{rd:?}");
    assert!(documents.path().join("important.txt").exists());
    assert!(!documents.path().join(".fitra-support").exists(), "aucun marqueur n'a ete pose dans la cible du lien");
}

#[test]
fn sonde_p2_un_lien_a_l_interieur_du_dossier_fitra_n_est_pas_suivi() {
    let home = tempfile::tempdir().unwrap();
    let s = home.path().join("Library/Application Support/Fitra");
    fs::create_dir_all(s.join("maison/Desktop/anamnese/data")).unwrap();
    fs::write(s.join(".fitra-support"), crate::espace::CONTENU_MARQUEUR).unwrap();
    let documents = home.path().join("Documents");
    fs::create_dir_all(&documents).unwrap();
    fs::write(documents.join("important.txt"), "a garder").unwrap();
    std::os::unix::fs::symlink(&documents, s.join("maison/Desktop/anamnese/data/lien")).unwrap();
    std::os::unix::fs::symlink(&documents, s.join("maison/lien-dossier")).unwrap();
    let r = desinstaller(&s, &home.path().join("agents"), home.path()).unwrap();
    assert!(r.dossier_supprime && !s.exists());
    assert!(documents.join("important.txt").exists(), "un lien interieur a ete suivi");
}

#[test]
fn sonde_p3_un_home_vide_ne_desactive_pas_la_garde_du_home() {
    let racine = tempfile::tempdir().unwrap();
    let home = racine.path().join("Users/exemple");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("photo.jpg"), "x").unwrap();
    fs::write(home.join(".fitra-support"), crate::espace::CONTENU_MARQUEUR).unwrap(); // un marqueur copie la par erreur
    let r = desinstaller(&home, &racine.path().join("agents"), Path::new(""));
    assert!(matches!(r, Err(ErreurDes::HomeInvalide(_))) && home.join("photo.jpg").exists(), "{r:?}");
}

// ---------- 2. les telechargements

#[test]
fn sonde_p5_un_part_trafique_n_est_jamais_accepte_et_la_relance_repart_proprement() {
    let o: Vec<u8> = (0..300_000usize).map(|i| ((i * 31 + 7) % 251) as u8).collect();
    let s = serveur(o.clone(), None, false);
    let dir = tempfile::tempdir().unwrap();
    let sum = somme_octets(&o);
    let part = chemin_final(dir.path(), "code", &sum).with_extension("part");
    let mut faux = o[..120_000].to_vec();
    faux[50] ^= 0xff; // le debut du .part est trafique (meme longueur)
    fs::write(&part, &faux).unwrap();
    let non = AtomicBool::new(false);
    let r = telecharger(&url(&s), "code", &sum, o.len() as u64, dir.path(), Gardes::default(), &non, &|_| {});
    assert_eq!(r, Err(ErreurTel::SommeFausse), "un .part trafique a ete accepte");
    assert!(!part.exists() && !chemin_final(dir.path(), "code", &sum).exists());
    let f = telecharger(&url(&s), "code", &sum, o.len() as u64, dir.path(), Gardes::default(), &non, &|_| {}).unwrap();
    assert_eq!(fs::read(&f).unwrap(), o);
    // et un .part PLUS GROS que prevu est jete avant toute reprise
    let s2 = serveur(o.clone(), None, false);
    let dir2 = tempfile::tempdir().unwrap();
    let part2 = chemin_final(dir2.path(), "code", &sum).with_extension("part");
    fs::write(&part2, vec![1u8; 400_000]).unwrap();
    let f2 = telecharger(&url(&s2), "code", &sum, o.len() as u64, dir2.path(), Gardes::default(), &non, &|_| {}).unwrap();
    assert_eq!(fs::read(&f2).unwrap(), o);
}

#[test]
fn sonde_p6_une_destination_de_paquet_hors_programmes_est_refusee_par_la_table_et_par_l_installateur() {
    let mut t = crate::sources::tests::table();
    t.paquets[4].dest = "maison".into(); // une faute de frappe dans une future table
    assert!(t.valider().is_err(), "une destination qui ecrase la maison (memoire, profil) est acceptee par la table");
    // meme si une table fautive arrivait jusque-la (construite a la main), l'installateur la revalide
    let mut m = monde(true);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m.support());
    fs::write(d.anamnese().join("data/memory.db"), b"MEMOIRE VIVANTE").unwrap();
    m.table.paquets[4].dest = "maison".into();
    let r = lancer(&m, "Camille", Some(50.0));
    assert!(matches!(r, Err(ErreurInstall::Sources(_))), "{r:?}");
    assert_eq!(fs::read(d.anamnese().join("data/memory.db")).unwrap(), b"MEMOIRE VIVANTE", "la memoire vivante n'a pas ete remplacee");
}

// ---------- 3. profil (I-2)

#[test]
fn sonde_p4_le_cockpit_ne_demarre_pas_si_le_profil_a_disparu() {
    let m = monde(true);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m.support());
    fs::remove_file(d.jarvis().join("profil-modules.json")).unwrap(); // le code retomberait alors sur « complet » (plateforme.js:42)
    let r = cockpit::demarrer(&d, &m.table, None, Duration::from_millis(300), None);
    assert!(matches!(r, Err(cockpit::ErreurDemarrage::ProfilInvalide(_))), "{:?}", r.err());
    assert!(!d.journaux().join("cockpit.log").exists(), "aucun cockpit n'a ete lance sans profil (il prendrait « complet », le profil de l'IA d'origine)");
}

#[test]
fn sonde_p4b_le_cockpit_ne_demarre_pas_si_le_profil_garde_n_existe_plus_dans_le_code() {
    let m = monde(true);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m.support());
    // une mise a jour du code a renomme le profil (le profil-modules.json garde, jamais ecrase, dit toujours « cousin »)
    fs::write(d.anamnese().join("plateforme/profils.json"), r#"{"profils":{"complet":{},"cousin-mac":{}}}"#).unwrap();
    let r = cockpit::demarrer(&d, &m.table, None, Duration::from_millis(300), None);
    assert!(matches!(r, Err(cockpit::ErreurDemarrage::ProfilInvalide(ref t)) if t.contains("n'existe plus")), "{:?}", r.err());
    assert!(!d.journaux().join("cockpit.log").exists());
}

#[test]
fn sonde_p4c_une_reinstallation_refuse_un_profil_garde_que_le_code_ne_connait_plus_ou_abime() {
    let m = monde(true);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m.support());
    for mauvais in [r#"{"profil": "ancien-profil"}"#, "pas du json", r#"{"profil": "complet"}"#] {
        fs::write(d.jarvis().join("profil-modules.json"), mauvais).unwrap();
        let r = installer_dans(&d, &m.table, "Camille", m.racine.path());
        assert!(matches!(&r, Err(ErreurInstall::Profil(_))), "{mauvais} : {r:?}");
        assert_eq!(fs::read_to_string(d.jarvis().join("profil-modules.json")).unwrap(), mauvais, "jamais remplace sans l'utilisateur");
    }
}

// ---------- 4. Ollama : pas de repli sur le 11434 d'un autre (m4) et une adresse lisible par le Python (I-3)

#[test]
fn sonde_p12_sans_ollama_le_cockpit_ne_doit_pas_viser_le_11434_d_un_autre() {
    let m = monde(true);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m.support());
    fs::remove_file(m.support().join("programmes/ollama/ollama")).unwrap();
    let r = cockpit::demarrer(&d, &m.table, None, Duration::from_secs(2), None);
    assert!(matches!(r, Err(cockpit::ErreurDemarrage::ProgrammeAbsent(_))), "{:?}", r.err());
    assert!(!d.journaux().join("cockpit.log").exists());
}

fn python_hote() -> &'static str {
    ["/usr/local/bin/python3", "/usr/bin/python3"].iter().find(|p| Path::new(p).exists()).copied().unwrap()
}

/// Joue la construction d'adresse du Python d'Anamnese : `f"{config.OLLAMA_HOST}/api/ps"` puis urlopen (daemon.py, engine.py).
fn python_lit_ollama(valeur: &str) -> (bool, String) {
    let code = "import os, urllib.request\nh = os.environ['OLLAMA_HOST']\nprint(urllib.request.urlopen(f\"{h}/api/ps\", timeout=3).read().decode())";
    let o = std::process::Command::new(python_hote()).args(["-I", "-c", code]).env_clear().env("OLLAMA_HOST", valeur).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

fn faux_ollama_qui_repond() -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for f in l.incoming().flatten() {
            let mut f = f;
            let mut tampon = [0u8; 1024];
            let _ = f.read(&mut tampon);
            let corps = "{\"models\":[]}";
            let _ = f.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corps}", corps.len()).as_bytes());
        }
    });
    port
}

#[test]
fn sonde_i3_l_adresse_d_ollama_du_cockpit_est_lue_par_le_python_d_anamnese_et_temoin() {
    let port = faux_ollama_qui_repond();
    let bonne = cockpit::adresse_ollama_client(port);
    assert!(bonne.starts_with("http://127.0.0.1:"), "{bonne}");
    let (ok, sortie) = python_lit_ollama(&bonne);
    assert!(ok && sortie.contains("models"), "le Python joint l'Ollama avec la valeur donnee au cockpit : {sortie}");
    // temoin : l'ancienne valeur (sans schema) casse exactement comme l'a montre la relecture
    let (ok_ancienne, sortie_ancienne) = python_lit_ollama(&format!("127.0.0.1:{port}"));
    assert!(!ok_ancienne && sortie_ancienne.contains("unknown url type"), "{sortie_ancienne}");
}

#[test]
fn sonde_i3b_le_vrai_code_d_anamnese_lit_la_valeur_telle_quelle_et_construit_ses_adresses_dessus() {
    // le code publie : la copie neutre (lue seulement), designee par FITRA_COPIE_NEUTRE ; sans elle, un chemin d'exemple absent : la sonde ne joue que la construction
    let copie = std::env::var("FITRA_COPIE_NEUTRE").unwrap_or_else(|_| format!("{}/exemple/copie-neutre", std::env::var("HOME").unwrap_or_default()));
    let anamnese = Path::new(&copie).join("anamnese");
    if !anamnese.join("config.py").exists() {
        eprintln!("sonde i3b : la copie neutre n'est pas la ({copie}) : seule la construction jouee plus haut est verifiee");
        return;
    }
    let valeur = cockpit::adresse_ollama_client(11500);
    let code = "import sys; sys.path.insert(0, sys.argv[1]); import config; print(config.OLLAMA_HOST)";
    let o = std::process::Command::new(python_hote()).args(["-I", "-c", code, &anamnese.to_string_lossy()]).env_clear().env("OLLAMA_HOST", &valeur).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), valeur, "config.py doit rendre la valeur du cockpit sans y toucher : {}", String::from_utf8_lossy(&o.stderr));
    // et les modules qui construisent leurs adresses le font par « {OLLAMA_HOST}/api/... » : un schema ajoute par eux casserait
    for f in ["daemon.py", "engine.py"] {
        let t = fs::read_to_string(anamnese.join(f)).unwrap_or_default();
        assert!(t.contains("OLLAMA_HOST") && !t.contains("\"http://\" + ") && !t.contains("f\"http://{config.OLLAMA_HOST"), "{f} ajoute son propre schema : l'adresse du cockpit ferait « http://http://... »");
    }
}

// ---------- 5. une mise a jour du code (somme differente) garde la memoire, le profil et les donnees ; une somme qui change reinstalle

#[test]
fn sonde_p9_une_mise_a_jour_du_code_garde_la_memoire_et_retire_l_ancien_code() {
    let m1 = monde(true);
    lancer(&m1, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m1.support());
    fs::write(d.anamnese().join("data/memory.db"), b"MEMOIRE VIVANTE").unwrap();
    fs::write(d.anamnese().join("data/souvenirs.jsonl"), b"{}\n").unwrap();
    fs::write(d.anamnese().join("etat.db"), b"etat").unwrap();
    fs::write(d.anamnese().join("ancien_module.py"), b"# n'existe plus dans la version 2").unwrap();
    fs::write(d.jarvis().join("profil-modules.json"), r#"{"profil": "cousin", "modules": {"voix": "mon-choix"}}"#).unwrap();
    let v2 = format!("{NOMMER}\n# version 2\n");
    let m2 = monde_avec(true, Some(&v2));
    assert_ne!(m1.table.paquet("code").unwrap().sha256, m2.table.paquet("code").unwrap().sha256);
    let r = installer_dans(&d, &m2.table, "Autre", m1.racine.path()).unwrap();
    assert!(r.memoire_gardee && r.profil_garde && r.sauvegarde.is_some());
    assert_eq!(fs::read(d.anamnese().join("data/memory.db")).unwrap(), b"MEMOIRE VIVANTE", "memoire touchee par la mise a jour du code");
    assert!(d.anamnese().join("data/souvenirs.jsonl").exists(), "les *.jsonl sont exclus du --delete");
    assert!(d.anamnese().join("etat.db").exists(), "les *.db sont exclus du --delete");
    assert!(fs::read_to_string(d.jarvis().join("profil-modules.json")).unwrap().contains("mon-choix"));
    assert!(fs::read_to_string(d.anamnese().join("naissance/nommer.py")).unwrap().contains("version 2"), "le nouveau code est en place");
    assert!(!d.anamnese().join("ancien_module.py").exists(), "l'ancien code est retire (--delete)");
}

#[test]
fn une_somme_qui_change_dans_la_table_fait_reinstaller_le_paquet_deja_installe() {
    let mut m = monde(true);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let d = Dossiers::nouveau(&m.support());
    let avant = fs::read_to_string(m.support().join("programmes/python/bin/python3")).unwrap();
    assert!(!avant.contains("version 2"));
    // la table pointe maintenant vers une autre version du paquet « python » (meme enveloppe, une ligne de plus)
    let reel = ["/usr/local/bin/python3", "/usr/bin/python3"].iter().find(|p| Path::new(p).exists()).copied().unwrap();
    let nouveau = crate::extraire::tests::tar_a_la_main(&[("python/bin/python3", format!("#!/bin/sh\n# version 2\nexec {reel} \"$@\"\n").as_bytes())]);
    let s2 = serveur(nouveau.clone(), None, false);
    m.table.paquets[1] = Paquet { id: "python".into(), url: url(&s2), sha256: somme_octets(&nouveau), taille: nouveau.len() as u64, strip: 1, dest: "programmes/python".into(), verifie: Some("bin/python3".into()) };
    m.serveurs.push(s2);
    lancer(&m, "Camille", Some(50.0)).unwrap();
    let apres = fs::read_to_string(m.support().join("programmes/python/bin/python3")).unwrap();
    assert!(apres.contains("version 2"), "la somme a change : le paquet doit etre retelecharge et remplace ({apres})");
    assert!(d.programme(&m.table, "python").join(".fitra-paquet").exists());
}
