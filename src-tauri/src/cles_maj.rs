//! La LISTE des cles publiques minisign des mises a jour (`FITRA_MAJ_CLE`, decision des sessions 1, 3 et 4) : AU PLUS DEUX,
//! la PRINCIPALE et celle de SECOURS (gardee hors ligne). Une signature valide pour l'une OU l'autre est acceptee (maj.rs).
//!
//! Lue a la COMPILATION par build.rs (une liste fautive fait ECHOUER la construction) et par maj.rs. Ce fichier n'utilise aucun
//! paquet : build.rs l'inclut tel quel.
//!
//! Une cle s'ecrit par sa ligne base64 « RW… » (56 caracteres : 2 octets « Ed » pour l'algorithme, 8 d'identifiant, 32 de cle), seule
//! ou dans sa boite minisign (la ligne « untrusted comment: … » est ignoree). Les cles sont separees par une virgule ou une ligne.
//! Une liste VIDE est permise : aucune mise a jour ne peut alors etre verifiee, donc aucune n'est proposee (comme avant).

pub const CLES_MAX: usize = 2;
const TAILLE_CLE: usize = 42;

/// Les lignes base64 des cles de la liste, dans l'ordre ; une erreur si la liste a plus de deux cles, une cle mal formee ou deux
/// fois la meme cle (deux cles « pour la securite » qui n'en font qu'une).
pub fn analyser(liste: &str) -> Result<Vec<String>, String> {
    let mut cles: Vec<String> = Vec::new();
    for ligne in liste.lines() {
        let l = ligne.trim();
        if l.is_empty() || l.starts_with("untrusted comment:") {
            continue;
        }
        for morceau in l.split(',') {
            let m = morceau.trim();
            if !m.is_empty() {
                cles.push(m.to_string());
            }
        }
    }
    if cles.len() > CLES_MAX {
        return Err(format!("{} cles : au plus {CLES_MAX} (la principale et celle de secours)", cles.len()));
    }
    for (i, c) in cles.iter().enumerate() {
        let octets = base64(c).ok_or_else(|| format!("la cle {} n'est pas ecrite en base64", i + 1))?;
        if octets.len() != TAILLE_CLE || &octets[..2] != b"Ed" {
            return Err(format!("la cle {} n'est pas une cle publique minisign (Ed25519)", i + 1));
        }
    }
    if cles.len() == 2 && cles[0] == cles[1] {
        return Err("deux fois la meme cle : la cle de secours doit etre une AUTRE cle".to_string());
    }
    Ok(cles)
}

/// Le base64 standard, avec son remplissage : None s'il ne l'est pas.
fn base64(s: &str) -> Option<Vec<u8>> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    if b.is_empty() || b.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (i, bloc) in b.chunks(4).enumerate() {
        let dernier = i == b.len() / 4 - 1;
        let mut v = [0u8; 4];
        let mut pleins = 4;
        for (j, &c) in bloc.iter().enumerate() {
            if c == b'=' {
                if !dernier || j < 2 || (j == 2 && bloc[3] != b'=') {
                    return None;
                }
                pleins = pleins.min(j);
                continue;
            }
            if pleins < 4 {
                return None;
            }
            v[j] = A.iter().position(|&x| x == c)? as u8;
        }
        let n = (v[0] as u32) << 18 | (v[1] as u32) << 12 | (v[2] as u32) << 6 | v[3] as u32;
        out.push((n >> 16) as u8);
        if pleins > 2 {
            out.push((n >> 8) as u8);
        }
        if pleins > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // deux vraies cles publiques minisign (lignes base64, tirees pour ce test ; aucune cle secrete ne les accompagne)
    const K1: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const K2: &str = "RWTAPRWdNVeeCh8Q87Ee+kbAI6XGk2x6Sz2+N/m6hIq4F4hWaSRwJB0e";

    #[test]
    fn une_ou_deux_cles_en_ligne_ou_en_boites_et_la_liste_vide() {
        assert_eq!(analyser("").unwrap(), Vec::<String>::new(), "vide : permise (aucune mise a jour)");
        assert_eq!(analyser("  \n ").unwrap(), Vec::<String>::new());
        assert_eq!(analyser(K1).unwrap(), vec![K1]);
        assert_eq!(analyser(&format!("{K1},{K2}")).unwrap(), vec![K1, K2]);
        assert_eq!(analyser(&format!(" {K1} , {K2} ")).unwrap(), vec![K1, K2]);
        let boites = format!("untrusted comment: minisign public key 1\n{K1}\nuntrusted comment: minisign public key 2\n{K2}\n");
        assert_eq!(analyser(&boites).unwrap(), vec![K1, K2]);
    }

    #[test]
    fn plus_de_deux_cles_refuse() {
        let e = analyser(&format!("{K1},{K2},{K1}")).unwrap_err();
        assert!(e.contains("au plus 2"), "{e}");
    }

    #[test]
    fn une_cle_mal_formee_refusee() {
        for (cle, attendu) in [
            ("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO", "base64"),        // 55 caracteres
            ("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GF!3", "base64"),       // un caractere hors base64
            ("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3RWQf", "minisign"), // trop longue
            ("AAAf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3", "minisign"),     // pas « Ed » en tete
            ("cle publique", "base64"),
            ("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GF==", "minisign"),     // 40 octets
        ] {
            let e = analyser(cle).unwrap_err();
            assert!(e.contains(attendu), "{cle} : {e}");
        }
        assert!(analyser(&format!("{K1},pas-une-cle")).unwrap_err().contains("la cle 2"));
    }

    #[test]
    fn deux_fois_la_meme_cle_refuse() {
        assert!(analyser(&format!("{K1},{K1}")).unwrap_err().contains("meme cle"));
    }

    #[test]
    fn le_base64() {
        assert_eq!(base64("TWFu").unwrap(), b"Man");
        assert_eq!(base64("TWE=").unwrap(), b"Ma");
        assert_eq!(base64("TQ==").unwrap(), b"M");
        for faux in ["", "TWF", "T===", "TW=u", "TQ==TWFu", "TW!u"] {
            assert!(base64(faux).is_none(), "{faux}");
        }
    }
}
