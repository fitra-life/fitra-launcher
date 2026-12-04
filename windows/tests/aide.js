'use strict';
const fs = require('fs');
const path = require('path');
const os = require('os');

const RACINE = process.env.FITRA_RACINE || path.resolve(__dirname, '..', '..');

function chemin(...p) { return path.join(RACINE, ...p); }
function lire(...p) { return fs.readFileSync(chemin(...p), 'utf8'); }
function lireOctets(...p) { return fs.readFileSync(chemin(...p)); }

const SCRIPTS = ['installer-fitra.ps1', 'desinstaller-fitra.ps1', 'fitra-commun.ps1'];
const FICHIERS_LIVRES = ['installer-fitra.ps1', 'desinstaller-fitra.ps1', 'fitra-commun.ps1', 'sources.json', 'motifs-wsl.json'];

function lireScript(nom) { return lire('windows', nom); }

const LISTE_LOCALE = ['windows', 'tests', 'noms-gardes.local.json'];
const LISTE_ESSAI = ['windows', 'tests', 'noms-gardes.essai.json'];
function listeDesNoms() {
  const locale = chemin(...LISTE_LOCALE);
  return fs.existsSync(locale) ? { fichier: locale, essai: false } : { fichier: chemin(...LISTE_ESSAI), essai: true };
}
function nomsGardes() {
  const { fichier: f, essai } = listeDesNoms();
  if (!fs.existsSync(f)) return null;
  const l = JSON.parse(fs.readFileSync(f, 'utf8'));
  const echapper = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const motif = (mots) => new RegExp(mots.map((m) => (m.length <= 4 ? `(?<![\\p{L}\\p{N}_])${echapper(m)}(?![\\p{L}\\p{N}_])` : echapper(m))).join('|'), 'iu');
  return { partout: motif(l.partout), livres: motif([...l.partout, ...(l.livres || [])]), chemins: l.chemins || null, essai, mots: l.partout };
}
const LISTE_ABSENTE = 'liste locale absente : contrôle des noms sauté';

function masque(code) {
  const out = [];
  const n = code.length;
  let i = 0;
  const blanc = (c) => (c === '\n' || c === '\r' ? c : ' ');
  while (i < n) {
    const c = code[i];
    const d = code[i + 1];
    if (c === '@' && (d === "'" || d === '"') && /[\r\n]/.test(code[i + 2] || '')) {
      const fin = '\n' + d + '@';
      const j = code.indexOf(fin, i + 2);
      const stop = j < 0 ? n : j + fin.length;
      for (let k = i; k < stop; k++) out.push(blanc(code[k]));
      i = stop;
      continue;
    }
    if (c === '<' && d === '#') {
      const j = code.indexOf('#>', i + 2);
      const stop = j < 0 ? n : j + 2;
      for (let k = i; k < stop; k++) out.push(blanc(code[k]));
      i = stop;
      continue;
    }
    if (c === '#') {
      while (i < n && code[i] !== '\n') { out.push(' '); i++; }
      continue;
    }
    if (c === "'") {
      out.push("'"); i++;
      while (i < n) {
        if (code[i] === "'" && code[i + 1] === "'") { out.push(' ', ' '); i += 2; continue; }
        if (code[i] === "'") break;
        out.push(blanc(code[i])); i++;
      }
      out.push("'"); i++;
      continue;
    }
    if (c === '"') {
      out.push('"'); i++;
      while (i < n) {
        if (code[i] === '`') { out.push(' ', blanc(code[i + 1] || ' ')); i += 2; continue; }
        if (code[i] === '"' && code[i + 1] === '"') { out.push(' ', ' '); i += 2; continue; }
        if (code[i] === '"') break;
        out.push(blanc(code[i])); i++;
      }
      out.push('"'); i++;
      continue;
    }
    out.push(c); i++;
  }
  return out.join('');
}

