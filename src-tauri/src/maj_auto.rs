//! La mise a jour AUTOMATIQUE : quand chercher, le reglage de la personne, ce qu'on lui propose, et les phrases.
//! Pur (ni reseau, ni processus) ; seuls `lire` et `ecrire` touchent au disque (le reglage).
//!
//! Gardes (chacune a son temoin dans les tests) :
//!  1. reglage eteint = AUCUNE verification automatique (aucune connexion) ;
//!  2. premiere verification 2 min apres l'ouverture, puis 24 h apres la derniere (1 h apres un echec de reseau) ; une heure
//!     derniere « dans le futur » (horloge reculee) ne bloque pas les verifications ;
//!  3. un reglage illisible vaut « eteint » (la personne l'avait peut-etre eteint : on ne rallume pas a sa place) ; absent = allume ;
//!  4. une version ecartee (retour en arriere apres un echec de demarrage) n'est plus proposee automatiquement.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const PREMIER_DELAI_S: u64 = 120;
pub const PERIODE_S: u64 = 24 * 3600;
pub const REESSAI_RESEAU_S: u64 = 3600;

fn vrai() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Reglages {
    #[serde(default = "vrai")]
    pub auto: bool,
    /// Secondes depuis 1970 de la derniere verification (automatique ou manuelle).
    #[serde(default)]
    pub derniere_verification: Option<u64>,
    /// « a_jour » | « trouvee » | « refusee » | « reseau »
    #[serde(default)]
    pub dernier_resultat: Option<String>,
    #[serde(default)]
    pub version_ecartee: Option<String>,
}
impl Default for Reglages {
    fn default() -> Self {
        Reglages { auto: true, derniere_verification: None, dernier_resultat: None, version_ecartee: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resultat {
    AJour,
    Trouvee,
    Refusee,
    Reseau,
}
impl Resultat {
    pub fn nom(self) -> &'static str {
        match self {
            Resultat::AJour => "a_jour",
            Resultat::Trouvee => "trouvee",
            Resultat::Refusee => "refusee",
            Resultat::Reseau => "reseau",
        }
    }
}

/// Le dossier de la mise a jour : `~/Library/Application Support/life.fitra.logiciel/maj` (il existe avant toute installation, et la
/// desinstallation le retire deja : `desinstaller::restes_systeme`).
pub fn dossier(home: &Path) -> PathBuf {
    home.join(format!("Library/Application Support/{}/maj", crate::demarrage::ETIQUETTE))
}
pub fn fichier_reglages(dossier: &Path) -> PathBuf {
    dossier.join("reglages.json")
}

/// Le reglage : absent = allume (decision du proprietaire du projet) ; present mais illisible = ETEINT.
pub fn lire(dossier: &Path) -> Reglages {
    match std::fs::read_to_string(fichier_reglages(dossier)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Reglages::default(),
        Err(_) => Reglages { auto: false, ..Reglages::default() },
        Ok(t) => serde_json::from_str(&t).unwrap_or(Reglages { auto: false, ..Reglages::default() }),
    }
}

pub fn ecrire(dossier: &Path, r: &Reglages) -> std::io::Result<()> {
    crate::installation::ecrire_atomique(&fichier_reglages(dossier), &format!("{}\n", serde_json::to_string_pretty(r).unwrap_or_default()))
}

/// Quand la prochaine verification automatique est due (secondes depuis 1970), ou `None` : le reglage est eteint.
pub fn prochaine(r: &Reglages, ouverture: u64, maintenant: u64) -> Option<u64> {
    if !r.auto {
        return None;
    }
    let premiere = ouverture + PREMIER_DELAI_S;
    // une derniere verification « dans le futur » (horloge reculee) ne compte pas : sinon plus rien pendant des jours
    let suivante = match (r.derniere_verification.filter(|t| *t <= maintenant), r.dernier_resultat.as_deref()) {
        (Some(t), Some("reseau")) => t + REESSAI_RESEAU_S,
        (Some(t), _) => t + PERIODE_S,
        (None, _) => 0,
    };
    Some(premiere.max(suivante))
}

pub fn est_due(r: &Reglages, ouverture: u64, maintenant: u64) -> bool {
    prochaine(r, ouverture, maintenant).map(|t| maintenant >= t).unwrap_or(false)
}

pub fn noter(r: &mut Reglages, maintenant: u64, resultat: Resultat) {
    r.derniere_verification = Some(maintenant);
    r.dernier_resultat = Some(resultat.nom().to_string());
}

/// Proposer cette version ? Une version ecartee (retour en arriere) n'est plus proposee AUTOMATIQUEMENT ; a la demande, la personne
/// decide (la fenetre le lui dit).
pub fn a_proposer(version: &str, r: &Reglages, automatique: bool) -> bool {
    !(automatique && r.version_ecartee.as_deref() == Some(version))
}

// ---------- les phrases (fr, en, ar) : A VALIDER par le proprietaire du projet ----------
pub const LANGUES: [&str; 3] = ["fr", "en", "ar"];

/// Chaque phrase dans les trois langues, dans l'ordre de `LANGUES`. `{v}` = la version proposee, `{a}` = la version d'avant.
/// A VALIDER (proprietaire du projet) : toutes.
pub const TEXTES: &[(&str, [&str; 3])] = &[
    ("titre", ["Mise à jour de Fitra", "Fitra update", "تحديث Fitra"]),
    ("chercher", ["Chercher une mise à jour", "Check for an update", "البحث عن تحديث"]),
    ("auto", ["Chercher les mises à jour automatiquement", "Check for updates automatically", "البحث عن التحديثات تلقائيًا"]),
    (
        "auto_explication",
        [
            "Une fois par jour, Fitra demande à fitra.life s'il existe une nouvelle version. Rien n'est envoyé sur toi, et rien n'est installé sans ton accord.",
            "Once a day, Fitra asks fitra.life whether a new version exists. Nothing about you is sent, and nothing is installed without your consent.",
            "مرة واحدة في اليوم، يسأل Fitra موقع fitra.life إن كان هناك إصدار جديد. لا يُرسَل شيء عنك، ولا يُثبَّت شيء دون موافقتك.",
        ],
    ),
    ("en_cours", ["Je regarde sur fitra.life…", "Checking fitra.life…", "أبحث في fitra.life…"]),
    ("a_jour", ["Fitra est à jour.", "Fitra is up to date.", "Fitra محدَّث."]),
    ("prete", ["Fitra {v} est prête. Installer et relancer ?", "Fitra {v} is ready. Install and restart?", "Fitra {v} جاهز. هل تريد التثبيت وإعادة التشغيل؟"]),
    ("maintenant", ["Maintenant", "Now", "الآن"]),
    ("plus_tard", ["Plus tard", "Later", "لاحقًا"]),
    (
        "attente",
        [
            "Fitra termine ce qu'elle fait, puis se relance.",
            "Fitra is finishing what it is doing, then it will restart.",
            "ينهي Fitra ما يقوم به، ثم يعيد التشغيل.",
        ],
    ),
    ("occupee", ["Fitra est encore occupée : je réessaierai plus tard.", "Fitra is still busy: I will try again later.", "Fitra ما زال مشغولًا: سأحاول لاحقًا."]),
    (
        "refusee",
        [
            "Cette mise à jour n'a pas passé les vérifications : rien n'a été installé.",
            "This update did not pass the checks: nothing was installed.",
            "لم يجتز هذا التحديث عمليات التحقق: لم يُثبَّت أي شيء.",
        ],
    ),
    (
        "reseau",
        [
            "Je n'ai pas pu joindre fitra.life. Je réessaierai plus tard.",
            "I could not reach fitra.life. I will try again later.",
            "لم أتمكن من الوصول إلى fitra.life. سأحاول لاحقًا.",
        ],
    ),
    (
        "emplacement",
        [
            "Je ne peux pas remplacer Fitra là où elle se trouve. Télécharge la nouvelle version sur fitra.life et glisse-la dans Applications.",
            "I cannot replace Fitra where it is. Download the new version from fitra.life and drag it into Applications.",
            "لا يمكنني استبدال Fitra في مكانه الحالي. نزّل الإصدار الجديد من fitra.life واسحبه إلى مجلد التطبيقات.",
        ],
    ),
    ("telecharger", ["Ouvrir la page de téléchargement", "Open the download page", "فتح صفحة التنزيل"]),
    (
        "revenue",
        [
            "Fitra {v} n'a pas démarré sur ce Mac : Fitra est revenue à la version {a}. Rien n'est perdu.",
            "Fitra {v} did not start on this Mac: Fitra went back to version {a}. Nothing is lost.",
            "لم يبدأ Fitra {v} على هذا الجهاز: عاد Fitra إلى الإصدار {a}. لم يُفقد شيء.",
        ],
    ),
    ("installee", ["Fitra est passée à la version {v}.", "Fitra is now version {v}.", "أصبح Fitra في الإصدار {v}."]),
];

/// La phrase `cle` dans `langue` (fr si la langue est inconnue), avec `{v}` et `{a}` remplaces. Une cle inconnue rend la cle elle-meme.
pub fn texte(cle: &str, langue: &str, v: &str, a: &str) -> String {
    let i = LANGUES.iter().position(|l| *l == langue).unwrap_or(0);
    TEXTES.iter().find(|(k, _)| *k == cle).map(|(_, t)| t[i].replace("{v}", v).replace("{a}", a)).unwrap_or_else(|| cle.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3600;
    const T0: u64 = 1_800_000_000;

    #[test]
    fn la_premiere_verification_vient_deux_minutes_apres_l_ouverture() {
        let r = Reglages::default();
        assert!(r.auto, "allume par defaut (decision du proprietaire du projet)");
        assert_eq!(prochaine(&r, T0, T0), Some(T0 + 120));
        assert!(!est_due(&r, T0, T0 + 119));
        assert!(est_due(&r, T0, T0 + 120));
    }

    #[test]
    fn ensuite_toutes_les_24_heures_meme_apres_une_relance_de_l_appli() {
        let mut r = Reglages::default();
        noter(&mut r, T0 + 120, Resultat::AJour);
        assert_eq!(prochaine(&r, T0, T0 + 200), Some(T0 + 120 + 24 * H));
        // l'appli est relancee une heure plus tard : pas de nouvelle connexion avant les 24 h
        let ouverture = T0 + H;
        assert!(!est_due(&r, ouverture, ouverture + 121));
        assert!(est_due(&r, ouverture, T0 + 120 + 24 * H));
        // une verification ancienne de plusieurs jours : la prochaine attend quand meme les 2 min apres l'ouverture
        let ouverture = T0 + 10 * 24 * H;
        assert_eq!(prochaine(&r, ouverture, ouverture), Some(ouverture + 120));
    }

    #[test]
    fn un_echec_de_reseau_fait_reessayer_dans_une_heure_une_version_refusee_dans_24_heures() {
        let mut r = Reglages::default();
        noter(&mut r, T0, Resultat::Reseau);
        assert_eq!(prochaine(&r, T0 - 1000, T0), Some(T0 + H));
        noter(&mut r, T0, Resultat::Refusee);
        assert_eq!(prochaine(&r, T0 - 1000, T0), Some(T0 + 24 * H));
        noter(&mut r, T0, Resultat::Trouvee);
        assert_eq!(prochaine(&r, T0 - 1000, T0), Some(T0 + 24 * H));
    }

    #[test]
    fn reglage_eteint_aucune_verification_automatique_et_temoin() {
        let r = Reglages { auto: false, ..Reglages::default() };
        assert_eq!(prochaine(&r, T0, T0 + 365 * 24 * H), None);
        assert!(!est_due(&r, T0, T0 + 365 * 24 * H));
        // temoin : le meme reglage allume est du
        let r = Reglages { auto: true, ..r };
        assert!(est_due(&r, T0, T0 + 365 * 24 * H));
    }

    #[test]
    fn une_derniere_verification_dans_le_futur_ne_bloque_pas() {
        let mut r = Reglages::default();
        noter(&mut r, T0 + 30 * 24 * H, Resultat::AJour); // l'horloge a recule depuis
        assert_eq!(prochaine(&r, T0, T0), Some(T0 + 120));
    }

    #[test]
    fn le_reglage_absent_est_allume_illisible_est_eteint_et_il_se_relit() {
        let d = tempfile::tempdir().unwrap();
        let dos = d.path().join("maj");
        assert!(lire(&dos).auto, "absent : allume");
        std::fs::create_dir_all(&dos).unwrap();
        std::fs::write(fichier_reglages(&dos), "{pas du json").unwrap();
        assert!(!lire(&dos).auto, "illisible : eteint (on ne rallume pas a la place de la personne)");
        let mut r = Reglages { auto: false, ..Reglages::default() };
        noter(&mut r, T0, Resultat::AJour);
        ecrire(&dos, &r).unwrap();
        assert_eq!(lire(&dos), r);
        std::fs::write(fichier_reglages(&dos), "{}").unwrap();
        assert!(lire(&dos).auto, "un fichier sans le champ : allume");
        // une erreur de lecture qui n'est pas « absent » (ici, un dossier a la place du fichier) : eteint aussi
        let autre = d.path().join("maj2");
        std::fs::create_dir_all(fichier_reglages(&autre)).unwrap();
        assert!(!lire(&autre).auto, "illisible (pas « absent ») : eteint");
    }

    #[test]
    fn le_dossier_est_celui_que_la_desinstallation_retire() {
        let home = Path::new("/Users/<personne>");
        let d = dossier(home);
        assert!(crate::desinstaller::restes_systeme(home).iter().any(|r| d.starts_with(r)), "{d:?}");
    }

    #[test]
    fn une_version_ecartee_n_est_plus_proposee_automatiquement_et_temoin() {
        let r = Reglages { version_ecartee: Some("0.1.6".into()), ..Reglages::default() };
        assert!(!a_proposer("0.1.6", &r, true));
        assert!(a_proposer("0.1.6", &r, false), "a la demande, la personne decide");
        assert!(a_proposer("0.1.7", &r, true), "une version plus neuve est proposee");
        assert!(a_proposer("0.1.6", &Reglages::default(), true), "temoin : sans version ecartee, proposee");
    }

    #[test]
    fn chaque_phrase_existe_dans_les_trois_langues_sans_essai_local_ni_boucle_locale() {
        for (cle, t) in TEXTES {
            for (i, s) in t.iter().enumerate() {
                assert!(!s.trim().is_empty(), "{cle} vide en {}", LANGUES[i]);
                assert!(!s.contains("127.0.0.1") && !s.to_lowercase().contains("essai local") && !s.to_lowercase().contains("serveur local"), "{cle} : {s}");
            }
            assert_ne!(t[0], t[1], "{cle} : l'anglais n'est pas le francais");
            assert!(t[2].chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)), "{cle} : l'arabe est en arabe");
            let marques = |s: &str| (s.contains("{v}"), s.contains("{a}"));
            assert!(t.iter().all(|s| marques(s) == marques(t[0])), "{cle} : les memes {{v}}/{{a}} dans les trois langues");
        }
        assert_eq!(texte("prete", "fr", "0.1.6", ""), "Fitra 0.1.6 est prête. Installer et relancer ?");
        assert_eq!(texte("prete", "xx", "0.1.6", ""), texte("prete", "fr", "0.1.6", ""), "langue inconnue : fr");
        assert!(texte("revenue", "ar", "0.1.6", "0.1.5").contains("0.1.5"));
        for cle in ["titre", "chercher", "auto", "prete", "maintenant", "plus_tard", "refusee", "reseau", "emplacement", "revenue", "occupee", "a_jour"] {
            assert!(TEXTES.iter().any(|(k, _)| *k == cle), "{cle} manque");
        }
    }
}
