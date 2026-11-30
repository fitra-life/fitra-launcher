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

function verifierTable({ sommes, signature, table, version, cles }) {
  if (!/^[0-9]+\.[0-9]+\.[0-9]+$/.test(String(version))) throw new Error(`version ${version} is not X.Y.Z`);
  if (!Array.isArray(cles) || cles.length !== 2 || cles.some((k) => typeof k !== 'string')) throw new Error('two keys expected in cle_publique of the repository table');
  const n = cles.findIndex((k) => verifierSignature(sommes, signature, k));
  if (n < 0) throw new Error('SHA256SUMS: the minisign signature is not valid for the keys of this repository');
  const nom = `sources-${version}.json`;
  const lignes = sommes.toString('utf8').split('\n').filter((l) => l !== '');
  const miennes = lignes.filter((l) => l.split('  ')[1] === nom);
  if (miennes.length === 0) throw new Error(`no published table for version ${version}: ${nom} is not listed in SHA256SUMS`);
  if (miennes.length !== 1) throw new Error(`${nom} must be listed exactly once in SHA256SUMS`);
  const m = miennes[0].match(/^([0-9a-f]{64}) {2}(\S+)$/);
  if (!m) throw new Error(`SHA256SUMS: unreadable line for ${nom}`);
  const somme = crypto.createHash('sha256').update(table).digest('hex');
  if (somme !== m[1]) throw new Error(`${nom}: sha256 ${somme} differs from SHA256SUMS (${m[1]})`);
  let o;
  try { o = JSON.parse(table.toString('utf8')); } catch (e) { throw new Error(`${nom} is not JSON`); }
  if (o.version_code !== version) throw new Error(`${nom}: version_code ${o.version_code} is not ${version}`);
  if (o.plateforme !== 'windows-x64') throw new Error(`${nom}: plateforme ${o.plateforme} is not windows-x64`);
  if (aRemplir(o)) throw new Error(`${nom}: an entry is still a_remplir`);
  texteDe(o, (s) => { if (/\bVERSION\b|A_REMPLIR/.test(s)) throw new Error(`${nom}: a placeholder is left (${s.slice(0, 80)})`); });
  if (JSON.stringify(o.cle_publique) !== JSON.stringify(cles)) throw new Error(`${nom}: cle_publique differs from the keys of this repository`);
  const dossier = `${BASE}${version}/`;
  for (const id of ['code', 'deps']) {
    const p = (o.paquets || []).filter((x) => x && x.id === id);
    if (p.length !== 1) throw new Error(`${nom}: one package "${id}" expected, found ${p.length}`);
    for (const cle of ['url', 'signature_url']) {
      const u = p[0][cle];
      if (typeof u !== 'string' || !u.startsWith(dossier)) throw new Error(`${nom}: ${id}.${cle} is not under ${dossier}`);
    }
  }
  return { cle: n + 1, sha256: somme };
}

function principal(args) {
  if (args.length !== 4) throw new Error('usage: node table-publiee.js <dir> <version> <keys.json> <output>');
  const [dir, version, fichierCles, sortie] = args;
  const cles = JSON.parse(fs.readFileSync(fichierCles, 'utf8')).cle_publique;
  const lire = (n) => {
    const f = path.join(dir, n);
    if (!fs.existsSync(f)) throw new Error(`no published table for version ${version}: ${n} is missing`);
    return fs.readFileSync(f);
  };
  const sommes = lire('SHA256SUMS');
  const signature = lire('SHA256SUMS.minisig').toString('utf8');
  const table = lire(`sources-${version}.json`);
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

module.exports = { BASE, verifierSignature, verifierTable };
