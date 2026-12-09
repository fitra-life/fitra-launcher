#!/bin/bash
set -euo pipefail
MOI="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
die() { echo "ARRET : $*" >&2; exit 1; }
garde_sans_gpl() {
  local trouve
  trouve="$(find "$1" -mindepth 1 \( -iname '*x264*' -o -iname '*x265*' \) | head -3 | tr '\n' ' ')"
  [ -z "$trouve" ] || die "$2 : un fichier de x264 ou x265 ($trouve)"
  trouve="$(find "$1" -type f \( -name '*.so' -o -name '*.so.*' \) -exec grep -l -a -E 'videolan\.org/x264|x265 \(build|Multicoreware|--enable-gpl|--enable-libx26[45]' {} + 2>/dev/null | head -3 | tr '\n' ' ' || true)"
  [ -z "$trouve" ] || die "$2 : du GPL dans une bibliotheque ($trouve)"
}
if [ "${1:-}" = --garde ]; then garde_sans_gpl "${2:?le dossier}" "${3:?quoi}"; echo "garde sans GPL : $3 : rien de x264, x265 ni d'une FFmpeg GPL"; exit 0; fi
avis_tiers() {
  local A="$1" SOURCES_TIERCES="$2" SORTIE="$3" T n somme url t
  T="$(mktemp -d)"
  mkdir -p "$T/avis"
  while read -r n somme url; do
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$T/avis/$n" "$url"
    [ "$(sha256sum "$T/avis/$n" | cut -d' ' -f1)" = "$somme" ] || die "avis $n : la somme ne correspond pas ($url)"
  done <<'EOF'
ctranslate2 54aa79d9fe3c09e67a16dcd95b9e88676405a6ec174efda31036983cf7672ecb https://raw.githubusercontent.com/OpenNMT/CTranslate2/v4.9.2/LICENSE
model2vec b0214f148eceae739f916209e78cfe15712c4b810c8bc9d44b6c2d1d1616aab6 https://raw.githubusercontent.com/MinishLab/model2vec/v0.8.2/LICENSE
apache c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4 https://raw.githubusercontent.com/huggingface/tokenizers/v0.23.3/LICENSE
typeshed 295f8538c94ae5c3043301cf7cff1c852dab6a786a8ddee471e061b40d5ecabe https://raw.githubusercontent.com/python/typeshed/cff4430b143fd62070efdf06adb753ef364f1c5a/LICENSE
gcc-exception 9d6b43ce4d8de0c878bf16b54d8e7a10d9bd42b75178153e3af6a815bdc90f74 https://raw.githubusercontent.com/gcc-mirror/gcc/releases/gcc-8.5.0/COPYING.RUNTIME
gpl3 8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903 https://raw.githubusercontent.com/gcc-mirror/gcc/releases/gcc-8.5.0/COPYING3
onednn dd12452e1ae11e3282271aa5895d8175296b83e936a027209f9399d26a407d0f https://raw.githubusercontent.com/uxlfoundation/oneDNN/v3.1.1/LICENSE
onednn-tiers 9117585dfc6b5cd0fafc063312f28a86ec82eb97bf68316dcefcaaa7fc11428e https://raw.githubusercontent.com/uxlfoundation/oneDNN/v3.1.1/THIRD-PARTY-PROGRAMS
mkl-roue b81b08dfd64901a398bd1a751783e9a4de53d9e2ba2e019438dab9e3f8c7e1ea https://files.pythonhosted.org/packages/a6/43/7c107c3b05da5590797d34a48666b235b05265398feb48984a14dd1b458b/mkl_include-2025.3.1-py2.py3-none-manylinux_2_28_x86_64.whl
EOF
  python3 -I -c 'import sys, zipfile; open(sys.argv[2], "wb").write(zipfile.ZipFile(sys.argv[1]).read("mkl_include-2025.3.1.dist-info/LICENSE.txt"))' "$T/avis/mkl-roue" "$T/avis/mkl"
  [ "$(sha256sum "$T/avis/mkl" | cut -d' ' -f1)" = 7721633d0ddff43fae25ebfd405f8166a0ce730cbcec44f2f3ad9d5eb8ac9a6f ] || die "avis mkl : la licence lue dans la roue n'a pas la somme attendue"
  {
    echo "Fitra pour Windows : les dependances (venvs Python et node_modules). Avis et licences des composants d'autres auteurs qui ne"
    echo "sont pas deja dans leur dossier (chaque paquet Python garde les siens dans son *.dist-info ; node_modules/three, sa LICENSE)."
    echo "Les sources des composants sous LGPL et du runtime de GCC sont publiees a : $SOURCES_TIERCES"
    echo
    echo "1. FFmpeg $(sed -n 's/^PyAV .* sur FFmpeg \([0-9.]*\),.*/\1/p' "$A/sources/SOURCES.txt") (jarvis/.venv, av.libs/), sous la GNU Lesser General Public License 2.1 ou plus recente, construite"
    echo "   sans aucune option GPL ni bibliotheque externe ; PyAV (av), BSD-3-Clause. Fabrication et sources : sources-tierces/SOURCES.txt."
    echo "2. Le runtime de GCC dans numpy.libs, scipy.libs et ctranslate2.libs (GCC d'AlmaLinux 8 et de CentOS 7) : libgfortran et libgomp"
    echo "   (GPL 3 ou plus recente, avec la GCC Runtime Library Exception 3.1), libquadmath (LGPL 2.1 ou plus recente)."
    echo "3. libiconv, liee statiquement dans lxml (jarvis/.venv) : LGPL 2.1 ou plus recente."
    echo "4. ctranslate2 (MIT) et model2vec (MIT) : leurs textes ci-dessous."
    echo "5. tokenizers, flatbuffers (Apache License 2.0) et types-certifi (typeshed, Apache License 2.0) : les textes ci-dessous."
    echo "6. ctranslate2 (libctranslate2) contient, lies statiquement, Intel oneMKL 2025.3 (Copyright Intel Corporation, Intel Simplified"
    echo "   Software License) et oneDNN 3.1.1 (Apache License 2.0, avec ses programmes tiers) : les textes ci-dessous."
    for t in "ctranslate2:ctranslate2 (MIT)" "model2vec:model2vec (MIT)" "typeshed:types-certifi (typeshed)" "apache:Apache License 2.0 (tokenizers, flatbuffers)" \
             "gcc-exception:GCC Runtime Library Exception 3.1" "gpl3:GNU General Public License 3" "mkl:Intel oneMKL (Intel Simplified Software License)" \
           "onednn:oneDNN (Apache License 2.0)" "onednn-tiers:oneDNN : programmes tiers"; do
      echo; echo "==================== ${t#*:} ===================="; echo; cat "$T/avis/${t%%:*}"
    done
    echo; echo "==================== GNU Lesser General Public License 2.1 (FFmpeg, libquadmath, libiconv) ===================="; echo
    cat "$A/LICENCES/FFmpeg-COPYING.LGPLv2.1"
    echo; echo "==================== PyAV (BSD-3-Clause) ===================="; echo
    cat "$A/LICENCES/PyAV-LICENSE.txt"
  } > "$SORTIE"
  rm -rf "$T"
}
if [ "${1:-}" = --avis ]; then avis_tiers "${2:?la sortie de la roue}" "${3:?adresse des sources}" "${4:?le fichier}"; echo "AVIS-TIERS : $4"; exit 0; fi
[ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] || die "cette fabrique tourne sur Linux x86_64 seulement (ici : $(uname -s) $(uname -m))"
PY="${1:?le python3 de la table}"
S="${2:?le dossier de sortie}"
[ -x "$PY" ] || die "$PY n'est pas executable"
FFMPEG_V=9.0.2
FFMPEG_SHA=8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e
FFMPEG_URL="https://ffmpeg.org/releases/ffmpeg-$FFMPEG_V.tar.xz"
AV_V=19.0.2
AV_SHA=bebbc52598886480f4d861c575dc2b020785d6c04e1308680ddcc545e1b94c66
AV_URL="https://files.pythonhosted.org/packages/23/01/76b6bf563fe907597cf58f10d10168e93fe588b6db9f2658db87e87efa7e/av-$AV_V.tar.gz"
JOBS="${FITRA_JOBS:-4}"
DECODEURS="pcm_s16le,pcm_s16be,pcm_s24le,pcm_s32le,pcm_f32le,pcm_f64le,pcm_u8,pcm_alaw,pcm_mulaw,mp3,mp3float,aac,aac_latm,opus,vorbis,flac,alac"
DEMULTIPLEXEURS="wav,w64,mp3,ogg,matroska,mov,flac,aac"
ANALYSEURS="aac,aac_latm,mpegaudio,opus,vorbis,flac"
FILTRES="aformat,aresample,anull,format,null"
[ ! -e "$S" ] || [ -z "$(ls -A "$S")" ] || die "$S n'est pas vide"
mkdir -p "$S"; S="$(cd "$S" && pwd)"
W="$(mktemp -d)"
trap 'chmod -R u+w "$W" 2>/dev/null; rm -rf "$W"' EXIT
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1767225600
unset CPATH LIBRARY_PATH C_INCLUDE_PATH PKG_CONFIG_PATH
CARTE="-ffile-prefix-map=$W=/fitra"

