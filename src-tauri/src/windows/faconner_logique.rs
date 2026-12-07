//! La logique PURE de la page « Façonner mon IA » (faconner) sous Windows : le logiciel trouve et lance le claude.exe de la personne, et
//! relaie son flux au cockpit de WSL (design de la session 5, voie B, choisie par le proprietaire).
//!
//! Pourquoi le logiciel et pas le cockpit : le cockpit vit dans WSL, a cote de l'IA et de ses outils. S'il choisissait le binaire, ses
//! arguments ou son dossier, un cockpit compromis pourrait faire lancer n'importe quoi sous le compte Windows de la personne. Ici, TOUT ce
//! qui part a claude.exe est fige par le logiciel : le binaire (un claude.exe signe « Anthropic, PBC », jamais un .cmd), ses arguments,
//! son environnement (une liste blanche, aucune ANTHROPIC_*, aucun WSLENV), son dossier (le chantier de la page sous `\\wsl$\Fitra\...\jarvis\`, donne par le cockpit, revalide ici) et sa
//! memoire (le MCP d'Anamnese par `wsl.exe ... --exec .fitra/bin/fitra-mcp-faconner`, une enveloppe posee dans la distribution). Le cockpit
//! n'envoie que des ORDRES d'une liste fermee (`ordre_du_cockpit`) : ouvrir (une consigne, une session), ecrire (un message de la personne
//! ou une interruption, RE-ECRITS ici), fermer.
//!
//! LE CANAL (version 1), sur des connexions PROUVEES au cockpit (exe::connexion_prouvee, la preuve HMAC du jeton, comme le relais) :
//! - `GET /api/faconner/lanceur` avec `X-Jeton` et `X-Fitra-Lanceur: 1` : le cockpit repond 200 et un flux NDJSON d'ordres, un par ligne :
//!   `{"t":"ouvrir","seance":S,"session":null|ID,"consigne":TEXTE,"chantier":CHEMIN}` (CHEMIN : le chantier, un
//!   chemin de la distribution, `/home/<nom>/AIOS/jarvis/<dossier>/chantier`, revalide ici contre la maison dite par la distribution), `{"t":"ecrire","seance":S,"ligne":{"type":"user","message":{"role":
//!   "user","content":TEXTE}}}` ou `{"t":"ecrire","seance":S,"ligne":{"type":"control_request","request_id":R,"request":{"subtype":
//!   "interrupt"}}}`, `{"t":"fermer","seance":S}`, `{"t":"ping"}`.
//! - `POST /api/faconner/lanceur/sortie`, memes en-tetes, un corps NDJSON de messages : `bonjour` (l'etat du claude trouve), `ouvert`,
//!   `sortie` (les lignes stream-json de claude, telles quelles), `erreurs` (la fin de sa sortie d'erreur), `ferme` (son code), `refus`.
//! - Le relais de la fenetre retire tout en-tete `X-Fitra-*` d'une requete de la page (exe::requete_amont) ET refuse ces chemins
//!   (`reserve_au_lanceur`) : une page ne se fait jamais passer pour le lanceur. Le cockpit exige donc `X-Fitra-Lanceur: 1` ET le jeton
//!   exact (jamais un appareil reconnu, jamais le jeton des outils), et met ces routes en refus pour le pont.
//!
//! Ce fichier se compile avec exe.rs seul (`super::exe`), sans dependance : on le teste sur un Mac par une racine de banc qui declare
//! `mod exe; mod faconner_logique;` (`rustc --edition 2021 --test`). Les chemins de Windows y sont du TEXTE.

use super::exe;

/// La version du canal (dans `bonjour`).
pub const VERSION_CANAL: u32 = 1;
pub const CHEMIN_CANAL: &str = "/api/faconner/lanceur";
pub const CHEMIN_SORTIE: &str = "/api/faconner/lanceur/sortie";
/// L'en-tete du lanceur : le relais de la fenetre le retire toujours d'une requete de la page (il commence par `X-Fitra-`).
pub const ENTETE_LANCEUR: &str = "X-Fitra-Lanceur";
/// Le seul signataire Authenticode accepte (doc de Claude Code, « Platform code signatures » : « Windows: signed by "Anthropic, PBC" »).
pub const SIGNATAIRE: &str = "Anthropic, PBC";
/// L'enveloppe du serveur MCP dans la distribution, depuis la maison de l'utilisateur (installer-cousin.sh).
pub const ENVELOPPE_MCP: &str = ".fitra/bin/fitra-mcp-faconner";
/// Un message de la personne, ou la consigne : en caracteres, au plus (la borne du cockpit, MESSAGE_MAX).
pub const TEXTE_MAX: usize = 8000;
/// Une ligne d'ordre du cockpit, en octets, au plus.
pub const ORDRE_MAX_OCTETS: usize = 64 * 1024;
/// Une ligne de sortie de claude, en octets, au plus (au-dela, elle est ecartee et c'est dit).
pub const LIGNE_SORTIE_MAX: usize = 8 * 1024 * 1024;
/// La fin de la sortie d'erreur de claude gardee, en caracteres (celle du cockpit).
pub const ERREURS_MAX: usize = 600;
/// Apres « fermer » : stdin est ferme, puis claude a ce delai pour finir avant l'objet Job (le delai du cockpit, ARRET_MS).
pub const ARRET_MS: u64 = 5000;
/// Les outils de la memoire permis : la memoire en lecture et le courrier (OUTILS_MCP du cockpit).
pub const OUTILS_MCP: [&str; 9] = ["memory_recall", "memory_lire", "memory_detail", "memory_recent", "self_get", "reasoning_recall", "rubric_tree", "courrier_envoyer", "courrier_lire"];
/// Les outils interdits (OUTILS_INTERDITS du cockpit, plus PowerShell, l'outil de commande de Claude Code sous Windows).
pub const OUTILS_INTERDITS: [&str; 6] = ["Bash", "WebFetch", "WebSearch", "Task", "NotebookEdit", "PowerShell"];
pub const MESSAGE_DEJA: &str = "une séance tourne déjà";
pub const MESSAGE_AUTRE_SEANCE: &str = "cette séance n'est pas celle qui tourne";

// ---------- 1. trouver le claude.exe de la personne ----------

/// Un dossier LOCAL et absolu (`X:\...`), sans guillemets autour, sans `\` final : sinon rien. Refuse un chemin reseau (`\\...` : le
/// toucher peut envoyer les identifiants de Windows a l'hote nomme), relatif, non developpe (`%`), avec `/`, un caractere de controle,
/// un guillemet ou un segment `.`/`..`.
fn dossier_local(p: &str) -> Option<String> {
    let p = p.trim();
    let p = p.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(p);
    let o = p.as_bytes();
    if o.len() < 3 || !o[0].is_ascii_alphabetic() || o[1] != b':' || o[2] != b'\\' {
        return None;
    }
    if p.chars().any(|c| c.is_control() || c == '%' || c == '/' || c == '"') {
        return None;
    }
    let p = p.trim_end_matches('\\');
    if p.split('\\').skip(1).any(|s| s.is_empty() || s == "." || s == "..") {
        return None;
    }
    Some(if p.len() == 2 { format!("{p}\\") } else { p.to_string() })
}

