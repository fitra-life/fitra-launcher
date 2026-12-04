'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('fs');
const os = require('os');
const path = require('path');
const A = require('./aide');
const testCI = A.testSiPresent(test, ".github", "workflows", "windows-preuves.yml");

function job(nom) {
  const wf = A.lire('.github', 'workflows', 'windows-preuves.yml');
  const i = wf.indexOf(`\n  ${nom}:\n`);
  assert.ok(i >= 0, `le job ${nom} est absent du workflow`);
  const reste = wf.slice(i + 1);
  const fin = reste.slice(1).search(/\n {2}[a-z-]+:\n/);
  return fin < 0 ? reste : reste.slice(0, fin + 1);
}
const moitieWindows = () => A.lire('src-tauri', 'src', 'windows', 'mod.rs');
const horsTests = (t) => t.split('\n#[cfg(test)]\n')[0];

testCI("le job tauri construit l'appli ET son setup (CLI de Tauri, NSIS) pour x86_64-pc-windows-msvc avec le verrou, lance les tests Rust et garde les journaux", () => {
  const t = job('tauri');
  assert.match(t, /runs-on:\s*windows-2025/);
  assert.match(t, /npx --yes @tauri-apps\/cli@2\.12\.6 build --bundles nsis --target x86_64-pc-windows-msvc \$conf -- --locked 2>&1 \| tee preuves-tauri\/construction\.log/);
  assert.match(t, /cargo test --locked --lib --target x86_64-pc-windows-msvc --manifest-path src-tauri\/Cargo\.toml -- --exact --skip sources::tests::la_table_de_production_est_remplie_pour_cette_version_et_valide_telle_quelle 2>&1 \| tee preuves-tauri\/tests-rust\.log/);
  assert.doesNotMatch(t, /continue-on-error/, 'un echec de construction doit se voir');
  assert.match(t, /shell: bash/, 'bash (-eo pipefail) : un echec de cargo n est pas cache par tee, et sa sortie d erreur ne devient pas une exception PowerShell');
  assert.match(t, /\$statut = \(Get-AuthenticodeSignature \$sortie\)\.Status/, 'ce que Windows dit de la signature du setup est garde');
  assert.match(t, /if: always\(\)\s*\n\s*uses: actions\/upload-artifact@v4\s*\n\s*with:\s*\n\s*name: preuves-tauri\s*\n\s*path: preuves-tauri/);
});

testCI("le job tauri construit la Release avec les deux clés de mise à jour de la table (FITRA_MAJ_CLE : principale,secours), une seule source", () => {
  const t = job('tauri');
  const i = t.indexOf("- name: Construire l'appli et Fitra-Setup (CLI de Tauri, NSIS, Cargo.lock respecte)");
  assert.ok(i > 0, 'l\'étape de construction manque');
  const etape = t.slice(i, t.indexOf('\n      - name:', i + 1) > 0 ? t.indexOf('\n      - name:', i + 1) : undefined);
  assert.match(etape, /export FITRA_MAJ_CLE="\$\(node -e "process\.stdout\.write\(require\('\.\/windows\/sources\.json'\)\.cle_publique\.join\(','\)\)"\)"/, 'FITRA_MAJ_CLE ne vient pas de la table');
  assert.match(etape, /\[ "\$\(printf %s "\$FITRA_MAJ_CLE" \| tr ',' '\\n' \| grep -c '\^RW'\)" = 2 \] \|\| \{ echo "FITRA_MAJ_CLE : deux cles attendues"; exit 1; \}/);
  assert.ok(etape.indexOf('export FITRA_MAJ_CLE') >= 0 && etape.indexOf('export FITRA_MAJ_CLE') < etape.indexOf(' build --bundles nsis'), 'les clés après la construction');
  const s = JSON.parse(A.lire('windows', 'sources.json'));
  assert.equal(s.cle_publique.join(','), 'RWTlkfxs2FjAgjcJUfHW7pp8AMEwV9b3hcP4EffWInfABuI0o4aCNpM5,RWTGA/BcUuNdetmHG6WYPXIJScE7/mYBmFxkMJDLmMF6i1XVjiTAINyo');
});

