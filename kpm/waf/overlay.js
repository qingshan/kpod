/* Pickers and the transcript reader. Only one overlay is open at a time. */

function closeOverlay() {
    kpodState.overlayKind = "";
    kpodState.positionId = "";
    byId("overlay").style.display = "none";
}

/*
 * One group of numbered buttons for a picker.
 *   heading: HTML above the buttons      attr, navAttr: data attributes
 *   total, current: numbers 1..total     group: zero-based group to show
 *   noun: names the pager for screen readers
 *   label: returns the aria-label of one number
 */
function numberPickerHtml(o) {
    var groups = Math.ceil(o.total / POSITION_PAGE_SIZE);
    var start = o.group * POSITION_PAGE_SIZE + 1;
    var end = Math.min(start + POSITION_PAGE_SIZE - 1, o.total);
    var html = '<div class="position-title">' + o.heading + '</div><div class="position-choices">';
    var n;
    for (n = start; n <= end; n++) {
        html += '<button type="button" class="position-choice' + (n === o.current ? ' selected' : '') +
            '" ' + o.attr + '="' + n + '" aria-label="' + o.label(n) + '"' +
            (n === o.current ? ' disabled' : '') + '>' + n + '</button>';
    }
    html += '</div>';
    if (groups > 1) {
        html += '<div class="position-pager"><button type="button" ' + o.navAttr + '="prev"' +
            (o.group === 0 ? ' disabled' : '') + ' aria-label="Previous ' + o.noun + '">&#x2039;</button>' +
            ' ' + (o.group + 1) + ' / ' + groups + ' ' +
            '<button type="button" ' + o.navAttr + '="next"' +
            (o.group + 1 === groups ? ' disabled' : '') + ' aria-label="Next ' + o.noun + '">&#x203A;</button></div>';
    }
    return html;
}

/* Keep a picker group in range after the list changed. */
function clampGroup(group, total) {
    var last = Math.ceil(total / POSITION_PAGE_SIZE) - 1;
    return Math.max(0, Math.min(group, last));
}

function openPositionPicker(id) {
    if (!kpodState.lastData || !kpodState.lastData.playlist || kpodState.overlayKind) { return; }
    var items = orderedPlaylist(kpodState.lastData);
    var i;
    for (i = 0; i < items.length; i++) {
        if (items[i].id === id) { break; }
    }
    if (i === items.length) { return; }
    kpodState.positionId = id;
    kpodState.positionPage = Math.floor(i / POSITION_PAGE_SIZE);
    kpodState.overlayKind = "position";
    byId("overlay-title").innerHTML = "Move to position";
    byId("overlay").style.display = "";
    renderPositionPicker();
}

function renderPositionPicker() {
    var items = orderedPlaylist(kpodState.lastData);
    var playing = kpodState.lastData.playing;
    var current = -1;
    var i;
    for (i = 0; i < items.length; i++) {
        if (items[i].id === kpodState.positionId) { current = i; break; }
    }
    if (current < 0) { closeOverlay(); return; }
    kpodState.positionPage = clampGroup(kpodState.positionPage, items.length);
    byId("overlay-body").innerHTML = numberPickerHtml({
        heading: esc(items[current].title),
        attr: "data-position",
        navAttr: "data-position-nav",
        total: items.length,
        current: current + 1,
        group: kpodState.positionPage,
        noun: "positions",
        label: function (n) { return playing && n === 1 ? "Play now" : "Move to position " + n; }
    });
}

function openPagePicker() {
    if (!kpodState.lastData || !kpodState.lastData.explore || kpodState.overlayKind) { return; }
    var paging = explorePaging(kpodState.lastData);
    var pageCount = paging.pageCount;
    if (pageCount <= 1) { return; }
    kpodState.searchPagePickerPage = Math.floor(paging.page / POSITION_PAGE_SIZE);
    kpodState.overlayKind = "pages";
    byId("overlay-title").innerHTML = "Go to page";
    byId("overlay").style.display = "";
    renderPagePicker();
}

function renderPagePicker() {
    var paging = explorePaging(kpodState.lastData);
    var pageCount = paging.pageCount;
    if (pageCount <= 1) { closeOverlay(); return; }
    kpodState.searchPagePickerPage = clampGroup(kpodState.searchPagePickerPage, pageCount);
    byId("overlay-body").innerHTML = numberPickerHtml({
        heading: pageCount + " pages",
        attr: "data-page-number",
        navAttr: "data-page-nav",
        total: pageCount,
        current: paging.page + 1,
        group: kpodState.searchPagePickerPage,
        noun: "pages",
        label: function (n) { return "Go to page " + n; }
    });
}

function openFeedPicker() {
    if (!kpodState.lastData) {
        return;
    }
    if (kpodState.overlayKind) {
        closeOverlay();
        return;
    }
    kpodState.overlayKind = "feeds";
    kpodState.feedPickerHtml = "";
    byId("overlay-title").innerHTML = "Feeds";
    byId("overlay").style.display = "";
    renderFeedPicker();
}

