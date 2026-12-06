'use strict';
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const path = require('path');

function keys() {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const id = crypto.randomBytes(8);
  return { pub: Buffer.concat([Buffer.from('Ed'), id, raw]).toString('base64'), priv: privateKey, id };
}

function sign(data, k, name) {
  const hash = crypto.createHash('blake2b512').update(data).digest();
  const sig = crypto.sign(null, hash, k.priv);
  const comment = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:${name}\thashed`;
  const global = crypto.sign(null, Buffer.concat([sig, Buffer.from(comment)]), k.priv);
  return ['untrusted comment: signature from a throwaway test key', Buffer.concat([Buffer.from('ED'), k.id, sig]).toString('base64'), 'trusted comment: ' + comment, global.toString('base64'), ''].join('\n');
}

const sha256 = (b) => crypto.createHash('sha256').update(b).digest('hex');

function writeCase(out, name, c, k) {
  const dir = path.join(out, 's', name);
  const file = 'Fitra_' + c.version + '_x64-setup.exe';
  fs.mkdirSync(path.join(dir, c.version), { recursive: true });
  fs.writeFileSync(path.join(dir, c.version, file), c.served);
  const described = c.described || c.served;
  const manifest = {
    version: c.announced || c.version,
    notes: 'test',
    url: (c.announced || c.version) + '/' + file,
    sha256: sha256(described),
    taille: c.size === undefined ? described.length : c.size,
    signature: sign(described, c.artifactKey || k, file),
  };
  if (c.announced && c.announced !== c.version) {
    fs.mkdirSync(path.join(dir, c.announced), { recursive: true });
    fs.writeFileSync(path.join(dir, c.announced, file), c.served);
  }
  const text = Buffer.from(JSON.stringify(manifest, null, 2) + '\n');
  let sig = sign(text, c.manifestKey || k, 'latest.json');
  fs.writeFileSync(path.join(dir, 'latest.json'), c.alterManifest ? Buffer.from(text.toString().replace('"notes": "test"', '"notes": "tesu"')) : text);
  if (c.breakSignature) {
    const lines = sig.split('\n');
    const b = Buffer.from(lines[1], 'base64');
    b[b.length - 1] ^= 1;
    lines[1] = b.toString('base64');
    sig = lines.join('\n');
  }
  fs.writeFileSync(path.join(dir, 'latest.json.sig'), sig);
}

function prepare(out, installed, setupsFile) {
  const s = JSON.parse(fs.readFileSync(setupsFile, 'utf8'));
  for (const f of ['good', 'other_signer', 'no_timestamp', 'unsigned', 'bad_digest', 'version', 'back_version']) {
    if (!s[f]) throw new Error(`${setupsFile}: ${f} is missing`);
  }
  if (s.version === installed) throw new Error('the update must be another version than the installed one');
  const read = (f) => fs.readFileSync(path.isAbsolute(f) ? f : path.join(path.dirname(setupsFile), f));
  const good = read(s.good);
  const test = keys();
  const other = keys();
  fs.mkdirSync(out, { recursive: true });
  fs.writeFileSync(path.join(out, 'test-key.pub'), test.pub + '\n');
  const modified = Buffer.from(good);
  modified[modified.length - 1] ^= 0xff;
  const cases = [
    ['good', { version: s.version, served: good }, 'prete', true],
    ['altered_manifest', { version: s.version, served: good, alterManifest: true }, 'refusee', false],
    ['broken_signature', { version: s.version, served: good, breakSignature: true }, 'refusee', false],
    ['other_key', { version: s.version, served: good, manifestKey: other, artifactKey: other }, 'refusee', false],
    ['modified_setup', { version: s.version, served: modified, described: good }, 'refusee', true],
    ['other_signer', { version: s.version, served: read(s.other_signer) }, 'refusee', true],
    ['no_timestamp', { version: s.version, served: read(s.no_timestamp) }, 'refusee', true],
    ['unsigned', { version: s.version, served: read(s.unsigned) }, 'refusee', true],
    ['bad_digest', { version: s.version, served: read(s.bad_digest) }, 'refusee', true],
    ['wrong_size', { version: s.version, served: good, size: good.length - 1 }, 'refusee', true],
    ['not_newer', { version: installed, served: good }, 'a_jour', false],
    ['back', { version: s.version, served: good, announced: s.back_version }, 'prete', true],
  ];
  const said = {};
  for (const [name, c, expected, setupAsked] of cases) {
    writeCase(out, name, c, test);
    said[name] = { cle: expected, setup_may_be_asked: setupAsked };
  }
  fs.writeFileSync(path.join(out, 'cases.json'), JSON.stringify(said, null, 2) + '\n');
  return said;
}

function serve(root, port, log) {
  const base = path.resolve(root);
  const server = http.createServer((req, res) => {
    fs.appendFileSync(log, req.url + '\n');
    let p;
    try { p = decodeURIComponent(req.url.split('?')[0]); } catch (e) { res.writeHead(400); return res.end(); }
    const f = path.resolve(base, '.' + p);
    if (req.method !== 'GET' || (f !== base && !f.startsWith(base + path.sep)) || !fs.existsSync(f) || !fs.statSync(f).isFile()) {
      res.writeHead(404);
      return res.end();
    }
    const body = fs.readFileSync(f);
    res.writeHead(200, { 'Content-Length': body.length, 'Content-Type': 'application/octet-stream' });
    res.end(body);
  });
  server.listen(port, '127.0.0.1');
  return server;
}

module.exports = { prepare, serve, sign, keys };

if (require.main === module) {
  const [cmd, ...a] = process.argv.slice(2);
  if (cmd === 'prepare' && a.length === 3) {
    console.log(JSON.stringify(prepare(a[0], a[1], a[2]), null, 2));
  } else if (cmd === 'serve' && a.length === 3) {
    serve(a[0], Number(a[1]), a[2]);
  } else {
    console.error('usage: node maj-essai.js prepare <out dir> <installed version> <setups.json> | serve <out dir> <port> <log file>');
    process.exit(2);
  }
}