telecharger() {
  curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$3" "$1"
  [ "$(sha256sum "$3" | cut -d' ' -f1)" = "$2" ] || die "$(basename "$3") : la somme ne correspond pas ($1)"
}
mkdir -p "$S/sources" "$S/LICENCES"
telecharger "$FFMPEG_URL" "$FFMPEG_SHA" "$S/sources/ffmpeg-$FFMPEG_V.tar.xz"
telecharger "$AV_URL" "$AV_SHA" "$S/sources/av-$AV_V.tar.gz"

cat > "$W/outils.txt" <<'EOF'
cython==3.3.2 --hash=sha256:0b2b865e94b0464bc3e1b4aeee4b9224b19727e26ba2b53c535eb6c9729c1822 --hash=sha256:93ebae3f7d1cd0ce5e49cdc8df2e83c54596fe2f1971767738efb78f43e4032b
setuptools==84.2.1 --hash=sha256:ca140b45d5325a9478f880e351484f62fef15f336462e449ca0c03c873d589c2
auditwheel==6.8.2 --hash=sha256:05fd2dd4b743217cd5f66066adc95b03a079424b1f0a878ad1e40fe2cdea4704
patchelf==0.19.3.0 --hash=sha256:1668a30fcc414debbb1604cd0a361b2f28a33a0ff6e74a74bc71766ee746e21f
pyelftools==0.33 --hash=sha256:f215ad5f47d3f1373a21496a6c9e0707c622840d0622f23ff7ce08678b020036
packaging==26.4 --hash=sha256:81383611a09c1bc0b08b76e0fd5829d7c6824c65b27a6aee339da133f4233ea2
EOF
PIP_CACHE_DIR="$W/pip-cache" "$PY" -m pip install --disable-pip-version-check --no-input --quiet --no-deps --require-hashes --only-binary=:all: \
  --no-compile --target "$W/outils" -r "$W/outils.txt"