/* Redraw the open feed picker only when its content changed. */
function renderFeedPicker() {
    var feeds = kpodState.lastData.queueMode ? (kpodState.lastData.queueShows || []) : (kpodState.lastData.feeds || []);
    var selected = (kpodState.lastData.explore && kpodState.lastData.explore.feed) || "";
    var html = syncControl(kpodState.lastData) + '<div class="feed-pick' + (selected === "" ? " selected" : "") + '" data-feed="">All feeds</div>';
    var i;
    for (i = 0; i < feeds.length; i++) {
        var feed = kpodState.lastData.queueMode ? feeds[i].id : feeds[i].title;
        html += '<div class="feed-pick' + (feed === selected ? " selected" : "") + '" data-feed="' + esc(feed) + '">' +
            esc(feeds[i].title) +
            (feeds[i].episodeCount ? " (" + feeds[i].episodeCount + ")" : "") +
            "</div>";
    }
    if (html !== kpodState.feedPickerHtml) {
        kpodState.feedPickerHtml = html;
        byId("overlay-body").innerHTML = html;
    }
}

/* How long to wait for the daemon to accept a transcript request. */
var TRANSCRIPT_RETRY_MS = 10000;
/* Transcript rows on screen; fitTranscript measures how many fit. */
var TRANSCRIPT_LINES = 8;
/* Characters per row. Rows do not wrap in CSS, so paging stays exact. */
var TRANSCRIPT_WRAP = 48;

function docTop(el) {
    var y = 0;
    while (el) {
        y += el.offsetTop || 0;
        el = el.offsetParent;
    }
    return y;
}

function fitTranscript() {
    if (kpodState.panel !== "transcript" || kpodState.fitting) { return; }
    var el = byId("transcript-body");
    if (!el || typeof el.offsetTop !== "number") { return; }
    var viewH = 0;
    if (document.documentElement && document.documentElement.clientHeight) {
        viewH = document.documentElement.clientHeight;
    }
    if (!viewH && window.innerHeight) { viewH = window.innerHeight; }
    if (!viewH) { return; }
    var avail = viewH - docTop(el) - 2;
    if (avail < 48) { return; }
    el.style.height = avail + "px";
    var row = el.getElementsByTagName("div")[0];
    var lineH = row && row.offsetHeight > 8 ? row.offsetHeight : 0;
    if (!lineH) { return; }
    var n = Math.floor(avail / lineH);
    if (n < 6) { n = 6; }
    if (n > 24) { n = 24; }
    if (n === TRANSCRIPT_LINES) { return; }
    TRANSCRIPT_LINES = n;
    kpodState.fitting = true;
    if (kpodState.lastData) { renderNowTranscript(kpodState.lastData); }
    kpodState.fitting = false;
}

function pushWrapped(lines, text, start) {
    var rest = String(text || "");
    var first = true;
    while (rest.length) {
        var chunk = rest;
        if (rest.length > TRANSCRIPT_WRAP) {
            var cut = rest.lastIndexOf(" ", TRANSCRIPT_WRAP);
            if (cut < TRANSCRIPT_WRAP / 2) { cut = TRANSCRIPT_WRAP; }
            chunk = rest.substring(0, cut);
            rest = rest.substring(cut).replace(/^\s+/, "");
        } else {
            rest = "";
        }
        if (!chunk) { break; }
        lines.push({ start: first ? start : null, text: chunk });
        first = false;
    }
}

/* Split a transcript into rows. `start` is the cue time on a cue's first row;
   `charStart`/`charEnd` place untimed text by proportion. */
function transcriptLines(text, cues, duration) {
    var lines = [];
    var i;
    var scale = 1;
    var timed = false;
    if (cues && cues.length) {
        var max = 0;
        timed = true;
        for (i = 0; i < cues.length; i++) {
            if ((cues[i].start || 0) > max) { max = cues[i].start || 0; }
        }
        /* Some feeds give cue times in milliseconds. */
        if (duration && max > duration * 5) { scale = 0.001; }
        for (i = 0; i < cues.length; i++) {
            var bits = String(cues[i].text || "").split("\n");
            var b;
            var start = Math.floor((cues[i].start || 0) * scale);
            for (b = 0; b < bits.length; b++) {
                if (bits[b]) { pushWrapped(lines, bits[b], b === 0 ? start : null); }
            }
        }
    } else {
        var bits2 = String(text || "").split("\n");
        for (i = 0; i < bits2.length; i++) {
            if (bits2[i]) { pushWrapped(lines, bits2[i], null); }
        }
    }
    var cursor = 0;
    for (i = 0; i < lines.length; i++) {
        lines[i].charStart = cursor;
        cursor += lines[i].text.length;
        lines[i].charEnd = cursor;
        cursor += 1;
    }
    lines.timed = timed;
    return lines;
}

