'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const A = require('./aide');

const rs = (...p) => A.lire('src-tauri', 'src', ...p);
const installateur = () => rs('windows', 'installateur.rs');
const horsTests = (t) => t.split('\n#[cfg(test)]\n')[0];
function corps(texte, nom) {
  const i = texte.search(new RegExp(`\\n(pub )?fn ${nom}\\(`));
  assert.ok(i >= 0, `fn ${nom} introuvable`);
  const fin = texte.indexOf('\n}\n', i);
  assert.ok(fin > i, `fin de fn ${nom} introuvable`);
  return texte.slice(i, fin + 3);
}
function moitieWindows(f) {
  const t = rs(f);
  const i = t.indexOf('// ---------- Windows (ajoute en fin de fichier');
  assert.ok(i >= 0, `${f} : pas de moitie Windows`);
  return t.slice(i);
}

test("branchement : la ligne de commande passe d'abord par l'installateur .exe, en suffixe cfg(windows) de la premiere ligne de cli", () => {
  const l = rs('lib.rs').split('\n').filter((x) => x.startsWith('pub fn cli('));
  assert.equal(l.length, 1);
  assert.equal(l[0], 'pub fn cli(args: &[String]) -> Option<i32> { #[cfg(windows)] if let Some(code) = windows::installateur::cli(args) { return Some(code); }');
  const c = corps(installateur(), 'cli');
  assert.match(c, /Aiguillage::Suite => None,/);
  assert.match(c, /Aiguillage::Installer\(a\) => Some\(installer_sans_fenetre\(&a\)\),/);
  assert.match(c, /Aiguillage::Reprise => \{\s*REPRISE\.store\(true, Ordering::SeqCst\);\s*None\s*\}/, '--reprise ouvre la fenetre (None), apres avoir ete note');
  assert.match(c, /Aiguillage::Usage\(m\) => \{\s*eprintln!\("\{m\}"\);\s*Some\(exe::CODE_USAGE\)\s*\}/, 'jamais la suite (le --installer du Mac)');
});

test("branchement : --installer sort avec le code mappe du script (code_ci), sans la fenetre", () => {
  const c = corps(installateur(), 'installer_sans_fenetre');
  assert.match(c, /piloter\(&dossier_fitra\(\), Cible::Installer, arguments_ps1, /);
  assert.match(c, /\n {4}a\.code_ci\(\)\n\}/, 'la derniere expression : le code mappe');
});