[ -x "$W/outils/bin/patchelf" ] || die "patchelf manque dans les outils"

tar -xJf "$S/sources/ffmpeg-$FFMPEG_V.tar.xz" -C "$W"
cd "$W/ffmpeg-$FFMPEG_V"
OPTIONS=(
  --cc=gcc --disable-autodetect --disable-gpl --disable-nonfree --disable-version3
  --enable-shared --disable-static --enable-pic --disable-debug --enable-stripping
  --disable-programs --disable-doc --disable-network --disable-x86asm
  --disable-everything
  --enable-protocol=file,pipe
  "--enable-decoder=$DECODEURS" "--enable-demuxer=$DEMULTIPLEXEURS" "--enable-parser=$ANALYSEURS" "--enable-filter=$FILTRES"
)
./configure --prefix=/fitra "${OPTIONS[@]}" > "$W/configure.log" 2>&1 || { tail -30 "$W/configure.log"; die "configure de FFmpeg"; }
! grep -i -E "unknown option|warning" "$W/configure.log" || die "configure de FFmpeg a signale une option inconnue ou un avertissement"
grep -q -x 'License: LGPL version 2.1 or later' "$W/configure.log" || { grep -i license "$W/configure.log"; die "la licence de FFmpeg n'est pas LGPL 2.1+"; }
make -j "$JOBS" ECFLAGS="$CARTE" > "$W/make.log" 2>&1 || { tail -30 "$W/make.log"; die "make de FFmpeg"; }
make install DESTDIR="$W/pose" > /dev/null
F="$W/pose/fitra"
cp COPYING.LGPLv2.1 "$S/LICENCES/FFmpeg-COPYING.LGPLv2.1"
cp LICENSE.md "$S/LICENCES/FFmpeg-LICENSE.md"
echo "FFmpeg $FFMPEG_V : $(ls "$F/lib"/*.so.* | wc -l | tr -d ' ') bibliotheques, LGPL 2.1+"

