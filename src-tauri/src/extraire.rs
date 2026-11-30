//! Extraction d'une archive (tar, tar.gz) par `/usr/bin/tar`, sans jamais laisser un dossier a moitie extrait.
//!  - la liste des entrees est lue AVANT : un chemin absolu ou un `..` refuse tout l'archive ;
//!  - on extrait dans un dossier voisin `<dest>.extraction`, on controle le fichier attendu, puis on le met en place ;
//!  - un marqueur `.fitra-paquet` (la somme de l'archive) rend l'extraction idempotente.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const MARQUEUR: &str = ".fitra-paquet";

#[derive(Clone, Copy)]
pub struct Gardes {
    pub chemins: bool,
    pub verifie: bool,
    /// Seuls des fichiers, des dossiers et des liens qui restent dans l'archive : jamais un FIFO ni un fichier special.
    pub types: bool,
}
impl Default for Gardes {
    fn default() -> Self {
        Gardes { chemins: true, verifie: true, types: true }
    }
}

#[derive(Debug, PartialEq)]
pub enum ErreurExtraction {
    CheminDangereux(String),
    /// FIFO, peripherique, ou tout autre type que fichier, dossier, lien.
    FichierSpecial(String),
    /// Un lien (symbolique ou dur) qui pointe hors de ce qu'on extrait.
    LienSortant(String),
    FichierAttenduAbsent(String),
    Tar(String),
    Disque(String),
}
impl std::fmt::Display for ErreurExtraction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

pub fn deja_extrait(dest: &Path, somme: &str, verifie: Option<&str>) -> bool {
    fs::read_to_string(dest.join(MARQUEUR)).map(|s| s.trim() == somme).unwrap_or(false) && verifie.map(|v| dest.join(v).exists()).unwrap_or(true)
}

fn entree_dangereuse(nom: &str) -> bool {
    let n = nom.trim_start_matches("./");
    n.starts_with('/') || n.split('/').any(|c| c == "..") || n.contains('\0') || n.contains('\\')
}

pub fn voisin(dest: &Path, suffixe: &str) -> PathBuf {
    let mut nom = dest.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    nom.push(suffixe);
    dest.with_file_name(nom)
}

fn lien_sort(nom: &str, cible: &str, strip: u32) -> bool {
    if cible.starts_with('/') {
        return true;
    }
    // la place du lien APRES le retrait des `strip` premiers dossiers : c'est la qu'il vivra, et la qu'il ne doit pas sortir
    let comps: Vec<&str> = nom.trim_start_matches("./").trim_end_matches('/').split('/').filter(|c| !c.is_empty() && *c != ".").collect();
    let apres: Vec<&str> = comps.iter().skip(strip as usize).copied().collect();
    if apres.is_empty() {
        return false;
    }
    let mut pile: Vec<&str> = apres[..apres.len() - 1].to_vec();
    for c in cible.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if pile.pop().is_none() {
                    return true;
                }
            }
            x => pile.push(x),
        }
    }
    false
}

/// Garde « types » : `tar -tvf` donne le type de chaque entree (premiere lettre). Fichier, dossier, lien : oui ; FIFO (`p`),
/// peripherique (`c`, `b`) et tout le reste : l'archive est refusee. Un lien symbolique ne doit pas sortir de ce qu'on extrait, un
/// lien dur ne doit etre ni absolu ni contenir `..`.
fn verifier_types(archive: &Path, strip: u32) -> Result<(), ErreurExtraction> {
    let lister = |option: &str| -> Result<String, ErreurExtraction> {
        let o = Command::new("/usr/bin/tar").arg(option).arg(archive).stdin(Stdio::null()).output().map_err(|e| ErreurExtraction::Tar(e.to_string()))?;
        if !o.status.success() {
            return Err(ErreurExtraction::Tar(String::from_utf8_lossy(&o.stderr).trim().to_string()));
        }
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    };
    let (noms, detail) = (lister("-tf")?, lister("-tvf")?);
    let (noms, detail): (Vec<&str>, Vec<&str>) = (noms.lines().collect(), detail.lines().collect());
    if noms.len() != detail.len() {
        return Err(ErreurExtraction::Tar("la liste des entrees et leur detail ne correspondent pas".into()));
    }
    for (nom, ligne) in noms.iter().zip(detail.iter()) {
        match ligne.chars().next() {
            Some('-') | Some('d') => {}
            Some('l') => {
                let cible = ligne.rsplit_once(" -> ").map(|(_, c)| c).unwrap_or("");
                if lien_sort(nom, cible, strip) {
                    return Err(ErreurExtraction::LienSortant(format!("{nom} -> {cible}")));
                }
            }
            Some('h') => {
                let cible = ligne.rsplit_once(" link to ").map(|(_, c)| c).unwrap_or("");
                if cible.starts_with('/') || cible.split('/').any(|c| c == "..") {
                    return Err(ErreurExtraction::LienSortant(format!("{nom} link to {cible}")));
                }
            }
            _ => return Err(ErreurExtraction::FichierSpecial(nom.to_string())),
        }
    }
    Ok(())
}