fn sous(base: &str, rel: &str) -> String {
    if base.ends_with('\\') {
        format!("{base}{rel}")
    } else {
        format!("{base}\\{rel}")
    }
}

/// Les emplacements de claude.exe, dans l'ordre : l'installateur natif (`%USERPROFILE%\.local\bin`), le lien de WinGet
/// (`%LOCALAPPDATA%\Microsoft\WinGet\Links`), le binaire natif du paquet npm (`%APPDATA%\npm\node_modules\@anthropic-ai\claude-code\bin`),
/// puis chaque dossier LOCAL et absolu du PATH. Seulement des `claude.exe` : jamais un `.cmd` ni un `.ps1` (cmd.exe interpreterait la
/// ligne). Un dossier relatif, reseau (`\\...`), non developpe (`%...%`) ou qui remonte (`..`) est ignore. Sans doublon (sans la casse).
pub fn candidats_claude(userprofile: Option<&str>, localappdata: Option<&str>, appdata: Option<&str>, path: Option<&str>) -> Vec<String> {
    let mut dossiers = vec![];
    if let Some(d) = userprofile.and_then(dossier_local) {
        dossiers.push(sous(&d, r".local\bin"));
    }
    if let Some(d) = localappdata.and_then(dossier_local) {
        dossiers.push(sous(&d, r"Microsoft\WinGet\Links"));
    }
    if let Some(d) = appdata.and_then(dossier_local) {
        dossiers.push(sous(&d, r"npm\node_modules\@anthropic-ai\claude-code\bin"));
    }
    dossiers.extend(path.unwrap_or("").split(';').filter_map(dossier_local));
    let mut vus: Vec<String> = vec![];
    let mut o = vec![];
    for d in dossiers {
        let c = sous(&d, "claude.exe");
        let cle = c.to_lowercase();
        if !vus.contains(&cle) {
            vus.push(cle);
            o.push(c);
        }
    }
    o
}

// ---------- 2. la ligne de commande, l'environnement, le dossier ----------

/// Un identifiant de session de Claude Code (celui que le cockpit garde) : 8 a 64 hexadecimaux ou tirets.
pub fn session_valide(s: &str) -> bool {
    (8..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Les arguments, FIGES (ceux du cockpit, argsDeSonClaude, plus PowerShell interdit) ; la consigne et la configuration MCP passent par
/// des FICHIERS du logiciel (aucun texte libre sur la ligne de commande) ; une session mal formee n'est jamais passee.
pub fn arguments_claude(mcp: &str, consigne: &str, session: Option<&str>) -> Vec<String> {
    let outils_mcp: Vec<String> = OUTILS_MCP.iter().map(|n| format!("mcp__anamnese__{n}")).collect();
    let mut a: Vec<String> = [
        "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--replay-user-messages",
        "--restricted", "--strict-mcp-config", "--mcp-config", mcp, "--tools", "Read,Glob,Grep,Edit,Write", "--permission-mode", "dontAsk",
    ]
    .iter()
    .map(|x| x.to_string())
    .collect();
    a.push("--allowedTools".into());
    // aucun outil de fichier en nom nu (il serait pre-approuve HORS du chantier) ; Glob et Grep, dans --tools, lisent le chantier sans approbation
    // et sont refuses ailleurs par dontAsk ; une regle Glob(path)/Grep(path) ne borne rien (doc de Claude Code) : les lectures suivent Read(path)
    a.push(format!("Read(./**),Edit(./**),Write(./**),{}", outils_mcp.join(",")));
    a.push("--disallowedTools".into());
    a.push(OUTILS_INTERDITS.join(","));
    a.push("--max-turns".into());
    a.push("40".into());
    if let Some(s) = session.filter(|s| session_valide(s)) {
        a.push("--resume".into());
        a.push(s.to_string());
    }
    a.push("--append-system-prompt-file".into());
    a.push(consigne.to_string());
    a
}

/// Les variables gardees (sans la casse) : celles dont un programme de Windows a besoin pour trouver son profil, ses dossiers et son
/// reseau ; plus CLAUDE_CONFIG_DIR (la ou la personne garde sa connexion, si elle l'a choisi) et le mandataire de son reseau.
const ENV_GARDE: [&str; 25] = [
    "SystemRoot", "windir", "SystemDrive", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "PATH", "PATHEXT",
    "USERNAME", "USERDOMAIN", "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS", "OS", "CLAUDE_CONFIG_DIR", "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY",
];

/// L'environnement de claude.exe : une LISTE BLANCHE de celui du logiciel (celui de la session Windows de la personne), sans la casse ;
/// plus CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1. Jamais une ANTHROPIC_*, ni WSLENV, ni COCKPIT_*, ni rien d'autre.
pub fn environnement_claude(vars: &[(String, String)]) -> Vec<(String, String)> {
    let mut o: Vec<(String, String)> = vec![];
    for (n, v) in vars {
        if v.contains('\0') || !ENV_GARDE.iter().any(|g| g.eq_ignore_ascii_case(n)) || o.iter().any(|(m, _)| m.eq_ignore_ascii_case(n)) {
            continue;
        }
        o.push((n.clone(), v.clone()));
    }
    o.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(), "1".into()));
    o
}

/// `%SystemRoot%\System32\wsl.exe -d Fitra -u fitra --cd ~ --exec /bin/pwd` : la maison de l'utilisateur de Fitra, dite par la
/// distribution (aucun chemin de machine ecrit ici).
pub fn commande_maison(systemroot: Option<&str>) -> exe::Commande {
    let mut c = exe::commande_jeton(systemroot);
    c.arguments = ["-d", exe::DISTRO, "-u", exe::UTILISATEUR_WSL, "--cd", "~", "--exec", "/bin/pwd"].iter().map(|a| a.to_string()).collect();
    c
}

/// La maison lue dans la sortie de `commande_maison` : un code 0, puis EXACTEMENT `/home/<nom>` et une fin de ligne.
pub fn maison_wsl(code: Option<i32>, sortie: &[u8]) -> Option<String> {
    if code != Some(0) {
        return None;
    }
    let t = std::str::from_utf8(sortie).ok()?;
    let t = t.strip_suffix("\r\n").or_else(|| t.strip_suffix('\n'))?;
    let nom = t.strip_prefix("/home/")?;
    let mut o = nom.bytes();
    let premier_bon = o.next().is_some_and(|b| b.is_ascii_lowercase() || b == b'_');
    if !premier_bon || nom.len() > 32 || !nom.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-') {
        return None;
    }
    Some(t.to_string())
}

