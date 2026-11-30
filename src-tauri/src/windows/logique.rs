//! La logique PURE de la moitie Windows de Fitra : du texte seulement, aucun appel au systeme.
//!
//! Ce fichier se compile SEUL (il ne cite ni `crate::` ni `super::`) : on le teste sur un Mac sans aucune cible Windows,
//! `rustc --edition 2021 --test src-tauri/src/windows/logique.rs -o <dossier>/logique && <dossier>/logique`.
//! Dans l'appli, il n'est compile que pour Windows (`crate::windows::logique`), et ses tests tournent aussi dans la CI windows-2025.
//!
//! Les chemins sont traites comme du TEXTE Windows (et non par `std::path`) : sur un Mac, `Path::new("C:\\x").is_absolute()` est faux,
//! et un test fait avec `std::path` y prouverait autre chose que ce qui tournera sous Windows.

/// Un chemin Windows absolu : une lettre de lecteur suivie d'un separateur (`C:\` ou `C:/`), ou un chemin reseau (`\\serveur\partage`).
/// Jamais `C:x` (relatif au dossier courant du lecteur), ni `\x` (relatif au lecteur courant), ni un chemin vide.
pub fn est_absolu(p: &str) -> bool {
    let o = p.as_bytes();
    let lecteur = o.len() >= 3 && o[0].is_ascii_alphabetic() && o[1] == b':' && (o[2] == b'\\' || o[2] == b'/');
    // `\\serveur\partage` : deux separateurs puis un nom (pas `\\?\` ni `\\.\`, qui sont des prefixes du systeme, ni `\\` seul)
    let reseau = p.starts_with(r"\\") && p.len() > 2 && !p[2..].starts_with(['?', '.', '\\', '/']);
    lecteur || reseau
}

fn sans_separateur_final(p: &str) -> &str {
    let t = p.trim_end_matches(['\\', '/']);
    // `C:\` garde son separateur : `C:` seul serait relatif
    if t.len() == 2 && t.as_bytes()[1] == b':' && p.len() > 2 {
        &p[..3]
    } else {
        t
    }
}

fn joindre(base: &str, reste: &str) -> String {
    let b = sans_separateur_final(base);
    if b.ends_with(['\\', '/']) {
        format!("{b}{reste}")
    } else {
        format!("{b}\\{reste}")
    }
}

/// Le dossier de Fitra sous Windows : `%LOCALAPPDATA%\Fitra`, le meme que celui du script d'installation (`fitra-commun.ps1`).
/// A defaut d'un LOCALAPPDATA absolu : `%USERPROFILE%\AppData\Local\Fitra`. Sinon une chaine VIDE : les gardes refusent alors
/// d'agir (jamais un dossier relatif au dossier courant, comme le serait `Library/Application Support/Fitra` sans HOME).
pub fn dossier_fitra(localappdata: Option<&str>, userprofile: Option<&str>) -> String {
    match (localappdata.filter(|l| est_absolu(l)), userprofile.filter(|u| est_absolu(u))) {
        (Some(l), _) => joindre(l, "Fitra"),
        (None, Some(u)) => joindre(u, r"AppData\Local\Fitra"),
        (None, None) => String::new(),
    }
}

/// Le chemin COMPLET d'un outil de Windows (`schtasks.exe`, `PING.EXE`...) : `%SystemRoot%\System32\<nom>`. Jamais une recherche dans
/// le PATH (un `schtasks.exe` pose dans un dossier du PATH serait lance a la place). A defaut d'un SystemRoot absolu : `C:\Windows`.
pub fn outil_systeme(systemroot: Option<&str>, nom: &str) -> String {
    let racine = systemroot.filter(|s| est_absolu(s)).unwrap_or(r"C:\Windows");
    joindre(racine, &format!(r"System32\{nom}"))
}

/// Pour comparer deux chemins Windows : separateurs `\`, sans le prefixe `\\?\` (ni `\\?\UNC\`, rendu `\\`), sans `\` final,
/// en minuscules (Windows ne distingue pas la casse des noms de fichiers).
pub fn normaliser(p: &str) -> String {
    let p = p.replace('/', "\\");
    let p = if let Some(reste) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{reste}")
    } else if let Some(reste) = p.strip_prefix(r"\\?\") {
        reste.to_string()
    } else {
        p
    };
    sans_separateur_final(&p).to_lowercase()
}

