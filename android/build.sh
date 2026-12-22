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
W="$B/assets/www"; mkdir -p "$W/engine" "$W/fonts"
cp -r "$SITE/index.html" "$SITE/puzzles.html" "$SITE/css" "$SITE/js" "$SITE/assets" "$W/"
cp "$WASM" "$W/engine/aggrochess.wasm"
cp "$HERE/web/app-shim.js" "$HERE/web/app-shell.js" "$W/js/"
cp "$HERE/web/app.css" "$W/css/"
cp "$HERE/web/fonts/"* "$W/fonts/"
python3 - "$W" <<'PY'
import os, re, sys
w = sys.argv[1]
def sub(path, pattern, repl, flags=0):
    s = open(path, encoding='utf-8').read()
    s2, n = re.subn(pattern, repl, s, flags=flags)
    if n == 0:
        sys.exit(f'build.sh: pattern not found in {path}: {pattern!r}')
    open(path, 'w', encoding='utf-8').write(s2)

page, app, pz = f'{w}/index.html', f'{w}/js/app.js', f'{w}/js/puzzles.js'
# the app brings its own fonts, styles and interface (app.css, app-shell.js)
sub(page, r'\s*<link[^>]+fonts\.(googleapis|gstatic)\.com[^>]*>', '')
sub(page, r'(<link rel="stylesheet" href="css/styles\.css[^>]*>)',
    r'\1\n    <link rel="stylesheet" href="css/puzzles.css">\n    <link rel="stylesheet" href="css/app.css">')
sub(page, r'initial-scale=1\.0', 'initial-scale=1.0, maximum-scale=1.0, user-scalable=no')
sub(page, r'(<script src="js/sound\.js)', r'<script src="js/app-shim.js"></script>\n    \1')
sub(page, r'(<script src="js/app\.js[^>]*></script>)', r'\1\n    <script src="js/app-shell.js"></script>')
sub(page, r'Keep this tab open while', 'Keep the app open while')
sub(page, r'Saved in this browser only\.', 'Saved on this phone only.')
sub(page, r'Click a move', 'Tap a move')
sub(page, r'can replay the game here move by move', 'can replay the game on playaggro.netlify.app move by move')

# the engine worker is handed the engine's bytes (see app-shim.js)
for js in (app, pz):
    sub(js, r"new Worker\('(js/engine-worker\.js[^']*)'\)", r"window.__makeEngineWorker('\1')")
wk = f'{w}/js/engine-worker.js'
sub(wk, r"const WASM_URL = new URL\([^;]+;", "const WASM_URL = null;")
sub(wk, r"async function init\(\) \{.*?\n\}\n",
    "async function init() {\n    const result = await WebAssembly.instantiate(await self.__wasmBuf, imports);\n"
    "    ex = result.instance.exports;\n    postMessage({ type: 'ready' });\n}\n", re.S)

# hooks for the app's interface
sub(app, r"(        safe\(renderReview\);\n    \})", r"        safe(renderReview);\n        if (window.AggroShell) safe(window.AggroShell.onRender);\n    }")
sub(app, r"(function setTab\(tab\) \{\n        state\.tab = tab;)", r"\1\n        if (window.AggroShell) window.AggroShell.onTab(tab);")
sub(app, r"\n    render\(\);\n\}\)\(\);\s*$", """
    window.AggroGame = {
        state, g, isLiveGame, moveNo, tcLabel, startFenOf, loadHistory, outcomeFor, setTab, render, buildBoard,
        syncPosition, ensureAllFens, updatePlayerSacs, maybeEngineMove, startClock, clockLeft,
        startReview, openShare, downloadPgn,
    };
    render();
})();
""")
# links, pictures and PGN files name the website, not the app's internal address
SITE = 'playaggro.netlify.app'
sub(app, r"location\.origin \+ location\.pathname", f"'https://{SITE}/'")
sub(app, r"location\.host \+ location\.pathname\.replace\(/index\\\.html\$/, ''\)(\.replace\(/\\/\$/, ''\))?", f"'{SITE}'")
# the app itself says where a file was saved
sub(app, r"const done = \(copied\) => toast\([^;]+;", "const done = () => {};")
sub(app, r"\n\s*toast\('Image saved'\);", '')
sub(app, r"press New game to play again", "finished game")
sub(app, r"Please refresh\.", "Please restart the app.")

# the puzzles page becomes a screen of the app
s = open(f'{w}/puzzles.html', encoding='utf-8').read()
m = re.search(r'<main class="container pz">.*?</main>', s, re.S) or sys.exit('build.sh: no puzzles markup')
part = m.group(0).replace('<main class="container pz">', '<div class="pz">').replace('</main>', '</div>')
part, n = re.subn(r'The desktop engine is several times faster than this browser build, so think times here are longer',
                  'The desktop engine is several times faster than a phone, so think times here are longer', part)
if n == 0: sys.exit('build.sh: puzzles note not found')
open(f'{w}/puzzles.part.html', 'w', encoding='utf-8').write(part)
os.remove(f'{w}/puzzles.html')
sub(pz, r'could not be started in this browser', 'could not be started')
left = [f'{f}: {t}' for f in (page, app, pz) for t in re.findall(r'location\.(?:origin|host)|this browser|your browser', open(f, encoding='utf-8').read())
        if not (f == page)]
if left: sys.exit('build.sh: website wording left in the app: ' + ', '.join(left))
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