tar -xzf "$S/sources/av-$AV_V.tar.gz" -C "$W"
cd "$W/av-$AV_V"
cp LICENSE.txt "$S/LICENCES/PyAV-LICENSE.txt"
PKG_CONFIG_LIBDIR="$F/lib/pkgconfig" PKG_CONFIG_SYSROOT_DIR="$W/pose" PYTHONPATH="$W/outils" PIP_CACHE_DIR="$W/pip-cache" \
  CC=gcc LDSHARED="gcc -shared" CFLAGS="-O2 $CARTE" \
  "$PY" -m pip wheel --disable-pip-version-check --no-input --quiet --no-deps --no-build-isolation --no-index -w "$W/roue-brute" . \
  > "$W/pyav.log" 2>&1 || { tail -40 "$W/pyav.log"; die "la construction de PyAV"; }
LD_LIBRARY_PATH="$F/lib" PATH="$W/outils/bin:$PATH" PYTHONPATH="$W/outils" \
  "$PY" -m auditwheel repair --wheel-dir "$S" "$W/roue-brute"/av-"$AV_V"-*.whl > "$W/auditwheel.log" 2>&1 \
  || { tail -30 "$W/auditwheel.log"; die "auditwheel repair"; }
ROUE="$(ls "$S"/av-"$AV_V"-*.whl)"
[ "$(echo "$ROUE" | wc -l)" = 1 ] || die "une seule roue attendue : $ROUE"

"$PY" -m pip install --disable-pip-version-check --no-input --quiet --no-deps --no-index --no-compile --target "$W/essai" "$ROUE"
garde_sans_gpl "$W/essai" "la roue PyAV"
"$PY" -I -B - "$W/essai" "$AV_V" "$DECODEURS" "$DEMULTIPLEXEURS" "$FILTRES" <<'PY'
import ctypes, glob, math, os, struct, sys, wave
essai, version, decodeurs, demux, filtres = sys.argv[1:6]
sys.path.insert(0, essai)
import av
from av.audio.resampler import AudioResampler
assert av.__version__ == version, f"ARRET : av {av.__version__}, attendu {version}"
libs = {}
for nom in ("avcodec", "avformat", "avfilter"):
    t = glob.glob(os.path.join(essai, "av.libs", f"lib{nom}-*.so*"))
    assert len(t) == 1, f"ARRET : lib{nom} dans av.libs : {t}"
    libs[nom] = ctypes.CDLL(t[0])