/// Un chantier donne par le cockpit (dans l'ordre « ouvrir ») : EXACTEMENT `/home/<nom>/AIOS/jarvis/<dossier>/chantier`, `<dossier>` en
/// `[a-z0-9_-]{1,32}` ; rien d'autre (ni `..`, ni un autre dossier de la maison : jamais `.config`, ou se trouve le jeton).
pub fn chantier_valide(chantier: &str) -> bool {
    let Some(reste) = chantier.strip_prefix("/home/") else { return false };
    let segs: Vec<&str> = reste.split('/').collect();
    segs.len() == 5
        && maison_wsl(Some(0), format!("/home/{}\n", segs[0]).as_bytes()).is_some()
        && segs[1] == "AIOS"
        && segs[2] == "jarvis"
        && (1..=32).contains(&segs[3].len())
        && segs[3].bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        && segs[4] == "chantier"
}

/// Le dossier de travail de claude.exe : le chantier DONNE PAR LE COCKPIT, sous la maison dite par la distribution, vu de Windows sous
/// `\\wsl$\` (la doc de Claude Code : « Mapped drive letters and `\\wsl$` paths don't count as network paths » ; `\\wsl.localhost` n'y
/// est pas cite). Un chantier d'une autre maison, ou d'une autre forme : rien. (La maison elle-meme n'est pas revalidee ici : `chantier_valide`
/// exige `/home/<nom valide>/`, et le prefixe force `maison == /home/<ce nom>` ; une garde de plus etait un mutant EQUIVALENT, montre par
/// une comparaison de 47 320 cas, 0 difference, son temoin 192. L'appelant (faconner.rs) a deja lu la maison par maison_wsl.)
pub fn chantier_unc(maison: &str, chantier: &str) -> Option<String> {
    if !chantier_valide(chantier) || !chantier.starts_with(&format!("{maison}/AIOS/jarvis/")) {
        return None;
    }
    Some(format!(r"\\wsl$\{}{}", exe::DISTRO, chantier.replace('/', "\\")))
}

/// La configuration MCP (un fichier du logiciel) : le serveur d'Anamnese de la MAISON, lance dans la distribution par l'enveloppe, qui
/// fixe elle-meme ses variables (`env -i`) : aucune variable de Windows n'y entre.
pub fn mcp_json(systemroot: Option<&str>) -> String {
    let wsl = exe::commande_jeton(systemroot).programme;
    let args: Vec<String> = ["-d", exe::DISTRO, "-u", exe::UTILISATEUR_WSL, "--cd", "~", "--exec", ENVELOPPE_MCP].iter().map(|a| json_texte(a)).collect();
    format!("{{\"mcpServers\":{{\"anamnese\":{{\"command\":{},\"args\":[{}]}}}}}}", json_texte(&wsl), args.join(","))
}

/// Les fichiers du logiciel pour la page : `<dossier Fitra>\faconner\`, `mcp.json`, `consigne.txt`.
pub fn fichiers_faconner(dossier_fitra: &str) -> (String, String, String) {
    let d = sous(dossier_fitra.trim_end_matches('\\'), "faconner");
    (d.clone(), sous(&d, "mcp.json"), sous(&d, "consigne.txt"))
}

/// Le nom du signataire (CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE) : exactement « Anthropic, PBC ».
pub fn signataire_permis(nom: &str) -> bool {
    nom == SIGNATAIRE
}

// ---------- 3. le canal ----------

/// Une chaine JSON (avec ses guillemets) : `"` et `\` echappes, les caracteres de controle en `\u00XX` ; le reste tel quel (UTF-8).
pub fn json_texte(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn jeton_bon(j: &str) -> bool {
    (64..=128).contains(&j.len()) && j.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// La requete qui ouvre le flux des ordres (sur une connexion deja prouvee).
pub fn requete_canal(port_cockpit: u16, jeton: &str) -> Result<Vec<u8>, &'static str> {
    if !jeton_bon(jeton) {
        return Err(exe::MESSAGE_RELAIS);
    }
    Ok(format!("GET {CHEMIN_CANAL} HTTP/1.1\r\nHost: 127.0.0.1:{port_cockpit}\r\nX-Jeton: {jeton}\r\n{ENTETE_LANCEUR}: 1\r\nAccept: application/x-ndjson\r\nConnection: keep-alive\r\n\r\n").into_bytes())
}

/// La requete qui porte des messages au cockpit (un corps NDJSON).
pub fn requete_sortie(port_cockpit: u16, jeton: &str, corps: &[u8]) -> Result<Vec<u8>, &'static str> {
    if !jeton_bon(jeton) {
        return Err(exe::MESSAGE_RELAIS);
    }
    let mut o = format!(
        "POST {CHEMIN_SORTIE} HTTP/1.1\r\nHost: 127.0.0.1:{port_cockpit}\r\nX-Jeton: {jeton}\r\n{ENTETE_LANCEUR}: 1\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
        corps.len()
    )
    .into_bytes();
    o.extend_from_slice(corps);
    Ok(o)
}

/// Vrai si un chemin de la fenetre vise le canal du lanceur, quelle que soit son ecriture (casse, `%XX`, `//`, `.`, `..`, `\`) : le relais
/// le refuse. Un `%` mal forme compte comme vise (dans le doute, refuse).
pub fn reserve_au_lanceur(chemin: &str) -> bool {
    let chemin = chemin.split('?').next().unwrap_or(chemin);
    let o = chemin.as_bytes();
    let mut decode = vec![];
    let mut i = 0;
    while i < o.len() {
        if o[i] == b'%' {
            let h = |b: u8| (b as char).to_digit(16);
            match (o.get(i + 1).copied().and_then(h), o.get(i + 2).copied().and_then(h)) {
                (Some(a), Some(b)) => decode.push((a * 16 + b) as u8),
                _ => return true,
            }
            i += 3;
        } else {
            decode.push(o[i]);
            i += 1;
        }
    }
    let t = String::from_utf8_lossy(&decode).to_lowercase().replace('\\', "/");
    let mut segments: Vec<&str> = vec![];
    for s in t.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    segments.len() >= 3 && segments[..3] == ["api", "faconner", "lanceur"]
}

/// Un ordre du cockpit, valide champ par champ. `Ecrire.ligne` est la ligne stream-json RE-ECRITE ici (jamais celle recue).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ordre {
    Ouvrir { seance: String, session: Option<String>, consigne: String, chantier: String },
    Ecrire { seance: String, ligne: String },
    Fermer { seance: String },
    Ping,
}

