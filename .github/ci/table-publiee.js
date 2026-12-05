'use strict';
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const BASE = 'https://fitra.life/telechargements/windows/';
const SPKI = Buffer.from('302a300506032b6570032100', 'hex');

function verifierSignature(donnees, texte, publique) {
  try {
    const pk = Buffer.from(String(publique), 'base64');
    if (pk.length !== 42 || pk.subarray(0, 2).toString('latin1') !== 'Ed') return false;
    const lignes = String(texte).split(/\r?\n/);
    if (lignes.length < 4 || !lignes[2].startsWith('trusted comment: ')) return false;
    const sig = Buffer.from(lignes[1], 'base64');
    if (sig.length !== 74 || sig.subarray(0, 2).toString('latin1') !== 'ED') return false;
    if (!pk.subarray(2, 10).equals(sig.subarray(2, 10))) return false;
    const cle = crypto.createPublicKey({ key: Buffer.concat([SPKI, pk.subarray(10)]), format: 'der', type: 'spki' });
    const condense = crypto.createHash('blake2b512').update(donnees).digest();
    const commentaire = Buffer.from(lignes[2].slice('trusted comment: '.length), 'utf8');
    const globale = Buffer.from(lignes[3], 'base64');
    if (globale.length !== 64) return false;
    return crypto.verify(null, condense, cle, sig.subarray(10)) && crypto.verify(null, Buffer.concat([sig.subarray(10), commentaire]), cle, globale);
  } catch (e) {
    return false;
  }
}

function texteDe(o, f) {
  if (typeof o === 'string') { f(o); return; }
  if (o && typeof o === 'object') for (const v of Object.values(o)) texteDe(v, f);
}
function aRemplir(o) {
  if (!o || typeof o !== 'object') return false;
  if (!Array.isArray(o) && o.a_remplir !== undefined && o.a_remplir !== false) return true;
  return Object.values(o).some(aRemplir);
}

function entree(version, cles) {
  if (!/^[0-9]+\.[0-9]+\.[0-9]+$/.test(String(version))) throw new Error(`version ${version} is not X.Y.Z`);
  if (!Array.isArray(cles) || cles.length !== 2 || cles.some((k) => typeof k !== 'string')) throw new Error('two keys expected in cle_publique of the repository table');
}
function signeePar(sommes, signature, cles) {
  const n = cles.findIndex((k) => verifierSignature(sommes, signature, k));
  if (n < 0) throw new Error('SHA256SUMS: the minisign signature is not valid for the keys of this repository');
  return n;
}
function listees(sommes, nom) {
  return sommes.toString('utf8').split('\n').filter((l) => l !== '').filter((l) => l.split('  ')[1] === nom);
}
function sommeListee(sommes, nom, absente) {
  const miennes = listees(sommes, nom);
  if (miennes.length === 0) throw new Error(absente);
  if (miennes.length !== 1) throw new Error(`${nom} must be listed exactly once in SHA256SUMS`);
  const m = miennes[0].match(/^([0-9a-f]{64}) {2}(\S+)$/);
  if (!m) throw new Error(`SHA256SUMS: unreadable line for ${nom}`);
  return m[1];
}
const sha256 = (b) => crypto.createHash('sha256').update(b).digest('hex');
function jugerContenu(table, nom, version, cles) {
  let o;
  try { o = JSON.parse(table.toString('utf8')); } catch (e) { throw new Error(`${nom} is not JSON`); }
  if (o.version_code !== version) throw new Error(`${nom}: version_code ${o.version_code} is not ${version}`);
  if (o.plateforme !== 'windows-x64') throw new Error(`${nom}: plateforme ${o.plateforme} is not windows-x64`);
  if (aRemplir(o)) throw new Error(`${nom}: an entry is still a_remplir`);
  texteDe(o, (s) => { if (/\bVERSION\b|A_REMPLIR/.test(s)) throw new Error(`${nom}: a placeholder is left (${s.slice(0, 80)})`); });
  if (JSON.stringify(o.cle_publique) !== JSON.stringify(cles)) throw new Error(`${nom}: cle_publique differs from the keys of this repository`);
  const dossier = `${BASE}${version}/`;
  const paquets = {};
  for (const id of ['code', 'deps']) {
    const p = (o.paquets || []).filter((x) => x && x.id === id);
    if (p.length !== 1) throw new Error(`${nom}: one package "${id}" expected, found ${p.length}`);
    for (const cle of ['url', 'signature_url']) {
      const u = p[0][cle];
      if (typeof u !== 'string' || !u.startsWith(dossier)) throw new Error(`${nom}: ${id}.${cle} is not under ${dossier}`);
    }
    paquets[id] = { fichier: p[0].url.slice(dossier.length), sha256: p[0].sha256 };
  }
  return paquets;
}