/// Garde 4 du cockpit, sous Windows : l'executable d'un PID est-il sous `<dossier Fitra>\programmes\` ? Insensible a la casse et aux
/// separateurs. Un dossier voisin au nom qui commence pareil (`Fitra-ancien`) n'y est pas ; un chemin qui contient `..` ou `.` n'y est
/// jamais ; un dossier Fitra vide ou relatif : jamais.
pub fn est_sous_programmes(executable: &str, dossier_fitra: &str) -> bool {
    let (exe, fitra) = (normaliser(executable), normaliser(dossier_fitra));
    // un dossier Fitra relatif (« Fitra », ou « C: », relatif au dossier courant du lecteur) ne vaut jamais ; un executable qui
    // commence par un dossier absolu est absolu lui aussi
    if !est_absolu(&fitra) || exe.split('\\').any(|c| c == ".." || c == ".") {
        return false;
    }
    // apres `programmes\` il reste forcement un nom : `normaliser` retire tout separateur final
    let prefixe = format!(r"{fitra}\programmes\");
    exe.starts_with(&prefixe)
}

/// L'etat d'une tache planifiee, lu dans son XML (`schtasks /Query /TN <nom> /XML`). `Some(false)` seulement si le bloc `<Settings>`
/// dit `<Enabled>false</Enabled>` (le schema du Planificateur dit « vrai » par defaut, et les declencheurs ont leur propre `<Enabled>`
/// qui ne compte pas ici). `None` si ce n'est pas le XML d'une tache. Le texte peut arriver en UTF-16 (avec ou sans marque) ou en UTF-8.
pub fn tache_active(xml: &[u8]) -> Option<bool> {
    let texte = lire_texte(xml);
    if !texte.contains("<Task") {
        return None;
    }
    let reglages = texte.split("<Settings>").nth(1).and_then(|s| s.split("</Settings>").next()).unwrap_or("");
    let sans_espaces: String = reglages.chars().filter(|c| !c.is_whitespace()).collect();
    Some(!sans_espaces.contains("<Enabled>false</Enabled>"))
}

/// UTF-16 petit-boutiste (avec ou sans la marque FF FE : un octet nul sur deux le trahit), sinon UTF-8 (pertes remplacees).
fn lire_texte(o: &[u8]) -> String {
    let utf16 = o.starts_with(&[0xFF, 0xFE]) || (o.len() >= 4 && o.len() % 2 == 0 && o[1] == 0 && o[3] == 0);
    if utf16 {
        let debut = if o.starts_with(&[0xFF, 0xFE]) { 2 } else { 0 };
        let mots: Vec<u16> = o[debut..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&mots)
    } else {
        String::from_utf8_lossy(o).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(texte: &str, marque: bool) -> Vec<u8> {
        let mut v = if marque { vec![0xFF, 0xFE] } else { vec![] };
        for u in texte.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    /// Le XML d'une tache, reconstitue d'apres le schema du Planificateur (jamais lu sur une vraie machine ici).
    fn xml(reglage: &str, declencheur: &str) -> String {
        format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n  <Triggers>\r\n    <LogonTrigger>\r\n      {declencheur}\r\n    </LogonTrigger>\r\n  </Triggers>\r\n  <Settings>\r\n    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n    {reglage}\r\n  </Settings>\r\n  <Actions Context=\"Author\"><Exec><Command>wscript.exe</Command></Exec></Actions>\r\n</Task>\r\n")
    }

    #[test]
    fn un_chemin_absolu_a_une_lettre_et_un_separateur_ou_est_un_chemin_reseau() {
        for p in [r"C:\Users\Shared\x", "c:/Users/Shared/x", r"D:\", r"\\serveur\partage\x"] {
            assert!(est_absolu(p), "{p}");
        }
        for p in ["", "C:", "C:x", r"\Users\Shared\x", "Users", "./x", r"\\?", "/Users/Shared/x", "1:\\x"] {
            assert!(!est_absolu(p), "{p}");
        }
    }

    #[test]
    fn le_dossier_fitra_est_sous_localappdata_puis_sous_le_profil_et_jamais_relatif() {
        assert_eq!(dossier_fitra(Some(r"C:\Users\Shared\x\AppData\Local"), Some(r"C:\Users\Shared\x")), r"C:\Users\Shared\x\AppData\Local\Fitra");
        assert_eq!(dossier_fitra(Some(r"C:\Users\Shared\x\AppData\Local\"), None), r"C:\Users\Shared\x\AppData\Local\Fitra", "sans double separateur");
        assert_eq!(dossier_fitra(None, Some(r"C:\Users\Shared\x")), r"C:\Users\Shared\x\AppData\Local\Fitra", "a defaut de LOCALAPPDATA : le profil");
        assert_eq!(dossier_fitra(Some("AppData"), Some(r"C:\Users\Shared\x")), r"C:\Users\Shared\x\AppData\Local\Fitra", "un LOCALAPPDATA relatif est ignore");
        assert_eq!(dossier_fitra(Some(""), Some("")), "", "rien d'absolu : vide, et les gardes refusent");
        assert_eq!(dossier_fitra(None, None), "");
        assert_eq!(dossier_fitra(Some("Library"), Some("x")), "", "jamais un dossier relatif au dossier courant");
    }

    #[test]
    fn un_outil_du_systeme_est_cherche_dans_system32_jamais_dans_le_path() {
        assert_eq!(outil_systeme(Some(r"C:\Windows"), "schtasks.exe"), r"C:\Windows\System32\schtasks.exe");
        assert_eq!(outil_systeme(Some(r"D:\WINNT\"), "PING.EXE"), r"D:\WINNT\System32\PING.EXE");
        assert_eq!(outil_systeme(None, "schtasks.exe"), r"C:\Windows\System32\schtasks.exe");
        assert_eq!(outil_systeme(Some("Windows"), "schtasks.exe"), r"C:\Windows\System32\schtasks.exe", "un SystemRoot relatif est ignore");
    }

    #[test]
    fn la_normalisation_unifie_separateurs_casse_et_prefixes() {
        assert_eq!(normaliser(r"C:/Users/Shared/X/AppData/"), r"c:\users\shared\x\appdata");
        assert_eq!(normaliser(r"\\?\C:\Users\Shared\x"), r"c:\users\shared\x");
        assert_eq!(normaliser(r"\\?\UNC\serveur\Partage\x"), r"\\serveur\partage\x");
        assert_eq!(normaliser(r"C:\Users\Élève"), r"c:\users\élève");
        assert_eq!(normaliser(r"C:\"), r"c:\", "la racine d'un lecteur garde son separateur");
        assert_eq!(normaliser("C:"), "c:", "sans separateur : rien n'est invente (et rien ne deborde)");
        assert_eq!(normaliser(""), "");
    }

    #[test]
    fn seul_un_executable_sous_programmes_du_dossier_fitra_est_a_nous_et_temoin() {
        let f = r"C:\Users\Shared\x\AppData\Local\Fitra";
        // temoins : les notres
        assert!(est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\programmes\ollama\ollama.exe", f));
        assert!(est_sous_programmes(r"c:\users\shared\X\appdata\local\fitra\Programmes\node\node.exe", f), "casse");
        assert!(est_sous_programmes(r"\\?\C:\Users\Shared\x\AppData\Local\Fitra\programmes\ollama\ollama.exe", f), "prefixe long");
        assert!(est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\programmes\ollama\ollama.exe", r"C:/Users/Shared/x/AppData/Local/Fitra/"), "separateurs");
        // jamais
        assert!(!est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra-ancien\programmes\ollama\ollama.exe", f), "dossier voisin au meme debut");
        assert!(!est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\programmes-vieux\ollama.exe", f), "programmes-vieux n'est pas programmes");
        assert!(!est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\ollama.exe", f), "a la racine du dossier, hors programmes");
        assert!(!est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\programmes", f), "le dossier lui-meme n'est pas un executable");
        assert!(!est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\programmes\..\..\Autre\x.exe", f), "remontee");
        assert!(!est_sous_programmes(r"C:\Users\Shared\x\AppData\Local\Fitra\programmes\.\x.exe", f), "composante point");
        assert!(!est_sous_programmes(r"C:\Windows\System32\PING.EXE", f), "un etranger");
        assert!(!est_sous_programmes(r"programmes\x.exe", ""), "dossier Fitra vide");
        assert!(!est_sous_programmes(r"Fitra\programmes\x.exe", "Fitra"), "dossier Fitra relatif");
        assert!(!est_sous_programmes(r"C:\programmes\x.exe", "C:"), "« C: » est relatif au dossier courant du lecteur");
        assert!(!est_sous_programmes("", f));
    }

    #[test]
    fn une_tache_desactivee_se_lit_dans_settings_et_pas_dans_ses_declencheurs_et_temoin() {
        let active = xml("<Enabled>true</Enabled>", "<Enabled>false</Enabled>");
        let desactivee = xml("<Enabled>false</Enabled>", "<Enabled>true</Enabled>");
        let par_defaut = xml("", "");
        for marque in [true, false] {
            assert_eq!(tache_active(&utf16(&active, marque)), Some(true), "un declencheur desactive ne desactive pas la tache");
            assert_eq!(tache_active(&utf16(&desactivee, marque)), Some(false), "temoin : la tache desactivee est vue");
            assert_eq!(tache_active(&utf16(&par_defaut, marque)), Some(true), "sans <Enabled> : vraie par defaut");
        }
        assert_eq!(tache_active(desactivee.as_bytes()), Some(false), "le meme texte en UTF-8");
        assert_eq!(tache_active(active.as_bytes()), Some(true));
        assert_eq!(tache_active(b"ERREUR : le systeme ne trouve pas le fichier specifie."), None, "pas une tache");
        assert_eq!(tache_active(b""), None);
    }
}
