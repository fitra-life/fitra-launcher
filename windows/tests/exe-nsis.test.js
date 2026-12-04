'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const A = require('./aide');
const testCI = A.testSiPresent(test, ".github", "workflows", "windows-preuves.yml");
const { etapesDuWorkflow, lecturesDeSecretsHorsSignature } = require('./secrets-signature');

const conf = () => JSON.parse(A.lire('src-tauri', 'tauri.windows.conf.json'));
const confMac = () => JSON.parse(A.lire('src-tauri', 'tauri.conf.json'));
const modele = () => A.lire('src-tauri', 'windows', 'installer.nsi');
const hooks = () => A.lire('src-tauri', 'windows', 'hooks.nsh');
const workflow = () => A.lire('.github', 'workflows', 'windows-preuves.yml');
const job = (nom) => {
  const w = workflow();
  const i = w.indexOf(`\n  ${nom}:\n`);
  assert.ok(i >= 0, `le job ${nom} est absent du workflow`);
  const reste = w.slice(i + 1);
  const fin = reste.slice(1).search(/\n {2}[a-z-]+:\n/);
  return fin < 0 ? reste : reste.slice(0, fin + 1);
};
const brouillon = () => job('tauri') + job('installation-complete');
const sans = (t, motif) => t.split(/\r?\n/).filter((l) => !motif.test(l)).join('\n');
const hooksCode = () => sans(hooks(), /^\s*;/);
const brouillonCode = () => sans(brouillon(), /^\s*#/);
const macro = (nom) => {
  const t = hooksCode();
  const m = t.match(new RegExp(`^!macro ${nom}\\n([\\s\\S]*?)^!macroend$`, 'm'));
  assert.ok(m, `la macro ${nom} manque`);
  return m[1];
};
const etape = (t, debut) => {
  const e = etapesDuWorkflow(t).find((x) => x.nom.startsWith(debut));
  assert.ok(e, `l'etape « ${debut}... » manque`);
  return e.texte;
};

const AMONT_SHA256 = 'd00089d3b1a2c4a30d7b6e098079100cb8f25e980f84d4515aca4597b95e967d';
const LIGNE_AMONT = '      StrCpy $INSTDIR "$LOCALAPPDATA\\${PRODUCTNAME}"';
const LIGNE_FITRA = '      StrCpy $INSTDIR "$LOCALAPPDATA\\Programs\\${PRODUCTNAME}"';
const CLI = '2.12.6';

const LOCAL = 'C:\\Users\\Élise\\AppData\\Local';
const ROAMING = 'C:\\Users\\Élise\\AppData\\Roaming';
const DONNEES = `${LOCAL}\\Fitra`;
const APPLI = `${LOCAL}\\Programs\\Fitra`;
const bas = (s) => s.toLowerCase();
const dedans = (p, d) => bas(p) === bas(d) || bas(p).startsWith(bas(d) + '\\');

test('tauri.windows.conf.json : du JSON, et SEULEMENT des cles connues de Tauri v2 (verifiees contre config.rs de tauri-utils 2.10.4)', () => {
  const c = conf();
  const permis = {
    racine: ['$schema', 'bundle'],
    bundle: ['active', 'publisher', 'copyright', 'targets', 'resources', 'windows'],
    windows: ['webviewInstallMode', 'nsis'],
    nsis: ['installMode', 'languages', 'displayLanguageSelector', 'installerHooks', 'template'],
    webview: ['type', 'silent'],
  };
  const dans = (o, liste, ou) => { for (const k of Object.keys(o)) assert.ok(liste.includes(k), `cle inconnue a ${ou} : ${k}`); };
  dans(c, permis.racine, 'la racine');
  dans(c.bundle, permis.bundle, 'bundle');
  dans(c.bundle.windows, permis.windows, 'bundle.windows');
  dans(c.bundle.windows.nsis, permis.nsis, 'bundle.windows.nsis');
  dans(c.bundle.windows.webviewInstallMode, permis.webview, 'bundle.windows.webviewInstallMode');
  assert.equal(c.productName, undefined, 'le nom du produit reste celui de tauri.conf.json');
  assert.equal(c.identifier, undefined, "l'identifiant reste celui de tauri.conf.json");
  // l'editeur et le copyright du setup (Panneau de configuration, proprietes du .exe) : le titulaire, comme NOTICE et LICENSE
  assert.match(c.bundle.publisher, /^\S.*\S$/, 'bundle.publisher vide');
  assert.match(c.bundle.copyright, /^Copyright \S/, 'bundle.copyright ne commence pas par Copyright');
  assert.ok(c.bundle.copyright.includes(c.bundle.publisher), 'le copyright ne nomme pas le titulaire (bundle.publisher)');
});

test('tauri.windows.conf.json : chaque cle est un champ de BundleConfig, WindowsConfig, NsisConfig (tauri-utils 2.10.4, si present)', (ctx) => {
  const reg = path.join(os.homedir(), '.cargo', 'registry', 'src');
  const cand = fs.existsSync(reg) ? fs.readdirSync(reg).map((d) => path.join(reg, d, 'tauri-utils-2.10.4', 'src', 'config.rs')).filter((f) => fs.existsSync(f)) : [];
  if (!cand.length) return ctx.skip('tauri-utils 2.10.4 absent du registre cargo de cette machine');
  const src = fs.readFileSync(cand[0], 'utf8');
  const champs = (nom) => {
    const i = src.indexOf(`pub struct ${nom} {`);
    assert.ok(i >= 0, `${nom} introuvable dans config.rs`);
    const corps = src.slice(i, src.indexOf('\n}\n', i));
    return [...corps.matchAll(/^\s*pub ([a-z0-9_]+):/gm)].map((m) => m[1].replace(/_([a-z0-9])/g, (_, x) => x.toUpperCase()));
  };
  const c = conf();
  for (const [o, s] of [[c.bundle, 'BundleConfig'], [c.bundle.windows, 'WindowsConfig'], [c.bundle.windows.nsis, 'NsisConfig']]) {
    const f = champs(s);
    for (const k of Object.keys(o)) assert.ok(f.includes(k), `${k} n'est pas un champ de ${s}`);
  }
  assert.match(src, /pub enum WebviewInstallMode \{[\s\S]*?DownloadBootstrapper \{[\s\S]*?silent: bool,/, 'downloadBootstrapper { silent } dans WebviewInstallMode');
  assert.match(src, /#\[serde\(tag = "type", rename_all = "camelCase", deny_unknown_fields\)\]\n#\[cfg_attr\(feature = "schema", derive\(JsonSchema\)\)\]\npub enum WebviewInstallMode/);
  assert.match(src, /pub enum NSISInstallerMode \{[\s\S]*?CurrentUser,/);
});

test("tauri.windows.conf.json : emballage actif, NSIS seul, pour l'utilisateur seul (pas d'UAC a l'installation de l'appli), en francais, WebView2 telecharge en silence", () => {
  const b = conf().bundle;
  assert.equal(b.active, true);
  assert.deepEqual(b.targets, ['nsis']);
  assert.equal(b.windows.nsis.installMode, 'currentUser');
  assert.deepEqual(b.windows.nsis.languages, ['French']);
  assert.equal(b.windows.nsis.displayLanguageSelector, false);
  assert.deepEqual(b.windows.webviewInstallMode, { type: 'downloadBootstrapper', silent: true });
});

test('tauri.windows.conf.json : le crochet et le modele sont declares (chemins relatifs a src-tauri, le dossier courant de la CLI) et existent', () => {
  const n = conf().bundle.windows.nsis;
  assert.equal(n.installerHooks, './windows/hooks.nsh');
  assert.equal(n.template, './windows/installer.nsi');
  for (const f of [n.installerHooks, n.template]) assert.ok(fs.existsSync(A.chemin('src-tauri', f)), `${f} est introuvable dans src-tauri`);
});

test("tauri.conf.json (le Mac) ne change pas : l'emballage y reste inactif ; son identifiant n'est pas le nom du dossier des donnees", () => {
  const m = confMac();
  assert.deepEqual(m.bundle, { active: false });
  assert.equal(m.productName, 'Fitra', "le nom de l'entree de desinstallation (HKCU\\...\\Uninstall\\Fitra) et de ${PRODUCTNAME}");
  for (const base of [LOCAL, ROAMING]) {
    const p = `${base}\\${m.identifier}`;
    assert.ok(!dedans(p, DONNEES) && !dedans(DONNEES, p), `${p} touche le dossier des donnees`);
  }
});

test("installer.nsi : la copie du modele de tauri-bundler 2.10.6 ne differe de l'original QUE par la ligne du dossier par defaut", () => {
  const t = modele();
  assert.ok(!t.includes('\r'), 'des fins de ligne CRLF : la copie n est plus celle de l amont (.gitattributes -text)');
  const FIN_ENTETE = '; ---- end of the Fitra header ----\n';
  const fin = t.indexOf(FIN_ENTETE);
  assert.ok(fin > 0, "l'en-tete de licence de Tauri manque en tete de installer.nsi");
  const entete = t.slice(0, fin);
  assert.match(entete, /^; Copyright 2019-2024 Tauri Programme within The Commons Conservancy$/m);
  assert.match(entete, /^; SPDX-License-Identifier: Apache-2\.0$/m);
  assert.match(entete, /^; SPDX-License-Identifier: MIT$/m);
  assert.match(entete, /^; Modified copy of the NSIS installer template of tauri-bundler 2\.10\.6, by /m, 'la modification n est pas dite (Apache 4 b)');
  assert.ok(entete.split('\n').every((l) => l === '' || l.startsWith(';')), "l'en-tete ne doit porter que des commentaires NSIS");
  const lignes = t.slice(fin + FIN_ENTETE.length).split('\n');
  const ici = lignes.map((l, i) => (l === LIGNE_FITRA ? i : -1)).filter((i) => i >= 0);
  assert.deepEqual(ici.length, 1, 'la ligne de Fitra doit apparaitre une fois exactement');
  assert.ok(!lignes.includes(LIGNE_AMONT), "la ligne de l'amont est encore la");
  const remis = lignes.slice();
  remis[ici[0]] = LIGNE_AMONT;
  const h = crypto.createHash('sha256').update(remis.join('\n')).digest('hex');
  assert.equal(h, AMONT_SHA256, "remise a la ligne de l'amont, la copie n'est pas l'installer.nsi de tauri-bundler 2.10.6");
  const avant = lignes.slice(ici[0] - 2, ici[0]).join('\n');
  assert.match(avant, /!else if "\$\{INSTALLMODE\}" == "currentUser"$/);
  assert.ok(lignes.slice(ici[0] - 20, ici[0]).some((l) => l.includes('${If} $INSTDIR == "${PLACEHOLDER_INSTALL_DIR}"')));
});

testCI('installer.nsi : ASCII seulement, et la CLI de Tauri est partout celle qui embarque ce modele (2.12.6 -> tauri-bundler 2.10.6)', () => {
  const o = A.lireOctets('src-tauri', 'windows', 'installer.nsi');
  for (let i = 0; i < o.length; i++) assert.ok(o[i] < 0x80, `octet hors ASCII a ${i}`);
  for (const [nom, t] of [['brouillon', brouillonCode()], ['workflow', workflow()]]) {
    const v = new Set([...t.matchAll(/@tauri-apps\/cli@([0-9A-Za-z.-]+)/g)].map((m) => m[1]));
    assert.deepEqual([...v], [CLI], `${nom} : une autre CLI que ${CLI} demanderait une nouvelle copie du modele`);
  }
  const lock = A.lire('src-tauri', 'Cargo.lock').match(/\nname = "tauri"\nversion = "(\d+\.\d+)\.\d+"/);
  assert.ok(lock, 'la crate tauri est introuvable dans le verrou');
  assert.equal(CLI.split('.').slice(0, 2).join('.'), lock[1], "la CLI n'est pas de la serie (majeur.mineur) de la crate tauri du Cargo.lock");
});

function suppressionsNsis(texte, ressources, identifiant) {
  const vars = {
    '${BUNDLEID}': identifiant, '${PRODUCTNAME}': 'Fitra', '${MAINBINARYNAME}': 'fitra-logiciel', '${MANUFACTURER}': 'Fitra',
    '$OldMainBinaryName': 'ancien.exe', '$TEMP': `${LOCAL}\\Temp`, '$AppStartMenuFolder': 'Fitra', '$INSTDIR': APPLI, '$4': APPLI,
    '$LOCALAPPDATA': LOCAL, '$APPDATA': ROAMING, '$SMPROGRAMS': `${ROAMING}\\Microsoft\\Windows\\Start Menu\\Programs`,
    '$DESKTOP': 'C:\\Users\\Élise\\Desktop',
  };
  const res = [];
  const lignes = texte.split(/\r?\n/);
  for (let i = 0; i < lignes.length; i++) {
    const l = lignes[i];
    if (/^\s*;/.test(l)) continue;
    const m = l.match(/^\s*(Delete|RMDir|RmDir)\b((?:\s+\/\w+)*)\s+"([^"]*)"\s*$/i);
    if (!m) { assert.doesNotMatch(l, /^\s*(Delete|RMDir|RmDir)\b/i, `suppression illisible : ${l}`); continue; }
    let gabarits = [m[3]];
    if (m[3].includes('{{this.[1]}}')) gabarits = Object.values(ressources).map((c) => m[3].replace('{{this.[1]}}', c.replace(/\//g, '\\')));
    else if (m[3].includes('{{this}}') && /resources_ancestors/.test(lignes[i - 1] || '')) gabarits = [...new Set(Object.values(ressources).map((c) => path.posix.dirname(c)).filter((d) => d !== '.'))].map((d) => m[3].replace('{{this}}', d.replace(/\//g, '\\')));
    else if (m[3].includes('{{this}}')) gabarits = [];
    for (const g of gabarits) {
      let p = g.replace(/\\\\/g, '\\');
      for (const [k, v] of Object.entries(vars).sort((a, b) => b[0].length - a[0].length)) p = p.split(k).join(v);
      res.push({ ligne: i + 1, commande: m[1], recursif: /\/r\b/i.test(m[2]), chemin: p });
    }
  }
  return res;
}

test("la desinstallation NSIS (modele + crochet) n'efface JAMAIS %LOCALAPPDATA%\\Fitra : seul desinstaller-fitra.ps1 le fait", () => {
  const ress = conf().bundle.resources;
  const id = confMac().identifier;
  const s = suppressionsNsis(modele(), ress, id);
  assert.ok(s.length >= 10, `trop peu de suppressions lues (${s.length}) : le lecteur ne lit plus le modele`);
  for (const x of s) {
    assert.doesNotMatch(x.chemin, /\$|\{\{/, `ligne ${x.ligne} : une variable inconnue dans « ${x.chemin} » (a calculer avant de juger)`);
    assert.ok(!dedans(x.chemin, DONNEES), `ligne ${x.ligne} : ${x.commande} « ${x.chemin} » est dans le dossier des donnees`);
    if (x.recursif) assert.ok(!dedans(DONNEES, x.chemin), `ligne ${x.ligne} : ${x.commande} /r « ${x.chemin} » emporterait le dossier des donnees`);
  }
  assert.deepEqual(s.filter((x) => x.recursif).map((x) => x.chemin).sort(), [`${LOCAL}\\${id}`, `${ROAMING}\\${id}`].sort());
  assert.deepEqual(suppressionsNsis(hooks(), ress, id), []);
  assert.doesNotMatch(hooksCode(), /\b(Delete|RMDir|RmDir|RMDirectory)\b/i);
});

test('temoin du lecteur de suppressions : un RMDir /r du dossier des donnees, ou de son parent, serait vu', () => {
  const ress = conf().bundle.resources;
  const vu = (ligne) => suppressionsNsis(ligne, ress, 'life.fitra.logiciel')[0];
  assert.ok(dedans(vu('  RmDir /r "$LOCALAPPDATA\\${PRODUCTNAME}"').chemin, DONNEES));
  const parent = vu('  RMDir /r /REBOOTOK "$LOCALAPPDATA"');
  assert.ok(parent.recursif && dedans(DONNEES, parent.chemin));
  assert.match(vu('  Delete "$PROFILE\\x"').chemin, /\$PROFILE/, 'une variable inconnue reste visible');
  assert.deepEqual(suppressionsNsis('  Delete "$INSTDIR\\\\{{this.[1]}}"', { a: 'windows/x.ps1' }, 'i').map((x) => x.chemin), [`${APPLI}\\windows\\x.ps1`]);
});

test("desinstaller-fitra.ps1 ne vise JAMAIS %LOCALAPPDATA%\\Programs\\Fitra (le dossier de l'appli) : ses seules suppressions recursives sont gardees", () => {
  const sansCommentaires = (t) => t.split(/\r?\n/).filter((l) => !/^\s*#/.test(l)).join('\n');
  const U = A.lire('windows', 'desinstaller-fitra.ps1');
  const C = A.lire('windows', 'fitra-commun.ps1');
  for (const [nom, t] of [['desinstaller-fitra.ps1', U], ['fitra-commun.ps1', C], ['lancer-en-admin.ps1', A.lire('windows', 'lancer-en-admin.ps1')]]) {
    assert.doesNotMatch(sansCommentaires(t), /\bPrograms\b|ProgramFiles|PSScriptRoot[^\n]*Remove-Item|Remove-Item[^\n]*PSScriptRoot/i, `${nom} nomme le dossier des programmes ou supprime a cote de lui`);
  }
  const permis = new Set(['$conf', '$complet', '$tar', '$dossier']);
  const fC = A.fonctions(C);
  let recursifs = 0;
  for (const [nom, t] of [['desinstaller-fitra.ps1', U], ['fitra-commun.ps1', C]]) {
    for (const l of sansCommentaires(t).split('\n').filter((x) => /Remove-Item/.test(x))) {
      const m = l.match(/Remove-Item -LiteralPath (\$\w+)/);
      assert.ok(m && permis.has(m[1]), `${nom} : une suppression inattendue : ${l.trim()}`);
      if (/-Recurse/.test(l)) {
        recursifs++;
        assert.equal(m[1], '$complet');
        assert.ok(['Supprimer-Dans-Fitra', 'Supprimer-Racine-Fitra'].some((f) => fC[f] && fC[f].includes(l.trim())), `${nom} : un -Recurse hors des deux fonctions gardees : ${l.trim()}`);
      }
    }
  }
  assert.equal(recursifs, 2);
  assert.match(C, /^\$Racine = Join-Path \$env:LOCALAPPDATA 'Fitra'$/m);
  assert.equal((sansCommentaires(C + '\n' + U).match(/\$Racine\s*=|\$D\.Racine\s*=|\$D\[['"]Racine['"]\]\s*=/g) || []).length, 1);
  assert.match(C, /^ {2}Racine = \$Racine$/m);
  assert.match(fC['Supprimer-Racine-Fitra'], /\$attendu = \[IO\.Path\]::GetFullPath\(\(Join-Path \$env:LOCALAPPDATA 'Fitra'\)\)\.TrimEnd\('\\'\)\n\s*\$profil[^\n]*\n\s*if \(\$complet -ne \$attendu\) \{ throw/);
  assert.match(fC['Supprimer-Dans-Fitra'], /if \(\$complet\.Length -le \$base\.Length -or -not \$complet\.StartsWith\(\$base \+ '\\', \[StringComparison\]::OrdinalIgnoreCase\)\) \{\n\s*throw/);
});

test("le modele des deux gardes du script : le dossier de l'appli et ce qu'il contient sont refuses, le dossier des donnees accepte", () => {
  const racineOk = (p) => p.replace(/\\+$/, '') === DONNEES;
  const dansOk = (p) => { const c = p.replace(/\\+$/, ''); return c.length > DONNEES.length && bas(c).startsWith(bas(DONNEES) + '\\'); };
  for (const p of [APPLI, `${APPLI}\\windows`, `${APPLI}\\fitra-logiciel.exe`, `${LOCAL}\\Programs`, `${LOCAL}\\Fitra-appli`]) {
    assert.ok(!racineOk(p) && !dansOk(p), p);
  }
  assert.ok(racineOk(DONNEES) && dansOk(`${DONNEES}\\distribution`) && !dansOk(DONNEES));
  assert.ok(!dedans(APPLI, DONNEES) && !dedans(DONNEES, APPLI), "l'appli et les donnees sont deux dossiers freres");
});

test('hooks.nsh : ASCII seulement, les quatre macros, et les blocs If fermes', () => {
  const o = A.lireOctets('src-tauri', 'windows', 'hooks.nsh');
  for (let i = 0; i < o.length; i++) assert.ok(o[i] < 0x80, `octet hors ASCII a ${i}`);
  const t = hooksCode();
  assert.equal((t.match(/^\s*!macro\s/gm) || []).length, (t.match(/^\s*!macroend\b/gm) || []).length);
  for (const m of ['NSIS_HOOK_PREINSTALL', 'NSIS_HOOK_POSTINSTALL', 'NSIS_HOOK_PREUNINSTALL', 'NSIS_HOOK_POSTUNINSTALL']) assert.match(t, new RegExp(`^!macro ${m}$`, 'm'), `${m} manque`);
  for (const m of ['NSIS_HOOK_PREINSTALL', 'NSIS_HOOK_PREUNINSTALL']) {
    const c = macro(m);
    assert.equal((c.match(/\$\{(If|IfNot)\}/g) || []).length, (c.match(/\$\{EndIf\}/g) || []).length, `${m} : un \${If} sans \${EndIf}`);
  }
});

test("hooks.nsh, a l'installation : l'appli est REFUSEE dans %LOCALAPPDATA%\\Fitra et dessous (un /D= ou un dossier choisi a la main)", () => {
  const c = macro('NSIS_HOOK_PREINSTALL');
  const attendu = [
    '  StrCpy $R0 "$LOCALAPPDATA\\Fitra"',
    '  StrLen $R1 $R0',
    '  StrCpy $R2 $INSTDIR $R1',
    '  StrCpy $R3 $INSTDIR 1 $R1',
    '  ${If} $R2 == $R0',
    '    ${If} $R3 == ""',
    '    ${OrIf} $R3 == "\\"',
  ].join('\n');
  assert.ok(c.includes(attendu), 'la comparaison du debut de $INSTDIR avec le dossier des donnees a change');
  assert.match(c, /\$\{OrIf\} \$R3 == "\\"\n\s*MessageBox MB_OK\|MB_ICONSTOP "[^"]*" \/SD IDOK\n\s*SetErrorLevel 2\n\s*Abort "[^"]*"\n\s*\$\{EndIf\}\n\s*\$\{EndIf\}/);
  const refuse = (instdir) => {
    const r0 = `${LOCAL}\\Fitra`;
    const r2 = instdir.slice(0, r0.length);
    const r3 = instdir.slice(r0.length, r0.length + 1);
    return bas(r2) === bas(r0) && (r3 === '' || r3 === '\\');
  };
  for (const p of [DONNEES, `${LOCAL}\\fitra`, `${DONNEES}\\installateur`, `${DONNEES}\\`]) assert.ok(refuse(p), p);
  for (const p of [APPLI, `${LOCAL}\\Fitra-appli`, `${LOCAL}\\Fitra2`, 'D:\\Fitra', LOCAL]) assert.ok(!refuse(p), p);
});

test("hooks.nsh, a la desinstallation : desinstaller-fitra.ps1 PAR le lanceur (une seule UAC), depuis windows\\ de l'appli, la vraie powershell 64 bits", () => {
  const c = macro('NSIS_HOOK_PREUNINSTALL');
  const lignes = c.split('\n').filter((l) => /ExecWait/.test(l));
  assert.equal(lignes.length, 1, 'un seul ExecWait');
  assert.match(lignes[0], /^\s*ExecWait '"\$WINDIR\\System32\\WindowsPowerShell\\v1\.0\\powershell\.exe" -NoProfile -ExecutionPolicy Bypass -File "\$INSTDIR\\windows\\lancer-en-admin\.ps1" desinstaller \$R1' \$0$/);
  assert.doesNotMatch(hooksCode(), /desinstaller-fitra\.ps1|RunAs|-Verb|installateur/i, "pas d'elevation propre, pas de dossier de l'installateur du script");
  assert.match(c, /\$\{DisableX64FSRedirection\}\n\s*ClearErrors\n\s*ExecWait[^\n]*\n\s*\$\{If\} \$\{Errors\}\n\s*StrCpy \$0 "1"\n\s*\$\{EndIf\}\n\s*\$\{EnableX64FSRedirection\}/, 'un ExecWait qui echoue (powershell introuvable) compte comme un echec');
  assert.equal(conf().bundle.resources['../windows/lancer-en-admin.ps1'], 'windows/lancer-en-admin.ps1');
  assert.equal(conf().bundle.resources['../windows/desinstaller-fitra.ps1'], 'windows/desinstaller-fitra.ps1');
});

test('hooks.nsh : un code non nul (UAC refusee 4, compte standard 5, deja en cours 13, echec) ARRETE la desinstallation : les fichiers restent', () => {
  const c = macro('NSIS_HOOK_PREUNINSTALL');
  assert.match(c, /\$\{EnableX64FSRedirection\}\n\s*\$\{If\} \$0 <> 0\n\s*DetailPrint "[^"]*\$0[^"]*"\n\s*SetErrorLevel \$0\n\s*Abort "[^"]*"\n\s*\$\{EndIf\}/);
});

test("hooks.nsh : ni une mise a jour (/UPDATE) ni « desinstaller avant de reinstaller » (le desinstalleur lance sur place par le setup) ne retirent Fitra", () => {
  const c = macro('NSIS_HOOK_PREUNINSTALL');
  const attendu = [
    '  StrCpy $R9 "oui"',
    '  ${If} $UpdateMode = 1',
    '    StrCpy $R9 "non"',
    '  ${EndIf}',
    '  ${IfNot} ${Silent}',
    '    ${If} $EXEDIR == $INSTDIR',
    '      StrCpy $R9 "non"',
    '    ${EndIf}',
    '  ${EndIf}',
  ].join('\n');
  assert.ok(c.startsWith(attendu + '\n'), 'la decision « retirer Fitra ou non » a change, ou elle ne vient plus en premier');
  const iDecision = c.indexOf('${If} $R9 == "oui"');
  assert.ok(iDecision > 0 && iDecision < c.indexOf('ExecWait'), "l'ExecWait n'est pas gardee par la decision");
  assert.match(c, /\$\{Else\}\n\s*DetailPrint "Mise a jour ou reinstallation[^"]*"\n\s*\$\{EndIf\}\n$/);
  assert.match(modele(), /StrCpy \$R1 "\$R1 _\?=\$4" ; append uninstall directory\n\s*ExecWait '\$R1' \$0/);
});

test("hooks.nsh : « exporter la memoire ou non » est TRANCHE par le proprietaire : on garde l'export, le script le fait par defaut", () => {
  assert.match(hooks(), /^; ----- DECISION DU PROPRIETAIRE \(tranchee\) : on GARDE l'export de la memoire a la desinstallation\. -----$/m);
  assert.doesNotMatch(hooks(), /non tranchee/);
  const t = hooksCode();
  assert.match(t, /^\s*!define FITRA_ARGS_DESINSTALL "-Oui"$/m);
  const c = macro('NSIS_HOOK_PREUNINSTALL');
  assert.match(c, /StrCpy \$R1 "\$\{FITRA_ARGS_DESINSTALL\}"\n\s*\$\{If\} \$\{Silent\}\n\s*StrCpy \$R1 "-Oui"\n\s*ReadEnvStr \$R2 "FITRA_DESINSTALL_SANS_EXPORT"\n\s*\$\{If\} \$R2 == "1"\n\s*StrCpy \$R1 "-Oui -SansExport"\n\s*\$\{EndIf\}\n\s*System::Call 'Kernel32::SetEnvironmentVariable\(t "FITRA_LANCEUR_CI", t "1"\)i'\n\s*\$\{EndIf\}/);
  assert.equal((t.match(/-SansExport/g) || []).length, 1, "-SansExport n'apparait qu'une fois (la CI, qui le demande expres)");
  assert.doesNotMatch(t, /-ExporterVers/);
});

test("hooks.nsh : il retire la valeur RunOnce de l'appli (le nom de exe.rs), et dit ce qui reste : la fonction Windows WSL", () => {
  const c = macro('NSIS_HOOK_PREUNINSTALL');
  const exe = A.lire('src-tauri', 'src', 'windows', 'exe.rs');
  const valeur = exe.match(/pub const VALEUR_APPLI: &str = "([^"]+)";/)[1];
  const cle = exe.match(/pub const CLE_RUNONCE: &str = r"HKCU\\([^"]+)";/)[1];
  assert.ok(c.includes(`DeleteRegValue HKCU "${cle}" "${valeur}"`), 'la valeur RunOnce de exe.rs n est pas retiree');
  assert.ok(c.indexOf('DeleteRegValue') > c.indexOf('Abort'), 'retiree seulement apres un script reussi');
  assert.match(c, /DetailPrint "Il reste sur cet ordinateur la fonction Windows WSL[^"]*Fitra ne la retire pas/);
  assert.match(c, /\$\{IfNot\} \$\{Silent\}\n\s*MessageBox MB_OK\|MB_ICONINFORMATION "Fitra est retire\.[^"]*WSL[^"]*"\n/);
});

test('.gitattributes : le crochet, le modele et la config de Windows sans conversion de fin de ligne', () => {
  const g = A.lire('.gitattributes').split(/\r?\n/).map((l) => l.trim());
  for (const l of ['src-tauri/windows/*.nsh -text', 'src-tauri/windows/*.nsi -text', 'src-tauri/tauri.windows.conf.json -text']) assert.ok(g.includes(l), `ligne manquante : ${l}`);
  for (const f of [['src-tauri', 'windows', 'hooks.nsh'], ['src-tauri', 'tauri.windows.conf.json']]) assert.ok(!A.lireOctets(...f).includes(13), `${f.join('/')} contient un CR`);
});

testCI('ci : P-TAURI-BUILD construit l\'appli ET le setup par la CLI (build --bundles nsis), verrou respecte, la table de CE run avant', () => {
  const t = brouillonCode();
  assert.match(t, /^ {2}tauri:$/m);
  assert.match(t, /^ {4}name: P-TAURI-BUILD /m);
  assert.match(t, /^ {4}needs: paquets-linux$/m);
  const e = etape(t, "Construire l'appli et Fitra-Setup");
  assert.match(e, /npx --yes @tauri-apps\/cli@[0-9.]+ build --bundles nsis --target x86_64-pc-windows-msvc \$conf -- --locked/);
  assert.match(e, /export FITRA_MAJ_CLE="\$\(node -e "process\.stdout\.write\(require\('\.\/windows\/sources\.json'\)\.cle_publique\.join\(','\)\)"\)"/);
  assert.match(e, /cp "\$1" "exe\/Fitra-Setup-\$version\.exe"/);
  assert.match(t, /cp paquets-linux\/sources-\*\.json windows\/sources\.json/, 'la table remplie de CE run doit remplacer la ressource');
  assert.ok(t.indexOf('cp paquets-linux/sources-*.json') < t.indexOf(' build --bundles nsis'), 'la table avant la construction');
  assert.match(t, /name: fitra-setup-tauri\n\s+path: exe/, "pas « fitra-setup » : c'est l'artefact de construire-exe, dans le meme run");
  assert.match(job('installation-complete'), /name: fitra-setup-tauri\n\s+path: fitra-setup/);
  assert.match(t, /persist-credentials: false/);
});

testCI("ci : la signature est CONDITIONNELLE au secret ; sans lui, une ligne dans $GITHUB_STEP_SUMMARY et rien n'est signe", () => {
  const e = etape(brouillonCode(), 'Signature');
  assert.match(e, /^\s+FITRA_SIGN_SHA1: \$\{\{ secrets\.FITRA_SIGN_SHA1 \}\}$/m);
  const iGarde = e.indexOf('if (-not $env:FITRA_SIGN_SHA1) {');
  assert.ok(iGarde > 0, 'la garde sur le secret manque');
  const iSortie = e.indexOf('exit 0', iGarde);
  const iResume = e.indexOf('Add-Content -Path $env:GITHUB_STEP_SUMMARY', iGarde);
  const iSigne = e.indexOf('signtool.exe', iGarde);
  assert.ok(iResume > iGarde && iResume < iSortie, "la ligne du resume n'est pas dans la branche « pas de secret »");
  assert.ok(iSortie < iSigne, 'la commande de signature vient AVANT la sortie de la branche « pas de secret »');
  assert.match(e, /Signature : NON\. Le secret FITRA_SIGN_SHA1 n'existe pas/);
  assert.ok(brouillonCode().indexOf('- name: Signature') < brouillonCode().indexOf(' build --bundles nsis'), 'la signature se prepare AVANT la construction');
});

testCI("ci : signtool en sha256, RSA exige, horodatage RFC 3161 ; Tauri l'appelle sur CHAQUE binaire (signCommand, %1) ; le fichier ne reste pas", () => {
  const e = etape(brouillonCode(), 'Signature');
  assert.match(e, /if \(\$cert\.PublicKey\.Oid\.FriendlyName -ne 'RSA'\) \{ throw/);
  assert.match(e, /cmd = 'signtool\.exe'/);
  assert.match(e, /args = @\('sign', '\/sha1', \$sha1, '\/fd', 'sha256', '\/tr', \$env:FITRA_SIGN_TSA, '\/td', 'sha256', '\/d', 'Fitra', '%1'\)/);
  assert.match(e, /signCommand/);
  const c = etape(brouillonCode(), "Construire l'appli et Fitra-Setup");
  assert.match(c, /if \[ -f src-tauri\/signature\.conf\.json \]; then conf="--config \$\(pwd -W\)\/src-tauri\/signature\.conf\.json"; fi/);
  assert.ok(c.indexOf('rm -f src-tauri/signature.conf.json') > c.indexOf(' build --bundles nsis'), 'le fichier de signature est supprime apres la construction');
  assert.match(A.lire('.gitignore'), /^src-tauri\/signature\.conf\.json$/m, 'le fichier de signature ne peut pas etre suivi par git');
});

testCI('ci : le setup est controle (Valid exige si le certificat existait), et chaque binaire INSTALLE aussi (P-SIGNATURE-EXE)', () => {
  const s = etape(brouillonCode(), 'Ce que dit Windows du setup');
  assert.match(s, /if \(\$attendu -and \$statut -ne 'Valid'\) \{ throw/);
  const e = etape(brouillonCode(), 'P-SIGNATURE-EXE');
  assert.match(e, /^\s+if: always\(\)$/m);
  assert.match(e, /\$dir = Join-Path \$env:LOCALAPPDATA 'Programs\\Fitra'/);
  assert.match(e, /Get-ChildItem \$dir -Recurse -File -Include \*\.exe, \*\.dll/);
  assert.match(e, /if \(\$signe -and @\(\$lignes \| Where-Object \{ \$_ -notmatch ': Valid\$' \}\)\.Count -gt 0\) \{[^}]*exit 1 \}/);
  assert.match(e, /fitra-setup\\signature\.txt/);
});

testCI('ci : la variante SSL.com eSigner (CodeSignTool) est la, en commentaire seulement', () => {
  const b = brouillon();
  for (const o of ['CodeSignTool.bat', "'sign'", '-username=', '-password=', '-credential_id=', '-totp_secret=', '-input_file_path=%1', '-override=true']) assert.ok(b.split('\n').some((l) => /^\s*#/.test(l) && l.includes(o)), `${o} manque dans la variante commentee`);
  assert.ok(!brouillonCode().includes('CodeSignTool'), 'la variante eSigner ne doit pas etre active');
});

testCI("ci : AUCUNE autre etape que « Signature » ne lit un secret, seulement des FITRA_SIGN_* ; aucune adresse ecrite", () => {
  assert.deepEqual(lecturesDeSecretsHorsSignature(brouillon()), []);
  assert.ok((brouillonCode().match(/secrets\./g) || []).length >= 2);
  for (const a of brouillonCode().match(/https?:\/\/[^\s"')]+/g) || []) assert.fail(`adresse dans le brouillon : ${a}`);
});

test("la regle « aucun secret » assouplie : un secret ailleurs, mal nomme, hors etape ou sous une autre forme est refuse", () => {
  const ok = '    steps:\n      - name: Signature (x)\n        env:\n          A: ${{ secrets.FITRA_SIGN_SHA1 }}\n';
  assert.deepEqual(lecturesDeSecretsHorsSignature(ok), []);
  assert.equal(lecturesDeSecretsHorsSignature('    steps:\n      - name: Construire\n        env:\n          A: ${{ secrets.FITRA_SIGN_SHA1 }}\n').length, 1);
  assert.equal(lecturesDeSecretsHorsSignature(ok.replace('FITRA_SIGN_SHA1', 'AUTRE')).length, 1);
  assert.equal(lecturesDeSecretsHorsSignature('env:\n  A: ${{ secrets.FITRA_SIGN_SHA1 }}\n' + ok).length, 1, 'env du workflow');
  assert.equal(lecturesDeSecretsHorsSignature('  j:\n    env:\n      A: ${{ secrets.FITRA_SIGN_SHA1 }}\n' + ok).length, 1, 'env du job');
  assert.equal(lecturesDeSecretsHorsSignature(ok.replace('secrets.FITRA_SIGN_SHA1', "secrets['FITRA_SIGN_SHA1']")).length, 1, 'forme entre crochets');
  assert.equal(lecturesDeSecretsHorsSignature(ok.replace('secrets.FITRA_SIGN_SHA1', 'toJSON(secrets)')).length, 1, 'tous les secrets');
  assert.equal(lecturesDeSecretsHorsSignature(ok + '      - name: Apres\n        run: echo ${{ secrets.FITRA_SIGN_SHA1 }}\n').length, 1, "l'etape suivante");
  assert.deepEqual(lecturesDeSecretsHorsSignature(ok.replace('A: ${{', '# A: ${{').replace('FITRA_SIGN_SHA1', 'AUTRE')), [], 'un commentaire ne lit rien');
});

testCI('ci : installation-complete = setup /S SANS /D= (le dossier par defaut est prouve), puis --installer, puis le desinstalleur NSIS', () => {
  const b = brouillon();
  const iSetup = b.indexOf("-ArgumentList '/S' -Wait -PassThru");
  const iAppli = b.indexOf("$argsPs1 = @('--installer', '--', '-Sources', ('\"' + $prep.table + '\"'), '-Coeur', 'local', '-Reseau', 'nat')");
  const iDes = b.indexOf("Start-Process -FilePath (Join-Path $dir 'uninstall.exe') -ArgumentList @('/S', \"_?=$dir\") -Wait -PassThru");
  assert.ok(iSetup > 0 && iAppli > iSetup && iDes > iAppli, "l'ordre setup /S, appli --installer, desinstallation n'y est pas");
  for (const l of b.split('\n').filter((x) => /Start-Process/.test(x))) assert.doesNotMatch(l, /\/D=/, 'un /D= masquerait le dossier par defaut du modele');
  assert.match(b, /\$appli = Join-Path \$env:LOCALAPPDATA 'Programs\\Fitra\\fitra-logiciel\.exe'/);
  assert.match(b, /\$mauvais = Join-Path \$env:LOCALAPPDATA 'Fitra\\fitra-logiciel\.exe'\n\s*if \(Test-Path \$mauvais\) \{ throw/);
  assert.match(b, /\$cle = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Fitra'/);
  assert.match(b, /if \(\$us -ne \('"' \+ \$dir \+ '\\uninstall\.exe"'\)\)/);
  assert.ok(b.indexOf("$env:FITRA_DESINSTALL_SANS_EXPORT = '1'") > 0 && b.indexOf("$env:FITRA_DESINSTALL_SANS_EXPORT = '1'") < iDes, 'la CI demande -SansExport expres');
  for (const r of ["if (Test-Path (Join-Path $dir 'fitra-logiciel.exe')) { $reste +=", "if (Test-Path (Join-Path $dir 'windows')) { $reste +=", 'if (Test-Path $cle) { $reste +=', "if ((Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce' -ErrorAction SilentlyContinue).'Fitra - appli') { $reste +="]) assert.ok(b.includes(r), `releve manquant : ${r}`);
  assert.match(b, /if \(\$setup\.ExitCode -ne 0 -or -not \(Test-Path \$appli\)\) \{\n\s+\$code = 1\n[^\n]*\n\s+\$resultats\['P-SETUP-EXE'\] = "echec : /);
});

testCI('ci : tauri ne part plus sur un simple envoi ; la marque [tauri], la marque [installation-complete] (qui en a besoin) ou la main (construire_tauri) le font partir', () => {
  const w = workflow();
  const sansCom = sans(job('tauri'), /^\s*#/);
  const ligne = sansCom.split('\n').filter((l) => /^ {4}if:/.test(l));
  assert.deepEqual(ligne, ["    if: ${{ contains(github.event.head_commit.message, '[tauri]') || contains(github.event.head_commit.message, '[installation-complete]') || inputs.construire_tauri }}"]);
  assert.doesNotMatch(ligne[0], /event_name/, 'tauri part encore selon le seul evenement (un envoi)');
  assert.match(job('installation-complete'), /^ {4}needs: \[paquets-linux, tauri\]$/m);
  assert.match(job('installation-complete'), /contains\(github\.event\.head_commit\.message, '\[installation-complete\]'\)/);
  assert.match(w, /^ {6}construire_tauri:\n {8}description: "[^"]*"\n {8}type: boolean\n {8}default: true\n/m);
  for (const [nom, motif] of [['paquets-linux', /if: \$\{\{ github\.event_name == 'push' \|\| github\.event_name == 'workflow_dispatch' \}\}/], ['construire-exe', /if: \$\{\{ github\.event_name == 'push' \|\| github\.event_name == 'workflow_dispatch' \}\}/], ['installation-reelle', /if: \$\{\{ github\.event_name == 'push' \}\}/], ['repli-reseau', /if: \$\{\{ github\.event_name == 'push' \}\}/], ['ollama-nat', /if: \$\{\{ github\.event_name == 'push' \|\| inputs\.avec_ollama \}\}/]]) assert.match(job(nom), motif, `${nom} : sa condition a change`);
});

test("aide.js : la copie publique est reconnue a son REUSE.toml a la racine, et seulement la (le depot prive le garde dans ouvert/)", () => {
  const { execFileSync } = require('child_process');
  const voir = (racine) => execFileSync(process.execPath, ['-e', "process.stdout.write(String(require(process.argv[1]).COPIE_PUBLIQUE))", path.join(__dirname, 'aide.js')], { env: { ...process.env, FITRA_RACINE: racine } }).toString();
  const avec = A.dossierTemp('fitra-copie-');
  const sans = A.dossierTemp('fitra-prive-');
  try {
    fs.writeFileSync(path.join(avec, 'REUSE.toml'), 'version = 1\n');
    fs.mkdirSync(path.join(sans, 'ouvert'));
    fs.writeFileSync(path.join(sans, 'ouvert', 'REUSE.toml'), 'version = 1\n');
    assert.equal(voir(avec), 'true', 'un REUSE.toml a la racine : la copie publique');
    assert.equal(voir(sans), 'false', 'REUSE.toml dans ouvert/ seulement : le depot prive, ou un test absent doit echouer');
  } finally {
    fs.rmSync(avec, { recursive: true, force: true });
    fs.rmSync(sans, { recursive: true, force: true });
  }
  assert.equal(A.COPIE_PUBLIQUE, fs.existsSync(A.chemin('REUSE.toml')));
});

test("les tests ne creent leurs dossiers temporaires que par A.dossierTemp (efface a la sortie), sauf ceux qui s'effacent eux-memes", () => {
  const dir = path.join(__dirname);
  const effaceSeul = /test\.after\(\(\) => \{ try \{ fs\.rmSync\(TEMP/;
  for (const f of fs.readdirSync(dir).filter((n) => n.endsWith('.test.js'))) {
    const t = fs.readFileSync(path.join(dir, f), 'utf8');
    if (!/mkdtempSync\(path\.join\(os\.tmpdir\(\)/.test(t)) continue;
    assert.ok(effaceSeul.test(t), `${f} cree un dossier dans os.tmpdir() sans A.dossierTemp ni effacement garanti`);
  }
  const d = A.dossierTemp('fitra-temoin-');
  assert.ok(fs.existsSync(d));
  A.effacerDossiersTemp();
  assert.ok(!fs.existsSync(d), 'effacerDossiersTemp doit effacer les dossiers crees');
});
