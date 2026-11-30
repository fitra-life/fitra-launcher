//! Le premier lancement : « J'ai 18 ans ou plus » (une declaration seule) et la charte (« Je m'engage »), deux gestes SEPARES.
//! Decision du proprietaire du projet : 18 ans partout ; sans ces deux gestes, le logiciel ne demarre pas.
//!
//! La porte est tenue ICI, cote Rust, pas seulement par la page (une page se contourne) : `installer`, `preparer_outil_de_mesure`
//! et `cockpit::demarrer` refusent tant que `valide` ne dit pas oui ; la ligne de commande passe par les memes fonctions.
//!
//! La charte n'est pas embarquee : l'appli la LIT sur fitra.life et verifie son SHA-256 (charte.rs). La fenetre ne peut accepter
//! que le texte que le Rust a lu et verifie dans cette session (`Declaration::sha256_vu`) ; la ligne de commande nomme la version, et
//! c'est l'empreinte de reference de cette version qui est gardee.
//! Ce qu'on garde : la version de la charte acceptee, la langue, le SHA-256 du texte vu, la date et deux booleens (« j'ai 18 ans ou
//! plus », « je m'engage »). JAMAIS un age ni une date de naissance. Les deux cases facultatives de la charte (qui ne concernent que l'IA hebergee) ne sont
//! plus demandees ici : elles le seront a l'inscription du compte heberge (decision du proprietaire du projet). Le fichier vit dans le dossier Fitra (cree par nous) et
//! part avec lui a la desinstallation : au prochain lancement la question est reposee.
//!
//! Gardes : rien n'est ecrit (pas meme le dossier Fitra) sans les DEUX gestes ; une version differente de la charte ne vaut plus ;
//! l'acceptation ne vaut que dans un dossier a nous (marque, ni lien) ; une acceptation illisible ou a moitie remplie ne vaut rien.
use crate::charte;
use crate::cockpit::Dossiers;
use crate::espace;
use crate::installation::{ecrire_atomique, horodatage};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const FICHIER: &str = "acceptation.json";
/// La table de la charte (metadonnees seules : version, adresses, empreintes), la MEME que celle que la page lit.
pub const CHARTE_JSON: &str = charte::META_JSON;
/// Les textes de l'ecran du premier lancement (18 ans, la charte : titres et boutons), la MEME source que la page.
pub const TEXTES_JSON: &str = include_str!("../../ui/premier-lancement.json");

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct Acceptation {
    pub version: String,
    /// Le SHA-256 du texte de la charte que la personne a eu sous les yeux (celui de la table pour sa langue). Un fichier sans
    /// empreinte ne vaut rien.
    #[serde(default)]
    pub sha256: String,
    /// « J'ai 18 ans ou plus » : une declaration, pas une verification.
    pub majeur: bool,
    /// « Je m'engage » : le geste de la charte.
    pub charte: bool,
    pub langue: String,
    pub date: String,
    /// « fenetre » ou « ligne-de-commande » (une personne qui lance la commande fait la declaration elle-meme).
    pub via: String,
}

#[derive(Debug, PartialEq)]
pub enum ErreurAcc {
    Majeur,
    Charte,
    /// `--accepter` doit NOMMER la version de la charte qu'il accepte, et c'est la version courante : sinon un script accepterait en
    /// silence toute charte future.
    Version { demandee: String, courante: String },
    /// La fenetre n'a pas lu et verifie la charte de cette langue dans cette session.
    CharteNonLue,
    /// Le texte vu n'est pas celui de cette version de la charte.
    CharteChangee,
    Langue(String),
    Espace(String),
    Disque(String),
}
impl std::fmt::Display for ErreurAcc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}
impl ErreurAcc {
    /// Une phrase pour l'ecran.
    pub fn message(&self) -> String {
        match self {
            ErreurAcc::Majeur => "Il faut déclarer avoir 18 ans ou plus pour continuer.".into(),
            ErreurAcc::Charte => "Il faut t'engager (« Je m'engage ») pour continuer.".into(),
            ErreurAcc::Version { demandee, courante } => {
                format!("La version de la charte acceptee (« {demandee} ») n'est pas la version courante (« {courante} ») : relis la charte, puis nomme la version courante.")
            }
            ErreurAcc::CharteNonLue => "Lis d'abord la charte : il faut Internet pour la lire et installer Fitra.".into(),
            ErreurAcc::CharteChangee => "La charte a changé : mets Fitra à jour.".into(),
            ErreurAcc::Langue(l) => format!("La charte n'existe pas dans la langue « {l} » (fr, en, ar)."),
            ErreurAcc::Espace(t) | ErreurAcc::Disque(t) => t.clone(),
        }
    }
}

