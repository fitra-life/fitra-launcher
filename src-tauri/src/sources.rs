//! La table des telechargements : TOUT ce que l'installateur telecharge est ici (url, somme SHA-256, taille).
//! Rien d'autre n'est jamais telecharge. En essai, la table est remplacee par un fichier qui pointe vers un faux serveur
//! local (boucle locale) : memes gardes, memes sommes, petits paquets.
//!
//! Gardes (chacune a son temoin dans les tests) :
//!  1. une somme SHA-256 de 64 chiffres hexadecimaux, jamais un modele a remplir ;
//!  2. une taille declaree, plafonnee ;
//!  3. https obligatoire, sauf http vers la boucle locale (essais) ; pas d'identifiant dans l'adresse ;
//!  4. une destination relative, sans `..`, sans chemin absolu ;
//!  5. des identifiants uniques, et tous les paquets requis presents.
use crate::maj::est_boucle_locale;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

pub const TAILLE_MAX: u64 = 20 * 1024 * 1024 * 1024;
pub const PAQUETS_REQUIS: [&str; 5] = ["node", "python", "ollama", "code", "deps"];

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Paquet {
    pub id: String,
    pub url: String,
    pub sha256: String,
    pub taille: u64,
    /// Nombre de dossiers de tete retires a l'extraction (comme `tar --strip-components`).
    #[serde(default)]
    pub strip: u32,
    /// Dossier d'arrivee, relatif au dossier Fitra.
    pub dest: String,
    /// Fichier qui doit exister une fois extrait (sinon le paquet est refuse).
    #[serde(default)]
    pub verifie: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Blob {
    pub url: String,
    pub sha256: String,
    pub taille: u64,
}

/// Un modele pour Ollama : des blobs nommes par leur somme, et le manifeste qui les relie (ecrit par nous).
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Modele {
    pub nom: String,
    pub tag: String,
    pub manifeste: serde_json::Value,
    pub blobs: Vec<Blob>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Table {
    pub version: u32,
    pub plateforme: String,
    /// Le profil du cousin (doit exister dans le `profils.json` du code installe).
    pub profil: String,
    /// Les environnements Python a creer, relatifs a `Desktop/anamnese` (leurs paquets viennent de `deps`).
    #[serde(default)]
    pub venvs: Vec<String>,
    pub paquets: Vec<Paquet>,
    #[serde(default)]
    pub modele: Option<Modele>,
}

#[derive(Debug, PartialEq)]
pub enum ErreurSources {
    Illisible(String),
    VersionOuPlateforme(String),
    SommeInvalide { id: String, somme: String },
    TailleInvalide { id: String, taille: u64 },
    UrlRefusee { id: String, raison: String },
    DestinationRefusee { id: String, dest: String },
    IdEnDouble(String),
    PaquetManquant(String),
    NomRefuse(String),
}
impl std::fmt::Display for ErreurSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

pub fn somme_valide(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Une destination relative : « /etc » est refusee par sa composante vide (avant le premier `/`), « a//b » aussi.
pub fn destination_valide(d: &str) -> bool {
    !d.is_empty()
        && !d.contains('\\')
        && !d.contains('\0')
        && d.split('/').all(|c| !c.is_empty() && c != ".." && c != ".")
}

/// Garde 3 : https, ou http vers la boucle locale seulement ; pas d'identifiant (`user@`) qui change l'hote reel.
pub fn url_permise(url: &str) -> Result<(), String> {
    if url.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'"' || b == b'\'' || b == b'\\') {
        return Err("caracteres interdits dans l'adresse".into());
    }
    let (https, reste) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("l'adresse doit commencer par https://".into());
    };
    let autorite = reste.split(['/', '?', '#']).next().unwrap_or("");
    if autorite.is_empty() {
        return Err("hote vide".into());
    }
    if autorite.contains('@') {
        return Err("identifiant dans l'adresse".into());
    }
    if https {
        return Ok(());
    }
    let hote = if let Some(fin) = autorite.find(']') { &autorite[..=fin] } else { autorite.rsplit_once(':').map(|(h, _)| h).unwrap_or(autorite) };
    if est_boucle_locale(hote) {
        Ok(())
    } else {
        Err(format!("http n'est permis que vers la boucle locale : {hote}"))
    }
}

fn nom_simple(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-') && !s.starts_with('.')
}

impl Table {
    pub fn depuis_texte(t: &str) -> Result<Table, ErreurSources> {
        let table: Table = serde_json::from_str(t).map_err(|e| ErreurSources::Illisible(e.to_string()))?;
        table.valider()?;
        Ok(table)
    }
    pub fn depuis_fichier(f: &Path) -> Result<Table, ErreurSources> {
        let t = std::fs::read_to_string(f).map_err(|e| ErreurSources::Illisible(format!("{} : {e}", f.display())))?;
        Self::depuis_texte(&t)
    }
    pub fn paquet(&self, id: &str) -> Option<&Paquet> {
        self.paquets.iter().find(|p| p.id == id)
    }
    /// Octets a telecharger au total (pour la barre et le controle d'espace).
    pub fn total_octets(&self) -> u64 {
        self.paquets.iter().map(|p| p.taille).sum::<u64>() + self.modele.as_ref().map(|m| m.blobs.iter().map(|b| b.taille).sum::<u64>()).unwrap_or(0)
    }
    pub fn valider(&self) -> Result<(), ErreurSources> {
        if self.version != 1 || self.plateforme != "mac-arm64" {
            return Err(ErreurSources::VersionOuPlateforme(format!("version {} plateforme {}", self.version, self.plateforme)));
        }
        if !nom_simple(&self.profil) {
            return Err(ErreurSources::NomRefuse(self.profil.clone()));
        }
        for v in &self.venvs {
            if !destination_valide(v) {
                return Err(ErreurSources::DestinationRefusee { id: "venvs".into(), dest: v.clone() });
            }
        }
        let mut vus = HashSet::new();
        for p in &self.paquets {
            if !vus.insert(p.id.clone()) {
                return Err(ErreurSources::IdEnDouble(p.id.clone()));
            }
            controle(&p.id, &p.url, &p.sha256, p.taille)?;
            // un paquet ne s'installe que dans « programmes/<son id> » : une faute de frappe (« maison ») effacerait la memoire
            if !destination_valide(&p.dest) || p.dest != format!("programmes/{}", p.id) {
                return Err(ErreurSources::DestinationRefusee { id: p.id.clone(), dest: p.dest.clone() });
            }
            if let Some(v) = &p.verifie {
                if !destination_valide(v) {
                    return Err(ErreurSources::DestinationRefusee { id: p.id.clone(), dest: v.clone() });
                }
            }
        }
        for requis in PAQUETS_REQUIS {
            if !vus.contains(requis) {
                return Err(ErreurSources::PaquetManquant(requis.into()));
            }
        }
        if let Some(m) = &self.modele {
            if !nom_simple(&m.nom) || !nom_simple(&m.tag) {
                return Err(ErreurSources::NomRefuse(format!("{}:{}", m.nom, m.tag)));
            }
            for b in &m.blobs {
                controle(&format!("modele:{}", &b.sha256.get(..12).unwrap_or("?")), &b.url, &b.sha256, b.taille)?;
            }
        }
        Ok(())
    }
}

fn controle(id: &str, url: &str, somme: &str, taille: u64) -> Result<(), ErreurSources> {
    if !somme_valide(somme) {
        return Err(ErreurSources::SommeInvalide { id: id.into(), somme: somme.into() });
    }
    if taille == 0 || taille > TAILLE_MAX {
        return Err(ErreurSources::TailleInvalide { id: id.into(), taille });
    }
    url_permise(url).map_err(|raison| ErreurSources::UrlRefusee { id: id.into(), raison })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn somme_bidon(c: char) -> String {
        std::iter::repeat(c).take(64).collect()
    }
    pub fn paquet(id: &str) -> Paquet {
        Paquet { id: id.into(), url: format!("http://127.0.0.1:4999/{id}.tgz"), sha256: somme_bidon('a'), taille: 10, strip: 0, dest: format!("programmes/{id}"), verifie: None }
    }
    pub fn table() -> Table {
        Table { version: 1, plateforme: "mac-arm64".into(), profil: "cousin".into(), venvs: vec![], paquets: PAQUETS_REQUIS.iter().map(|i| paquet(i)).collect(), modele: None }
    }

    #[test]
    fn une_table_correcte_passe() {
        assert_eq!(table().valider(), Ok(()));
        let texte = serde_json::to_string(&table()).unwrap();
        assert!(Table::depuis_texte(&texte).is_ok());
    }

    #[test]
    fn une_somme_a_remplir_ou_trop_courte_ou_en_majuscules_est_refusee_et_temoin() {
        for mauvaise in ["A_REMPLIR_A_LA_RELEASE", "", &somme_bidon('a')[..63], &somme_bidon('A'), &somme_bidon('g')] {
            let mut t = table();
            t.paquets[0].sha256 = mauvaise.into();
            assert!(matches!(t.valider(), Err(ErreurSources::SommeInvalide { .. })), "{mauvaise}");
        }
        assert!(somme_valide(&somme_bidon('0'))); // temoin : une vraie somme passe
    }

    #[test]
    fn une_taille_nulle_ou_demesuree_est_refusee() {
        for taille in [0, TAILLE_MAX + 1] {
            let mut t = table();
            t.paquets[1].taille = taille;
            assert!(matches!(t.valider(), Err(ErreurSources::TailleInvalide { .. })), "{taille}");
        }
        let mut t = table();
        t.paquets[1].taille = TAILLE_MAX;
        assert_eq!(t.valider(), Ok(())); // temoin : la limite elle-meme passe
    }

    #[test]
    fn http_hors_boucle_locale_et_identifiant_sont_refuses_et_temoin() {
        for url in [
            "http://example.com/x.tgz",
            "http://127.0.0.1.evil.com/x.tgz",
            "http://127.0.0.1@evil.example/x.tgz",
            "https://user:mdp@nodejs.example/x.tgz",
            "ftp://nodejs.org/x.tgz",
            "https://nodejs.org/a b.tgz",
            "https:///x.tgz",
            "file:///etc/passwd",
        ] {
            assert!(url_permise(url).is_err(), "{url}");
        }
        for url in ["https://nodejs.org/dist/x.tgz", "https://nodejs.example/x.tgz", "http://127.0.0.1:4999/x.tgz", "http://localhost:80/x", "http://[::1]:8080/x"] {
            assert!(url_permise(url).is_ok(), "{url}");
        }
        let mut t = table();
        t.paquets[0].url = "http://example.com/node.tgz".into();
        assert!(matches!(t.valider(), Err(ErreurSources::UrlRefusee { .. })));
    }

    #[test]
    fn une_destination_qui_sort_du_dossier_est_refusee_et_temoin() {
        for d in ["../hors", "programmes/../../hors", "/etc", "", "a//b", "./x", "a\\b"] {
            let mut t = table();
            t.paquets[2].dest = d.into();
            assert!(matches!(t.valider(), Err(ErreurSources::DestinationRefusee { .. })), "{d}");
        }
        assert!(destination_valide("programmes/node")); // temoin
    }

    #[test]
    fn une_destination_hors_de_programmes_slash_id_est_refusee_et_temoin() {
        for d in ["maison", "maison/Desktop/anamnese", "programmes", "programmes/autre", "modeles", "programmes/deps/../../maison"] {
            let mut t = table();
            t.paquets[4].dest = d.into(); // « deps »
            assert!(matches!(t.valider(), Err(ErreurSources::DestinationRefusee { .. })), "{d}");
        }
        let mut t = table();
        t.paquets[4].dest = "programmes/deps".into();
        assert_eq!(t.valider(), Ok(())); // temoin
    }

    #[test]
    fn destination_valide_refuse_directement_les_composantes_dangereuses() {
        for d in ["../hors", "a/../b", "/etc", "a//b", "./x", "a/./b", "", "a\\b", "a/"] {
            assert!(!destination_valide(d), "{d:?}");
        }
        assert!(destination_valide("programmes/node") && destination_valide("bin/node") && destination_valide(".venv"));
    }

    #[test]
    fn le_fichier_verifie_et_les_environnements_python_sont_controles_eux_aussi() {
        let mut t = table();
        t.paquets[0].verifie = Some("../../maison/Desktop/anamnese/data/memory.db".into());
        assert!(matches!(t.valider(), Err(ErreurSources::DestinationRefusee { .. })));
        let mut t = table();
        t.venvs = vec!["../../hors".into()];
        assert!(matches!(t.valider(), Err(ErreurSources::DestinationRefusee { .. })));
        let mut t = table();
        t.paquets[0].verifie = Some("bin/node".into());
        t.venvs = vec![".venv".into(), "jarvis/.venv".into()];
        assert_eq!(t.valider(), Ok(())); // temoin
    }

    #[test]
    fn un_paquet_requis_manquant_ou_en_double_est_refuse() {
        let mut t = table();
        t.paquets.retain(|p| p.id != "ollama");
        assert_eq!(t.valider(), Err(ErreurSources::PaquetManquant("ollama".into())));
        let mut t = table();
        t.paquets.push(paquet("node"));
        assert_eq!(t.valider(), Err(ErreurSources::IdEnDouble("node".into())));
    }

    #[test]
    fn une_autre_plateforme_ou_version_est_refusee() {
        let mut t = table();
        t.plateforme = "mac-x86_64".into();
        assert!(matches!(t.valider(), Err(ErreurSources::VersionOuPlateforme(_))));
        let mut t = table();
        t.version = 2;
        assert!(matches!(t.valider(), Err(ErreurSources::VersionOuPlateforme(_))));
    }

    #[test]
    fn un_modele_aux_noms_dangereux_est_refuse() {
        let mut t = table();
        t.modele = Some(Modele { nom: "../x".into(), tag: "12b".into(), manifeste: serde_json::json!({}), blobs: vec![] });
        assert!(matches!(t.valider(), Err(ErreurSources::NomRefuse(_))));
        t.modele = Some(Modele { nom: "gemma4".into(), tag: "12b-it-q4_K_M".into(), manifeste: serde_json::json!({}), blobs: vec![Blob { url: "https://registry.ollama.ai/x".into(), sha256: somme_bidon('b'), taille: 5 }] });
        assert_eq!(t.valider(), Ok(()));
        assert_eq!(t.total_octets(), 5 * 10 + 5);
    }

    #[test]
    fn la_table_de_production_est_remplie_pour_cette_version_et_valide_telle_quelle() {
        let f = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sources.production.json");
        let texte = std::fs::read_to_string(&f).unwrap();
        // remplie a la Release (scripts/fabriquer-paquets-release.sh) : valide TELLE QUELLE, sommes et tailles des deux paquets comprises
        let t = Table::depuis_texte(&texte).expect("la table de la Release doit etre valide telle quelle");
        assert!(t.paquets.iter().all(|p| p.url.starts_with("https://")));
        // le code et les dependances : la version de CETTE appli, en .tar.xz (le /usr/bin/tar de macOS lit xz seul, pas zstd), sur fitra.life
        let v = env!("CARGO_PKG_VERSION");
        assert_eq!(t.paquet("code").unwrap().url, format!("https://fitra.life/telechargements/{v}/fitra-code-{v}.tar.xz"));
        assert_eq!(t.paquet("deps").unwrap().url, format!("https://fitra.life/telechargements/{v}/fitra-deps-{v}-mac-arm64.tar.xz"));
        for id in ["code", "deps"] {
            let p = t.paquet(id).unwrap();
            assert!(somme_valide(&p.sha256) && p.taille > 1_000_000, "{id} : {} {}", p.sha256, p.taille);
        }
        // la video viendra par une mise a jour (pas de verrou) : pas son venv dans cette version
        assert_eq!(t.venvs, vec![".venv".to_string(), "jarvis/.venv".to_string()]);
        assert!(t.paquet("python").unwrap().url.starts_with("https://github.com/astral-sh/python-build-standalone/"));
        assert!(t.paquet("ollama").unwrap().url.starts_with("https://github.com/ollama/ollama/"));
        assert!(t.paquet("node").unwrap().url.starts_with("https://nodejs.org/"));
        let m = t.modele.as_ref().unwrap();
        assert!(m.blobs.iter().all(|b| b.url.starts_with("https://registry.ollama.ai/") && somme_valide(&b.sha256)));
        // le manifeste verbatim cite exactement les blobs qu'on telecharge
        let digests: Vec<String> = m.manifeste["layers"].as_array().unwrap().iter().map(|l| l["digest"].as_str().unwrap().replace("sha256:", "")).collect();
        for d in &digests {
            assert!(m.blobs.iter().any(|b| &b.sha256 == d), "blob manquant : {d}");
        }
    }

    #[test]
    fn aucune_adresse_des_releases_github_de_fitra_dans_le_code_la_table_les_pages_ni_les_scripts() {
        let interdit = concat!("github.com/", "fitra-life");
        let racine = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut fichiers: Vec<std::path::PathBuf> = vec![racine.join("../sources.production.json"), racine.join("../scripts/table-production.py"), racine.join("build.rs"), racine.join("tauri.conf.json")];
        for dossier in ["src", "../ui", "../empaquetage"] {
            for e in std::fs::read_dir(racine.join(dossier)).unwrap().flatten() {
                if e.path().is_file() {
                    fichiers.push(e.path());
                }
            }
        }
        let mut vus = 0;
        for f in &fichiers {
            if let Ok(t) = std::fs::read_to_string(f) {
                vus += 1;
                assert!(!t.contains(interdit), "{} contient une adresse des Releases GitHub de Fitra", f.display());
            }
        }
        assert!(vus >= 20, "le controle a bien lu des fichiers ({vus})");
    }
}