function verifierTable({ sommes, signature, table, version, cles }) {
  entree(version, cles);
  const n = signeePar(sommes, signature, cles);
  const nom = `sources-${version}.json`;
  const attendue = sommeListee(sommes, nom, `no published table for version ${version}: ${nom} is not listed in SHA256SUMS`);
  const somme = sha256(table);
  if (somme !== attendue) throw new Error(`${nom}: sha256 ${somme} differs from SHA256SUMS (${attendue})`);
  jugerContenu(table, nom, version, cles);
  return { cle: n + 1, sha256: somme };
}

function verifierTableDuSetup({ sommes, signature, setup, table, version, cles }) {
  entree(version, cles);
  const n = signeePar(sommes, signature, cles);
  const nom = `sources-${version}.json`;
  if (listees(sommes, nom).length !== 0) throw new Error(`${nom} is published: its published table is checked, never the one in its setup`);
  const nomSetup = `Fitra_${version}_x64-setup.exe`;
  const attendu = sommeListee(sommes, nomSetup, `${nomSetup} is not listed in SHA256SUMS`);
  const paquets = jugerContenu(table, nom, version, cles);
  for (const id of ['code', 'deps']) {
    const p = paquets[id];
    if (p.sha256 !== sommeListee(sommes, p.fichier, `${nom}: ${id} (${p.fichier}) is not listed in SHA256SUMS`)) throw new Error(`${nom}: the sha256 of ${id} is not the one listed in SHA256SUMS`);
  }
  const s = sha256(setup);
  if (s !== attendu) throw new Error(`${nomSetup}: sha256 ${s} differs from SHA256SUMS (${attendu})`);
  return { cle: n + 1, sha256: sha256(table), setup: s };
}

function principal(args) {
  const duSetup = args[0] === '--setup';
  const a = duSetup ? args.slice(1) : args;
  if (a.length !== 4) throw new Error('usage: node table-publiee.js [--setup] <dir> <version> <keys.json> <output>');
  const [dir, version, fichierCles, sortie] = a;
  const cles = JSON.parse(fs.readFileSync(fichierCles, 'utf8')).cle_publique;
  const lire = (n) => {
    const f = path.join(dir, n);
    if (!fs.existsSync(f)) throw new Error(`no published table for version ${version}: ${n} is missing`);
    return fs.readFileSync(f);
  };
  const sommes = lire('SHA256SUMS');
  const signature = lire('SHA256SUMS.minisig').toString('utf8');
  const table = lire(`sources-${version}.json`);
  if (duSetup) {
    const setup = lire(`Fitra_${version}_x64-setup.exe`);
    const r = verifierTableDuSetup({ sommes, signature, setup, table, version, cles });
    fs.writeFileSync(sortie, table);
    console.log(`table sources-${version}.json from the published setup Fitra_${version}_x64-setup.exe: sha256 ${r.sha256}; the setup (sha256 ${r.setup}), the code and the deps of the table are listed in SHA256SUMS signed by key ${r.cle} of this repository`);
    return;
  }
  const r = verifierTable({ sommes, signature, table, version, cles });
  fs.writeFileSync(sortie, table);
  console.log(`published table sources-${version}.json: sha256 ${r.sha256}, listed in SHA256SUMS signed by key ${r.cle} of this repository`);
}

if (require.main === module) {
  try {
    principal(process.argv.slice(2));
  } catch (e) {
    console.error(`table-publiee: ${e.message}`);
    process.exit(1);
  }
}

module.exports = { BASE, verifierSignature, verifierTable, verifierTableDuSetup };
