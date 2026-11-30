'use strict';

function etapesDuWorkflow(texte) {
  const lignes = texte.split(/\r?\n/);
  const res = [];
  let cur = null;
  lignes.forEach((l, i) => {
    const nom = l.match(/^\s*- name:\s*(.*)$/);
    const uses = !nom && /^\s*- uses:/.test(l);
    if (nom || uses) {
      if (cur) cur.fin = i;
      cur = { nom: nom ? nom[1].trim() : `(sans nom : ${l.trim()})`, debut: i, fin: lignes.length };
      res.push(cur);
    } else if (cur && /^ {0,4}\S/.test(l) && !/^\s*#/.test(l)) {
      cur.fin = i;
      cur = null;
    }
  });
  return res.map((e) => ({ ...e, texte: lignes.slice(e.debut, e.fin).join('\n') }));
}

function lecturesDeSecretsHorsSignature(texte) {
  const lignes = texte.split(/\r?\n/);
  const etapeDe = new Array(lignes.length).fill(null);
  for (const e of etapesDuWorkflow(texte)) for (let i = e.debut; i < e.fin; i++) etapeDe[i] = e;
  const fautes = [];
  lignes.forEach((l, i) => {
    if (/^\s*#/.test(l)) return;
    const lus = [];
    for (const x of l.match(/\$\{\{[\s\S]*?\}\}/g) || []) {
      const re = /\bsecrets\b(\s*\.\s*[A-Za-z0-9_]+)?/g;
      let m;
      while ((m = re.exec(x))) lus.push(m[0].replace(/\s+/g, ''));
    }
    const e = etapeDe[i];
    for (const s of lus) {
      if (!e) fautes.push(`ligne ${i + 1} : ${s} lu hors d'une etape (env du workflow ou du job)`);
      else if (!/^Signature\b/.test(e.nom)) fautes.push(`ligne ${i + 1} : ${s} lu dans l'etape « ${e.nom} » (ce n'est pas une etape Signature)`);
      else if (!/^secrets\.FITRA_SIGN_[A-Z0-9_]+$/.test(s)) fautes.push(`ligne ${i + 1} : ${s} : un secret de signature s'appelle FITRA_SIGN_*`);
    }
  });
  return fautes;
}

module.exports = { etapesDuWorkflow, lecturesDeSecretsHorsSignature };
