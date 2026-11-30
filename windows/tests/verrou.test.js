'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const A = require('./aide');
const testCI = A.testSiPresent(test, ".github", "workflows", "windows-preuves.yml");

const NOM = 'Global\\Fitra-installation';
const installer = () => A.lireScript('installer-fitra.ps1');
const desinstaller = () => A.lireScript('desinstaller-fitra.ps1');
const commun = () => A.lireScript('fitra-commun.ps1');
const SCRIPTS = [['installer-fitra.ps1', installer], ['desinstaller-fitra.ps1', desinstaller]];

const ECRITURES = /(?<![\w.$-])(New-Item|Set-Content|Add-Content|Out-File|Copy-Item|Move-Item|Remove-Item|Rename-Item|Ecrire-Etat|Ecrire-Texte-LF|Marquer|Sortir|Journal|Journal-Brut|Retirer-Tache|Enregistrer-Tache-Au-Logon|Register-ScheduledTask|Unregister-ScheduledTask|Demander-Redemarrage|Supprimer-Dans-Fitra|Supprimer-Racine-Fitra)(?![\w-])|WriteAll|AppendAll/;

function deroule(code) {
  const m = A.masque(code).split('');
  const blanchir = (de, a) => { for (let k = de; k <= a; k++) if (m[k] !== '\n') m[k] = ' '; };
  const mm = m.join('');
  for (const re of [/^function\s+[\w-]+\s*\{/gm, /^trap\s*\{/gm]) {
    let r;
    while ((r = re.exec(mm))) {
      const ouv = mm.indexOf('{', r.index);
      const fer = A.accoladeFermante(mm, ouv);
      assert.ok(fer > 0, 'accolades non appariees');
      blanchir(r.index, fer);
    }
  }
  return m.join('');
}

const corps = (nom) => {
  const f = { ...A.fonctions(commun()), ...A.fonctions(installer()), ...A.fonctions(desinstaller()) };
  return f[nom];
};

function sansEcriture(texte, ou, vus = new Set()) {
  const masque = A.masque(texte);
  const e = masque.match(ECRITURES);
  assert.ok(!e, `${ou} ecrit (${e && e[0]})`);
  const toutes = { ...A.fonctions(commun()), ...A.fonctions(installer()), ...A.fonctions(desinstaller()) };
  for (const nom of Object.keys(toutes)) {
    if (vus.has(nom)) continue;
    if (new RegExp(`(?<![\\w.$-])${nom.replace(/-/g, '\\-')}(?![\\w-])`).test(masque)) {
      vus.add(nom);
      sansEcriture(toutes[nom], `${ou} -> ${nom}`, vus);
    }
  }
}

const APPEL = 'if (-not (Prendre-Verrou)) { Sortir-Deja-En-Cours }';

test('verrou : un seul nom, Global\\Fitra-installation, défini une fois dans fitra-commun.ps1 et pris par les deux scripts', () => {
  const c = commun();
  assert.equal(c.split(`$NomVerrou = '${NOM}'`).length - 1, 1, 'fitra-commun.ps1 doit definir $NomVerrou = Global\\Fitra-installation, une fois');
  assert.equal(A.masque(c).match(/\$NomVerrou\s*=/g).length, 1, '$NomVerrou est redefini');
  for (const [nom, lire] of SCRIPTS) {
    const t = lire();
    assert.doesNotMatch(t, /Fitra-installation/, `${nom} ecrit son propre nom de verrou : le nom vit dans fitra-commun.ps1 seulement`);
    assert.doesNotMatch(A.masque(t), /Mutex|\$NomVerrou\s*=/, `${nom} fabrique son propre mutex`);
    assert.equal(t.split(APPEL).length - 1, 1, `${nom} : l'appel « ${APPEL} » doit y etre une fois`);
    assert.equal((deroule(t).match(/(?<![\w-])Prendre-Verrou(?![\w-])/g) || []).length, 1, `${nom} : Prendre-Verrou doit etre appele une fois, dans le deroule`);
  }
});

test('verrou : Prendre-Verrou prend le mutex nommé par WaitOne(0) (sans attendre), et le garde dans $script:Verrou', () => {
  const p = corps('Prendre-Verrou');
  assert.ok(p, 'la fonction Prendre-Verrou manque (fitra-commun.ps1)');
  const m = A.masque(p);
  assert.match(m, /New-Object System\.Threading\.Mutex\(\$false, \$NomVerrou\)/, 'le mutex nomme $NomVerrou, non possede a la creation');
  assert.equal((m.match(/WaitOne\(/g) || []).length, 1, 'un seul WaitOne');
  assert.match(m, /\.WaitOne\(0\)/, 'WaitOne(0) : on ne fait pas attendre une installation derriere une autre');
  assert.match(m, /\$script:Verrou = \$m\b/, 'le mutex pris est garde pour Rendre-Verrou');
  assert.doesNotMatch(m, /(?<![\w-])throw(?![\w-])/, 'Prendre-Verrou ne doit jamais lever : le trap passerait par Sortir, qui ECRIT, sans le verrou');
  assert.match(commun(), /^\$script:Verrou = \$null$/m, '$script:Verrou part de $null');
});

test('verrou : un mutex abandonné (l\'instance d\'avant est morte) est à nous, et on le dit au journal ; c\'est la seule écriture de Prendre-Verrou', () => {
  const p = corps('Prendre-Verrou');
  const m = A.masque(p);
  const i = m.indexOf('catch [System.Threading.AbandonedMutexException]');
  assert.ok(i > 0, 'pas de catch [System.Threading.AbandonedMutexException]');
  const ouv = m.indexOf('{', i);
  const fer = A.accoladeFermante(m, ouv);
  const bloc = p.slice(ouv, fer + 1);
  assert.match(bloc, /\$pris = \$true/, 'abandonne : le mutex est a nous (la documentation de .NET : le fil qui recoit l\'exception le possede)');
  assert.match(A.masque(bloc), /(?<![\w-])Journal(?![\w-])/, 'l\'abandon n\'est pas journalise');
  assert.match(bloc, /abandonne/, 'le journal doit dire « abandonne »');
  sansEcriture(p.slice(0, ouv) + p.slice(fer + 1), 'Prendre-Verrou (hors abandon)');
  assert.match(m, /if \(-not \$pris\) \{ \$m\.Dispose\(\); return \$false \}/);
});

test('verrou : le mutex est pris AVANT toute écriture (dossier, installation.json, journal, tâches), dans les deux scripts', () => {
  for (const [nom, lire] of SCRIPTS) {
    const t = lire();
    const d = deroule(t);
    const i = d.search(/(?<![\w-])Prendre-Verrou(?![\w-])/);
    assert.ok(i > 0, `${nom} : pas de Prendre-Verrou dans le deroule`);
    assert.doesNotMatch(d.slice(0, i), ECRITURES, `${nom} : une ecriture avant le verrou`);
    sansEcriture(d.slice(0, i), `${nom} avant le verrou (fonctions appelees)`);
    assert.match(d.slice(0, i), /Verifier-Administrateur/, `${nom} : le controle d'administrateur reste avant le verrou`);
  }
  const d = deroule(installer());
  assert.ok(d.search(/New-Item -ItemType Directory/) > d.search(/Prendre-Verrou/));
});

test('verrou : le code 13 ne passe ni par Sortir, ni par le journal, ni par la suppression de la tâche de reprise', () => {
  const s = corps('Sortir-Deja-En-Cours');
  assert.ok(s, 'la fonction Sortir-Deja-En-Cours manque (fitra-commun.ps1)');
  assert.match(A.masque(s), /^\s*exit \$Code\.DejaEnCours\s*$/m, 'Sortir-Deja-En-Cours doit sortir par exit $Code.DejaEnCours');
  sansEcriture(s, 'Sortir-Deja-En-Cours');
  assert.match(s, /Write-Host '[^']*deja en cours[^']*'/, 'un message clair a l\'ecran');
  for (const [nom, t] of [['fitra-commun.ps1', commun()], ...SCRIPTS.map(([n, l]) => [n, l()])]) {
    const m = A.masque(t);
    assert.doesNotMatch(m, /Sortir\s+\$Code\.DejaEnCours|Sortir\s+13\b/, `${nom} : le 13 passe par Sortir (il ecrirait installation.json et retirerait la tache)`);
    assert.doesNotMatch(m, /exit\s+13\b/, `${nom} : 13 en dur`);
    assert.equal((m.match(/\$Code\.DejaEnCours/g) || []).length, nom === 'fitra-commun.ps1' ? 1 : 0, `${nom} : $Code.DejaEnCours ailleurs que dans Sortir-Deja-En-Cours`);
  }
});

test('verrou : la table $Code a 13 (DejaEnCours), commenté, et 13 n\'y sert qu\'une fois', () => {
  const bloc = commun().match(/\$Code = @\{([\s\S]*?)\n\}/)[1];
  assert.match(bloc, /^ {2}DejaEnCours = 13\b/m, 'DejaEnCours = 13 manque dans la table $Code');
  assert.equal((bloc.match(/= 13\b/g) || []).length, 1);
  if (/#/.test(bloc)) assert.match(bloc, /^ {2}DejaEnCours = 13 +# [^\n]*deja en cours/m, 'DejaEnCours = 13, avec son commentaire');
  const entete = installer().split('\n').slice(0, 12).join('\n');
  if (/^#/m.test(entete)) assert.match(entete, /13 [^,\n]*deja en cours/, 'l\'en-tete de l\'installateur liste les codes : 13 manque');
});

test('verrou : rendu dans un finally qui couvre tout le reste du script (toutes les sorties, le code 10 compris)', () => {
  const r = corps('Rendre-Verrou');
  assert.ok(r, 'la fonction Rendre-Verrou manque (fitra-commun.ps1)');
  const rm = A.masque(r);
  assert.match(rm, /if \(\$null -eq \$script:Verrou\) \{ return \}/, 'Rendre-Verrou sans verrou ne fait rien');
  assert.match(rm, /\$script:Verrou\.ReleaseMutex\(\)/);
  assert.match(rm, /\$script:Verrou\.Dispose\(\)/);
  assert.match(rm, /\$script:Verrou = \$null/, 'rendu deux fois : la seconde ne doit rien faire');
  sansEcriture(r, 'Rendre-Verrou');
  for (const [nom, lire] of SCRIPTS) {
    const t = lire();
    const m = A.masque(t);
    const i = m.indexOf(APPEL);
    assert.ok(i > 0, `${nom} : l'appel du verrou manque`);
    const apres = m.slice(i + APPEL.length);
    const t0 = apres.search(/\S/);
    assert.equal(apres.slice(t0, t0 + 5), 'try {', `${nom} : le deroule apres le verrou doit commencer par « try { »`);
    const ouv = i + APPEL.length + t0 + 4;
    const fer = A.accoladeFermante(m, ouv);
    assert.ok(fer > 0);
    const fin = m.slice(fer + 1);
    assert.match(fin, /^ finally \{ Rendre-Verrou \}\s*$/, `${nom} : « } finally { Rendre-Verrou } » doit fermer le script, rien apres`);
    const d = deroule(t);
    const avant = d.slice(0, i);
    assert.doesNotMatch(avant, /(?<![\w-])(Sortir|Demander-Redemarrage)(?![\w-])/, `${nom} : une sortie qui ecrit, avant le verrou`);
  }
  assert.match(A.masque(corps('Demander-Redemarrage')), /Sortir \$Code\.Redemarrage/);
});

test('verrou : la tâche de reprise (-Reprise) qui trouve 13 garde sa tâche (aucune garde ne retire la tâche sans le verrou)', () => {
  for (const [nom, lire] of SCRIPTS) {
    const d = deroule(lire());
    const i = d.search(/(?<![\w-])Prendre-Verrou(?![\w-])/);
    assert.ok(i > 0, `${nom} : pas de verrou`);
    const j = d.search(/(?<![\w-])(Retirer-Tache|Unregister-ScheduledTask|Retrait)(?![\w-])/);
    assert.ok(j > i, `${nom} : une tache est retiree avant le verrou (ou jamais)`);
  }
  const d = deroule(installer());
  const v = d.search(/(?<![\w-])Prendre-Verrou(?![\w-])/);
  assert.ok(v > 0 && d.search(/if \(\$Reprise\)/) > v, '-Reprise est traite avant le verrou');
});

testCI('workflow : P-VERROU, un mutex tenu par un petit PowerShell, les deux scripts rendent 13 sans rien toucher ; puis l\'abandon', () => {
  const w = A.lire('.github', 'workflows', 'windows-preuves.yml');
  const job = (w.split(/^  installateur:$/m)[1] || '').split(/^  [a-z-]+:$/m)[0];
  const etapes = job.split(/^      - /m).slice(1);
  const i = etapes.findIndex((e) => /^name: P-VERROU\b/.test(e));
  assert.ok(i > 0, 'l\'etape P-VERROU manque dans le job installateur');
  const e = etapes[i];
  assert.match(etapes[i + 1] || '', /^name: Garder les preuves[\s\S]*if: always\(\)[\s\S]*overwrite: true/, 'P-VERROU : pas d\'upload juste apres');
  const pInstall = etapes.findIndex((x) => /^name: P-INSTALL et P-IDEMPOTENT/.test(x));
  assert.ok(i < pInstall, 'P-VERROU doit passer avant P-INSTALL (le dossier Fitra n\'existe pas encore : « rien touche » se voit)');
  const nom = commun().match(/^\$NomVerrou = '([^']+)'$/m)[1];
  assert.ok(e.includes(`'${nom}'`), 'le workflow ne tient pas le MEME mutex que les scripts');
  assert.match(e, /\.WaitOne\(0\)/);
  assert.match(e, /\$cI -eq 13/);
  assert.match(e, /\$cD -eq 13/);
  assert.match(e, /desinstaller-fitra\.ps1|\$desinstalleur/);
  assert.match(e, /Test-Path \$dossierFitra/);
  assert.match(e, /'Fitra - reprise installation'/);
  assert.match(e, /if \(\$null -eq \(Get-ScheduledTask -TaskName \$tacheReprise -ErrorAction SilentlyContinue\)\) \{ \$mal \+= /, 'la tache gardee n\'est pas verifiee');
  assert.match(e, /if \(Test-Path \$dossierFitra\) \{ \$mal \+= /, 'le dossier non cree n\'est pas verifie');
  const g = e.indexOf('$garde = New-Object System.Threading.Mutex($false, $nomVerrou)');
  assert.ok(g > 0 && g < e.indexOf('$teneur2 = Lancer-Teneur'), 'sans poignee gardee AVANT le teneur 2, Windows detruit le mutex a sa mort : pas d\'abandon a voir');
  assert.match(e, /Stop-Process -Id \$teneur2\.Id -Force/);
  assert.match(e, /abandonne/);
  assert.match(e, /\$resultats\['P-VERROU'\] = 'ok'/);
  assert.match(e, /\$resultats\['P-VERROU-FINALLY'\] = 'ok'/);
  assert.doesNotMatch(e, /trap\.\*finally/, 'la sonde exige trap AVANT finally, alors que PowerShell 5.1 fait l\'inverse');
  assert.match(e, /\$t2 -match 'finally' -and \$t2 -match 'trap'/, 'la sonde doit exiger que le finally ait tourne apres un trap qui sort');
  assert.match(e, /if: always\(\)|^ {8}if: always\(\)$/m);
});