fn seance_valide(s: &str) -> bool {
    (8..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn texte_permis(t: &str) -> bool {
    let n = t.chars().count();
    (1..=TEXTE_MAX).contains(&n) && !t.contains('\0')
}

fn texte(o: &[(String, exe::Valeur)], nom: &str) -> Option<String> {
    match exe::champ(o, nom) {
        Some(exe::Valeur::Texte(t)) => Some(t.clone()),
        _ => None,
    }
}

fn objet<'a>(o: &'a [(String, exe::Valeur)], nom: &str) -> Option<&'a [(String, exe::Valeur)]> {
    match exe::champ(o, nom) {
        Some(exe::Valeur::Objet(x)) => Some(x),
        _ => None,
    }
}

const REFUS_ORDRE: &str = "ordre refusé";

pub fn ordre_du_cockpit(ligne: &str) -> Result<Ordre, &'static str> {
    if ligne.len() > ORDRE_MAX_OCTETS {
        return Err(REFUS_ORDRE);
    }
    let Some(exe::Valeur::Objet(o)) = exe::json(ligne) else { return Err(REFUS_ORDRE) };
    let t = texte(&o, "t").ok_or(REFUS_ORDRE)?;
    if t == "ping" {
        return Ok(Ordre::Ping);
    }
    let seance = texte(&o, "seance").filter(|s| seance_valide(s)).ok_or(REFUS_ORDRE)?;
    match t.as_str() {
        "ouvrir" => {
            let session = match exe::champ(&o, "session") {
                Some(exe::Valeur::Nul) => None,
                Some(exe::Valeur::Texte(s)) if session_valide(s) => Some(s.clone()),
                _ => return Err(REFUS_ORDRE),
            };
            let consigne = texte(&o, "consigne").filter(|c| texte_permis(c)).ok_or(REFUS_ORDRE)?;
            let chantier = texte(&o, "chantier").filter(|c| chantier_valide(c)).ok_or(REFUS_ORDRE)?;
            Ok(Ordre::Ouvrir { seance, session, consigne, chantier })
        }
        "ecrire" => {
            let l = objet(&o, "ligne").ok_or(REFUS_ORDRE)?;
            let ligne = match texte(l, "type").as_deref() {
                Some("user") => {
                    let m = objet(l, "message").ok_or(REFUS_ORDRE)?;
                    if texte(m, "role").as_deref() != Some("user") {
                        return Err(REFUS_ORDRE);
                    }
                    let c = texte(m, "content").filter(|c| texte_permis(c)).ok_or(REFUS_ORDRE)?;
                    format!("{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":{}}}}}", json_texte(&c))
                }
                Some("control_request") => {
                    let id = texte(l, "request_id").filter(|i| (1..=64).contains(&i.len()) && i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).ok_or(REFUS_ORDRE)?;
                    let r = objet(l, "request").ok_or(REFUS_ORDRE)?;
                    if texte(r, "subtype").as_deref() != Some("interrupt") {
                        return Err(REFUS_ORDRE);
                    }
                    format!("{{\"type\":\"control_request\",\"request_id\":{},\"request\":{{\"subtype\":\"interrupt\"}}}}", json_texte(&id))
                }
                _ => return Err(REFUS_ORDRE),
            };
            Ok(Ordre::Ecrire { seance, ligne })
        }
        "fermer" => Ok(Ordre::Fermer { seance }),
        _ => Err(REFUS_ORDRE),
    }
}

/// Ce que le logiciel a trouve, dit au cockpit dans `bonjour`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EtatClaude {
    Trouve,
    Absent,
    NonSigne,
}

pub fn message_bonjour(e: EtatClaude) -> String {
    let c = match e {
        EtatClaude::Trouve => "trouve",
        EtatClaude::Absent => "absent",
        EtatClaude::NonSigne => "non_signe",
    };
    format!("{{\"t\":\"bonjour\",\"version\":{VERSION_CANAL},\"claude\":\"{c}\"}}\n")
}
pub fn message_ouvert(seance: &str) -> String {
    format!("{{\"t\":\"ouvert\",\"seance\":{}}}\n", json_texte(seance))
}
pub fn message_sortie(seance: &str, lignes: &[String]) -> String {
    let l: Vec<String> = lignes.iter().map(|x| json_texte(x)).collect();
    format!("{{\"t\":\"sortie\",\"seance\":{},\"lignes\":[{}]}}\n", json_texte(seance), l.join(","))
}
pub fn message_erreurs(seance: &str, texte: &str) -> String {
    format!("{{\"t\":\"erreurs\",\"seance\":{},\"texte\":{}}}\n", json_texte(seance), json_texte(texte))
}
pub fn message_ferme(seance: &str, code: Option<i32>) -> String {
    let c = code.map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    format!("{{\"t\":\"ferme\",\"seance\":{},\"code\":{c}}}\n", json_texte(seance))
}
pub fn message_refus(seance: Option<&str>, raison: &str) -> String {
    let s = seance.map(json_texte).unwrap_or_else(|| "null".into());
    format!("{{\"t\":\"refus\",\"seance\":{s},\"raison\":{}}}\n", json_texte(raison))
}

/// Le decoupage en lignes de la sortie de claude (stream-json : une valeur par ligne). Une ligne de plus de LIGNE_SORTIE_MAX octets est
/// ecartee (comptee) ; `\r\n` comme `\n`.
#[derive(Debug, Default)]
pub struct Lignes {
    tampon: Vec<u8>,
    trop: bool,
}

impl Lignes {
    /// Les lignes entieres de `octets` (avec ce qui restait), et le nombre de lignes ecartees.
    pub fn pousser(&mut self, octets: &[u8]) -> (Vec<String>, usize) {
        let (mut lignes, mut ecartees) = (vec![], 0);
        for &b in octets {
            if b == b'\n' {
                if self.trop {
                    ecartees += 1;
                    self.trop = false;
                } else {
                    let l = self.tampon.strip_suffix(b"\r").unwrap_or(&self.tampon);
                    if !l.is_empty() {
                        lignes.push(String::from_utf8_lossy(l).into_owned());
                    }
                }
                self.tampon.clear();
            } else if !self.trop {
                if self.tampon.len() >= LIGNE_SORTIE_MAX {
                    self.trop = true;
                    self.tampon = vec![];
                } else {
                    self.tampon.push(b);
                }
            }
        }
        (lignes, ecartees)
    }
}