function litteraux(code) {
  const res = [];
  const m = masque(code);
  const lignes = (i) => code.slice(0, i).split('\n').length;
  let i = 0;
  while (i < m.length) {
    if (m[i] === "'" || m[i] === '"') {
      const type = m[i];
      let j = i + 1;
      while (j < m.length && m[j] !== type) j++;
      res.push({ type, contenu: code.slice(i + 1, j), ligne: lignes(i) });
      i = j + 1;
    } else i++;
  }
  return res;
}

function chainesDoubles(code) {
  const res = [];
  const m = masque(code);
  let i = 0;
  while (i < m.length) {
    if (m[i] === '"') {
      let j = i + 1;
      while (j < m.length && m[j] !== '"') j++;
      res.push(code.slice(i + 1, j));
      i = j + 1;
    } else i++;
  }
  return res;
}

function accoladeFermante(masqueTexte, debut) {
  let prof = 0;
  for (let i = debut; i < masqueTexte.length; i++) {
    if (masqueTexte[i] === '{') prof++;
    else if (masqueTexte[i] === '}') { prof--; if (prof === 0) return i; }
  }
  return -1;
}

function fonctions(code) {
  const m = masque(code);
  const res = {};
  const re = /^function\s+([\w-]+)\s*\{/gm;
  let r;
  while ((r = re.exec(m))) {
    const ouv = m.indexOf('{', r.index);
    const fer = accoladeFermante(m, ouv);
    if (fer > 0) res[r[1]] = code.slice(ouv, fer + 1);
  }
  return res;
}

function etapes(code) {
  const m = masque(code);
  const res = [];
  const re = /^\s*Etape-Fitra\s+'([a-z0-9-]+)'\s+'([a-z]+)'/gm;
  let r;
  while ((r = re.exec(code))) {
    const apres = r.index;
    const iDeja = m.indexOf('-Deja', apres);
    const iFaire = m.indexOf('-Faire', apres);
    const bloc = (cle) => {
      if (cle < 0) return null;
      const ouv = m.indexOf('{', cle);
      if (ouv < 0) return null;
      const fer = accoladeFermante(m, ouv);
      return fer < 0 ? null : code.slice(ouv + 1, fer);
    };
    res.push({ id: r[1], groupe: r[2], deja: bloc(iDeja), faire: bloc(iFaire), index: apres });
  }
  return res;
}

function sources() { return JSON.parse(lire('windows', 'sources.json')); }

function echecsDuTap(sortie) {
  const noms = [];
  for (const l of String(sortie).split(/\r?\n/)) {
    const m = l.match(/^\s*not ok \d+ - (.*)$/);
    if (!m) continue;
    noms.push(m[1].replace(/ # (SKIP|TODO)\b.*$/i, '').replace(/\\(.)/g, '$1').trim());
  }
  return noms;
}

const COPIE_PUBLIQUE = fs.existsSync(path.join(RACINE, "REUSE.toml"));
function testSiPresent(test, ...fichier) { return COPIE_PUBLIQUE && !fs.existsSync(chemin(...fichier)) ? test.skip : test; }

const DOSSIERS_TEMP = [];
let nettoyageInscrit = false;
function effacerDossiersTemp() {
  while (DOSSIERS_TEMP.length) {
    const d = DOSSIERS_TEMP.pop();
    try { fs.rmSync(d, { recursive: true, force: true }); } catch (e) {  }
  }
}
function dossierTemp(prefixe) {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefixe));
  DOSSIERS_TEMP.push(d);
  if (!nettoyageInscrit) {
    nettoyageInscrit = true;
    process.on('exit', effacerDossiersTemp);
  }
  return d;
}

module.exports = { dossierTemp, effacerDossiersTemp, COPIE_PUBLIQUE, testSiPresent, RACINE, chemin, lire, lireOctets, lireScript, SCRIPTS, FICHIERS_LIVRES, LISTE_LOCALE, LISTE_ESSAI, listeDesNoms, nomsGardes, LISTE_ABSENTE, masque, chainesDoubles, litteraux, accoladeFermante, fonctions, etapes, sources, echecsDuTap };