testCI("la construction ne part plus à chaque envoi (la CI publique construit le même setup, gratuitement) ; le job NAT, lui, part à chaque envoi (la sécurité d'Ollama se prouve à chaque envoi)", () => {
  assert.match(job('tauri'), /^ {4}if: \$\{\{ contains\(github\.event\.head_commit\.message, '\[tauri\]'\) \|\| contains\(github\.event\.head_commit\.message, '\[installation-complete\]'\) \|\| inputs\.construire_tauri \}\}$/m);
  assert.match(job('ollama-nat'), /^ {4}if: \$\{\{ github\.event_name == 'push' \|\| inputs\.avec_ollama \}\}$/m);
});

testCI("la fonction Installer rend son code de retour SEUL (la sortie de l'installateur va au journal), en entier", () => {
  const t = job('installateur');
  const f = (t.match(/function Installer\(\$table, \$extra\) \{[\s\S]*?\n {10}\}/) || [''])[0];
  assert.ok(f, 'fonction Installer introuvable');
  assert.match(f, /& powershell\.exe @a \| Out-Host\s*\n\s*return \[int\]\$LASTEXITCODE/, 'sinon la fonction rend un tableau de lignes et « $code -eq 0 » est faux');
  assert.equal((f.match(/& powershell\.exe/g) || []).length, 1);
});

testCI('chaque checkout laisse tomber le jeton (persist-credentials: false)', () => {
  const wf = A.lire('.github', 'workflows', 'windows-preuves.yml');
  const n = (wf.match(/- uses: actions\/checkout@v4/g) || []).length;
  assert.ok(n >= 1);
  assert.equal((wf.match(/- uses: actions\/checkout@v4\s*\n\s+with:\s*\n\s+persist-credentials: false/g) || []).length, n);
});

