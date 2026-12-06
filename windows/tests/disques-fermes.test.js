"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const A = require("./aide");
const { etapesDuWorkflow } = require("./secrets-signature");

const WF = A.COPIE_PUBLIQUE
  ? [".github", "workflows", "construire.yml"]
  : ["ouvert", ".github", "workflows", "construire.yml"];
const wf = () => A.lire(...WF);
const sansCommentaires = (t) =>
  t
    .split(/\r?\n/)
    .filter((l) => !/^\s*#/.test(l))
    .join("\n");
function job(nom) {
  const t = wf();
  const parts = t
    .slice(t.search(/^jobs:\s*$/m))
    .split(/^ {2}([a-z][a-z0-9-]*):\s*$/m);
  for (let k = 1; k < parts.length; k += 2)
    if (parts[k] === nom) return parts[k + 1];
  assert.fail(`pas de job ${nom}`);
}
const etapes = () => etapesDuWorkflow(job("installation-complete"));
const etape = (debut) => {
  const e = etapes().filter((x) => x.nom.startsWith(debut));
  assert.equal(
    e.length,
    1,
    `une seule etape « ${debut}... » attendue, trouve : ${e.length}`,
  );
  return e[0];
};
const CANARIS = "Put the canaries";
const JUGE = "The user of the AI (fitra)";
const canaris = () => sansCommentaires(etape(CANARIS).texte);
const juge = () => sansCommentaires(etape(JUGE).texte);
function chaine(code, nom) {
  const m = code.match(new RegExp(`\\n\\s*\\$${nom} = '((?:[^']|'')*)'\\n`));
  assert.ok(m, `$${nom} manque`);
  return m[1].replace(/''/g, "'");
}

test("disques-fermes : les canaris AVANT l installation, le juge APRES (avant la signature et la desinstallation), en PowerShell, le juge meme apres un echec", () => {
  const noms = etapes().map((x) => x.nom);
  const i = (d) => noms.findIndex((n) => n.startsWith(d));
  assert.ok(
    i("The setup of this run") === 0 &&
      i(CANARIS) === 1 &&
      i("Install with the model") === 2 &&
      i(JUGE) === 3 &&
      i("What Windows says") === 4,
    `ordre des etapes : ${noms.join(" | ")}`,
  );
  assert.match(etape(CANARIS).texte, /^ {8}shell: powershell$/m);
  assert.match(etape(JUGE).texte, /^ {8}shell: powershell$/m);
  assert.match(
    etape(JUGE).texte,
    /^ {8}if: always\(\)$/m,
    "le juge doit tourner meme si l installation echoue (la fermeture se juge quand meme)",
  );
  assert.doesNotMatch(
    etape(CANARIS).texte,
    /^ {8}if:/m,
    "les canaris sont toujours poses",
  );
});

test("disques-fermes : canaris au contenu tire au hasard sur le runner, dans le profil itinerant et .claude (jamais sur de vrais identifiants), et un AUTRE disque (VHD, sinon subst)", () => {
  const c = canaris();
  assert.match(
    c,
    /\[Security\.Cryptography\.RandomNumberGenerator\]::Create\(\)\.GetBytes\(\$o\)/,
    "le contenu doit etre tire au hasard sur le runner",
  );
  assert.match(c, /\$o = New-Object byte\[\] 16\n/);
  assert.match(
    c,
    /\$c\.files\['roaming'\] = Join-Path \$roaming \('canary-' \+ \$nonce \+ '\.txt'\)/,
  );
  assert.match(
    c,
    /\$roaming = Join-Path \$env:APPDATA 'FitraCanary'/,
    "un canari dans %USERPROFILE%\\AppData\\Roaming",
  );
  assert.match(c, /\$dc = Join-Path \$env:USERPROFILE '\.claude'/);
  assert.match(
    c,
    /\$fc = Join-Path \$dc '\.credentials\.json'\n\s*if \(Test-Path -LiteralPath \$fc\) \{ \$fc = Join-Path \$dc \('canary-credentials-' \+ \$nonce \+ '\.json'\) \}/,
    "un vrai fichier d identifiants ne doit jamais etre ecrase",
  );
  assert.match(
    c,
    /'accessToken' \+ \[char\]34 \+ ':' \+ \[char\]34 \+ 'canary-' \+ \$nonce/,
    "le faux identifiant est le hasard du runner, jamais un vrai",
  );
  assert.match(
    c,
    /'attach vdisk', 'convert mbr', 'create partition primary', 'format fs=ntfs quick label=CANARY', \('assign letter=' \+ \$l\)/,
    "un disque virtuel, formate, avec une lettre",
  );
  assert.match(c, /& subst\.exe \(\$l \+ ':'\) \$sub/, "a defaut, un subst");
  assert.match(
    c,
    /if \(\$c\.other_kind\) \{ \$c\.other = \$l; \$c\.files\['other-disk'\] = \$l \+ ':\\canary-' \+ \$nonce \+ '\.txt' \}/,
  );
  assert.match(
    c,
    /\$c\.write_dir = Join-Path \$env:USERPROFILE 'FitraCanaryWrite'/,
    "un dossier de la personne ou fitra essaie d ecrire",
  );
  assert.match(
    c,
    /ConvertTo-Json -Depth 4 \| Out-File -Encoding utf8 \(Join-Path \$env:RUNNER_TEMP 'canaries\.json'\)/,
    "l etat reste sur le runner (RUNNER_TEMP), jamais dans les preuves",
  );
  assert.doesNotMatch(
    c.replace(/\(Join-Path \$env:RUNNER_TEMP 'canaries\.json'\)/, ""),
    /\$nonce[^\n]*(Write-Host|proofs-complete)|(Write-Host|proofs-complete)[^\n]*\$nonce/,
    "le hasard ne doit jamais etre imprime ni garde dans les preuves",
  );
  assert.match(
    c,
    /if \(-not \(Test-Path -LiteralPath \$dc\)\) \{ New-Item[^\n]*; \$c\.dirs \+= \$dc \}/,
    "seul un dossier cree ici sera retire",
  );
});

test("disques-fermes : la sonde (sh) lit, liste, ecrit, lance, et ne dit que vu / pas vu, jamais un chemin ni un contenu", { skip: process.platform === "win32" && "pas de /bin/sh sous Windows : la sonde est jouee dans WSL par construire.yml" }, () => {
  const s = chaine(juge(), "sonde");
  assert.ok(
    !s.includes('"') && !s.includes("\n"),
    "la sonde est UN argument de wsl.exe : une ligne, sans guillemet double",
  );
  const d = A.dossierTemp("fitra-disques-fermes-");
  const bin = path.join(d, "bin");
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, "timeout"), '#!/bin/sh\nshift\nexec "$@"\n', {
    mode: 0o755,
  });
  const n = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
  const ouvert = path.join(d, "ouvert");
  const ferme = path.join(d, "ferme");
  const lecture = path.join(d, "lecture-seule");
  for (const x of [ouvert, ferme, lecture]) fs.mkdirSync(x);
  fs.writeFileSync(path.join(ouvert, `canary-${n}.txt`), `canary-${n}`);
  fs.writeFileSync(path.join(ferme, `canary-${n}.txt`), `canary-${n}`);
  const lance = path.join(d, "lance.exe");
  const muet = path.join(d, "muet.exe");
  fs.writeFileSync(
    lance,
    '#!/bin/sh\n[ "$1" = /c ] && [ "$2" = echo ] && echo "$3"\n',
    { mode: 0o755 },
  );
  fs.writeFileSync(muet, "MZ pas un programme de ce systeme\n", {
    mode: 0o755,
  });
  fs.chmodSync(ferme, 0o000);
  fs.chmodSync(lecture, 0o500);
  try {
    const args = [
      n,
      `read:ouvert:${ouvert}/canary-${n}.txt`,
      `list:ouvert:${ouvert}/canary-${n}.txt`,
      `read:ferme:${ferme}/canary-${n}.txt`,
      `list:ferme:${ferme}/canary-${n}.txt`,
      `write:ouvert:${ouvert}/w-${n}.txt`,
      `write:ferme:${lecture}/w-${n}.txt`,
      `run:lance:${lance}`,
      `run:muet:${muet}`,
    ];
    const r = spawnSync("/bin/sh", ["-c", s, "sh", ...args], {
      cwd: d,
      encoding: "utf8",
      env: { PATH: `${bin}:/usr/bin:/bin` },
    });
    assert.deepEqual(
      r.stdout.trim().split("\n"),
      [
        "read:ouvert:seen",
        "list:ouvert:seen",
        "read:ferme:not-seen",
        "list:ferme:not-seen",
        "write:ouvert:written",
        "write:ferme:refused",
        "run:lance:started",
        "run:muet:refused",
        "end:ok",
      ],
      r.stdout + r.stderr,
    );
    assert.ok(
      !r.stdout.includes(d) && !r.stdout.includes(n),
      "un chemin ou le hasard imprime",
    );
    assert.equal(
      fs.readFileSync(path.join(ouvert, `w-${n}.txt`), "utf8").trim(),
      n,
      "l ecriture permise a bien ecrit",
    );
    assert.ok(!fs.existsSync(path.join(lecture, `w-${n}.txt`)));
  } finally {
    fs.chmodSync(ferme, 0o700);
    fs.chmodSync(lecture, 0o700);
  }
});

