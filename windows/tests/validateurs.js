'use strict';
function urlPermise(u) {
  if (/[\s"'\\]/.test(u)) return false;
  let x; try { x = new URL(u); } catch (e) { return false; }
  if (x.username || x.password) return false;
  if (x.protocol === 'https:') return true;
  return x.protocol === 'http:' && ['127.0.0.1', 'localhost', '[::1]'].includes(x.hostname);
}
function destinationValide(d) {
  if (!d || d.startsWith('/') || d.includes('\\') || d.includes(':')) return false;
  return d.split('/').every((c) => c !== '' && c !== '.' && c !== '..') && /^[A-Za-z0-9._/-]+$/.test(d);
}
function clesPubliques(v) {
  if (v === undefined || v === null) return null;
  const cles = (Array.isArray(v) ? v : [v]).map(String);
  if (cles.length < 1 || cles.length > 2) return null;
  if (!cles.every((c) => /^RW[A-Za-z0-9+/]{54}$/.test(c))) return null;
  if (cles.length === 2 && cles[0] === cles[1]) return null;
  return cles;
}
function tablePrete(s) {
  const erreurs = [];
  if (s.version !== 1 || s.plateforme !== 'windows-x64') erreurs.push('version ou plateforme');
  if (!clesPubliques(s.cle_publique)) erreurs.push('cle_publique');
  if (!/^\d+\.\d+\.\d+$/.test(s.version_code)) erreurs.push('version_code');
  const ids = new Set();
  for (const p of s.paquets) {
    if (ids.has(p.id)) erreurs.push('doublon ' + p.id);
    ids.add(p.id);
    if (p.a_remplir) erreurs.push('a_remplir ' + p.id);
    if (!/^[0-9a-f]{64}$/.test(p.sha256) || /^0{64}$/.test(p.sha256)) erreurs.push('somme ' + p.id);
    if (!Number.isInteger(p.taille) || p.taille < 1 || p.taille > 20 * 1024 ** 3) erreurs.push('taille ' + p.id);
    if (!urlPermise(p.url)) erreurs.push('adresse ' + p.id);
    if (p.signature_url && !urlPermise(p.signature_url)) erreurs.push('adresse de signature ' + p.id);
    if (!destinationValide(p.dest)) erreurs.push('destination ' + p.id);
  }
  for (const r of ['minisign', 'minisign-linux', 'ubuntu', 'node', 'python', 'code', 'deps']) if (!ids.has(r)) erreurs.push('manque ' + r);
  return erreurs;
}
function besoinDisqueGo(seuilGo, dejaGo) {
  const b = seuilGo - dejaGo;
  return Math.round(Math.max(0, b) * 10) / 10;
}
module.exports = { urlPermise, destinationValide, clesPubliques, tablePrete, besoinDisqueGo };