/// La seance du logiciel : une seule a la fois.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seance {
    Libre,
    Ouverte(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Lancer { seance: String, session: Option<String>, consigne: String, chantier: String },
    Ecrire(String),
    Fermer,
    Refus(&'static str),
    Rien,
}

/// Ce que fait un ordre : ouvrir seulement si aucune seance ne tourne ; ecrire seulement dans la seance qui tourne ; fermer la sienne.
pub fn decider(etat: &Seance, ordre: Ordre) -> Decision {
    match (etat, ordre) {
        (_, Ordre::Ping) => Decision::Rien,
        (Seance::Libre, Ordre::Ouvrir { seance, session, consigne, chantier }) => Decision::Lancer { seance, session, consigne, chantier },
        (Seance::Ouverte(_), Ordre::Ouvrir { .. }) => Decision::Refus(MESSAGE_DEJA),
        (Seance::Ouverte(s), Ordre::Ecrire { seance, ligne }) if *s == seance => Decision::Ecrire(ligne),
        (_, Ordre::Ecrire { .. }) => Decision::Refus(MESSAGE_AUTRE_SEANCE),
        (Seance::Ouverte(s), Ordre::Fermer { seance }) if *s == seance => Decision::Fermer,
        (_, Ordre::Fermer { .. }) => Decision::Rien,
    }
}

/// La fin d'un texte, en caracteres (la sortie d'erreur de claude).
pub fn fin_de_texte(t: &str, max: usize) -> String {
    let n = t.chars().count();
    t.chars().skip(n.saturating_sub(max)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    const UP: &str = r"C:\Users\Amina";
    // LA MAISON D'ESSAI, ecrite une seule fois : le controle exige `/home/<nom>` ; le nom est neutre (jamais le chemin d'une machine)
    const RACINE: &str = "/home/";
    const NOM: &str = "essai";
    fn maison(nom: &str) -> String {
        format!("{RACINE}{nom}")
    }
    fn ch() -> String {
        format!("{}/AIOS/jarvis/page/chantier", maison(NOM))
    }
    const LAD: &str = r"C:\Users\Amina\AppData\Local";
    const AD: &str = r"C:\Users\Amina\AppData\Roaming";

    #[test]
    fn les_candidats_sont_le_natif_winget_npm_puis_le_path_et_seulement_des_exe() {
        let c = candidats_claude(Some(UP), Some(LAD), Some(AD), Some(r"C:\Outils;D:\bin\"));
        assert_eq!(
            c,
            s(&[
                r"C:\Users\Amina\.local\bin\claude.exe",
                r"C:\Users\Amina\AppData\Local\Microsoft\WinGet\Links\claude.exe",
                r"C:\Users\Amina\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\bin\claude.exe",
                r"C:\Outils\claude.exe",
                r"D:\bin\claude.exe",
            ])
        );
        assert!(c.iter().all(|x| x.to_ascii_lowercase().ends_with(r"\claude.exe")), "jamais un .cmd ni un .ps1");
        // sans variables : seulement le PATH ; sans rien : rien
        assert_eq!(candidats_claude(None, None, None, Some(r"E:\x")), s(&[r"E:\x\claude.exe"]));
        assert!(candidats_claude(None, None, None, None).is_empty());
    }

    #[test]
    fn un_dossier_du_path_relatif_reseau_ou_non_developpe_est_ignore() {
        let p = r"bin;\\serveur\partage\bin;%USERPROFILE%\bin;C:\Users\%USERNAME%\bin;C:\a\..\b;C:x;C:\ok;;  ;C:\a/b";
        assert_eq!(candidats_claude(None, None, None, Some(p)), s(&[r"C:\ok\claude.exe"]));
        // des guillemets autour d'un dossier du PATH sont permis par Windows : retires
        assert_eq!(candidats_claude(None, None, None, Some("\"C:\\Program Files\\x\"")), s(&[r"C:\Program Files\x\claude.exe"]));
        // une variable de profil reseau ou relative n'est jamais prise
        assert!(candidats_claude(Some(r"\\serveur\profil"), Some("Local"), Some(r"%APPDATA%"), None).is_empty());
    }

    #[test]
    fn les_candidats_ne_se_repetent_pas_sans_la_casse() {
        let c = candidats_claude(Some(UP), None, None, Some(r"c:\users\amina\.LOCAL\bin;C:\Users\Amina\.local\bin\"));
        assert_eq!(c, s(&[r"C:\Users\Amina\.local\bin\claude.exe"]));
    }

    #[test]
    fn les_arguments_sont_figes_et_bornent_claude_au_chantier() {
        let a = arguments_claude(r"C:\F\faconner\mcp.json", r"C:\F\faconner\consigne.txt", Some("0a1b2c3d-4e5f"));
        let mcp = OUTILS_MCP.iter().map(|n| format!("mcp__anamnese__{n}")).collect::<Vec<_>>().join(",");
        let attendu = s(&[
            "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--replay-user-messages",
            "--restricted", "--strict-mcp-config", "--mcp-config", r"C:\F\faconner\mcp.json", "--tools", "Read,Glob,Grep,Edit,Write", "--permission-mode", "dontAsk",
            "--allowedTools", &format!("Read(./**),Edit(./**),Write(./**),{mcp}"),
            "--disallowedTools", "Bash,WebFetch,WebSearch,Task,NotebookEdit,PowerShell", "--max-turns", "40",
            "--resume", "0a1b2c3d-4e5f", "--append-system-prompt-file", r"C:\F\faconner\consigne.txt",
        ]);
        assert_eq!(a, attendu);
        assert!(!a.iter().any(|x| x.contains("bypass") || x == "--dangerously-skip-permissions" || x == "--add-dir"));
        // aucun outil de fichier en NOM NU dans --allowedTools : un nom nu pre-approuve l'outil HORS des dossiers de travail (doc de
        // Claude Code, « Allow a file tool outside the working directories ») ; et Glob(path)/Grep(path) ne bornent rien (« Write(path), Glob(path),
        // and Grep(path) rules don't match »). Glob et Grep restent dans --tools : dans le chantier, sans approbation ; hors de lui, dontAsk refuse.
        let permis = &a[a.iter().position(|x| x == "--allowedTools").unwrap() + 1];
        for regle in permis.split(',') {
            assert!(regle.starts_with("mcp__anamnese__") || regle.ends_with("(./**)"), "regle sans borne au chantier : {regle}");
        }
    }

    #[test]
    fn une_session_mal_formee_n_est_jamais_passee() {
        assert!(session_valide("0a1b2c3d") && session_valide("0A1B2C3D-4e5f-aaaa"));
        for mauvais in ["", "0a1b2c3", "--resume", "0a1b2c3d x", "0a1b2c3d\n", "0a1b2c3g", &"a".repeat(65)] {
            assert!(!session_valide(mauvais), "{mauvais:?}");
            let a = arguments_claude("m", "c", Some(mauvais));
            assert!(!a.contains(&"--resume".to_string()), "{mauvais:?}");
        }
        assert!(!arguments_claude("m", "c", None).contains(&"--resume".to_string()));
    }

    #[test]
    fn l_environnement_est_une_liste_blanche_sans_anthropic_ni_wslenv() {
        let v: Vec<(String, String)> = [
            ("SystemRoot", r"C:\Windows"), ("Path", r"C:\x"), ("USERPROFILE", UP), ("APPDATA", AD), ("LOCALAPPDATA", LAD), ("TEMP", r"C:\t"),
            ("ANTHROPIC_API_KEY", "sk-x"), ("ANTHROPIC_BASE_URL", "http://relais"), ("anthropic_auth_token", "t"), ("WSLENV", "HOME/p"),
            ("COCKPIT_JETON", "j"), ("CLAUDE_CODE_OAUTH_TOKEN", "o"), ("CLAUDE_CONFIG_DIR", r"C:\c"), ("https_proxy", "http://p"), ("FITRA_X", "1"),
            ("NODE_OPTIONS", "--require x"), ("ComSpec", r"C:\Windows\system32\cmd.exe"), ("ProgramFiles(x86)", r"C:\PF86"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let e = environnement_claude(&v);
        let noms: Vec<&str> = e.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(noms, vec!["SystemRoot", "Path", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "CLAUDE_CONFIG_DIR", "https_proxy", "ProgramFiles(x86)", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"]);
        assert_eq!(e.last().unwrap().1, "1");
        assert_eq!(e[1].1, r"C:\x", "la valeur garde son texte");
        // une valeur avec un octet nul est ecartee ; un nom en double ne passe qu'une fois (le premier)
        let e = environnement_claude(&[("TEMP".into(), "a\0b".into()), ("PATH".into(), "1".into()), ("Path".into(), "2".into())]);
        assert_eq!(e, vec![("PATH".to_string(), "1".to_string()), ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_string(), "1".to_string())]);
    }

    #[test]
    fn la_maison_wsl_vient_de_pwd_et_rien_d_autre() {
        let c = commande_maison(Some(r"C:\Windows"));
        assert_eq!(c.programme, r"C:\Windows\System32\wsl.exe");
        assert_eq!(c.arguments, s(&["-d", "Fitra", "-u", "fitra", "--cd", "~", "--exec", "/bin/pwd"]));
        assert!(c.environnement.is_empty());
        assert_eq!(commande_maison(Some("Windows")).programme, r"C:\Windows\System32\wsl.exe", "un SystemRoot relatif n'est jamais pris");
        let m = maison(NOM);
        assert_eq!(maison_wsl(Some(0), format!("{m}\n").as_bytes()).as_deref(), Some(m.as_str()));
        assert_eq!(maison_wsl(Some(0), format!("{m}\r\n").as_bytes()).as_deref(), Some(m.as_str()));
        for (code, mauvais) in [(Some(1), format!("{m}\n")), (None, format!("{m}\n")), (Some(0), "/root\n".to_string()), (Some(0), format!("{m}/../x\n")),
            (Some(0), format!("{}\n", maison("Essai"))), (Some(0), format!("{m}/x\n")), (Some(0), format!("{RACINE}\n")), (Some(0), format!("{m}\n{}\n", maison("x"))),
            (Some(0), format!("{}\n", maison("es sai"))), (Some(0), String::new())] {
            assert_eq!(maison_wsl(code, mauvais.as_bytes()), None, "{mauvais:?}");
        }
    }

    #[test]
    fn le_chantier_est_sous_wsl_dollar_jamais_wsl_localhost() {
        let (m, ch) = (maison(NOM), ch());
        assert_eq!(chantier_unc(&m, &ch), Some(format!(r"\\wsl$\Fitra\home\{NOM}\AIOS\jarvis\page\chantier")));
        assert_eq!(chantier_unc(&maison("x/"), &ch), None);
        assert_eq!(chantier_unc(&m[1..], &ch), None);
        assert_eq!(chantier_unc(&maison("autre"), &ch), None, "un chantier d'une AUTRE maison que celle dite par la distribution");
        assert_eq!(chantier_unc(&m, &format!("{m}/.config/fitra-jeton")), None, "jamais le dossier du jeton");
        assert_eq!(chantier_unc(&m, &format!("{m}/AIOS/jarvis/../chantier")), None);
        assert!(!chantier_unc(&m, &ch).unwrap().contains("localhost"));
    }

    #[test]
    fn la_memoire_passe_par_wsl_de_system32_et_l_enveloppe_sans_wslenv() {
        let j = mcp_json(Some(r"D:\Win"));
        assert_eq!(
            j,
            r#"{"mcpServers":{"anamnese":{"command":"D:\\Win\\System32\\wsl.exe","args":["-d","Fitra","-u","fitra","--cd","~","--exec",".fitra/bin/fitra-mcp-faconner"]}}}"#
        );
        let v = exe::json(&j).expect("du JSON");
        assert!(!j.contains("env") && !j.contains("WSLENV"), "aucune variable : l'enveloppe les fixe dans la distribution");
        let _ = v;
    }

    #[test]
    fn les_fichiers_de_l_appli_sont_sous_le_dossier_fitra() {
        let (d, m, c) = fichiers_faconner(r"C:\Users\Amina\AppData\Local\Fitra\");
        assert_eq!(d, r"C:\Users\Amina\AppData\Local\Fitra\faconner");
        assert_eq!(m, r"C:\Users\Amina\AppData\Local\Fitra\faconner\mcp.json");
        assert_eq!(c, r"C:\Users\Amina\AppData\Local\Fitra\faconner\consigne.txt");
    }

    #[test]
    fn seul_anthropic_pbc_signe() {
        assert!(signataire_permis("Anthropic, PBC"));
        for n in ["Anthropic, PBC ", "anthropic, pbc", "Anthropic PBC", "Anthropic, PBC Evil", "Microsoft Windows", ""] {
            assert!(!signataire_permis(n), "{n:?}");
        }
    }

    #[test]
    fn le_texte_json_echappe_guillemets_barres_et_controles() {
        assert_eq!(json_texte("a\"b\\c\nd\u{1}é « x »"), "\"a\\\"b\\\\c\\nd\\u0001é « x »\"");
        assert_eq!(json_texte("\t\r\u{7f}"), "\"\\t\\r\u{7f}\"");
        for t in ["", "ligne\nautre", "\"}\n{\"t\":\"x\"", "\u{0}\u{1f}"] {
            assert_eq!(exe::json(&json_texte(t)), Some(exe::Valeur::Texte(t.to_string())), "aller-retour {t:?}");
        }
    }

    const JETON: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn le_canal_porte_le_jeton_et_l_entete_du_lanceur() {
        let r = String::from_utf8(requete_canal(4317, JETON).unwrap()).unwrap();
        assert_eq!(r, format!("GET /api/faconner/lanceur HTTP/1.1\r\nHost: 127.0.0.1:4317\r\nX-Jeton: {JETON}\r\nX-Fitra-Lanceur: 1\r\nAccept: application/x-ndjson\r\nConnection: keep-alive\r\n\r\n"));
        let r = String::from_utf8(requete_sortie(4317, JETON, b"{\"t\":\"ping\"}\n").unwrap()).unwrap();
        assert_eq!(r, format!("POST /api/faconner/lanceur/sortie HTTP/1.1\r\nHost: 127.0.0.1:4317\r\nX-Jeton: {JETON}\r\nX-Fitra-Lanceur: 1\r\nContent-Type: application/x-ndjson\r\nContent-Length: 13\r\nConnection: keep-alive\r\n\r\n{{\"t\":\"ping\"}}\n"));
        for mauvais in ["", "ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789", &JETON[..63], &format!("{JETON}\r\nX: y")] {
            assert!(requete_canal(4317, mauvais).is_err() && requete_sortie(4317, mauvais, b"").is_err(), "{mauvais:?}");
        }
        // l'en-tete du lanceur est de ceux que le relais retire d'une requete de la page
        let page = exe::requete_amont("GET", CHEMIN_CANAL, &[(ENTETE_LANCEUR.to_string(), "1".to_string())], b"", 4317, JETON).unwrap();
        assert!(!String::from_utf8(page).unwrap().to_ascii_lowercase().contains("x-fitra-lanceur"));
    }

    #[test]
    fn la_fenetre_ne_peut_jamais_joindre_le_canal() {
        for v in ["/api/faconner/lanceur", "/api/faconner/lanceur/sortie", "/API/Faconner/Lanceur", "/api//faconner/lanceur", "/api/faconner/./lanceur", "/api/x/../faconner/lanceur",
            "/api/faconner/%6canceur", "/api/faconner/lanceur?x=1", "/api%2ffaconner%2flanceur", "/api/faconner/lanceur%", "/api/faconner/lanceur%zz", r"/api\faconner\lanceur", "/api/faconner/lanceur/"] {
            assert!(reserve_au_lanceur(v), "{v}");
        }
        for v in ["/", "/faconner", "/api/faconner/etat", "/api/faconner/message", "/api/faconner/lanceurs", "/api/faconner", "/x/api/faconner/lanceur", "/api/faconner/etat?lanceur=1"] {
            assert!(!reserve_au_lanceur(v), "{v}");
        }
    }

    #[test]
    fn un_ordre_ouvrir_est_valide_champ_par_champ() {
        let (m, ch) = (maison(NOM), ch());
        assert_eq!(
            ordre_du_cockpit(&format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"Tu es l'assistant « Claude ».","chantier":"{ch}"}}"#)),
            Ok(Ordre::Ouvrir { seance: "s-0001aaaa".into(), session: None, consigne: "Tu es l'assistant « Claude ».".into(), chantier: ch.clone() })
        );
        assert_eq!(
            ordre_du_cockpit(&format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":"0a1b2c3d-ff","consigne":"c","chantier":"{ch}"}}"#)),
            Ok(Ordre::Ouvrir { seance: "s-0001aaaa".into(), session: Some("0a1b2c3d-ff".into()), consigne: "c".into(), chantier: ch.clone() })
        );
        let long = "é".repeat(TEXTE_MAX + 1);
        for mauvais in [
            format!(r#"{{"t":"ouvrir","seance":"court","session":null,"consigne":"c","chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"S-0001AAAA","session":null,"consigne":"c","chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":"--x","consigne":"c","chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":3,"consigne":"c","chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"","chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"a\u0000b","chantier":"{ch}"}}"#),
            format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"{long}","chantier":"{ch}"}}"#),
        ] {
            assert!(ordre_du_cockpit(&mauvais).is_err(), "{mauvais}");
        }
        // le chantier : exactement /home/<nom>/AIOS/jarvis/<dossier>/chantier, rien d'autre ; absent : refuse
        for mauvais in [String::new(), format!("{m}/.config/fitra-jeton"), format!("{ch}/.."), format!("{m}/AIOS/jarvis/../../.config/chantier"),
            format!("{m}/AIOS/jarvis/chantier"), format!("{m}/AIOS/jarvis/Page/chantier"), format!("{m}/AIOS/jarvis/a b/chantier"), "/root/AIOS/jarvis/page/chantier".to_string(),
            ch[1..].to_string(), format!("{ch}/"), format!("{}/AIOS/jarvis/page/chantier", maison("Essai")), format!("{m}/AIOS/autre/page/chantier"),
            format!("{m}/AIOS/jarvis/page/autre"), format!("{ch}\n")] {
            let o = format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"c","chantier":{}}}"#, json_texte(&mauvais));
            assert!(ordre_du_cockpit(&o).is_err(), "{mauvais:?}");
        }
        assert!(ordre_du_cockpit(r#"{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"c"}"#).is_err(), "sans chantier");
        // TEXTE_MAX caracteres (pas octets) passent
        let juste = "é".repeat(TEXTE_MAX);
        assert!(ordre_du_cockpit(&format!(r#"{{"t":"ouvrir","seance":"s-0001aaaa","session":null,"consigne":"{juste}","chantier":"{ch}"}}"#)).is_ok());
    }

    #[test]
    fn un_ordre_ecrire_est_reecrit_et_jamais_passe_tel_quel() {
        let o = ordre_du_cockpit(r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"user","extra":1,"message":{"content":"bonjour \"toi\"","role":"user","x":[1]}}}"#);
        assert_eq!(o, Ok(Ordre::Ecrire { seance: "s-0001aaaa".into(), ligne: r#"{"type":"user","message":{"role":"user","content":"bonjour \"toi\""}}"#.into() }));
        let o = ordre_du_cockpit(r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"control_request","request_id":"arret-1733270000000","request":{"subtype":"interrupt","x":2}}}"#);
        assert_eq!(o, Ok(Ordre::Ecrire { seance: "s-0001aaaa".into(), ligne: r#"{"type":"control_request","request_id":"arret-1733270000000","request":{"subtype":"interrupt"}}"#.into() }));
        for mauvais in [
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"user","message":{"role":"assistant","content":"x"}}}"#,
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"user","message":{"role":"user","content":[{"type":"text","text":"x"}]}}}"#,
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"user","message":{"role":"user","content":""}}}"#,
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"control_request","request_id":"a","request":{"subtype":"set_permission_mode","mode":"bypassPermissions"}}}"#,
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"control_request","request_id":"a b","request":{"subtype":"interrupt"}}}"#,
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":{"type":"control_response"}}"#,
            r#"{"t":"ecrire","seance":"s-0001aaaa","ligne":"{\"type\":\"user\"}"}"#,
            r#"{"t":"ecrire","ligne":{"type":"user","message":{"role":"user","content":"x"}}}"#,
        ] {
            assert!(ordre_du_cockpit(mauvais).is_err(), "{mauvais}");
        }
    }

    #[test]
    fn un_ordre_inconnu_ou_trop_long_est_refuse() {
        assert_eq!(ordre_du_cockpit(r#"{"t":"ping"}"#), Ok(Ordre::Ping));
        assert_eq!(ordre_du_cockpit(r#"{"t":"fermer","seance":"s-0001aaaa"}"#), Ok(Ordre::Fermer { seance: "s-0001aaaa".into() }));
        for mauvais in [r#"{"t":"lancer","programme":"cmd.exe"}"#, r#"{"t":"fermer"}"#, "[]", "", "{", r#"{"t":"ping"} x"#, r#"{"t":1}"#] {
            assert!(ordre_du_cockpit(mauvais).is_err(), "{mauvais}");
        }
        let geant = format!(r#"{{"t":"ping","x":"{}"}}"#, "a".repeat(ORDRE_MAX_OCTETS));
        assert!(ordre_du_cockpit(&geant).is_err());
    }

    #[test]
    fn les_messages_au_cockpit_sont_une_ligne_json_chacun() {
        assert_eq!(message_bonjour(EtatClaude::Trouve), "{\"t\":\"bonjour\",\"version\":1,\"claude\":\"trouve\"}\n");
        assert_eq!(message_bonjour(EtatClaude::Absent), "{\"t\":\"bonjour\",\"version\":1,\"claude\":\"absent\"}\n");
        assert_eq!(message_bonjour(EtatClaude::NonSigne), "{\"t\":\"bonjour\",\"version\":1,\"claude\":\"non_signe\"}\n");
        assert_eq!(message_ouvert("s-0001aaaa"), "{\"t\":\"ouvert\",\"seance\":\"s-0001aaaa\"}\n");
        assert_eq!(message_sortie("s-0001aaaa", &s(&["{\"type\":\"result\"}", "x\ny"])), "{\"t\":\"sortie\",\"seance\":\"s-0001aaaa\",\"lignes\":[\"{\\\"type\\\":\\\"result\\\"}\",\"x\\ny\"]}\n");
        assert_eq!(message_erreurs("s-0001aaaa", "é\n"), "{\"t\":\"erreurs\",\"seance\":\"s-0001aaaa\",\"texte\":\"é\\n\"}\n");
        assert_eq!(message_ferme("s-0001aaaa", Some(-1)), "{\"t\":\"ferme\",\"seance\":\"s-0001aaaa\",\"code\":-1}\n");
        assert_eq!(message_ferme("s-0001aaaa", None), "{\"t\":\"ferme\",\"seance\":\"s-0001aaaa\",\"code\":null}\n");
        assert_eq!(message_refus(None, MESSAGE_DEJA), "{\"t\":\"refus\",\"seance\":null,\"raison\":\"une séance tourne déjà\"}\n");
        assert_eq!(message_refus(Some("s-0001aaaa"), "x"), "{\"t\":\"refus\",\"seance\":\"s-0001aaaa\",\"raison\":\"x\"}\n");
        for m in [message_bonjour(EtatClaude::Trouve), message_sortie("s-0001aaaa", &s(&["a\nb"])), message_erreurs("s-0001aaaa", "\n\n")] {
            assert!(m.ends_with('\n') && !m[..m.len() - 1].contains('\n'), "une seule ligne : {m:?}");
            assert!(exe::json(&m).is_some());
        }
    }

    #[test]
    fn les_lignes_de_claude_se_coupent_au_retour_et_une_ligne_geante_est_ecartee() {
        let mut l = Lignes::default();
        assert_eq!(l.pousser(b"{\"a\":1}\n{\"b\""), (s(&["{\"a\":1}"]), 0));
        assert_eq!(l.pousser(b":2}\r\n\n"), (s(&["{\"b\":2}"]), 0), "une ligne vide n'est rien ; \\r\\n comme \\n");
        assert_eq!(l.pousser("é".as_bytes()), (vec![], 0));
        assert_eq!(l.pousser(b"\n"), (s(&["é"]), 0), "un caractere coupe entre deux lectures se recolle");
        let mut l = Lignes::default();
        let geant = vec![b'x'; LIGNE_SORTIE_MAX + 1];
        assert_eq!(l.pousser(&geant), (vec![], 0));
        assert_eq!(l.pousser(b"yyy\nok\n"), (s(&["ok"]), 1), "la ligne geante est ecartee jusqu'a sa fin, et comptee");
        let mut l = Lignes::default();
        assert_eq!(l.pousser(&vec![b'z'; LIGNE_SORTIE_MAX]), (vec![], 0));
        assert_eq!(l.pousser(b"\n").0.len(), 1, "LIGNE_SORTIE_MAX octets passent");
    }

    #[test]
    fn une_seule_seance_a_la_fois_et_seule_la_sienne_recoit_ses_lignes() {
        let ouvrir = |s: &str| Ordre::Ouvrir { seance: s.into(), session: None, consigne: "c".into(), chantier: ch() };
        assert_eq!(decider(&Seance::Libre, ouvrir("s-0001aaaa")), Decision::Lancer { seance: "s-0001aaaa".into(), session: None, consigne: "c".into(), chantier: ch() });
        let o = Seance::Ouverte("s-0001aaaa".into());
        assert_eq!(decider(&o, ouvrir("s-0002bbbb")), Decision::Refus(MESSAGE_DEJA));
        assert_eq!(decider(&o, Ordre::Ecrire { seance: "s-0001aaaa".into(), ligne: "L".into() }), Decision::Ecrire("L".into()));
        assert_eq!(decider(&o, Ordre::Ecrire { seance: "s-0002bbbb".into(), ligne: "L".into() }), Decision::Refus(MESSAGE_AUTRE_SEANCE));
        assert_eq!(decider(&Seance::Libre, Ordre::Ecrire { seance: "s-0001aaaa".into(), ligne: "L".into() }), Decision::Refus(MESSAGE_AUTRE_SEANCE));
        assert_eq!(decider(&o, Ordre::Fermer { seance: "s-0001aaaa".into() }), Decision::Fermer);
        assert_eq!(decider(&o, Ordre::Fermer { seance: "s-0002bbbb".into() }), Decision::Rien);
        assert_eq!(decider(&Seance::Libre, Ordre::Fermer { seance: "s-0001aaaa".into() }), Decision::Rien);
        assert_eq!(decider(&o, Ordre::Ping), Decision::Rien);
    }

    #[test]
    fn la_fin_d_un_texte_se_compte_en_caracteres() {
        assert_eq!(fin_de_texte("abcdé", 2), "dé");
        assert_eq!(fin_de_texte("ab", 5), "ab");
        assert_eq!(fin_de_texte(&"é".repeat(ERREURS_MAX + 3), ERREURS_MAX).chars().count(), ERREURS_MAX);
    }
}