for nom, lib in libs.items():
    for f in (f"{nom}_license", f"{nom}_configuration"):
        getattr(lib, f).restype = ctypes.c_char_p
    lic = getattr(lib, f"{nom}_license")().decode()
    conf = getattr(lib, f"{nom}_configuration")().decode()
    assert lic == "LGPL version 2.1 or later", f"ARRET : lib{nom} se declare « {lic} »"
    for interdit in ("--enable-gpl", "--enable-version3", "--enable-nonfree", "x264", "x265"):
        assert interdit not in conf, f"ARRET : lib{nom} construite avec {interdit}"
for d in decodeurs.split(","):
    av.codec.Codec(d, "r")
libs["avformat"].av_find_input_format.restype = ctypes.c_void_p
for m in demux.split(","):
    assert libs["avformat"].av_find_input_format(m.encode()), f"ARRET : demultiplexeur absent : {m}"
libs["avfilter"].avfilter_get_by_name.restype = ctypes.c_void_p
for f in filtres.split(",") + ["abuffer", "abuffersink"]:
    assert libs["avfilter"].avfilter_get_by_name(f.encode()), f"ARRET : filtre absent : {f}"
wav = os.path.join(essai, "essai.wav")
with wave.open(wav, "wb") as w:
    w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
    w.writeframes(b"".join(struct.pack("<hh", v, v) for v in (int(8000 * math.sin(2 * math.pi * 440 * i / 44100)) for i in range(44100))))
r = AudioResampler(format="s16", layout="mono", rate=16000)
n = 0
with av.open(wav, mode="r") as c:
    for trame in c.decode(audio=0):
        for t in r.resample(trame):
            n += t.samples
for t in r.resample(None):
    n += t.samples
assert 15900 <= n <= 16100, f"ARRET : 1 s de son a donne {n} echantillons a 16 kHz"
print(f"garde PyAV : LGPL 2.1+ (avcodec, avformat, avfilter), {len(decodeurs.split(','))} decodeurs, {len(demux.split(','))} demultiplexeurs, decodage reel {n} echantillons")
PY
! grep -r -l -a -e "$W" "$W/essai" >/dev/null 2>&1 || die "un chemin de la machine qui fabrique est dans la roue"

cp "$MOI" "$S/sources/fabriquer-av-lgpl.sh"
{
  echo "PyAV $AV_V construit sur FFmpeg $FFMPEG_V, LGPL 2.1 ou plus recente (ni GPL, ni version 3, ni nonfree ; aucune bibliotheque externe)."
  echo "Roue : $(basename "$ROUE")  sha256 $(sha256sum "$ROUE" | cut -d' ' -f1)"
  echo "Sources, sans modification :"
  echo "  ffmpeg-$FFMPEG_V.tar.xz  sha256 $FFMPEG_SHA  $FFMPEG_URL"
  echo "    (signature GPG de FFmpeg : $FFMPEG_URL.asc, cle FCF986EA15E6E293A5644F10B4322F04D67658D8)"
  echo "  av-$AV_V.tar.gz  sha256 $AV_SHA  $AV_URL"
  echo "  fabriquer-av-lgpl.sh  le script qui a fabrique la roue (options, outils, controles)"
  echo "FFmpeg : ./configure --prefix=/fitra ${OPTIONS[*]}"
  echo "PyAV : pip wheel --no-build-isolation (pkg-config sur la FFmpeg ci-dessus), puis auditwheel repair (bibliotheques de FFmpeg dans av.libs)"
  echo "Outils de construction (roues, sommes exigees) :"
  sed 's/^/  /' "$W/outils.txt"
  echo "Compilateur : $(gcc --version | head -1) ; $("$PY" --version)"
  echo "Pour refaire la roue avec une FFmpeg modifiee : reconstruire FFmpeg depuis ces sources, puis PyAV dessus, comme le fait le script."
} > "$S/sources/SOURCES.txt"
echo "roue PyAV : $(basename "$ROUE") ($(stat -c %s "$ROUE") octets)"