test("branchement : la fenetre de l'installateur s'ouvre en tete de setup (suffixe cfg(windows)), et le fil de setup la retrouve par son nom", () => {
  const l = rs('lib.rs').split('\n').filter((x) => x.includes('.setup(move |app| {'));
  assert.equal(l.length, 1);
  assert.equal(l[0], '        .setup(move |app| { #[cfg(windows)] windows::installateur::fenetre(app.handle(), &appli);');
  const f = corps(installateur(), 'fenetre');
  assert.match(f, /WebviewWindowBuilder::new\(app, "installateur", WebviewUrl::App\("installateur\.html"\.into\(\)\)\)/, 'le meme nom que ouvrir_local (lib.rs)');
  assert.match(rs('lib.rs'), /ouvrir_local\(&h2, "installateur", &page, "Installer Fitra", 680\.0, 780\.0\)/);
  assert.match(f, /\.initialization_script\(script\)/);
  assert.match(f, /if !reprise \{\s*if let \(Some\(p\), true\) = \(port, crate::acceptation::valide\(&d\)\) \{/, 'le cockpit seulement installe ET accepte, et jamais en reprise');
});

test("branchement : a la place des refus, installation.rs et cockpit.rs font UN appel a l'installateur, apres la porte des deux gestes", () => {
  const i = moitieWindows('installation.rs');
  assert.match(i, /pub fn installer\(e: &Entree, rap: &dyn Fn\(Evenement\)\) -> Result<Installe, ErreurInstall> \{\n {4}if !crate::acceptation::valide\(e\.dossiers\) \{\n {8}return Err\(ErreurInstall::AcceptationAbsente\);\n {4}\}\n {4}crate::windows::installateur::installer\(e\.dossiers, e\.createur, rap\)\n\}/);
  const c = moitieWindows('cockpit.rs');
  assert.match(c, /pub fn demarrer\(d: &Dossiers, _table: &Table, _port_prefere: Option<u16>, delai: Duration, _securite: Option<&crate::trousseau::Securite>\) -> Result<Lance, ErreurDemarrage> \{\n {4}if !crate::acceptation::valide\(d\) \{\n {8}return Err\(ErreurDemarrage::AcceptationAbsente\);\n {4}\}\n {4}crate::windows::installateur::demarrer\(d, delai\)\n\}/);
  assert.equal((i.match(/PasSousWindows/g) || []).length, 1, "seul l'outil de mesure du Mac reste refuse");
});

test("branchement : la fenetre installe et demarre seulement apres la porte des deux gestes, une installation a la fois", () => {
  const t = installateur();
  const p = corps(t, 'installer_depuis_la_page');
  const porte = p.indexOf('crate::acceptation::valide(&d)');
  const verrou = p.indexOf('EN_COURS.swap(true, Ordering::SeqCst)');
  const lance = p.indexOf('piloter(');
  assert.ok(porte > 0 && verrou > porte && lance > verrou, 'porte, puis une seule a la fois, puis le lanceur');
  const o = corps(t, 'ouvrir_le_cockpit');
  assert.ok(o.indexOf('crate::acceptation::valide(&d)') > 0 && o.indexOf('crate::acceptation::valide(&d)') < o.indexOf('demarrer('));
  assert.match(o, /crate::ouvrir_cockpit\(&h, &url\)/, 'la garde du Mac (boucle locale, ports interdits) ouvre la fenetre');
});

test("branchement : la reprise ne relance JAMAIS le script (ni lanceur ni PowerShell) : elle lit installation.json et journal.log", () => {
  const r = corps(installateur(), 'suivre_la_reprise');
  for (const interdit of ['piloter(', 'commande_lanceur', 'commande(', 'Command::new', 'powershell(']) assert.ok(!r.includes(interdit), `la reprise appelle ${interdit}`);
  assert.match(r, /exe::fin_deja_connue_en_reprise/);
  assert.match(r, /exe::sortie_nouvelle\(debut\.as_ref\(\), p\)/, 'seule une sortie NOUVELLE finit la reprise');
  assert.match(r, /reprise_appli\(&a\);/, 'un nouveau 10 repose RunOnce, une autre fin le retire');
});

test("branchement : un seul Command::new, et ses programmes sont powershell.exe et reg.exe de System32 (outil_systeme), jamais le PATH", () => {
  const t = horsTests(installateur());
  assert.deepEqual(t.match(/Command::new\([^)]*\)/g), ['Command::new(&c.programme)']);
  assert.match(t, /fn powershell\(\) -> String \{\s*systeme\(r"WindowsPowerShell\\v1\.0\\powershell\.exe"\)\s*\}/);
  assert.match(t, /fn reg\(\) -> String \{\s*systeme\("reg\.exe"\)\s*\}/);
  assert.match(t, /fn systeme\(nom: &str\) -> String \{\s*logique::outil_systeme\(std::env::var\("SystemRoot"\)\.ok\(\)\.as_deref\(\), nom\)\s*\}/);
  const code = t.split('\n').filter((l) => !/^\s*\/\//.test(l)).join('\n');
  const constructions = [...code.matchAll(/exe::(commande_lanceur|poser_reprise_appli|retirer_reprise_appli)\(([^,)]*\)?)/g)].map((m) => `${m[1]}(${m[2]}`);
  assert.deepEqual(constructions.sort(), ['commande_lanceur(&powershell()', 'poser_reprise_appli(&reg()', 'retirer_reprise_appli(&reg()'].sort());
});

test("branchement : les scripts viennent de <ressources>\\windows (le dossier de l'executable) et jamais du dossier des donnees", () => {
  const t = installateur();
  assert.match(t, /fn ressources\(\) -> String \{\s*exe::ressources_windows\(&crate::racine\(\)\.to_string_lossy\(\)\)\s*\}/);
  const p = corps(t, 'piloter');
  assert.ok(p.indexOf('exe::ressources_permises(&res, dossier)') > 0 && p.indexOf('exe::ressources_permises(&res, dossier)') < p.indexOf('.spawn()'), 'la garde avant le lancement');
  assert.match(p, /let avant = lire_avant\(dossier\);[\s\S]*\.spawn\(\)/, "la lecture d'avant precede le lancement");
  assert.match(p, /exe::action\(code, apres\.as_ref\(\)\.and_then\(\|p\| exe::sortie_nouvelle\(avant\.as_ref\(\), p\)\)\)/);
  assert.match(p, /reprise_appli\(&a\);/);
  assert.match(rs('lib.rs'), /#\[cfg\(windows\)\]\nfn racine\(\) -> PathBuf \{[\s\S]*?std::env::current_exe\(\)\.ok\(\)\.and_then\(\|e\| e\.parent\(\)/);
});

test("branchement : le cockpit de Windows n'a aucun processus a l'appli : un superviseur vide, ajoute en fin de processus.rs", () => {
  const p = rs('processus.rs');
  const i = p.lastIndexOf('#[cfg(windows)]\nimpl Superviseur {\n    pub fn exterieur() -> Superviseur {');
  assert.ok(i > 0);
  const e = p.slice(i);
  assert.match(e, /enfant: None/);
  assert.match(e, /stop: Arc::new\(AtomicBool::new\(true\)\)/);
  assert.match(e, /fil: Mutex::new\(None\)/);
  const d = corps(installateur(), 'demarrer');
  assert.match(d, /exe::port_si_installe/);
  const r = 'exe::repond(adresse, delai.saturating_sub(debut.elapsed()))';
  assert.ok(d.indexOf(r) > 0 && d.indexOf(r) < d.indexOf('Ok(lance_exterieur(port))'), "il attend que le cockpit reponde avant de le dire demarre");
  assert.ok(!/repond\(port/.test(d) && !/127, 0, 0, 1|127\.0\.0\.1/.test(d), "il n'attend jamais sur la boucle de Windows (en NAT, rien n'y ecoute pour le cockpit, ou le port d'un autre compte)");
  assert.ok(d.indexOf('super::jeton::adresse_amont(port)') > 0 && d.indexOf('super::jeton::adresse_amont(port)') < d.indexOf(r), "l'adresse vient du relais (IP de la VM en NAT, boucle en miroir), avant l'attente");
});

const hors = (v) => JSON.parse(JSON.stringify(v));
const attendre = async () => { for (let i = 0; i < 3; i++) await new Promise((r) => setImmediate(r)); };
const SECTIONS = ['accueil', 'majeur', 'charte', 'refus', 'mesure', 'verdict', 'installation', 'fini', 'installe', 'erreur', 'desinstaller'];

function scriptPage() {
  const t = installateur();
  const m = t.match(/const SCRIPT_PAGE: &str = r#"([\s\S]*?)"#;/);
  assert.ok(m, 'SCRIPT_PAGE introuvable');
  return m[1];
}
function messagePasDArret() {
  const m = rs('windows', 'exe.rs').match(/pub const MESSAGE_PAS_D_ARRET: &str = "([^"\\]*)";/);
  assert.ok(m, 'MESSAGE_PAS_D_ARRET introuvable');
  return m[1];
}
function remplir(installe, reprise, miseANiveau = false) {
  const e = rs('windows', 'exe.rs');
  const ids = JSON.parse(`[${e.match(/pub const ETAPES: \[&str; 11\] = \[([^\]]+)\]/)[1]}]`);
  const noms = JSON.parse(`[${e.match(/pub const NOMS_ETAPES: \[&str; 11\] = \[([\s\S]*?)\];/)[1].replace(/,\s*$/, '')}]`);
  assert.equal(ids.length, noms.length);
  const o = Object.fromEntries(ids.map((id, i) => [id, noms[i]]));
  return scriptPage().replace('__INSTALLE__', String(installe)).replace('__REPRISE__', String(reprise)).replace('__MISE_A_NIVEAU__', String(miseANiveau)).replace('__NOMS__', JSON.stringify(o)).replace('__PAS_D_ARRET__', JSON.stringify(messagePasDArret()));
}
function scriptDeLaPage() {
  const html = A.lire('ui', 'installateur.html');
  const i = html.indexOf('<script>\n');
  const j = html.lastIndexOf('</script>');
  assert.ok(i > 0 && j > i, 'le script de la page');
  return html.slice(i + '<script>\n'.length, j);
}
function element(id, balise = 'div') {
  const e = {
    id, tagName: balise.toUpperCase(), hidden: false, textContent: '', value: '', dataset: {}, style: {}, className: '', disabled: false, checked: false,
    onclick: null, onchange: null, oninput: null, enfants: [], focalise: false,
    focus() { e.focalise = true; }, click() { return e.onclick ? e.onclick() : undefined; },
    append(...c) { e.enfants.push(...c); }, appendChild(c) { e.enfants.push(c); return c; }, replaceChildren(...c) { e.enfants = c; },
  };
  return e;
}
async function page({ installe = false, reprise = false, acceptation = true, miseANiveau = false } = {}) {
  const el = Object.fromEntries([...A.lire('ui', 'installateur.html').matchAll(/<[a-z][a-z0-9]*\b[^>]*\bid="([^"]+)"[^>]*>/g)].map((m) => { const e = element(m[1]); e.hidden = /\shidden(\s|>|$)/.test(m[0]); return [m[1], e]; }));
  const $ = (id) => el[id];
  const invoques = [];
  const emis = [];
  const ecoute = {};
  const reponses = { installation_etat: { installe: false, acceptation, port: null, memoire_gardee: null } };
  const ctx = vm.createContext({
    document: {
      getElementById: $, createElement: (b) => element('', b), createDocumentFragment: () => element('', 'fragment'),
      querySelector: () => ({ value: 'garder' }), querySelectorAll: () => [], documentElement: {}, body: { scrollHeight: 0 }, title: '',
    },
    location: { search: '' }, navigator: { language: 'fr-FR' }, URLSearchParams, scrollTo() {},
    fetch: async (u) => { assert.equal(u, 'premier-lancement.json'); const t = A.lire('ui', 'premier-lancement.json'); return { json: async () => JSON.parse(t) }; },
  });
  ctx.window = ctx;
  const charge = [];
  ctx.addEventListener = (n, f) => { if (n === 'DOMContentLoaded') charge.push(f); };
  ctx.__TAURI__ = {
    core: { invoke: async (n) => { invoques.push(n); if (!(n in reponses)) throw new Error(`commande inattendue : ${n}`); return reponses[n]; } },
    event: { emit: async (n, p) => { emis.push([n, p]); }, listen: (n, f) => { (ecoute[n] = ecoute[n] || []).push(f); return Promise.resolve(() => {}); } },
  };
  vm.runInContext(remplir(installe, reprise, miseANiveau), ctx, { filename: 'SCRIPT_PAGE' });
  vm.runInContext(scriptDeLaPage(), ctx, { filename: 'ui/installateur.html' });
  for (const f of charge) f();
  await attendre();
  return {
    el, emis, invoques, ecoute,
    voir: (expr) => vm.runInContext(expr, ctx),
    envoyer: (n, payload) => { for (const f of ecoute[n] || []) f({ payload }); },
    visibles: () => SECTIONS.filter((s) => !el[s].hidden),
  };
}
async function jusqua_l_installation() {
  const p = await page();
  await p.el.commencer.onclick();
  p.el['prenom-champ'].value = '  Léa ';
  await p.el.installer.onclick();
  return p;
}

test("page : le script de Windows ne touche que des noms et des elements de la vraie page (ui/installateur.html, celle du Mac)", () => {
  const html = A.lire('ui', 'installateur.html');
  const s = scriptPage();
  for (const id of new Set([...s.matchAll(/\$\('([a-z-]+)'\)/g)].map((m) => m[1]))) assert.match(html, new RegExp(`id="${id}"`), `#${id} absent de la page`);
  for (const nom of ['montrer', 'marque', 'NOMS', 'phase', 'commencer', 'aller', 'courant', 'afficherErreur', 'remettreAZero', 'appliquerLangue', 'CHARTE']) {
    assert.match(html, new RegExp(`(const|let|function|async function) ${nom}\\b`), `${nom} absent de la page`);
  }
  assert.match(html, /async function commencer\(\)/, 'une declaration de fonction (globale, remplacable)');
  assert.match(html, /let phase = 'mesure';/, 'phase est reassignable');
  assert.match(html, /\$\('retour'\)\.onclick = /, 'le « Retour » de la page, que le script enveloppe');
});

test("page : « Commencer » ne lance plus l'examen du Mac ; le prenom est demande, puis l'installation part par l'evenement, et seulement avec un prenom", async () => {
  const p = await page();
  assert.deepEqual(p.visibles(), ['accueil']);
  assert.equal(p.voir("NOMS['fonctions-wsl']"), 'Fonctions de Windows pour Linux (WSL)');
  assert.equal(p.voir("NOMS['espace']"), 'Le dossier de Fitra', 'les noms du Mac restent');
  await p.el.commencer.onclick();
  assert.ok(!p.invoques.includes('mesure_preparer') && !p.invoques.includes('examen_lancer'), `ni outil de mesure ni examen : ${p.invoques}`);
  assert.deepEqual(hors(p.emis), [], 'ni installation au clic sur Commencer');
  assert.deepEqual(p.visibles(), ['verdict']);
  assert.equal(p.el.prenom.hidden, false);
  assert.equal(p.el['fermer-verdict'].hidden, true);
  assert.equal(p.voir('courant'), 'verdict', "l'ecran passe par la pile de la page (« Retour » reste juste)");
  await p.el.installer.onclick();
  assert.deepEqual(hors(p.emis), [], 'sans prenom, rien ne part');
  assert.match(p.el['prenom-erreur'].textContent, /prénom/);
  p.el['prenom-champ'].value = '  Léa ';
  await p.el.installer.onclick();
  assert.deepEqual(hors(p.emis), [['fitra-windows-installer', { createur: 'Léa' }]]);
  assert.deepEqual(p.visibles(), ['installation']);
  assert.equal(p.voir('phase'), 'installation', "les pas vont a la liste des etapes, pas a la barre de mesure");
});

test("page : « Retour » pendant l'installation de Windows dit qu'elle continue, ne demande aucun arret au Rust et ne recule pas ; temoin avant l'installation", async () => {
  const p = await jusqua_l_installation();
  assert.equal(p.el.retour.hidden, false, 'le bouton est la');
  p.el.retour.onclick();
  assert.equal(p.el.arret.hidden, false, "l'avis s'ouvre");
  assert.equal(p.el['arret-oui'].hidden, true, "aucun bouton « Arreter » : rien ne peut l'arreter");
  assert.equal(p.el['arret-question'].textContent, "L'installation continue");
  assert.equal(p.el['arret-detail'].textContent, messagePasDArret());
  assert.ok(p.el['arret-non'].focalise, 'le bouton « Continuer » a le focus');
  assert.deepEqual(p.visibles(), ['installation'], "la page ne recule pas : l'installation tourne encore");
  assert.ok(!p.invoques.includes('installation_arreter'), "aucun arret demande au Rust (le Mac dirait « arretee »)");
  p.el['arret-non'].onclick();
  assert.equal(p.el.arret.hidden, true);
  const t = await page();
  await t.el.commencer.onclick();
  t.el.retour.onclick();
  assert.deepEqual(t.visibles(), ['accueil']);
  assert.equal(t.el.arret.hidden, true);
});

test("page : une erreur de Windows arrive par son evenement et se montre (celui du Mac ne montre rien hors d'un travail du Mac) ; ensuite « Retour » recule", async () => {
  const p = await jusqua_l_installation();
  p.envoyer('fitra-erreur', 'perdu');
  assert.deepEqual(p.visibles(), ['installation'], 'fitra-erreur est ignore ici : le Rust de Windows ne doit pas l\'employer');
  p.envoyer('fitra-windows-erreur', 'le script a rendu 20');
  assert.deepEqual(p.visibles(), ['erreur']);
  assert.equal(p.el['erreur-texte'].textContent, 'le script a rendu 20');
  assert.equal(p.el['arret-oui'].hidden, false, "l'avis du Mac retrouve son bouton");
  p.envoyer('fitra-windows-montrer', null);
  assert.deepEqual(p.visibles(), ['erreur'], 'jamais la progression par-dessus une erreur');
  p.el.retour.onclick();
  assert.deepEqual(p.visibles(), ['verdict'], "plus rien ne tourne : « Retour » recule jusqu'au prenom");
  assert.equal(p.el.arret.hidden, true);
});

test("page : « pret » montre la fin, et l'avis du Mac retrouve ses textes et son bouton", async () => {
  const p = await jusqua_l_installation();
  p.el.retour.onclick();
  p.envoyer('fitra-pret', null);
  assert.deepEqual(p.visibles(), ['fini']);
  assert.equal(p.el.arret.hidden, true);
  assert.equal(p.el['arret-oui'].hidden, false);
  assert.notEqual(p.el['arret-question'].textContent, "L'installation continue", 'appliquerLangue a remis la question du Mac');
  assert.equal(p.el.retour.hidden, true, 'pas de « Retour » sur la fin');
});

test("page : installe (la charte refaite), « Commencer » demarre le cockpit ; en reprise, la progression se montre et « Retour » dit qu'elle continue", async () => {
  const p = await page({ installe: true });
  await p.voir('commencer()');
  assert.deepEqual(hors(p.emis), [['fitra-windows-demarrer', {}]]);
  assert.deepEqual(p.visibles(), ['installation']);
  const r = await page({ reprise: true });
  assert.deepEqual(hors(r.emis), [], 'la reprise ne demande rien au Rust : elle ecoute');
  assert.match(r.el['install-texte'].textContent, /Reprise/);
  r.voir("aller('accueil', { racine: true })");
  r.envoyer('fitra-windows-montrer', null);
  assert.deepEqual(r.visibles(), ['installation']);
  r.el.retour.onclick();
  assert.equal(r.el.arret.hidden, false);
  assert.equal(r.el['arret-oui'].hidden, true);
  assert.deepEqual(r.visibles(), ['installation']);
  r.envoyer('fitra-etape', { etape: 'linux', etat: 'debut', texte: 'linux', fraction: 0.5 });
  assert.equal(r.el['install-barre'].style.width, '50%');
});

test("page : mise a niveau (une mise a jour de l'appli a apporte un code neuf) : la progression d'emblee, « Commencer » rejoue le script SANS prenom, jamais le cockpit direct ; temoin installe", async () => {
  const p = await page({ installe: true, miseANiveau: true });
  assert.deepEqual(hors(p.emis), [], 'le Rust lance la mise a niveau lui-meme (les deux gestes faits) : la page n emet rien a l ouverture');
  assert.match(p.el['install-texte'].textContent, /mets Fitra à jour/);
  assert.match(p.el['install-texte'].textContent, /mémoire/);
  p.voir("aller('accueil', { racine: true })");
  p.envoyer('fitra-windows-montrer', null);
  assert.deepEqual(p.visibles(), ['installation'], 'la progression du Rust remonte par-dessus l accueil du Mac');
  p.el.retour.onclick();
  assert.equal(p.el['arret-oui'].hidden, true, 'pendant la mise a niveau, « Retour » dit qu elle continue');
  const q = await page({ installe: true, miseANiveau: true, acceptation: true });
  await q.voir('commencer()');
  assert.deepEqual(hors(q.emis), [['fitra-windows-installer', { createur: '' }]], 'le script se rejoue, jamais « demarrer » ni le prenom');
  assert.deepEqual(q.visibles(), ['installation']);
  const t = await page({ installe: true });
  await t.voir('commencer()');
  assert.deepEqual(hors(t.emis), [['fitra-windows-demarrer', {}]]);
  assert.equal(t.el['install-texte'].textContent.includes('mets Fitra à jour'), false);
});

test("branchement : la mise a niveau saute le cockpit direct, n'est decidee qu'installe et hors reprise, et ne part seule qu'apres les deux gestes", () => {
  const f = corps(installateur(), 'fenetre');
  assert.match(f, /let mise_a_niveau = !reprise && installe\.is_some\(\) && super::maj::mise_a_niveau_requise\(&appli\.support\);/);
  assert.match(f, /let port = installe\.filter\(\|_\| !mise_a_niveau\);/, 'en mise a niveau, aucun port : le cockpit direct ne s ouvre pas');
  assert.match(f, /script_page\(installe\.is_some\(\), reprise, mise_a_niveau\)/);
  const seul = f.indexOf('if mise_a_niveau && crate::acceptation::valide(&d) {');
  assert.ok(seul > 0 && f.indexOf('installer_depuis_la_page(&h, &a, "")', seul) > seul, 'sans prenom, apres la porte des deux gestes (installer_depuis_la_page la repasse)');
  assert.match(corps(installateur(), 'script_page'), /\.replace\("__MISE_A_NIVEAU__", if mise_a_niveau \{ "true" \} else \{ "false" \}\)/);
  const c = corps(installateur(), 'cli');
  assert.ok(c.indexOf('super::maj::cli(args)') >= 0 && c.indexOf('super::maj::cli(args)') < c.indexOf('exe::aiguiller(args)'), 'la garde de la pose passe avant l aiguillage de l installateur');
  assert.match(rs('windows', 'mod.rs'), /^pub mod maj;$/m);
  assert.match(rs('windows', 'mod.rs'), /^pub mod maj_logique;$/m);
});

test("page : le Rust envoie « montrer » avant chaque pas, et la fin heureuse ferme l'installateur apres « pret », comme sur Mac", () => {
  const t = installateur();
  assert.match(corps(t, 'montrer_page'), /app\.emit\("fitra-windows-montrer", \(\)\);\s*let _ = app\.emit\("fitra-etape", page\(p\)\);/);
  const f = corps(t, 'fin_heureuse');
  assert.ok(f.indexOf('"fitra-pret"') < f.indexOf('get_webview_window("installateur")'));
  for (const ev of ['fitra-windows-installer', 'fitra-windows-demarrer']) assert.match(t, new RegExp(`app\\.listen\\("${ev}"`), ev);
});

test("page : le Rust de Windows dit ses erreurs par « fitra-windows-erreur », jamais par « fitra-erreur », et la page l'ecoute", () => {
  const t = horsTests(installateur()).replace(/const SCRIPT_PAGE[\s\S]*?"#;/, '');
  assert.ok(!t.includes('"fitra-erreur"'), 'fitra-erreur ne serait pas montre par la page du Mac hors de son travail');
  assert.equal((t.match(/\.emit\("fitra-windows-erreur", /g) || []).length, 5, "l'acceptation, une installation deja en cours, le cockpit, et les deux fins de conclure");
  assert.match(scriptPage(), /T\.event\.listen\('fitra-windows-erreur', function \(e\) \{ fin\(\); afficherErreur\(e\.payload\); \}\);/);
  assert.match(corps(installateur(), 'script_page'), /\.replace\("__PAS_D_ARRET__", &serde_json::Value::from\(exe::MESSAGE_PAS_D_ARRET\)\.to_string\(\)\)/, 'la phrase de la page est celle que rend le Rust');
});

test("branchement : « Lire en ligne » passe par l'Explorateur de SystemRoot sous Windows, en suffixe cfg(windows) apres la garde de fitra.life", () => {
  const l = rs('lib.rs');
  const f = l.slice(l.indexOf('fn charte_ouvrir_en_ligne('), l.indexOf('\n}\n', l.indexOf('fn charte_ouvrir_en_ligne(')));
  const garde = f.indexOf('if !page.starts_with("https://fitra.life/") {');
  const suffixe = f.indexOf('    } #[cfg(windows)] return windows::installateur::ouvrir_page(&page);\n');
  const mac = f.indexOf('std::process::Command::new("/usr/bin/open")');
  assert.ok(garde > 0 && suffixe > garde && mac > suffixe, 'la garde, puis la jumelle de Windows, puis le open du Mac');
  assert.equal((l.match(/windows::installateur::ouvrir_page/g) || []).length, 2);
  assert.equal(l.split('\n').filter((x) => x.includes('windows::installateur::ouvrir_page(PAGE_TELECHARGEMENT)')).join('\n'), 'fn maj_telecharger() -> Result<(), String> { #[cfg(windows)] return windows::installateur::ouvrir_page(PAGE_TELECHARGEMENT);');
  assert.match(l, /^pub const PAGE_TELECHARGEMENT: &str = "https:\/\/fitra\.life\/";$/m);
  const o = corps(installateur(), 'ouvrir_page');
  assert.match(o, /exe::commande_navigateur\(std::env::var\("SystemRoot"\)\.ok\(\)\.as_deref\(\), page\)\?/);
  assert.match(o, /commande\(&c, false\)[^\n]*\.spawn\(\)/, "lancee sans attendre (l'Explorateur rend 1 meme quand il ouvre la page)");
  assert.ok(!/\.status\(\)|\.output\(\)|\.wait\(\)/.test(o));
  assert.match(rs('windows', 'exe.rs'), /c\.is_ascii_alphanumeric\(\) \|\| "-\._~\/"\.contains\(c\)/);
  const charte = JSON.parse(A.lire('ui', 'charte.json'));
  for (const [langue, d] of Object.entries(charte.langues)) assert.match(d.page, /^https:\/\/fitra\.life\/[A-Za-z0-9._~/-]*$/, langue);
});

test("branchement : « Retour » pendant une installation ou une reprise de Windows rend « pas arretee, elle continue », en tete de installation_arreter", () => {
  const l = rs('lib.rs');
  const i = l.indexOf("async fn installation_arreter(appli: State<'_, Arc<Appli>>) -> Result<serde_json::Value, String> {\n");
  assert.ok(i > 0);
  const premiere = l.slice(i).split('\n')[1];
  assert.equal(premiere, '    let appli = appli.inner().clone(); #[cfg(windows)] if let Some(r) = windows::installateur::arret_refuse() { return Ok(r); }');
  const a = corps(installateur(), 'arret_refuse');
  assert.match(a, /exe::reponse_arret\(EN_COURS\.load\(Ordering::SeqCst\), SUIT_REPRISE\.load\(Ordering::SeqCst\)\)/);
  assert.match(a, /"arretee": arretee, "continue": true, "message": message/);
  assert.ok(!a.includes('annuler'), "le drapeau d'annulation du Mac n'est jamais pose");
  const r = corps(installateur(), 'suivre_la_reprise');
  const debut = r.indexOf('SUIT_REPRISE.store(true, Ordering::SeqCst);');
  const boucle = r.indexOf('loop {');
  const fin = r.indexOf('SUIT_REPRISE.store(false, Ordering::SeqCst);');
  assert.ok(debut > 0 && boucle > debut && fin > boucle && fin < r.indexOf('conclure(app, appli, &a);'), 'vrai pendant toute la reprise, faux avant la conclusion');
  const p = corps(installateur(), 'installer_depuis_la_page');
  assert.ok(p.indexOf('EN_COURS.swap(true') < p.indexOf('piloter(') && p.indexOf('EN_COURS.store(false') > p.indexOf('piloter('));
});