pub struct Declaration<'a> {
    pub majeur: bool,
    pub charte: bool,
    pub langue: &'a str,
    pub via: &'a str,
    /// La version que la personne dit accepter. `None` : la fenetre (elle montre elle-meme le texte de la version courante).
    /// `Some` : la ligne de commande, qui doit la nommer ; une autre version que la courante est refusee.
    pub version_acceptee: Option<&'a str>,
    /// Le SHA-256 du texte que le Rust a lu et verifie (charte.rs) pour cette langue. Obligatoire pour la fenetre ; `None` n'est
    /// permis qu'avec une version nommee (la ligne de commande), et c'est alors l'empreinte de reference de cette version qui est gardee.
    pub sha256_vu: Option<&'a str>,
}

/// La version de la charte que cette appli presente (celle de `ui/charte.json`).
pub fn version_charte() -> String {
    charte::version()
}

fn maintenant() -> String {
    horodatage(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

/// Enregistre l'acceptation. Les DEUX gestes sont obligatoires ; sinon rien n'est ecrit, pas meme le dossier Fitra.
pub fn enregistrer(d: &Dossiers, home: &Path, decl: &Declaration) -> Result<(), ErreurAcc> {
    if let Some(v) = decl.version_acceptee {
        if v != version_charte() {
            return Err(ErreurAcc::Version { demandee: v.to_string(), courante: version_charte() });
        }
    }
    if !decl.majeur {
        return Err(ErreurAcc::Majeur);
    }
    if !decl.charte {
        return Err(ErreurAcc::Charte);
    }
    let version = version_charte();
    if version.is_empty() {
        return Err(ErreurAcc::Disque("Le texte de la charte est introuvable : je ne peux pas enregistrer ton engagement.".into()));
    }
    // le texte vu : celui que le Rust a lu et verifie (fenetre), ou la reference de la version nommee (ligne de commande)
    let attendue = charte::empreinte_attendue(decl.langue).ok_or_else(|| ErreurAcc::Langue(decl.langue.chars().take(8).collect()))?;
    match (decl.sha256_vu, decl.version_acceptee) {
        (Some(vu), _) if vu != attendue => return Err(ErreurAcc::CharteChangee),
        (None, None) => return Err(ErreurAcc::CharteNonLue),
        _ => {}
    }
    // le dossier Fitra est cree par nous (ou c'est le notre) : jamais adopte
    espace::prendre_le_dossier(d, home).map_err(ErreurAcc::Espace)?;
    let a = Acceptation {
        version,
        sha256: attendue,
        majeur: true,
        charte: true,
        langue: decl.langue.to_string(),
        date: maintenant(),
        via: decl.via.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(32).collect(),
    };
    let f = d.support.join(FICHIER);
    ecrire_atomique(&f, &serde_json::to_string_pretty(&a).unwrap_or_default()).map_err(|e| ErreurAcc::Disque(format!("Je ne peux pas enregistrer ton engagement dans {} : {e}", f.display())))?;
    #[cfg(unix)] use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)] let _ = fs::set_permissions(&f, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Lit l'acceptation, si elle est dans un dossier a nous.
pub fn lire(d: &Dossiers) -> Option<Acceptation> {
    let chez_nous = espace::porte_notre_marqueur(&d.support) && fs::symlink_metadata(&d.support).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false);
    if !chez_nous {
        return None;
    }
    serde_json::from_str(&fs::read_to_string(d.support.join(FICHIER)).ok()?).ok()
}

/// Vrai seulement si les deux gestes ont ete faits pour la version COURANTE de la charte, et que la preuve porte l'empreinte du texte
/// de cette version dans sa langue.
pub fn valide(d: &Dossiers) -> bool {
    lire(d).map(|a| a.majeur && a.charte && a.version == version_charte() && charte::empreinte_attendue(&a.langue).as_deref() == Some(a.sha256.as_str())).unwrap_or(false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// L'empreinte de reference d'une langue (celle que charte.rs exige du texte lu).
    fn sha(langue: &str) -> &'static str {
        Box::leak(charte::empreinte_attendue(langue).expect("langue de la table").into_boxed_str())
    }
    /// La fenetre, apres une lecture verifiee de la charte en francais.
    fn decl<'a>(majeur: bool, charte: bool) -> Declaration<'a> {
        Declaration { majeur, charte, langue: "fr", via: "fenetre", version_acceptee: None, sha256_vu: Some(sha("fr")) }
    }
    fn lieu() -> (tempfile::TempDir, Dossiers) {
        let home = tempfile::tempdir().unwrap();
        let d = Dossiers::nouveau(&home.path().join("Library/Application Support/Fitra"));
        (home, d)
    }

    #[test]
    fn la_version_est_la_1_0_de_fitra_life_et_elle_n_est_plus_provisoire() {
        assert_eq!(version_charte(), "1.0");
        let v: serde_json::Value = serde_json::from_str(CHARTE_JSON).unwrap();
        assert_eq!(v["provisoire"], serde_json::Value::Bool(false));
        assert_eq!(v["source"], "fitra.life/charte 1.0");
    }

    #[test]
    fn une_empreinte_fausse_une_charte_non_lue_ou_une_langue_inconnue_refusent_et_n_ecrivent_rien_et_temoin() {
        let (home, d) = lieu();
        let mut fausse = decl(true, true);
        fausse.sha256_vu = Some("0000000000000000000000000000000000000000000000000000000000000000");
        assert_eq!(enregistrer(&d, home.path(), &fausse), Err(ErreurAcc::CharteChangee));
        let mut autre_langue = decl(true, true);
        autre_langue.sha256_vu = Some(sha("en")); // le texte anglais vu, mais l'acceptation dit « fr »
        assert_eq!(enregistrer(&d, home.path(), &autre_langue), Err(ErreurAcc::CharteChangee));
        let mut non_lue = decl(true, true);
        non_lue.sha256_vu = None; // la fenetre sans lecture verifiee
        assert_eq!(enregistrer(&d, home.path(), &non_lue), Err(ErreurAcc::CharteNonLue));
        let mut inconnue = decl(true, true);
        inconnue.langue = "de";
        assert!(matches!(enregistrer(&d, home.path(), &inconnue), Err(ErreurAcc::Langue(_))));
        assert!(!d.support.exists(), "aucun de ces refus n'ecrit rien, pas meme le dossier");
        assert_eq!(ErreurAcc::CharteChangee.message(), "La charte a changé : mets Fitra à jour.");
        assert_eq!(enregistrer(&d, home.path(), &decl(true, true)), Ok(()), "temoin : le texte de la table, vu, passe");
    }

    #[test]
    fn la_preuve_porte_la_version_la_langue_et_l_empreinte_du_texte_vu_et_temoin() {
        for l in ["fr", "en", "ar"] {
            let (home, d) = lieu();
            let mut dec = decl(true, true);
            dec.langue = l;
            dec.sha256_vu = Some(sha(l));
            enregistrer(&d, home.path(), &dec).unwrap();
            let a = lire(&d).unwrap();
            assert_eq!((a.version.as_str(), a.langue.as_str(), a.sha256.as_str(), a.majeur, a.charte), ("1.0", l, sha(l), true, true));
            assert!(valide(&d));
            // une preuve dont l'empreinte a ete changee, ou effacee, ne vaut plus
            let f = d.support.join(FICHIER);
            let bon = fs::read_to_string(&f).unwrap();
            fs::write(&f, bon.replace(sha(l), &"f".repeat(64))).unwrap();
            assert!(!valide(&d), "{l} : empreinte changee");
            let mut sans: serde_json::Value = serde_json::from_str(&bon).unwrap();
            sans.as_object_mut().unwrap().remove("sha256");
            fs::write(&f, sans.to_string()).unwrap();
            assert!(!valide(&d), "{l} : sans empreinte");
            fs::write(&f, bon).unwrap();
            assert!(valide(&d), "{l} : temoin");
        }
        // la ligne de commande nomme la version : c'est l'empreinte de reference de cette version qui est gardee
        let (home, d) = lieu();
        let v = version_charte();
        let cli = Declaration { majeur: true, charte: true, langue: "ar", via: "ligne-de-commande", version_acceptee: Some(&v), sha256_vu: None };
        enregistrer(&d, home.path(), &cli).unwrap();
        assert_eq!(lire(&d).unwrap().sha256, sha("ar"));
    }

    #[test]
    fn sans_les_deux_gestes_rien_n_est_ecrit_pas_meme_le_dossier_et_temoin() {
        let (home, d) = lieu();
        assert_eq!(enregistrer(&d, home.path(), &decl(false, true)), Err(ErreurAcc::Majeur));
        assert_eq!(enregistrer(&d, home.path(), &decl(true, false)), Err(ErreurAcc::Charte));
        assert_eq!(enregistrer(&d, home.path(), &decl(false, false)), Err(ErreurAcc::Majeur));
        assert!(!d.support.exists(), "ni dossier, ni fichier : l'installateur n'a rien laisse");
        assert!(!valide(&d));
        assert_eq!(enregistrer(&d, home.path(), &decl(true, true)), Ok(()));
        assert!(valide(&d), "temoin : les deux gestes suffisent");
    }

    #[test]
    fn accepter_nomme_la_version_courante_ou_refuse_et_n_ecrit_rien_et_temoin() {
        let (home, d) = lieu();
        let courante = version_charte();
        for mauvaise in ["", "provisoire-autre", "9.9", &format!("{courante}-bis"), &format!("v{courante}"), &format!("{courante}0"), &format!(" {courante}")] {
            let mut dec = decl(true, true);
            dec.version_acceptee = Some(mauvaise);
            let r = enregistrer(&d, home.path(), &dec);
            assert!(matches!(&r, Err(ErreurAcc::Version { courante: c, .. }) if *c == courante), "{mauvaise:?} : {r:?}");
        }
        assert!(!d.support.exists(), "une version refusee n'ecrit rien, pas meme le dossier");
        assert!(ErreurAcc::Version { demandee: "x".into(), courante: courante.clone() }.message().contains(&courante));
        let mut bonne = decl(true, true);
        bonne.version_acceptee = Some(&courante);
        assert_eq!(enregistrer(&d, home.path(), &bonne), Ok(()), "temoin : la version courante nommee passe");
        assert!(valide(&d));
        assert_eq!(enregistrer(&d, home.path(), &decl(true, true)), Ok(()), "la fenetre (None) montre elle-meme le texte courant");
    }

    #[test]
    fn on_garde_la_declaration_et_jamais_l_age_ni_la_naissance() {
        let (home, d) = lieu();
        enregistrer(&d, home.path(), &decl(true, true)).unwrap();
        let brut: serde_json::Value = serde_json::from_str(&fs::read_to_string(d.support.join(FICHIER)).unwrap()).unwrap();
        let mut cles: Vec<&str> = brut.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        cles.sort();
        assert_eq!(cles, ["charte", "date", "langue", "majeur", "sha256", "version", "via"], "plus de cases a part : elles sont demandees a l'inscription du compte heberge");
        assert!(cles.iter().all(|c| !c.contains("age") && !c.contains("naissance") && !c.contains("birth")));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(d.support.join(FICHIER)).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn un_ancien_fichier_qui_gardait_les_deux_cases_reste_lisible_et_valide() {
        // les installations d'essai d'avant le retrait des deux cases ont un acceptation.json avec « plainte » et « controle » :
        // il se lit toujours (les cles en trop sont ignorees) et vaut toujours, tant que la version de la charte est la meme
        let (home, d) = lieu();
        enregistrer(&d, home.path(), &decl(true, true)).unwrap();
        let f = d.support.join(FICHIER);
        let mut v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&f).unwrap()).unwrap();
        v["plainte"] = serde_json::Value::Bool(true);
        v["controle"] = serde_json::Value::Bool(false);
        fs::write(&f, v.to_string()).unwrap();
        assert!(lire(&d).is_some() && valide(&d), "un ancien fichier avec les deux cases vaut encore");
    }

    #[test]
    fn une_autre_version_une_moitie_ou_un_fichier_abime_ne_valent_rien() {
        let (home, d) = lieu();
        enregistrer(&d, home.path(), &decl(true, true)).unwrap();
        let f = d.support.join(FICHIER);
        let bon = fs::read_to_string(&f).unwrap();
        fs::write(&f, bon.replace(&version_charte(), "version-ancienne")).unwrap();
        assert!(!valide(&d), "une nouvelle version de la charte : la question est reposee");
        fs::write(&f, bon.replace("\"majeur\": true", "\"majeur\": false")).unwrap();
        assert!(!valide(&d), "la declaration d'age manque");
        fs::write(&f, bon.replace("\"charte\": true", "\"charte\": false")).unwrap();
        assert!(!valide(&d), "l'engagement manque");
        fs::write(&f, "pas du json").unwrap();
        assert!(!valide(&d), "abime");
        fs::write(&f, bon).unwrap();
        assert!(valide(&d), "temoin : le bon fichier vaut");
    }

    #[test]
    fn l_acceptation_ne_vaut_que_dans_un_dossier_a_nous() {
        let (home, d) = lieu();
        enregistrer(&d, home.path(), &decl(true, true)).unwrap();
        let bon = fs::read_to_string(d.support.join(FICHIER)).unwrap();
        // un dossier d'un autre qui contiendrait un acceptation.json (sans notre marqueur) ne vaut rien
        let autre = Dossiers::nouveau(&home.path().join("Autre/Fitra"));
        fs::create_dir_all(&autre.support).unwrap();
        fs::write(autre.support.join(FICHIER), &bon).unwrap();
        assert!(!valide(&autre));
        // ni a travers un lien, meme vers un dossier marque
        let lien = Dossiers::nouveau(&home.path().join("Lien"));
        std::os::unix::fs::symlink(&d.support, &lien.support).unwrap();
        assert!(!valide(&lien));
    }

    #[test]
    fn un_dossier_fitra_d_un_autre_refuse_l_enregistrement() {
        let (home, d) = lieu();
        fs::create_dir_all(&d.support).unwrap();
        fs::write(d.support.join("a-eux.txt"), "x").unwrap();
        let r = enregistrer(&d, home.path(), &decl(true, true));
        assert!(matches!(&r, Err(ErreurAcc::Espace(t)) if t.contains("ne vient pas de moi")), "{r:?}");
        assert!(!d.support.join(FICHIER).exists());
    }

    // ---------- l'ecran (la page et son texte) : ce qui a ete decide, verifie dans les fichiers eux-memes

    const PAGE: &str = include_str!("../../ui/installateur.html");

    #[test]
    fn rien_n_est_precoche_ni_dans_la_page_ni_dans_son_script() {
        // aucune CASE n'est cochee d'avance (le choix par defaut de la desinstallation est un bouton radio, pas une case)
        for ligne in PAGE.lines().filter(|l| l.contains("<input") && l.contains("type=\"checkbox\"")) {
            assert!(!ligne.contains("checked"), "une case precochee : {ligne}");
        }
        assert!(!PAGE.contains(".checked = true") && !PAGE.contains(".checked=true") && !PAGE.contains("defaultChecked"), "le script ne coche rien lui-meme");
        let cases = PAGE.lines().filter(|l| l.contains("type=\"checkbox\"")).count();
        assert_eq!(cases, 1, "une seule case : « 18 ans ». Les deux cases a part de la charte (IA hebergee) sont demandees a l'inscription du compte heberge");
        for mort in ["case-plainte", "case-controle", "plainte-texte", "controle-texte", "cases-note", "plainte:", "controle:"] {
            assert!(!PAGE.contains(mort), "« {mort} » n'a plus rien a faire dans la page du logiciel local");
        }
    }

    #[test]
    fn l_ecran_est_dans_les_trois_langues_sans_texte_de_charte_ni_les_deux_cases_a_part() {
        let v: serde_json::Value = serde_json::from_str(TEXTES_JSON).unwrap();
        for l in ["fr", "en", "ar"] {
            let t = &v["langues"][l];
            for cle in ["nom", "majeur_titre", "majeur_texte", "majeur_case", "majeur_continuer", "majeur_quitter", "charte_titre", "engage", "refuse", "refus_texte", "charte_chargement", "charte_hors_ligne", "charte_changee", "reessayer", "lire_en_ligne", "retour", "arret_question", "arret_detail", "arreter", "continuer", "arret_en_cours"] {
                assert!(t[cle].as_str().map(|s| !s.trim().is_empty()).unwrap_or(false), "{l}.{cle} manque");
            }
            // le texte de la charte est lu sur fitra.life : ni ses points, ni un avis « provisoire » dans l'appli
            for retire in ["points", "points_titre", "provisoire", "texte"] {
                assert!(t.get(retire).is_none(), "{l}.{retire} : le texte de la charte n'est pas embarque");
            }
            for retire in ["plainte", "controle", "cases_note"] {
                assert!(t.get(retire).is_none(), "{l}.{retire} : les deux cases facultatives ne sont plus sur l'ecran du logiciel local");
            }
            assert!(t["majeur_case"].as_str().unwrap().contains("18"), "« 18 » en chiffres occidentaux : {l}");
        }
        assert_eq!(v["langues"]["ar"]["dir"], "rtl");
        assert!(v["langues"]["fr"]["majeur_case"].as_str().unwrap() == "J'ai 18 ans ou plus");
        assert_eq!(v["langues"]["fr"]["charte_hors_ligne"], "Il faut Internet pour lire la charte et installer Fitra.");
        assert_eq!(v["langues"]["fr"]["charte_changee"], "La charte a changé : mets Fitra à jour.");
    }

    #[test]
    fn aucun_chiffre_arabo_indien_aucun_mot_d_achat_aucune_note_de_redaction() {
        let tout = format!("{CHARTE_JSON}\n{TEXTES_JSON}\n{PAGE}");
        let interdits_chiffres: Vec<char> = tout.chars().filter(|c| ('\u{0660}'..='\u{0669}').contains(c) || ('\u{06F0}'..='\u{06F9}').contains(c)).collect();
        assert!(interdits_chiffres.is_empty(), "« 18 » et les autres nombres en chiffres occidentaux : {interdits_chiffres:?}");
        // « aucun mot d'achat » (regle des boutiques) : sur ce que l'ecran du premier lancement dit
        let texte = TEXTES_JSON.to_lowercase();
        for mot in ["achat", "acheter", "prix", "payer", "paiement", "abonnement", "forfait", "tarif", "chf", "€", "buy", "purchase", "price", "pay ", "payment", "subscription", "شراء", "سعر", "دفع", "اشتراك"] {
            assert!(!texte.contains(mot), "mot d'achat « {mot} » dans l'ecran du premier lancement");
        }
        assert!(!TEXTES_JSON.contains("[à confirmer") && !TEXTES_JSON.contains("[à décider"), "pas de note de redaction a l'ecran");
    }

    #[test]
    fn la_page_de_desinstallation_offre_trois_choix_et_garde_la_memoire_par_defaut() {
        let radios: Vec<&str> = PAGE.lines().filter(|l| l.contains("<input") && l.contains("type=\"radio\"")).collect();
        assert_eq!(radios.len(), 3, "trois choix : garder, exporter, tout effacer : {radios:?}");
        let (garder, exporter, tout) = (
            radios.iter().find(|l| l.contains("id=\"mode-garder\"")).expect("garder"),
            radios.iter().find(|l| l.contains("id=\"mode-exporter\"")).expect("exporter"),
            radios.iter().find(|l| l.contains("id=\"mode-tout\"")).expect("tout"),
        );
        assert!(garder.contains("checked") && garder.contains("value=\"garder\""), "« Garder ma memoire » est coche par defaut : {garder}");
        assert!(!exporter.contains("checked") && exporter.contains("disabled"), "« Exporter d'abord » est desactive tant que la Sauvegarde n'existe pas : {exporter}");
        assert!(!tout.contains("checked") && tout.contains("value=\"tout\""), "« Tout effacer » n'est jamais le choix par defaut : {tout}");
        assert_eq!(radios.iter().filter(|l| l.contains("checked")).count(), 1, "un seul choix coche");
        assert!(PAGE.contains("id=\"nom-confirme\"") && PAGE.contains("id=\"nom-a-taper\""), "le champ ou taper le nom de l'IA");
        assert!(PAGE.contains("Sauvegarde") && PAGE.contains("pas encore"), "la phrase qui dit pourquoi « Exporter d'abord » est desactive");
        let ligne_garder = PAGE.lines().find(|l| l.contains("id=\"mode-garder\"")).unwrap();
        assert!(ligne_garder.contains("conversations") && ligne_garder.contains("clé d'API") && ligne_garder.contains("ChatGPT") && ligne_garder.contains("OpenRouter") && ligne_garder.contains("à redonner"), "« Garder » promet l'etat ET dit que les cles (API, ChatGPT, OpenRouter) seront a redonner : {ligne_garder}");
        // l'etat du trousseau : la page DIT « le trousseau n'est pas prêt » au lieu de laisser un 500 au moment de coller une cle
        assert!(PAGE.contains("etat.trousseau") && PAGE.contains("!etat.trousseau.pret") && PAGE.contains("installe-sans-trousseau"), "la page dit que le trousseau n'est pas pret");
        // la page envoie le choix ET le nom tape au Rust, qui decide (une page se contourne)
        assert!(PAGE.contains("desinstaller_lancer") && PAGE.contains("nomTape") && PAGE.contains("mode:"), "la commande recoit le choix et le nom tape");
        assert!(PAGE.contains("desinstaller_etat"), "le nom de l'IA a taper vient du Rust");
    }

    #[test]
    fn la_page_lit_la_charte_par_le_rust_la_rend_en_texte_et_n_accepte_qu_apres_lecture() {
        assert!(PAGE.contains("invoke('charte_lire'"), "le texte vient du Rust (lu et verifie), pas d'un fichier de l'appli");
        for html in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "DOMParser"] {
            assert!(!PAGE.contains(html), "rendu en TEXTE seulement : « {html} »");
        }
        assert!(PAGE.contains("function rendreMarkdown") && PAGE.contains("textContent"));
        let bouton = PAGE.lines().find(|l| l.contains("id=\"engage\"")).unwrap();
        assert!(bouton.contains("disabled"), "« Je m'engage » est inactif tant que la charte n'est pas lue : {bouton}");
        for cle in ["charte_hors_ligne", "charte_changee", "reessayer", "lire_en_ligne", "charte_ouvrir_en_ligne", "premier-lancement.json"] {
            assert!(PAGE.contains(cle), "{cle}");
        }
        assert!(!PAGE.contains("charte-provisoire") && !PAGE.contains("t.points") && !PAGE.contains("t.provisoire"), "plus de texte provisoire embarque");
    }

    /// Les ecrans de la fenetre, dans l'ordre ou on les traverse (la page les declare tous en `<section id=...>`).
    const ECRANS: [&str; 11] = ["accueil", "majeur", "charte", "refus", "mesure", "verdict", "installation", "fini", "installe", "erreur", "desinstaller"];

    #[test]
    fn chaque_ecran_a_le_meme_bouton_retour_sauf_le_premier_la_fin_et_la_desinstallation() {
        // les sections de la page sont exactement celles qu'on attend : un ecran ajoute doit etre pense pour « Retour »
        let ids: Vec<&str> = PAGE.lines().filter_map(|l| l.strip_prefix("<section id=\"")).filter_map(|r| r.split('"').next()).collect();
        assert_eq!(ids, ECRANS, "les ecrans de la page");
        // UN seul bouton, en dehors de toute section et AVANT la premiere : donc a la meme place, avec le meme style, partout
        assert_eq!(PAGE.matches("id=\"retour\"").count(), 1, "un seul bouton « Retour »");
        let (i_bouton, i_premiere) = (PAGE.find("id=\"retour\"").unwrap(), PAGE.find("<section").unwrap());
        assert!(i_bouton < i_premiere, "le bouton est avant tous les ecrans, pas dans l'un d'eux");
        let ligne = PAGE.lines().find(|l| l.contains("id=\"retour\"")).unwrap();
        assert!(ligne.contains("class=\"secondaire retour\"") && ligne.contains("hidden"), "meme style que les boutons secondaires, cache jusqu'a ce qu'un ecran le permette : {ligne}");
        // les seuls ecrans sans « Retour » : le premier, la fin, « deja installe » et la desinstallation (son « Annuler » ferme la fenetre)
        assert!(PAGE.contains("const SANS_RETOUR = ['accueil', 'fini', 'installe', 'desinstaller'];"), "les ecrans sans « Retour »");
        // la page ne le montre que s'il y a un ecran derriere (le premier ecran d'une fenetre n'en a pas)
        assert!(PAGE.contains("$('retour').hidden = SANS_RETOUR.includes(courant) || pile.length === 0;"));
        // chaque passage d'un ecran a l'autre passe par `aller` (qui empile) ou `reculer` : plus de `montrer` direct ailleurs
        assert_eq!(PAGE.matches("montrer(").count(), 2, "`montrer` n'est appele que par `aller` et `reculer`");
        for id in ECRANS {
            assert!(PAGE.contains(&format!("aller('{id}'")), "l'ecran « {id} » est atteint par `aller`");
        }
        // « Retour » ne touche JAMAIS a l'engagement : seul « Je m'engage » l'ecrit, rien dans « Retour » ne l'appelle ni ne l'efface
        let debut = PAGE.find("$('retour').onclick").unwrap();
        let fin = PAGE.find("$('arret-oui').onclick").unwrap();
        let retour = &PAGE[debut..fin];
        assert!(!retour.contains("accepter_premier_lancement") && !retour.contains("desinstaller") && !retour.contains("checked"), "Retour ne touche ni a l'engagement ni aux cases : {retour}");
        assert_eq!(PAGE.matches("invoke('accepter_premier_lancement'").count(), 1, "l'engagement n'est ecrit que par « Je m'engage »");
    }

    #[test]
    fn pendant_un_travail_retour_demande_puis_fait_arreter_le_rust_avant_de_reculer() {
        let v: serde_json::Value = serde_json::from_str(TEXTES_JSON).unwrap();
        for l in ["fr", "en", "ar"] {
            let t = &v["langues"][l];
            for cle in ["retour", "arret_question", "arret_detail", "arreter", "continuer", "arret_en_cours"] {
                let texte = t[cle].as_str().unwrap();
                assert!(!texte.contains("Fitra") && !texte.chars().any(|c| c.is_ascii_digit()), "{l}.{cle} : ni nom propre ni chiffre : {texte}");
            }
        }
        assert_eq!(v["langues"]["fr"]["retour"], "Retour");
        assert_eq!(v["langues"]["fr"]["arret_question"], "Arrêter l'installation ?");
        assert_eq!(v["langues"]["fr"]["arret_detail"], "Ce qui est déjà téléchargé est gardé.");
        // pendant un travail (`travail` non nul) : une confirmation, pas un recul direct
        assert!(PAGE.contains("$('retour').onclick = () => { if (travail) { $('arret').hidden = false;"), "pendant un travail, Retour ouvre la confirmation");
        assert!(PAGE.contains("else reculer(); };"), "hors travail, Retour recule simplement");
        // « Arreter » : la commande Rust est appelee ET attendue AVANT de reculer ; le travail arrete est perime (session) et ses resultats ignores
        let debut = PAGE.find("$('arret-oui').onclick").unwrap();
        let bloc = &PAGE[debut..];
        let (i_arret, i_recul) = (bloc.find("await invoke('installation_arreter')").expect("la page appelle la commande d'arret et l'attend"), bloc.find("reculer();").unwrap());
        assert!(i_arret < i_recul, "on recule APRES l'arret du travail, jamais avant");
        assert!(bloc.contains("session++; travail = null;"), "le travail arrete est perime");
        assert!(PAGE.contains("if (moi !== session) return;") && PAGE.contains("if (moi === session) afficherErreur(e)"), "ce que rend un travail arrete est ignore (pas d'ecran d'erreur apres un arret)");
        assert!(PAGE.contains("if (!r.arretee) return;"), "un arret arrive trop tard ne defait pas une installation finie");
        // le Rust : la commande existe et est enregistree
        let lib = include_str!("lib.rs");
        assert!(lib.contains("async fn installation_arreter") && lib.contains("cockpit_demarrer, quitter_fitra, installation_arreter]"), "la commande est enregistree");
    }

    #[test]
    fn la_mesure_et_le_telechargement_ne_partent_qu_apres_les_deux_gestes() {
        // `commencer()` appelle `mesure_preparer`, qui ecrit le dossier et telecharge Node : jamais depuis le bouton d'accueil
        assert!(!PAGE.contains("$('commencer').onclick = commencer"), "l'accueil ne lance plus la mesure : il ouvre d'abord l'ecran des 18 ans");
        assert!(PAGE.contains("id=\"majeur\"") && PAGE.contains("id=\"charte\""));
        let i_majeur = PAGE.find("id=\"majeur\"").unwrap();
        let i_charte = PAGE.find("id=\"charte\"").unwrap();
        assert!(i_majeur < i_charte, "18 ans d'abord, puis la charte : deux ecrans separes");
        assert!(PAGE.matches("commencer()").count() >= 1);
        // la seule porte vers `commencer()` apres un premier lancement est l'engagement enregistre par le Rust
        assert!(PAGE.contains("accepter_premier_lancement"), "l'engagement passe par une commande Rust");
    }
}

// ---------- Windows (ajoute en fin de fichier : le code macOS ci-dessus ne bouge pas d'une ligne) ----------
// Sous Windows, le reglage des droits (0o600) n'a pas d'equivalent ici : `%LOCALAPPDATA%\Fitra` herite des droits du profil de
// l'utilisateur (lui, SYSTEM, les administrateurs). Non verifie sur une vraie machine.
