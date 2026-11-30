//! L'examen de la machine : lance `vendor/examen.js --json` (copie en lecture du moteur du cockpit, SANS --essai,
//! donc aucun modele n'est telecharge ni charge) puis traduit en l'un des trois verdicts de l'ecran.
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

pub const DISQUE_MIN_GO: f64 = 15.0; // GUIDE : « au moins 15 Go libres »

#[derive(Serialize, Debug, PartialEq)]
pub struct Verdict {
    /// "local" | "heberge" | "impossible"
    pub issue: String,
    pub titre: String,
    pub texte: String,
    pub boutons: Vec<String>,
}

pub fn lancer(node: &Path, script: &Path) -> Result<Value, String> {
    let sortie = Command::new(node)
        .arg(script)
        .arg("--json")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("impossible de lancer node ({}) : {e}", node.display()))?;
    // examen.js sort en code 1 sur un refus : ce n'est pas une panne
    serde_json::from_slice(&sortie.stdout).map_err(|e| format!("sortie illisible : {e} ; {}", String::from_utf8_lossy(&sortie.stderr)))
}

pub fn disque_libre_go(dossier: &str) -> Option<f64> {
    let s = Command::new("/bin/df").args(["-k", dossier]).output().ok()?;
    let t = String::from_utf8_lossy(&s.stdout).to_string();
    let l = t.lines().nth(1)?;
    let c: Vec<&str> = l.split_whitespace().collect();
    Some(c.get(3)?.parse::<f64>().ok()? / 1024.0 / 1024.0)
}

fn go(x: f64) -> String {
    format!("{:.1}", x).replace('.', ",")
}

pub fn verdict(examen: &Value, disque_libre_go: Option<f64>) -> Verdict {
    let m = &examen["machine"];
    let systeme = m["systeme"].as_str().unwrap_or("?");
    let mem = m["memoire_totale_go"].as_f64().unwrap_or(0.0);
    let puce = m["puce"].as_str().unwrap_or("");
    let impossible = |texte: String| Verdict { issue: "impossible".into(), titre: "Cette machine ne peut pas accueillir Fitra".into(), texte, boutons: vec!["Fermer".into()] };

    if systeme != "mac" {
        return impossible(format!("Cette version de Fitra pour Mac ne sait pas examiner un système « {systeme} »."));
    }
    if !puce.contains("Apple") {
        return impossible(format!("Ce Mac a une puce {}. Fitra a besoin d'une puce Apple (M1 ou plus récente). Les Mac Intel ne sont pas pris en charge pour l'instant.", if puce.is_empty() { "inconnue" } else { puce }));
    }
    match disque_libre_go {
        Some(d) if d < DISQUE_MIN_GO => {
            return impossible(format!("Il reste {} Go libres sur le disque ; il en faut au moins {}. Libère de la place, puis relance l'examen.", go(d), DISQUE_MIN_GO as u32))
        }
        None => return impossible("Je n'ai pas réussi à mesurer l'espace libre du disque. Relance l'examen.".into()),
        _ => {}
    }
    let c = examen["candidats"].as_array().and_then(|a| a.first());
    match c {
        Some(c) => Verdict {
            issue: "local".into(),
            titre: "Ta machine est assez forte".into(),
            texte: format!(
                "Ton cœur sera {} (environ {} Go à télécharger). Il restera sur ta machine. C'est une estimation faite sur la mémoire ({} Go) ; la vitesse sera confirmée après le téléchargement du modèle.",
                c["modele"].as_str().unwrap_or("?").split('-').next().unwrap_or("?"),
                go(c["poids_go"].as_f64().unwrap_or(0.0)),
                go(mem)
            ),
            boutons: vec!["Continuer".into(), "Arrêter".into()],
        },
        None => Verdict {
            issue: "heberge".into(),
            titre: "Ta machine ne peut pas porter le cœur toute seule".into(),
            texte: format!(
                "Elle a {} Go de mémoire ; le plus petit cœur en demande davantage. Tu peux utiliser le cœur hébergé chez nous : un mois d'essai gratuit, sans carte bancaire, 750 pensées par jour. À la fin, ton IA s'endort et sa mémoire est gardée 12 mois. Tes pensées de fond partent sur nos serveurs, après retrait de ton nom et de tes données personnelles ; ta mémoire complète reste chez toi.",
                go(mem)
            ),
            boutons: vec!["Essayer le cœur hébergé".into(), "Arrêter".into()],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mac(puce: &str, go_: f64, cands: Value) -> Value {
        json!({"machine":{"systeme":"mac","puce":puce,"memoire_totale_go":go_,"memoire_libre_go":8.0},"candidats":cands,"essai":false})
    }
    fn c12() -> Value {
        json!([{"modele":"gemma4:12b-it-q4_K_M","numCtx":16384,"poids_go":7.7,"besoin_go":14.9},{"modele":"gemma4:e4b-it-q4_K_M","numCtx":32768,"poids_go":6.6,"besoin_go":13.9}])
    }

    #[test]
    fn assez_fort_donne_local_avec_le_plus_grand() {
        let v = verdict(&mac("Apple M4", 16.0, c12()), Some(40.0));
        assert_eq!(v.issue, "local");
        assert!(v.texte.contains("gemma4:12b"), "{}", v.texte);
        assert!(v.texte.contains("estimation"));
    }
    #[test]
    fn trop_juste_propose_l_heberge_sans_carte() {
        let v = verdict(&mac("Apple M1", 8.0, json!([])), Some(40.0));
        assert_eq!(v.issue, "heberge");
        assert!(v.texte.contains("sans carte") && v.texte.contains("750") && v.texte.contains("12 mois"));
        assert!(v.boutons.iter().any(|b| b.contains("hébergé")));
    }
    #[test]
    fn mac_intel_est_impossible() {
        let v = verdict(&mac("Intel(R) Core(TM) i7", 16.0, c12()), Some(40.0));
        assert_eq!(v.issue, "impossible");
        assert!(v.texte.contains("Intel"));
    }
    #[test]
    fn disque_plein_est_impossible_et_inconnu_aussi() {
        assert_eq!(verdict(&mac("Apple M4", 16.0, c12()), Some(9.0)).issue, "impossible");
        assert_eq!(verdict(&mac("Apple M4", 16.0, c12()), None).issue, "impossible");
    }
    #[test]
    fn autre_systeme_impossible() {
        let v = verdict(&json!({"machine":{"systeme":"linux","memoire_totale_go":32.0},"candidats":c12()}), Some(100.0));
        assert_eq!(v.issue, "impossible");
    }
    #[test]
    fn temoin_l_ordre_des_gardes_compte() {
        // une machine Intel avec assez de memoire ne doit JAMAIS finir en « local » (sans la garde de puce, elle y finirait)
        let v = verdict(&mac("Intel(R) Core(TM) i7", 32.0, c12()), Some(100.0));
        assert_ne!(v.issue, "local");
    }
    #[test]
    fn l_examen_reel_du_moteur_copie_tourne_sur_ce_mac() {
        let node = std::path::Path::new("/usr/local/bin/node");
        if !node.exists() {
            return;
        }
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/examen.js");
        let e = lancer(node, &script).expect("examen.js");
        assert_eq!(e["essai"], json!(false), "jamais d'essai de modele");
        assert_eq!(e["machine"]["systeme"], json!("mac"));
        assert!(e["machine"]["memoire_totale_go"].as_f64().unwrap() > 1.0);
    }
}
