//! Les crochets d'ESSAI : variables `FITRA_*`, options de ligne de commande `--support`, `--sources`, `--sans-examen`, faux cockpit.
//! Ils ne sont compiles que si la fonctionnalite `essai` est demandee (`cargo build --features essai`, scripts/empaqueter.sh essai).
//! La Release (scripts/empaqueter.sh, sans argument) n'en veut aucun : `var` rend alors toujours `None` et le texte des noms
//! n'existe plus dans le binaire (scripts/verifier-release.sh le prouve sur le binaire lui-meme).
//! Pourquoi : `FITRA_AUTO_INSTALL` fait cocher « 18 ans » par la page, `FITRA_SOURCES` change la table des telechargements,
//! `FITRA_SUPPORT` change le dossier : rien de cela ne doit etre pilotable par l'environnement d'un utilisateur.
pub const ACTIF: bool = cfg!(feature = "essai");

pub fn var(nom: &str) -> Option<String> {
    if ACTIF {
        std::env::var(nom).ok()
    } else {
        None
    }
}
