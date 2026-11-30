//! Demarrage a l'ouverture de session : un LaunchAgent (fichier), en option. On n'appelle PAS launchctl :
//! le fichier suffit pour la prochaine ouverture de session, et le retirer suffit a tout defaire.
use std::fs;
use std::path::{Path, PathBuf};

pub const ETIQUETTE: &str = "life.fitra.logiciel";

pub fn chemin(dossier_agents: &Path) -> PathBuf {
    dossier_agents.join(format!("{ETIQUETTE}.plist"))
}
#[cfg(unix)] pub fn dossier_par_defaut() -> PathBuf {
    if let Some(d) = crate::essai::var("FITRA_LAUNCHAGENTS") {
        return PathBuf::from(d); // pour les essais : jamais le vrai dossier
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/LaunchAgents")
}
#[cfg(unix)] pub fn actif(dossier: &Path) -> bool {
    chemin(dossier).exists()
}
/// Le texte d'un plist (XML) : `&`, `<`, `>` et les guillemets du chemin sont echappes, sinon un chemin comme « /Users/Shared/a & b/ »
/// rendrait le fichier invalide et le demarrage a la session silencieusement mort.
pub fn echapper_xml(texte: &str) -> String {
    texte.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

#[cfg(unix)] pub fn activer(dossier: &Path, executable: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dossier)?;
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{ETIQUETTE}</string>\n<key>ProgramArguments</key><array><string>{}</string></array>\n<key>RunAtLoad</key><true/>\n</dict></plist>\n",
        echapper_xml(&executable.display().to_string())
    );
    fs::write(chemin(dossier), plist)
}
#[cfg(unix)] pub fn desactiver(dossier: &Path) -> std::io::Result<()> {
    match fs::remove_file(chemin(dossier)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn activer_puis_desactiver_ne_laisse_rien() {
        let d = tempfile::tempdir().unwrap();
        assert!(!actif(d.path()));
        activer(d.path(), Path::new("/Applications/Fitra.app/Contents/MacOS/fitra-logiciel")).unwrap();
        assert!(actif(d.path()));
        let t = fs::read_to_string(chemin(d.path())).unwrap();
        assert!(t.contains("RunAtLoad") && t.contains(ETIQUETTE));
        desactiver(d.path()).unwrap();
        assert!(!actif(d.path()));
        desactiver(d.path()).unwrap(); // idempotent
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
    }
    #[test]
    fn temoin_le_test_voit_un_element_laisse() {
        let d = tempfile::tempdir().unwrap();
        activer(d.path(), Path::new("/x")).unwrap();
        assert!(actif(d.path()), "temoin : sans desactiver, l'element reste (et le test precedent echouerait)");
    }

    #[test]
    fn le_chemin_de_l_executable_est_echappe_dans_le_plist_et_le_plist_reste_valide() {
        let d = tempfile::tempdir().unwrap();
        for chemin in ["/Applications/Fitra.app/Contents/MacOS/fitra-logiciel", "/Users/Shared/a & b/<Fitra> \"x\" 'y'/Fitra.app/Contents/MacOS/fitra-logiciel"] {
            activer(d.path(), Path::new(chemin)).unwrap();
            let f = chemin_vers(d.path());
            let sortie = std::process::Command::new("/usr/bin/plutil").args(["-lint"]).arg(&f).output().unwrap();
            assert!(sortie.status.success(), "plist invalide pour {chemin} : {}{}", String::from_utf8_lossy(&sortie.stdout), String::from_utf8_lossy(&sortie.stderr));
            // et il dit EXACTEMENT le chemin donne (une fois lu comme un plist, pas comme du texte)
            let json = std::process::Command::new("/usr/bin/plutil").args(["-convert", "json", "-o", "-"]).arg(&f).output().unwrap();
            let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
            assert_eq!(v["ProgramArguments"][0], chemin);
            assert_eq!(v["Label"], ETIQUETTE);
        }
    }
    fn chemin_vers(dossier: &Path) -> PathBuf {
        chemin(dossier)
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------
// Sous Windows, le demarrage a l'ouverture de session, ce sont les taches planifiees que pose windows/installer-fitra.ps1 (garder la
// distribution WSL eveillee, donc le cockpit ; Ollama avec le coeur local). L'appli n'en cree aucune : elle active ou desactive les
// siennes. Le `dossier` ne sert pas (il est vide). Tests : crate::windows::tests (CI, sans aucune tache reelle).

#[cfg(windows)]
pub fn dossier_par_defaut() -> PathBuf {
    PathBuf::new()
}

#[cfg(windows)]
pub fn actif(_dossier: &Path) -> bool {
    crate::windows::tache(crate::windows::TACHES[0]) == Some(true)
}

#[cfg(windows)]
pub fn activer(_dossier: &Path, _executable: &Path) -> std::io::Result<()> {
    if crate::windows::tache(crate::windows::TACHES[0]).is_none() {
        let texte = format!("La tache « {} » n'existe pas : c'est windows/installer-fitra.ps1 qui la pose. Rien n'a ete change.", crate::windows::TACHES[0]);
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, texte));
    }
    for t in crate::windows::TACHES {
        if crate::windows::tache(t).is_some() {
            crate::windows::changer_tache(t, true)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn desactiver(_dossier: &Path) -> std::io::Result<()> {
    for t in crate::windows::TACHES {
        if crate::windows::tache(t).is_some() {
            crate::windows::changer_tache(t, false)?;
        }
    }
    Ok(())
}
