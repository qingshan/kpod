/*
 * kpod podcast-player WAF: shared state, commands, and taps.
 *
 * ES5 only (Mesquite runs an old WebKit - no const/let/arrow functions/
 * template literals/Promises). Talks to the device in two ways:
 *
 *   1. One-way JSON commands on the `cmd` property of the kpodd LIPC service
 *      (dev.qingshan.kpodd). kindle.messaging cannot return a result.
 *   2. Files the daemon writes into this WAF's directory
 *      (/var/local/mesquite/kpod/), read with XMLHttpRequest: status.json
 *      every second, nav.json for the page buttons, and transcript.json for
 *      the open transcript.
 *
 * The daemon plays the audio; this WebKit has no HTML5 media backend.
 */

var KPOD_ID = "dev.qingshan.kpodd";
var PRESS_FLASH_MS = 300;
var PLAYLIST_PAGE_SIZE = 10;
var POSITION_PAGE_SIZE = 10;

var refreshTimer = null;

var kpodState = {
    lastData: null,
    panel: "transcript",
    overlayKind: "",
    playlistPage: 0,
    positionId: "",
    positionPage: 0,
    feedPickerHtml: "",
    searchKey: "",
    searchPage: 0,
    searchPagePickerPage: 0,
    navSeq: -1,
    compact: false,
    compactKnown: false,
    fitting: false,
    followTranscript: true,
    transcriptFor: "",
    transcriptLine: 0,
    transcriptRequestedId: "",
    transcriptRequestedAt: 0,
    transcriptFileId: "",
    transcriptFileLoading: "",
    transcriptFile: null,
    transcriptHtml: null,
    transcriptLabel: null
};

function sendCmd(op) {
    if (sendJsonCmd(KPOD_ID, op)) {
        setError("");
        return true;
    }
    return false;
}

function fetchStatusJson() {
    pollStatusJson(render, "status.json missing - is kpodd running? Tap the Home screen icon to reopen the app (it restarts the daemon).");
}

/* Invert `el` for a beat before acting, so e-ink shows the tap. */
function flashThen(el, fn) {
    if (!el) {
        fn();
        return;
    }
    var classes = " " + (el.className || "") + " ";
    var active = classes.indexOf(" active ") >= 0 || classes.indexOf(" primary ") >= 0 ||
        classes.indexOf(" selected ") >= 0;
    el.style.backgroundColor = active ? "#fff" : "#000";
    el.style.color = active ? "#000" : "#fff";
    setTimeout(function () {
        el.style.backgroundColor = "";
        el.style.color = "";
        fn();
    }, PRESS_FLASH_MS);
}

/* Run `fn` on mousedown, ignoring taps until the flash has finished. */
function bindTap(el, fn) {
    if (!el) {
        return;
    }
    var locked = false;
    function go(ev) {
        if (locked) {
            return;
        }
        locked = true;
        if (ev && ev.preventDefault) {
            ev.preventDefault();
        }
        flashThen(el, function () {
            locked = false;
            fn(ev);
        });
    }
    el.addEventListener("mousedown", go);
}