pub fn extraire(archive: &Path, dest: &Path, strip: u32, verifie: Option<&str>, somme: &str, g: Gardes) -> Result<(), ErreurExtraction> {
    if deja_extrait(dest, somme, verifie) {
        return Ok(());
    }
    if g.chemins {
        let liste = Command::new("/usr/bin/tar").arg("-tf").arg(archive).stdin(Stdio::null()).output().map_err(|e| ErreurExtraction::Tar(e.to_string()))?;
        if !liste.status.success() {
            return Err(ErreurExtraction::Tar(String::from_utf8_lossy(&liste.stderr).trim().to_string()));
        }
        for l in String::from_utf8_lossy(&liste.stdout).lines() {
            if entree_dangereuse(l) {
                return Err(ErreurExtraction::CheminDangereux(l.to_string()));
            }
        }
    }
    if g.types {
        verifier_types(archive, strip)?;
    }
    let tmp = voisin(dest, ".extraction");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| ErreurExtraction::Disque(e.to_string()))?;
    let sortie = Command::new("/usr/bin/tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&tmp)
        .arg("--strip-components")
        .arg(strip.to_string())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| ErreurExtraction::Tar(e.to_string()))?;
    if !sortie.status.success() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(ErreurExtraction::Tar(String::from_utf8_lossy(&sortie.stderr).trim().to_string()));
    }
    if g.verifie {
        if let Some(v) = verifie {
            if !tmp.join(v).exists() {
                let _ = fs::remove_dir_all(&tmp);
                return Err(ErreurExtraction::FichierAttenduAbsent(v.to_string()));
            }
        }
    }
    fs::write(tmp.join(MARQUEUR), format!("{somme}\n")).map_err(|e| ErreurExtraction::Disque(e.to_string()))?;
    if dest.exists() {
        fs::remove_dir_all(dest).map_err(|e| ErreurExtraction::Disque(e.to_string()))?;
    }
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(|e| ErreurExtraction::Disque(e.to_string()))?;
    }
    fs::rename(&tmp, dest).map_err(|e| ErreurExtraction::Disque(e.to_string()))
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// Un tar minimal ecrit a la main (en-tetes de 512 octets) : permet de fabriquer des noms et des TYPES que `tar` refuserait d'ecrire.
    pub fn tar_a_la_main(entrees: &[(&str, &[u8])]) -> Vec<u8> {
        let v: Vec<(&str, u8, &str, &[u8])> = entrees.iter().map(|(n, c)| (*n, b'0', "", *c)).collect();
        tar_a_types(&v)
    }
    /// (nom, type POSIX, cible du lien, contenu) ; types : '0' fichier, '5' dossier, '2' lien symbolique, '1' lien dur,
    /// '6' FIFO, '3' peripherique caractere, '4' peripherique bloc.
    pub fn tar_a_types(entrees: &[(&str, u8, &str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (nom, type_, lien, contenu) in entrees {
            let mut h = [0u8; 512];
            h[..nom.len()].copy_from_slice(nom.as_bytes());
            h[100..107].copy_from_slice(b"0000755");
            h[108..115].copy_from_slice(b"0000000");
            h[116..123].copy_from_slice(b"0000000");
            let taille = if *type_ == b'0' { contenu.len() } else { 0 };
            let t = format!("{:011o}", taille);
            h[124..135].copy_from_slice(t.as_bytes());
            h[136..147].copy_from_slice(b"00000000000");
            h[156] = *type_;
            h[157..157 + lien.len()].copy_from_slice(lien.as_bytes());
            h[257..262].copy_from_slice(b"ustar");
            h[263..265].copy_from_slice(b"00");
            h[148..156].copy_from_slice(b"        ");
            let somme: u32 = h.iter().map(|&b| b as u32).sum();
            let s = format!("{:06o}\0 ", somme);
            h[148..156].copy_from_slice(s.as_bytes());
            out.extend_from_slice(&h);
            if taille > 0 {
                out.extend_from_slice(contenu);
                out.extend(std::iter::repeat(0u8).take((512 - contenu.len() % 512) % 512));
            }
        }
        out.extend(std::iter::repeat(0u8).take(1024));
        out
    }
    pub fn ecrire_archive(dossier: &Path, nom: &str, entrees: &[(&str, &[u8])]) -> PathBuf {
        let p = dossier.join(nom);
        fs::File::create(&p).unwrap().write_all(&tar_a_la_main(entrees)).unwrap();
        p
    }

    #[test]
    fn extrait_avec_strip_et_pose_le_marqueur() {
        let d = tempfile::tempdir().unwrap();
        let a = ecrire_archive(d.path(), "n.tar", &[("node-v1/bin/node", b"#!/bin/sh\n"), ("node-v1/LICENSE", b"x")]);
        let dest = d.path().join("programmes/node");
        extraire(&a, &dest, 1, Some("bin/node"), "abc", Gardes::default()).unwrap();
        assert!(dest.join("bin/node").exists() && dest.join("LICENSE").exists());
        assert!(deja_extrait(&dest, "abc", Some("bin/node")));
        assert!(!voisin(&dest, ".extraction").exists());
    }

    #[test]
    fn un_chemin_qui_sort_du_dossier_refuse_toute_l_archive_et_temoin() {
        let d = tempfile::tempdir().unwrap();
        for mauvais in ["../evil.txt", "/tmp/evil.txt", "ok/../../evil.txt"] {
            let a = ecrire_archive(d.path(), "m.tar", &[("bon/fichier", b"a"), (mauvais, b"b")]);
            let dest = d.path().join("hors/dest");
            let r = extraire(&a, &dest, 0, None, "s", Gardes::default());
            assert!(matches!(r, Err(ErreurExtraction::CheminDangereux(_))), "{mauvais} : {r:?}");
            assert!(!dest.exists(), "rien n'est extrait quand l'archive est refusee");
        }
        // temoin : sans la garde la liste n'est pas lue (le test ci-dessus prouve donc la garde)
        let a = ecrire_archive(d.path(), "m.tar", &[("bon/fichier", b"a"), ("../evil.txt", b"b")]);
        let g = Gardes { chemins: false, verifie: true, types: true };
        let r = extraire(&a, &d.path().join("hors2/dest"), 0, None, "s", g);
        assert!(!matches!(r, Err(ErreurExtraction::CheminDangereux(_))));
    }

    #[test]
    fn un_fichier_attendu_absent_refuse_le_paquet_et_ne_laisse_rien_et_temoin() {
        let d = tempfile::tempdir().unwrap();
        let a = ecrire_archive(d.path(), "p.tar", &[("autre/chose", b"x")]);
        let dest = d.path().join("programmes/python");
        let r = extraire(&a, &dest, 0, Some("bin/python3"), "s", Gardes::default());
        assert_eq!(r, Err(ErreurExtraction::FichierAttenduAbsent("bin/python3".into())));
        assert!(!dest.exists() && !voisin(&dest, ".extraction").exists());
        let g = Gardes { chemins: true, verifie: false, types: true };
        assert!(extraire(&a, &dest, 0, Some("bin/python3"), "s", g).is_ok()); // temoin
    }

    #[test]
    fn deuxieme_extraction_ne_touche_a_rien_mais_une_autre_somme_remplace() {
        let d = tempfile::tempdir().unwrap();
        let a1 = ecrire_archive(d.path(), "1.tar", &[("x/f", b"un")]);
        let dest = d.path().join("c");
        extraire(&a1, &dest, 1, Some("f"), "s1", Gardes::default()).unwrap();
        fs::write(dest.join("f"), "modifie a la main").unwrap();
        extraire(&a1, &dest, 1, Some("f"), "s1", Gardes::default()).unwrap();
        assert_eq!(fs::read_to_string(dest.join("f")).unwrap(), "modifie a la main", "meme somme : idempotent, on ne touche pas");
        let a2 = ecrire_archive(d.path(), "2.tar", &[("x/f", b"deux")]);
        extraire(&a2, &dest, 1, Some("f"), "s2", Gardes::default()).unwrap();
        assert_eq!(fs::read_to_string(dest.join("f")).unwrap(), "deux");
    }

    #[test]
    fn une_archive_illisible_est_une_erreur_tar() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("faux.tgz");
        fs::write(&a, b"ceci n'est pas une archive").unwrap();
        assert!(matches!(extraire(&a, &d.path().join("x"), 0, None, "s", Gardes::default()), Err(ErreurExtraction::Tar(_))));
    }

    fn ecrire_types(dossier: &Path, nom: &str, entrees: &[(&str, u8, &str, &[u8])]) -> PathBuf {
        let p = dossier.join(nom);
        fs::File::create(&p).unwrap().write_all(&tar_a_types(entrees)).unwrap();
        p
    }

    #[test]
    fn un_fifo_un_peripherique_ou_un_autre_fichier_special_refuse_toute_l_archive_et_temoin() {
        let d = tempfile::tempdir().unwrap();
        // (un type inconnu est lu par tar comme un fichier ordinaire : sans danger)
        for (nom, type_) in [("fifo", b'6'), ("peripherique-caractere", b'3'), ("peripherique-bloc", b'4')] {
            let a = ecrire_types(d.path(), "s.tar", &[("x/bon", b'0', "", b"a"), (&format!("x/{nom}"), type_, "", b"")]);
            let dest = d.path().join(format!("dest-{nom}"));
            let r = extraire(&a, &dest, 1, None, "s", Gardes::default());
            assert!(matches!(&r, Err(ErreurExtraction::FichierSpecial(n)) if n.contains(nom)), "{nom} : {r:?}");
            assert!(!dest.exists(), "rien n'est extrait quand l'archive est refusee : {nom}");
        }
        // temoin : sans la garde le FIFO est extrait tel quel (donc le test ci-dessus prouve la garde)
        let a = ecrire_types(d.path(), "s.tar", &[("x/bon", b'0', "", b"a"), ("x/fifo", b'6', "", b"")]);
        let g = Gardes { chemins: true, verifie: true, types: false };
        let dest = d.path().join("dest-sans-garde");
        assert!(extraire(&a, &dest, 1, None, "s", g).is_ok());
        use std::os::unix::fs::FileTypeExt;
        assert!(fs::symlink_metadata(dest.join("fifo")).unwrap().file_type().is_fifo(), "le FIFO existe apres une extraction sans la garde");
    }

    #[test]
    fn un_lien_qui_sort_de_ce_qu_on_extrait_est_refuse_et_un_lien_interne_passe() {
        let d = tempfile::tempdir().unwrap();
        // refuses : cible absolue ; remonte au-dela de la racine extraite (avec strip 1, « ../../ » sort) ; lien dur absolu ou avec ..
        for (nom, type_, cible) in [("lien-abs", b'2', "/etc/passwd"), ("lien-sort", b'2', "../../dehors"), ("bin/lien-sort2", b'2', "../../../dehors"), ("bin/lien-sort3", b'2', "../../dehors"), ("dur-abs", b'1', "/etc/passwd"), ("dur-pp", b'1', "x/../../dehors")] {
            let a = ecrire_types(d.path(), "l.tar", &[("x/bon", b'0', "", b"a"), (&format!("x/{nom}"), type_, cible, b"")]);
            let dest = d.path().join(format!("dest-{}", nom.replace('/', "-")));
            let r = extraire(&a, &dest, 1, None, "s", Gardes::default());
            assert!(matches!(&r, Err(ErreurExtraction::LienSortant(_))), "{nom} -> {cible} : {r:?}");
            assert!(!dest.exists());
        }
        // acceptes : un lien relatif qui reste dans l'arbre (comme bin/npm -> ../lib/node_modules/npm/bin/npm-cli.js de Node)
        let a = ecrire_types(d.path(), "ok.tar", &[("x/lib/cli.js", b'0', "", b"1"), ("x/bin/npm", b'2', "../lib/cli.js", b""), ("x/bin/python", b'2', "python3", b""), ("x/bin/python3", b'0', "", b"2")]);
        let dest = d.path().join("dest-ok");
        assert!(extraire(&a, &dest, 1, None, "s", Gardes::default()).is_ok(), "les liens internes d'un vrai paquet passent");
        assert!(fs::symlink_metadata(dest.join("bin/npm")).unwrap().file_type().is_symlink());
    }
}
