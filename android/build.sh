#!/bin/bash
# Builds the AggroChess Android app (unsigned, aligned):
#   [X86_64=<x86_64 engine>] android/build.sh <playaggro site checkout> <engine .wasm> <arm64 engine> <armv7 engine> <versionName> <versionCode> <out.apk>
# Needs ANDROID_HOME with build-tools 35.0.0 and platforms;android-35, and a JDK (javac).
# The .wasm must load in older Android WebViews (83 was tested): build it with
#   RUSTFLAGS="-C target-cpu=mvp" cargo build --release --target wasm32-unknown-unknown
# and pass it through binaryen, which also re-encodes it in the form old engines accept:
#   wasm-opt in.wasm --mvp-features --enable-bulk-memory --enable-bulk-memory-opt --enable-sign-ext \
#     --enable-mutable-globals --enable-nontrapping-float-to-int --strip-target-features -O2 -o out.wasm
# Sign the result with apksigner and the AggroChess key (every update needs the same key).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SITE="$1"; WASM="$2"; ARM64="$3"; ARMV7="$4"; VNAME="$5"; VCODE="$6"; OUT="$7"
BT="$ANDROID_HOME/build-tools/35.0.0"; JAR="$ANDROID_HOME/platforms/android-35/android.jar"
B="$(mktemp -d)"; trap 'rm -rf "$B"' EXIT

# --- web assets: the playaggro site in app mode ---
W="$B/assets/www"; mkdir -p "$W/engine"
cp -r "$SITE/index.html" "$SITE/puzzles.html" "$SITE/css" "$SITE/js" "$SITE/assets" "$W/"
cp "$WASM" "$W/engine/aggrochess.wasm"
cp "$HERE/web/app-shim.js" "$W/js/app-shim.js"
python3 - "$W" "$VNAME" <<'PY'
import re, sys
w, vname = sys.argv[1], sys.argv[2]
def sub(path, pattern, repl, flags=0):
    s = open(path, encoding='utf-8').read()
    s2, n = re.subn(pattern, repl, s, count=1 if not flags & re.M else 0, flags=flags)
    if n == 0:
        sys.exit(f'build.sh: pattern not found in {path}: {pattern!r}')
    open(path, 'w', encoding='utf-8').write(s2)
for page in ('index.html', 'puzzles.html'):
    p = f'{w}/{page}'
    # no web fonts (offline, no internet permission): the pages fall back to the system font
    s = open(p, encoding='utf-8').read()
    s = re.sub(r'\s*<link[^>]+fonts\.(googleapis|gstatic)\.com[^>]*>', '', s)
    open(p, 'w', encoding='utf-8').write(s)
    # the app shim runs before the site's own scripts
    sub(p, r'(\s*)<script src="js/', r'\1<script src="js/app-shim.js"></script>\1<script src="js/')
sub(f'{w}/index.html', r'AggroChess runs entirely in your browser\.', f'AggroChess {vname} runs entirely on your phone.')
sub(f'{w}/js/app.js', r"new Worker\('(js/engine-worker\.js[^']*)'\)", r"window.__makeEngineWorker('\1')")
# the worker gets the engine's bytes from the page (see app-shim.js)
wk = f'{w}/js/engine-worker.js'
sub(wk, r"const WASM_URL = new URL\([^;]+;", "const WASM_URL = null;")
sub(wk, r"async function init\(\) \{.*?\n\}\n",
    "async function init() {\n    const result = await WebAssembly.instantiate(await self.__wasmBuf, imports);\n"
    "    ex = result.instance.exports;\n    postMessage({ type: 'ready' });\n}\n", re.S)
PY

# --- native engines for other chess apps (Open Exchange) ---
mkdir -p "$B/apk/lib/arm64-v8a" "$B/apk/lib/armeabi-v7a"
cp "$ARM64" "$B/apk/lib/arm64-v8a/libaggrochess.so"
cp "$ARMV7" "$B/apk/lib/armeabi-v7a/libaggrochess.so"
TARGETS="arm64-v8a|armeabi-v7a"
if [ -n "${X86_64:-}" ]; then   # optional: x86_64-linux-android engine (Chromebooks, emulators)
    mkdir -p "$B/apk/lib/x86_64"; cp "$X86_64" "$B/apk/lib/x86_64/libaggrochess.so"; TARGETS="$TARGETS|x86_64"
fi
mkdir -p "$B/res"; cp -r "$HERE/res/." "$B/res/"
mkdir -p "$B/res/xml"
cat > "$B/res/xml/enginelist.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<enginelist>
    <engine name="AggroChess $VNAME" filename="libaggrochess.so" target="$TARGETS" />
</enginelist>
XML

# --- resources, code, package ---
"$BT/aapt2" compile --dir "$B/res" -o "$B/res.zip"
"$BT/aapt2" link -o "$B/base.apk" -I "$JAR" --manifest "$HERE/AndroidManifest.xml" \
    --min-sdk-version 24 --target-sdk-version 35 --version-code "$VCODE" --version-name "$VNAME" \
    -A "$B/assets" --java "$B/gen" "$B/res.zip"
mkdir -p "$B/gen/uk/co/shifthq/aggrochess" "$B/classes"
printf 'package uk.co.shifthq.aggrochess;\nfinal class BuildConfigVersion { static final String NAME = "%s"; }\n' "$VNAME" > "$B/gen/uk/co/shifthq/aggrochess/BuildConfigVersion.java"
javac -source 8 -target 8 -nowarn -encoding UTF-8 -classpath "$JAR" -d "$B/classes" \
    $(find "$HERE/src" "$B/gen" -name '*.java') 2>&1 | grep -v "^warning: \[options\]" || true
"$BT/d8" --min-api 24 --lib "$JAR" --output "$B" $(find "$B/classes" -name '*.class')
cp "$B/base.apk" "$B/unaligned.apk"
(cd "$B" && zip -q -j unaligned.apk classes.dex && cd apk && zip -q -0 -r ../unaligned.apk lib)
"$BT/zipalign" -f -p 4 "$B/unaligned.apk" "$OUT"
echo "built $OUT ($VNAME, code $VCODE)"