/* True when row `index` belongs to the cue that starts at row `cueStart`. */
function sameCue(lines, index, cueStart) {
    var i;
    if (index < cueStart || index >= lines.length) { return false; }
    for (i = cueStart + 1; i <= index; i++) {
        if (typeof lines[i].start === "number") { return false; }
    }
    return true;
}

/* The row being spoken at `position` seconds. */
function lineAt(lines, position, duration) {
    var i;
    var best = 0;
    if (!lines.length) { return 0; }
    if (lines.timed) {
        for (i = 0; i < lines.length; i++) {
            if (typeof lines[i].start === "number" && lines[i].start <= position) { best = i; }
        }
        return best;
    }
    var total = lines[lines.length - 1].charEnd || 1;
    var target = duration ? (total * position / duration) : (position * 16);
    for (i = 0; i < lines.length; i++) {
        if (lines[i].charStart <= target) { best = i; }
        else { break; }
    }
    return best;
}

/* Draw only what changed, so e-ink does not refresh every second. */
function setTranscriptView(html, label) {
    if (kpodState.transcriptHtml !== html) {
        kpodState.transcriptHtml = html;
        byId("transcript-body").innerHTML = html;
    }
    if (kpodState.transcriptLabel !== label) {
        kpodState.transcriptLabel = label;
        byId("transcript-meta").innerHTML = label;
    }
}

function showTranscriptMessage(html) {
    setTranscriptView('<div class="transcript-message">' + html + '</div>', "");
}

function renderNowTranscript(data) {
    var item = currentItem(data);
    var t = data.transcript || {};
    if (!item) {
        showTranscriptMessage('Nothing queued.');
        return;
    }
    if (!item.hasTranscript && !(data.transcriptApi)) {
        showTranscriptMessage('No text transcript for this episode.');
        return;
    }
    if (kpodState.transcriptFor !== item.id) {
        kpodState.transcriptFor = item.id;
        kpodState.transcriptLine = 0;
        kpodState.followTranscript = true;
    }
    var now = new Date().getTime();
    if (t.id !== item.id || (t.state !== "ready" && t.state !== "loading" && t.state !== "error")) {
        /* Ask again when the daemon has not answered: it may have restarted. */
        if (kpodState.transcriptRequestedId !== item.id ||
                now - kpodState.transcriptRequestedAt > TRANSCRIPT_RETRY_MS) {
            kpodState.transcriptRequestedId = item.id;
            kpodState.transcriptRequestedAt = now;
            sendCmd({ op: "transcript_open", id: item.id });
        }
        showTranscriptMessage('Loading transcript\u2026');
        return;
    }
    if (t.state === "loading") {
        kpodState.transcriptFileId = "";
        kpodState.transcriptFile = null;
        showTranscriptMessage(esc(t.error || "Loading transcript\u2026"));
        return;
    }
    if (t.state === "error") {
        showTranscriptMessage(esc(t.error || "Could not load transcript"));
        return;
    }
    var text = t.text || "";
    var cues = t.cues || [];
    if (!text && !cues.length) {
        if (kpodState.transcriptFileId === t.id && kpodState.transcriptFile) {
            text = kpodState.transcriptFile.text || "";
            cues = kpodState.transcriptFile.cues || [];
        } else {
            loadTranscriptFile(t.id);
            showTranscriptMessage('Loading transcript\u2026');
            return;
        }
    }
    var lines = transcriptLines(text, cues, item.duration || 0);
    var position = data.playPosition || 0;
    var active = lineAt(lines, position, item.duration || 0);
    if (kpodState.followTranscript) {
        kpodState.transcriptLine = active > 0 ? active - 1 : 0;
    }
    if (kpodState.transcriptLine < 0) { kpodState.transcriptLine = 0; }
    if (lines.length && kpodState.transcriptLine >= lines.length) {
        kpodState.transcriptLine = lines.length - 1;
    }
    var html = "";
    var i;
    for (i = 0; i < TRANSCRIPT_LINES; i++) {
        var line = lines[kpodState.transcriptLine + i];
        var shown = line ? esc(line.text) : "\u00a0";
        var on = false;
        if (line) {
            if (lines.timed) { on = sameCue(lines, kpodState.transcriptLine + i, active); }
            else { on = (kpodState.transcriptLine + i) === active; }
        }
        html += '<div class="transcript-line' + (on ? " cue-now" : "") + '">' + shown + '</div>';
    }
    if (!lines.length) {
        showTranscriptMessage("Transcript is empty.");
        return;
    }
    var label = (kpodState.transcriptLine + 1) + " / " + lines.length;
    if (!kpodState.followTranscript && data.playing) {
        label += ' <button type="button" id="btn-follow" data-op="follow">Follow</button>';
    }
    setTranscriptView(html, label);
}