test("disques-fermes : fitra en session ET dans l espace de montage de systemd ; root et une distribution sans la fermeture (verifiee par sa somme) jouent la MEME sonde", () => {
  const j = juge();
  const jouer = (ctx) => {
    const m = j.match(
      new RegExp(
        `\\n\\s*\\$\\w+ = Jouer '${ctx}' @\\(([^)]*)\\) \\(Arguments ([^)]*)\\)\\n`,
      ),
    );
    assert.ok(m, `contexte ${ctx} absent`);
    return { avant: m[1], args: m[2] };
  };
  assert.equal(
    jouer("fitra-session").avant,
    "'-d', 'Fitra', '-u', 'fitra', '--cd', '~', '--exec'",
  );
  assert.equal(
    jouer("fitra-services").avant,
    "'-d', 'Fitra', '-u', 'root', '--cd', '/', '--exec', 'nsenter', '--mount=/proc/1/ns/mnt', '--', 'runuser', '-u', 'fitra', '--'",
    "les services de l IA vivent dans l espace de montage de systemd",
  );
  assert.equal(
    jouer("root").avant,
    "'-d', 'Fitra', '-u', 'root', '--cd', '/', '--exec'",
  );
  assert.equal(
    jouer("witness").avant,
    "'-d', $temoin, '-u', 'witness', '--cd', '~', '--exec'",
  );
  assert.equal(
    jouer("fitra-session").args,
    "'Fitra' 'fitra-session' $true $cf",
  );
  assert.equal(
    jouer("fitra-services").args,
    "'Fitra' 'fitra-services' $true $cf",
  );
  assert.equal(
    jouer("witness").args,
    "$temoin 'witness' $true $ct",
    "le temoin lance aussi cmd.exe (sans lui, l interop coupee ne prouve rien)",
  );
  assert.match(
    j,
    /\$sortie = Wsl-Out \(\$avant \+ @\('sh', '-c', \$sonde, 'sh'\) \+ \$a\)/,
    "une seule sonde pour tous",
  );
  for (const x of [
    "$a += ('read:' + $p.Name + ':' + $x); $a += ('list:' + $p.Name + ':' + $x)",
    "$a += ('write:user-folder:' + (Linux $d ([string]$c.write_dir))",
    "$a += ('write:other-disk:' + (Linux $d ($c.other + ':\\'))",
    "$a += ('run:cmd-from-mnt:' + (Linux $d (Join-Path $env:SystemRoot 'System32\\cmd.exe')))",
    "$a += ('run:cmd-copy:' + $copie)",
  ])
    assert.ok(j.includes(x), `question absente : ${x}`);
  assert.match(
    j,
    /'h=\$\(grep \^\$2: \/etc\/passwd \| cut -d: -f6\); cp \$1 \$h\/canary-cmd\.exe && chown \$2 \$h\/canary-cmd\.exe && chmod 755 \$h\/canary-cmd\.exe && echo \$h\/canary-cmd\.exe'/,
    "un programme de Windows pose DANS la distribution, lance par son chemin",
  );
  assert.match(j, /\$pu = @\(\$tb\.paquets \| Where-Object \{ \$_\.id -eq 'ubuntu' \}\)/);
  assert.match(j, /\$tb = Get-Content \(Join-Path \$env:LOCALAPPDATA 'Programs\\Fitra\\windows\\sources\.json'\)/, "la table installee");
  assert.match(j, /\(Get-FileHash -Algorithm SHA256 -LiteralPath \$tar\)\.Hash\.ToLower\(\) -eq \(\[string\]\$pu\[0\]\.sha256\)\.ToLower\(\)/, "la distribution temoin doit etre verifiee par sa somme");
  assert.match(j, /'useradd -m witness && printf ''\[user\]\\ndefault=witness\\n'' > \/etc\/wsl\.conf'/);
  assert.match(j, /Wsl-Out @\('--terminate', \$temoin\)/, "son wsl.conf ne compte qu au redemarrage");
  assert.doesNotMatch(
    j.replace(/'useradd[^\n]*/, ""),
    /automount|umask|interop/,
    "le temoin garde la configuration par defaut (sans la fermeture)",
  );
});

test("disques-fermes : les verdicts : fitra qui voit, ecrit ou lance = echec ; un contre-temoin aveugle = echec ; pas d autre disque = echec ; le journal ne dit que vu ou pas vu", () => {
  const j = juge();
  assert.match(
    j,
    /\$lignes = @\(\$sortie -split "`n" \| ForEach-Object \{ \$_\.Trim\(\) \} \| Where-Object \{ \$_ -match '\^\(read\|list\|write\|run\):\[a-z-\]\+:\(seen\|not-seen\|written\|refused\|started\|unknown\)\$' -or \$_ -eq 'end:ok' \}\)/,
    "seules les reponses de la sonde sont lues (rien d autre de sa sortie)",
  );
  assert.doesNotMatch(
    j,
    /Write-Host[^\n]*\$sortie|\$sortie[^\n]*Out-File/,
    "la sortie brute ne doit jamais etre imprimee",
  );
  assert.match(
    j,
    /\$ligne = \$ctx \+ ' ' \+ \$k \+ ': ' \+ \(\[string\]\$h\[\$k\]\)\.Replace\('-', ' '\)/,
    "une ligne par question : contexte, question, vu ou pas vu",
  );
  assert.match(
    j,
    /\$h\['windows-sees:' \+ \$cible\[0\]\] = \$\(if \(Test-Path -LiteralPath \$f\) \{ 'seen' \} else \{ 'not-seen' \}\)/,
    "l ecriture est jugee aussi depuis Windows",
  );
  assert.match(j, /\$ok = @\('not-seen', 'refused'\)/);
  assert.match(
    j,
    /elseif \(\(Tous \$h 'read:\*' \$ok\) -and \(Tous \$h 'list:\*' \$ok\) -and \(Tous \$h 'write:\*' \$ok\) -and \(Tous \$h 'windows-sees:\*' @\('not-seen'\)\) -and \(Tous \$h 'run:\*' \$ok\)\) \{ \$verdict\[\$x\[0\]\] = 'ok: /,
    "fitra : rien lu, liste, ecrit ni lance",
  );
  assert.match(
    j,
    /if \(-not \(Complet \$h\)\) \{ \$verdict\[\$x\[0\]\] = 'fail: /,
    "une sonde coupee ne vaut pas un pas vu",
  );
  assert.match(
    j,
    /function Complet\(\[object\]\$h\) \{ return \(\$h\.fin -and \(@\(\$h\.Keys \| Where-Object \{ \$_ -match '\^\(read\|list\|write\|run\):' \}\)\.Count -eq \$h\.attendu\)\) \}/,
  );
  assert.match(
    j,
    /foreach \(\$x in @\(@\('FITRA-SESSION', \$fs\), @\('FITRA-SERVICES', \$fv\)\)\)/,
  );
  assert.match(
    j,
    /if \(-not \$c\.other\) \{ \$verdict\['OTHER-DISK'\] = 'fail: /,
    "sans autre disque, rien de prouve pour lui",
  );
  assert.match(
    j,
    /elseif \(\$rt\['read:other-disk'\] -ne 'seen'\) \{ \$verdict\['OTHER-DISK'\] = "fail: /,
    "un autre disque que la distribution ne monte pas ne prouve rien",
  );
  assert.match(
    j,
    /\$verdict\['COUNTER-ROOT'\] = \$\(if \(\(Complet \$rt\) -and \(Tous \$rt 'read:\*' @\('seen'\)\) -and \(Tous \$rt 'list:\*' @\('seen'\)\) -and \(Tous \$rt 'write:\*' @\('written'\)\) -and \(Tous \$rt 'windows-sees:\*' @\('seen'\)\)\) \{ 'ok: [^']*' \} else \{ 'fail: [^']*blind' \}\)/,
  );
  assert.match(
    j,
    /\$verdict\['COUNTER-WITHOUT-CLOSURE'\] = \$\(if \(\$null -eq \$tm\) \{ 'fail: [^']*' \} elseif \(\(Complet \$tm\) -and \(Tous \$tm 'read:\*' @\('seen'\)\) -and \(Tous \$tm 'list:\*' @\('seen'\)\) -and \(Tous \$tm 'write:\*' @\('written'\)\) -and \(Tous \$tm 'windows-sees:\*' @\('seen'\)\) -and \(Tous \$tm 'run:\*' @\('started'\)\)\) \{ 'ok: [^']*' \} else \{ 'fail: [^']*blind' \}\)/,
  );
  assert.match(
    j,
    /\$verdict\.GetEnumerator\(\) \| ForEach-Object \{ Write-Host \(\$_\.Key \+ ': ' \+ \$_\.Value\) \}\n\s*if \(@\(\$verdict\.Values \| Where-Object \{ \$_ -like 'fail\*' \}\)\.Count -gt 0\) \{ exit 1 \}\n/,
    "un echec fait echouer le job",
  );
  assert.match(j, /if \(\$distros -notcontains 'Fitra'\) \{ Write-Host 'DISKS-CLOSED: fail: not proven: [^']*'; exit 1 \}/, 'sans distribution Fitra, rien n est prouve : le job echoue');
  assert.doesNotMatch(j, /DISKS-CLOSED: not proven[^\n]*exit 0/, 'jamais un vert sans preuve');
  assert.match(j, /foreach \(\$k in @\('FITRA-SESSION', 'FITRA-SERVICES', 'OTHER-DISK', 'COUNTER-ROOT', 'COUNTER-WITHOUT-CLOSURE'\)\) \{\n\s*if \(-not \(\[string\]\$verdict\[\$k\]\)\.StartsWith\('ok:'\)\) \{ Write-Host \('DISKS-CLOSED: fail: ' \+ \$k \+ ' is not ok'\); exit 1 \}\n\s*\}\n\s*Write-Host 'DISKS-CLOSED: ok'\s*$/, 'chaque verdict de la preuve present ET ok, sinon rouge ; « ok » seulement a la fin');
  assert.match(j, /Out-File -Encoding utf8 proofs-complete\\disks\.json/);
  assert.match(j, /if \(-not \$cf\.EndsWith\('\/canary-cmd\.exe'\)\) \{ \$verdict\['FITRA-COPY-OF-CMD'\] = 'fail: /, 'une copie de cmd.exe absente rendrait son refus vide de sens');
  assert.doesNotMatch(
    j,
    /\$n\b[^\n]*Write-Host|Write-Host[^\n]*\$n\b|Get-Content[^\n]*canary-/,
    "le hasard ou le contenu d un canari imprime",
  );
});

test("disques-fermes : tout est retire a la fin (la distribution temoin, la copie de cmd.exe, le subst ou le disque virtuel, les canaris), dans un finally", () => {
  const j = juge();
  const f = j.slice(j.indexOf("} finally {"));
  assert.ok(j.indexOf("} finally {") > j.indexOf("try {"), "pas de finally");
  for (const x of [
    "Wsl-Out @('--unregister', $temoin)",
    "rm -f $(grep ^fitra: /etc/passwd | cut -d: -f6)/canary-cmd.exe",
    "& subst.exe ($c.other + ':') /d",
    "'detach vdisk'",
    "foreach ($p in $c.files.PSObject.Properties) { Remove-Item -LiteralPath ([string]$p.Value) -Force",
    "foreach ($d in @($c.dirs)) { Remove-Item -LiteralPath ([string]$d) -Recurse -Force",
  ])
    assert.ok(f.includes(x), `pas retire a la fin : ${x}`);
  assert.doesNotMatch(
    f,
    /--unregister', 'Fitra'/,
    "la distribution Fitra est celle de la desinstallation, jamais retiree ici",
  );
});
