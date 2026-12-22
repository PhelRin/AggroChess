// Android app mode: loaded before the site's own scripts (see build.sh).
(function () {
    'use strict';
    window.AGGRO_APP = true;

    // The engine worker is made from its source text and is handed the engine's bytes, so it
    // never has to fetch anything itself (the app serves its files to the page, not to workers).
    window.__makeEngineWorker = function (url) {
        var x = new XMLHttpRequest();
        x.open('GET', url, false);
        x.send();
        var prelude = 'self.__wasmBuf = new Promise(function (res) { self.addEventListener("message", function h(e) {' +
            ' if (e.data && e.data.type === "__wasm") { self.removeEventListener("message", h); res(e.data.buf); } }); });\n';
        var w = new Worker(URL.createObjectURL(new Blob([prelude + x.responseText], { type: 'application/javascript' })));
        fetch('engine/aggrochess.wasm')
            .then(function (r) { return r.arrayBuffer(); })
            .then(function (b) { w.postMessage({ type: '__wasm', buf: b }, [b]); });
        return w;
    };

    function toBase64(ab) {
        var bytes = new Uint8Array(ab), s = '', step = 0x8000;
        for (var i = 0; i < bytes.length; i += step) s += String.fromCharCode.apply(null, bytes.subarray(i, i + step));
        return btoa(s);
    }

    // The share buttons open Android's share sheet (WebView has no navigator.share).
    if (window.AggroApp && !navigator.share) {
        navigator.share = function (d) {
            window.AggroApp.shareText([d.text, d.url].filter(Boolean).join('\n'));
            return Promise.resolve();
        };
    }

    // Browser downloads (PGN, picture, clip) become "Saved to Downloads" in the app.
    var click = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () {
        if (this.hasAttribute('download') && window.AggroApp) {
            var name = this.getAttribute('download') || 'aggrochess';
            fetch(this.href)
                .then(function (r) { return r.blob(); })
                .then(function (b) {
                    return b.arrayBuffer().then(function (ab) {
                        window.AggroApp.saveFile(name, b.type || 'application/octet-stream', toBase64(ab));
                    });
                })
                .catch(function (e) { console.error('save failed', e); });
            return;
        }
        return click.call(this);
    };
})();
