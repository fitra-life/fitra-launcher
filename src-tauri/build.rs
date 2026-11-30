// la liste des cles publiques des mises a jour : le MEME analyseur que l'appli (src/cles_maj.rs, sans aucun paquet)
#[path = "src/cles_maj.rs"]
mod cles_maj;

fn main() {
    // `FITRA_MAJ_BASE` (adresse de base des mises a jour, reglable a la construction) doit etre en https : sinon la construction echoue
    println!("cargo:rerun-if-env-changed=FITRA_MAJ_BASE");
    if let Ok(b) = std::env::var("FITRA_MAJ_BASE") {
        let b = b.trim();
        if !b.is_empty() {
            let ok = b.starts_with("https://") && !b.ends_with('/') && !b.contains(char::is_whitespace) && !b["https://".len()..].split('/').next().unwrap_or("").contains('@') && b.len() > "https://".len();
            if !ok {
                panic!("FITRA_MAJ_BASE doit etre une adresse https sans « / » final ni identifiant (recu : {b})");
            }
        }
    }
    // `FITRA_MAJ_CLE` : la cle publique minisign des mises a jour, ou DEUX au plus (la principale et celle de secours, hors ligne),
    // separees par une virgule ou une ligne. Plus de deux, une cle mal formee ou deux fois la meme : la construction echoue.
    println!("cargo:rerun-if-env-changed=FITRA_MAJ_CLE");
    println!("cargo:rerun-if-changed=src/cles_maj.rs");
    if let Ok(c) = std::env::var("FITRA_MAJ_CLE") {
        if let Err(e) = cles_maj::analyser(&c) {
            panic!("FITRA_MAJ_CLE refusee : {e} (au plus 2 cles publiques minisign « RW… », separees par une virgule ou une ligne)");
        }
    }
    tauri_build::build()
}