test("windows-sys n'est une dependance que de Windows (jamais compile pour macOS), a la version deja dans le verrou", () => {
  const sections = A.lire('src-tauri', 'Cargo.toml').split(/^(?=\[)/m);
  const avec = sections.filter((s) => /^windows-sys\s*=/m.test(s));
  assert.equal(avec.length, 1, 'windows-sys doit apparaitre dans une seule section');
  assert.match(avec[0], /^\[target\.'cfg\(windows\)'\.dependencies\]/);
  assert.match(avec[0], /version = "0\.61"/);
  assert.match(A.lire('src-tauri', 'Cargo.lock'), /\nname = "windows-sys"\nversion = "0\.61\.\d+"/);
});

test("les noms des taches de l'appli sont ceux que pose l'installateur (fitra-commun.ps1)", () => {
  const m = A.lireScript('fitra-commun.ps1').match(/\$TachesNoms = @\{ Garder = '([^']+)'; Ollama = '([^']+)'/);
  assert.ok(m, '$TachesNoms introuvable dans fitra-commun.ps1');
  const t = moitieWindows().match(/pub const TACHES: \[&str; 2\] = \["([^"]+)", "([^"]+)"\];/);
  assert.ok(t, 'TACHES introuvable dans src-tauri/src/windows/mod.rs');
  assert.deepEqual([t[1], t[2]], [m[1], m[2]]);
});

test("ce que l'appli ne fait pas sous Windows renvoie a des scripts qui existent", () => {
  const p = moitieWindows().match(/pub const PAS_SOUS_WINDOWS: &str = "([^"]+)";/);
  assert.ok(p, 'PAS_SOUS_WINDOWS introuvable');
  const cites = p[1].match(/windows\/[a-z-]+\.ps1/g) || [];
  assert.ok(cites.length >= 2, p[1]);
  for (const c of cites) assert.ok(fs.existsSync(A.chemin(...c.split('/'))), `${c} n'existe pas`);
});

test("la moitie Windows ne lance aucun programme cherche dans le PATH (System32 par outil_systeme)", () => {
  const t = horsTests(moitieWindows());
  const appels = t.match(/Command::new\((?:[^()]|\([^()]*\))*\)/g) || [];
  assert.ok(appels.length >= 1);
  for (const a of appels) assert.equal(a, 'Command::new(schtasks())', `programme lance sans chemin complet : ${a}`);
  assert.match(t, /fn schtasks\(\)[^{]*\{\s*logique::outil_systeme\(/);
});

test("le Ctrl+Pause ne part qu'au groupe de l'enfant, et seulement s'il partage notre console", () => {
  const t = horsTests(moitieWindows());
  assert.match(t, /cmd\.creation_flags\(CREATE_NEW_PROCESS_GROUP \| fenetre\)/, 'sans groupe a lui, Ctrl+Pause toucherait toute la console (nous compris)');
  assert.match(t, /if !fini && job\.as_ref\(\)\.map\(\|j\| j\.poli\)\.unwrap_or\(false\) \{\s*\n(\s*\/\/.*\n)*\s*unsafe \{\s*\n\s*GenerateConsoleCtrlEvent\(CTRL_BREAK_EVENT, pid\);/);
  assert.equal((t.match(/GenerateConsoleCtrlEvent\(/g) || []).length, 1, 'un seul envoi, celui de arreter_enfant');
  assert.match(t, /JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE/, "l'arbre meurt avec l'appli");
});

testCI("les icones viennent de leurs sources SVG : le job tauri les fabrique (tauri icon, version epinglee) AVANT de construire, et icon.ico ne revient pas dans le depot", () => {
  for (const f of ['icon.svg', 'tray.svg']) {
    assert.match(A.lire('src-tauri', 'icons', f), /<svg [^>]*viewBox="0 0 (\d+) \1"/, `${f} : une source SVG carree`);
  }
  const t = job('tauri');
  const icones = t.indexOf('npx --yes @tauri-apps/cli@');
  assert.ok(icones > 0 && icones < t.indexOf(' build --bundles nsis'), 'les icones sont fabriquees AVANT la construction');
  assert.match(t, /npx --yes @tauri-apps\/cli@\d+\.\d+\.\d+ icon src-tauri\/icons\/icon\.svg /, 'icon.ico depuis icon.svg, CLI a version epinglee');
  assert.match(t, /npx --yes @tauri-apps\/cli@\d+\.\d+\.\d+ icon src-tauri\/icons\/tray\.svg [^\n]*--png 44/, 'tray.png (44 x 44) depuis tray.svg, CLI a version epinglee');
  assert.match(t, /cp preuves-tauri\/icones\/icon\.ico src-tauri\/icons\/icon\.ico/);
  assert.match(t, /cp preuves-tauri\/barre\/\*\.png src-tauri\/icons\/tray\.png/);
  assert.match(A.lire('src-tauri', 'src', 'lib.rs'), /include_bytes!\("\.\.\/icons\/tray\.png"\)/, "l'appli compile bien tray.png : il doit exister avant la construction");
  assert.match(A.lire('.gitignore'), /^src-tauri\/icons\/icon\.ico$/m, 'icon.ico ne revient pas dans le depot');
});

testCI("aucun nom garde (liste locale, hors du depot) dans la moitie Windows de l'appli ni dans le job tauri", (ctx) => {
  const g = A.nomsGardes();
  if (!g) return ctx.skip(A.LISTE_ABSENTE);
  for (const f of fs.readdirSync(A.chemin('src-tauri', 'src', 'windows'))) {
    assert.doesNotMatch(A.lire('src-tauri', 'src', 'windows', f), g.livres, `src-tauri/src/windows/${f} contient un nom garde`);
  }
  assert.doesNotMatch(job('tauri'), g.livres);
});

function tousLesFichiers(racine, rel = '') {
  const sortie = [];
  for (const n of fs.readdirSync(path.join(racine, rel), { withFileTypes: true })) {
    const r = rel ? `${rel}/${n.name}` : n.name;
    if (n.isDirectory()) {
      if (!['.git', 'target', 'build', 'node_modules'].includes(n.name)) sortie.push(...tousLesFichiers(racine, r));
    } else if (r !== A.LISTE_LOCALE.join('/') && r !== A.LISTE_ESSAI.join('/') && n.name !== '.git') sortie.push(r);
  }
  return sortie;
}

function cheminsDUtilisateur(texte, chemins) {
  const re = new RegExp(chemins.interdit.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '[A-Za-z0-9._-]+', 'g');
  return (texte.match(re) || []).filter((c) => ![].concat(chemins.permis).includes(c));
}

function fautesDeLArbre(racine, g) {
  const fautes = [];
  for (const f of tousLesFichiers(racine)) {
    const o = fs.readFileSync(path.join(racine, ...f.split('/')));
    if (o.includes(0)) continue;
    const t = o.toString('utf8');
    if (g.partout.test(t)) fautes.push(`${f} : un nom garde`);
    if (g.chemins) for (const c of cheminsDUtilisateur(t, g.chemins)) fautes.push(`${f} : un chemin d'utilisateur hors des formes permises (${c.slice(0, g.chemins.interdit.length + 1)}…)`);
  }
  return fautes;
}

test("aucun nom garde dans AUCUN fichier de l'arbre, et aucun chemin d'utilisateur macOS autre que l'exemple", (ctx) => {
  const g = A.nomsGardes();
  if (!g) return ctx.skip(A.LISTE_ABSENTE);
  assert.deepEqual(fautesDeLArbre(A.RACINE, g), []);
});

const LIGNES_AUTRES = [
  ['outil/liste.py', String.raw`    (r"memory\.db|chantiers-prive|liste-ouverte|\.git/|DATA_DIR|Path\.home\(|expanduser|/Users/|AUTRE", "un vrai fichier hors du dossier temporaire"),`],
  ['outil/sous/__main__.py', String.raw`  aspirer --profil /mnt/c/Users/<nom>       lecture seule des dossiers par défaut (ou --dossier Étiquette=chemin, répétable)`],
  ['outil/scan.py', String.raw`       r"(?:LaunchAgents|LaunchDaemons)/[^\s'\"]*\.plist|\bcrontab\s+(?:-\s|[^-\s#])|>>?\s*[\"']?(?:~|\$HOME|/Users/\w+)/\."` + '\n                    if prog.startswith(("/tmp", "/private/tmp", "/Users/Shared")):'],
];

test("les chemins : une alternance, un gabarit <…>, une regex et /Users/Shared passent ; un vrai /Users/<nom>/… dans un autre outil est vu (temoin)", () => {
  const chemins = { interdit: '/Users/', permis: ['/Users/Shared', '/Users/<'] };
  for (const [f, ligne] of LIGNES_AUTRES) assert.deepEqual(cheminsDUtilisateur(ligne, chemins), [], f);
  for (const forme of ['/Users/|AUTRE', '/Users/<nom>', String.raw`/Users/\w+`, '/Users/(x)', '/Users/[a-z]', '/Users/+', '/Users/*', '/Users/Shared/x']) {
    assert.deepEqual(cheminsDUtilisateur(forme, chemins), [], forme);
  }
  const U = '/Us' + 'ers/';
  for (const vrai of [`${U}quelquun/Desktop/x`, `${U}Shared2/x`, `${U}a.b-c_d/x`, `cd ${U}x`]) {
    assert.equal(cheminsDUtilisateur(vrai, chemins).length, 1, vrai);
  }
  const g = A.nomsGardes();
  const racine = A.dossierTemp('fitra-arbre-');
  try {
    for (const [f, ligne] of LIGNES_AUTRES) {
      fs.mkdirSync(path.join(racine, path.dirname(f)), { recursive: true });
      fs.writeFileSync(path.join(racine, f), ligne + '\n');
    }
    const gc = { ...g, chemins: chemins };
    assert.deepEqual(fautesDeLArbre(racine, gc), [], 'les trois lignes passent');
    fs.appendFileSync(path.join(racine, 'outil/liste.py'), `DOSSIER = "${U}quelquun/Desktop/x"\n`);
    assert.deepEqual(fautesDeLArbre(racine, gc), [`outil/liste.py : un chemin d'utilisateur hors des formes permises (${U}q…)`], 'temoin : un vrai chemin est vu');
  } finally {
    fs.rmSync(racine, { recursive: true, force: true });
  }
});

testCI("les tests Rust de Windows ne sautent QU'UN test, par son nom exact : celui de la table de RELEASE du Mac", () => {
  const wf = A.lire('.github', 'workflows', 'windows-preuves.yml');
  const lignes = wf.split('\n').filter((l) => /cargo test /.test(l) && !/^\s*#/.test(l));
  assert.ok(lignes.length >= 1);
  const sauts = lignes.flatMap((l) => [...l.matchAll(/--skip (\S+)/g)].map((m) => m[1]));
  assert.deepEqual(sauts, ['sources::tests::la_table_de_production_est_remplie_pour_cette_version_et_valide_telle_quelle'], 'un seul test saute');
  for (const l of lignes.filter((x) => x.includes('--skip'))) assert.match(l, / -- --exact --skip /, '--exact : le nom entier, jamais un morceau qui en sauterait d autres');
  assert.match(A.lire('src-tauri', 'src', 'sources.rs'), /\n    fn la_table_de_production_est_remplie_pour_cette_version_et_valide_telle_quelle\(\) \{/);
  assert.match(A.lire('src-tauri', 'src', 'sources.rs'), /\n    fn la_table_de_production_est_remplie_pour_cette_version_et_valide_telle_quelle\(\) \{\n[^\n]*\.join\("\.\.\/[a-z.]+\.json"\);\n[^\n]*read_to_string/, 'c est bien un test sur une table de release posee a la racine du depot');
});
