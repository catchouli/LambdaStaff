// LambdaStaff's page. The score itself is kept by the server (src/score.rs), which every edit is
// asked of; it answers with the whole score, how it's drawn (MEI, for Verovio) and where everything
// in it is. Here: drawing it, the keys and the mouse, the cursor and what's selected.
"use strict";
// (Listened for from the first, as it can be ready before anything else is)
const engraver = new Promise(ready => verovio.module.onRuntimeInitialized = ready);
const $ = id => document.getElementById(id);
const QUARTER = 96;

let view = null;          // what the server last said: score, mei, items, bar, used ...
let writing = false;      // putting notes in, or selecting
let at = { stave: 0, tick: 0 };            // the cursor
let sel = null;           // { s0, s1, t0, t1 }, as the server's Range
let anchor = null;        // where the selection was started from
let length = QUARTER, dotted = false, triplet = false, sign = null;
let last = null;          // the note last put in: { stave, event, tick }
let clip = null;
let play = { tick: 0, playing: false, loop: null, when: 0 };
let places = null;        // where things are on the page (measure())
let toolkit = null;

const lengths = [[12, "2", "32nd"], [24, "3", "16th"], [48, "4", "Eighth"], [96, "5", "Quarter"], [192, "6", "Half"], [384, "7", "Whole"]];
const SEMITONES = [0, 2, 4, 5, 7, 9, 11];
const CLEFS = { treble: ["Treble", 30], bass: ["Bass", 18], bass_guitar: ["Bass guitar (8va lower)", 18] };  // the bottom line: E4, G2

// ---- Asking the server

async function post(path, body) {
  const r = await fetch(path, { method: "POST", headers: { "X-LambdaStaff": "1" }, body: JSON.stringify(body ?? null) });
  return r.json();
}

// One thing at a time, in order: keys typed fast wait for the edit before them
let line = Promise.resolve();
const then = f => (line = line.then(f).catch(e => say(e instanceof TypeError ? "LambdaStaff isn't answering: is it still running?" : String(e))));

async function edit(e) {
  const v = await post("/edit", e);
  if (!v.ok) { say(v.msg); return null; }
  say("");
  see(v);
  return v.done;
}

function say(text) { $("say").textContent = text; }

function see(v) {
  const redraw = !view || view.mei !== v.mei;
  view = v;
  at.stave = Math.min(at.stave, v.score.staves.length - 1);
  at.tick = Math.min(at.tick, total());
  if (sel && sel.s1 >= v.score.staves.length) sel = null;
  show();
  if (redraw) draw();
}

const total = () => view.score.bars * view.bar;
const stave = (i = at.stave) => view.score.staves[i];
const find = (s, id) => stave(s)?.events.find(e => e.id === id);
const lasts = e => e.parts.reduce((a, b) => a + b, 0);
const written = () => dotted ? length * 3 / 2 : length;

// ---- Drawing

let drawing = false;
function draw() {
  // However many edits there's been since, once a frame
  if (drawing || !toolkit) return;
  drawing = true;
  requestAnimationFrame(() => {
    drawing = false;
    const scale = 42, width = $("sheet").clientWidth - 36;
    toolkit.setOptions({
      scale, pageWidth: Math.max(600, width * 100 / scale), pageHeight: 60000, adjustPageHeight: true, breaks: "auto",
      header: "none", footer: "none", pageMarginLeft: 50, pageMarginRight: 0, pageMarginTop: 60, pageMarginBottom: 0,
      spacingStaff: 10, spacingSystem: 14, measureMinWidth: 18, mnumInterval: 0, svgAdditionalAttribute: [],
    });
    toolkit.loadData(view.mei);
    let svg = "";
    for (let p = 1; p <= toolkit.getPageCount(); p++) svg += toolkit.renderToSVG(p);
    $("music").innerHTML = svg;
    measure();
    overlay();
  });
}

/// Where each stave's bars are, and the x of each tick something starts on
function measure() {
  const base = $("sheet").getBoundingClientRect();
  const box = el => { const r = el.getBoundingClientRect(); return { l: r.left - base.left, r: r.right - base.left, t: r.top - base.top, b: r.bottom - base.top }; };
  places = { staves: [], xs: [] };
  const bars = view.score.bars;
  for (let b = 0; b < bars; b++) places.xs.push([]);
  view.score.staves.forEach((_, s) => {
    places.staves.push([]);
    for (let b = 0; b < bars; b++) {
      const g = document.getElementById(`s${s}b${b}`);
      const lines = g ? [...g.children].filter(c => c.tagName === "path") : [];
      if (lines.length < 5) { places.staves[s].push(null); continue; }
      const a = box(lines[0]), z = box(lines[4]);
      const signs = [...g.querySelectorAll(".clef, .keySig, .meterSig")].map(e => box(e).r);
      places.staves[s].push({ l: a.l, r: a.r, t: Math.min(a.t, z.t), b: Math.max(a.b, z.b), in: Math.max(a.l, ...signs) + 16 });
    }
  });
  for (const i of view.items) {
    const el = document.getElementById(i.id);
    if (!el || el.classList.contains("mRest")) continue;
    const r = box(el.querySelector(".notehead") ?? el);
    places.xs[Math.floor(i.tick / view.bar)].push([i.tick, (r.l + r.r) / 2]);
  }
  places.xs = places.xs.map((list, b) => {
    const p = places.staves[0][b];
    if (!p) return [];
    const x = new Map();
    for (const [t, v] of list) x.set(t, Math.min(v, x.get(t) ?? Infinity));
    const start = b * view.bar;
    if (!x.has(start)) x.set(start, Math.max(...places.staves.map(s => s[b]?.in ?? 0)));
    x.set(start + view.bar, p.r - 4);
    return [...x].sort((a, b) => a[0] - b[0]);
  });
}

/// Where a tick is across the page, in the bar it's in (or, for the score's end, the last one)
function xOf(tick, bar = Math.min(Math.floor(tick / view.bar), view.score.bars - 1)) {
  const xs = places?.xs[bar];
  if (!xs?.length) return null;
  let i = xs.findIndex(([t]) => t >= tick);
  if (i < 0) i = xs.length - 1;
  if (i === 0 || xs[i][0] === tick) return { x: xs[i][1], bar };
  const [t0, x0] = xs[i - 1], [t1, x1] = xs[i];
  return { x: x0 + (x1 - x0) * (tick - t0) / (t1 - t0), bar };
}

/// The marks over the music: what's selected, the loop, the cursor and the playhead
function overlay() {
  const over = $("over");
  over.replaceChildren();
  if (!places || !view) return;
  const put = (kind, l, t, w, h) => {
    const d = document.createElement("div");
    d.className = kind;
    d.style.cssText = `left:${l}px;top:${t}px;${w == null ? "" : `width:${w}px;`}height:${h}px`;
    over.append(d);
    return d;
  };
  // Bar by bar: f(bar, left, right, whether it's the first of them, and the last)
  const spans = (t0, t1, f) => {
    const first = Math.floor(t0 / view.bar);
    for (let b = first; b * view.bar < t1 && b < view.score.bars; b++) {
      const a = t0 <= b * view.bar ? places.staves[0][b]?.l : xOf(t0, b)?.x - 8;
      const z = t1 >= (b + 1) * view.bar ? places.staves[0][b]?.r : xOf(t1, b)?.x - 8;
      if (a != null && z != null) f(b, a, Math.max(z, a + 10), b === first, (b + 1) * view.bar >= t1);
    }
  };
  if (sel && !writing) {
    // In brackets, as an expression would be
    spans(sel.t0, sel.t1, (b, l, r, first, end) => {
      const a = places.staves[sel.s0]?.[b], z = places.staves[sel.s1]?.[b];
      if (!a || !z) return;
      const t = a.t - 16, h = z.b - a.t + 32;
      put("sel", l, t, r - l, h);
      if (first) put("open", l - 5, t, 9, h);
      if (end) put("close", r - 4, t, 9, h);
    });
  }
  if (play.loop) spans(play.loop[0], play.loop[1], (b, l, r) => put("loop", l, places.staves[0][b].t - 42, r - l, 5));
  if (writing) {
    const c = xOf(at.tick), p = c && places.staves[at.stave]?.[c.bar];
    if (p) {
      put("caret", c.x - 10, p.t - 14, null, p.b - p.t + 28);
      // Under it, how far the next note goes (in this bar)
      const end = Math.min(at.tick + (triplet ? written() * 2 / 3 : written()), (c.bar + 1) * view.bar);
      const to = xOf(end, c.bar)?.x;
      if (to) put("reach", c.x - 10, p.b + 14, Math.max(8, to - c.x - 2), 4);
    }
  }
  headEl = put("head", 0, 0, null, 0);
  head();

  document.querySelectorAll("g.picked").forEach(g => g.classList.remove("picked"));
  const picked = new Set(events(range()).map(e => e.id));
  for (const i of view.items) if (i.event && picked.has(i.event)) document.getElementById(i.id)?.classList.add("picked");
}

let headEl = null;
function head() {
  if (!headEl || !view || !places) return;
  let tick = play.tick;
  if (play.playing) {
    // On from where the server last said, till it says again
    tick += (performance.now() - play.when) / 60000 * view.score.bpm * QUARTER;
    if (play.loop && play.tick < play.loop[1] && tick >= play.loop[1]) tick = play.loop[0] + (tick - play.loop[1]);
  }
  const beat = 4 * QUARTER / view.score.beat_type;
  const shown = play.playing ? tick : here();
  $("where").textContent = `${Math.floor(shown / view.bar) + 1}.${Math.floor(shown % view.bar / beat) + 1}`;
  const c = play.playing && tick < total() ? xOf(tick) : null;
  const top = c && places.staves[0][c.bar], end = c && places.staves.at(-1)[c.bar];
  headEl.style.display = c ? "" : "none";
  if (!c) return;
  headEl.style.left = `${c.x}px`;
  headEl.style.top = `${top.t - 16}px`;
  headEl.style.height = `${end.b - top.t + 32}px`;
  keepInView(top.t, end.b);
}

function keepInView(t, b) {
  const p = $("paper"), off = $("sheet").offsetTop - p.offsetTop;
  if (t + off - 40 < p.scrollTop || b + off + 40 > p.scrollTop + p.clientHeight) p.scrollTo({ top: t + off - 60 });
}

/// Keeps where the cursor or selection is on the screen
function follow() {
  const c = places && xOf(here()), p = c && places.staves[writing ? at.stave : sel?.s0 ?? at.stave]?.[c.bar];
  if (p) keepInView(p.t, p.b);
}

// ---- What's selected

/// What an edit goes to: what's selected, or while writing the note last put in
function range() {
  if (!writing) return sel;
  const e = last && find(last.stave, last.event);
  return e ? { s0: last.stave, s1: last.stave, t0: e.start, t1: e.start + 1 } : null;
}
function events(r) {
  return r ? view.score.staves.slice(r.s0, r.s1 + 1).flatMap(s => s.events.filter(e => e.start >= r.t0 && e.start < r.t1)) : [];
}
const here = () => writing ? at.tick : sel ? sel.t0 : at.tick;

/// The notes and rests of a stave as single things, each as [start, end, event or null]
function things(s) {
  const out = [];
  for (const i of view.items) {
    if (i.stave !== s) continue;
    const before = out.at(-1);
    if (i.event && before?.[2]?.id === i.event) before[1] = i.tick + i.length;
    else out.push([i.tick, i.tick + i.length, i.event ? find(s, i.event) : null]);
  }
  return out;
}

function select(s, [t0, t1], more = false) {
  if (more && anchor) {
    sel = { s0: Math.min(s, anchor.s0), s1: Math.max(s, anchor.s1), t0: Math.min(t0, anchor.t0), t1: Math.max(t1, anchor.t1) };
  } else {
    sel = anchor = { s0: s, s1: s, t0, t1 };
  }
  at = { stave: s, tick: t0 };
  show();
  overlay();
}

function write(on) {
  if (on && !writing) {
    if (sel) at = { stave: sel.s0, tick: sel.t0 };
    last = null;
  } else if (!on && writing) {
    const e = last && find(last.stave, last.event);
    sel = anchor = e ? { s0: last.stave, s1: last.stave, t0: e.start, t1: e.start + lasts(e) } : null;
  }
  writing = on;
  show();
  overlay();
}

// ---- Notes

const line7 = p => p.oct * 7 + p.step;

function keyAlter(step) {
  const place = [3, 0, 4, 1, 5, 2, 6].indexOf(step), k = view.score.key;
  return place < k ? 1 : 6 - place < -k ? -1 : 0;
}

/// A letter's note nearest the one before it in the stave
function nearest(step, below = null) {
  let from = below && line7(below);
  if (from == null) {
    const before = last && last.stave === at.stave && find(last.stave, last.event);
    const e = before || stave().events.filter(e => e.start < at.tick).at(-1);
    from = e ? line7(e.pitches.at(-1)) : CLEFS[stave().clef][1] + 4;
  }
  let l = Math.floor(from / 7) * 7 + step;
  // A chord's next note goes above it
  if (below) { if (l <= from) l += 7; } else if (l - from > 3) l -= 7; else if (from - l > 3) l += 7;
  return pitch(l);
}

function pitch(l) {
  const step = ((l % 7) + 7) % 7, p = { step, alter: sign ?? keyAlter(step), oct: Math.floor(l / 7) };
  return p;
}

const hear = (s, pitches) => { if (!play.playing && pitches.length) post("/hear", { stave: s, pitches }); };

async function put(pitches) {
  const done = await edit({ op: "put", stave: at.stave, tick: at.tick, length: written(), triplet, pitches });
  if (!done) return;
  if (pitches.length) { last = { stave: at.stave, event: done.event }; hear(at.stave, pitches); } else last = null;
  at.tick = done.tick;
  sign = null;
  show(); overlay(); follow();
}

async function letter(step, chord) {
  if (chord) {
    const r = range(), s = r?.s0, e = events(r)[0];
    if (!e) return say("Shift adds to the last note, and there isn't one");
    const p = nearest(step, e.pitches.at(-1));
    if (await edit({ op: "chord", stave: s, event: e.id, pitch: p })) { sign = null; hear(s, find(s, e.id).pitches); show(); }
    return;
  }
  if (writing) return put([nearest(step)]);
  // Not writing: the selected note becomes it
  const r = sel, e = events(r)[0];
  if (!e) return say("press N to write notes");
  say("press N to write notes, or use ↑ and ↓ to change this one");
}

async function tie() {
  const r = range(), e = events(r)[0];
  if (!e) return say("there's no note to tie on from");
  const done = await edit({ op: "tie", stave: r.s0, event: e.id, length: written(), triplet });
  if (!done) return;
  if (writing) at.tick = done.tick; else select(r.s0, [e.start, done.tick]);
  overlay(); follow();
}

async function change(op, more = {}) {
  const r = range();
  if (!events(r).length) return say("there's nothing selected");
  if (await edit({ op, range: r, ...more })) { const e = events(r)[0]; if (e) hear(r.s0, e.pitches); }
}

async function setLength(l) {
  length = l;
  await relength();
}
/// A selected note takes the length picked
async function relength() {
  show();
  if (writing) overlay();
  const list = writing ? [] : events(sel);
  if (list.length !== 1) return;
  const e = list[0], s = sel.s0, inside = stave(s).triplets.some(t => e.start >= t.start && e.start < t.start + 2 * t.unit);
  const done = await edit({ op: "put", stave: s, tick: e.start, length: written(), triplet: inside, pitches: e.pitches });
  if (done) select(s, [e.start, done.tick]);
}

async function remove() {
  if (!writing) {
    if (sel) await edit({ op: "clear", range: sel });
    return overlay();
  }
  // Back over the thing before the cursor
  const before = things(at.stave).filter(t => t[0] < at.tick).at(-1);
  if (!before) return;
  // (A whole bar's rest goes by the length being written)
  const to = before[2] ? before[0] : Math.max(before[0], at.tick - (triplet ? written() * 2 / 3 : written()));
  if (before[2] && !await edit({ op: "clear", range: { s0: at.stave, s1: at.stave, t0: to, t1: at.tick } })) return;
  at.tick = to;
  last = null;
  tidyCursor(); overlay(); follow();
}

/// Off the places a triplet had, if it's gone
function tidyCursor() {
  if (at.tick % 6 && !stave().triplets.some(t => at.tick >= t.start && at.tick < t.start + 2 * t.unit)) {
    at.tick = things(at.stave).filter(t => t[0] <= at.tick).at(-1)?.[0] ?? 0;
  }
}

function move(by, more) {
  const s = writing ? at.stave : sel?.s0 ?? at.stave, list = things(s);
  if (writing) {
    // Through an empty bar, by the length being written
    const empty = list.find(t => !t[2] && t[1] - t[0] === view.bar && (by > 0 ? at.tick >= t[0] && at.tick < t[1] : at.tick > t[0] && at.tick <= t[1]));
    if (empty) at.tick = by > 0 ? Math.min(empty[1], at.tick + length) : Math.max(empty[0], at.tick - length);
    else at.tick = by > 0 ? list.find(t => t[0] > at.tick)?.[0] ?? total() : list.filter(t => t[0] < at.tick).at(-1)?.[0] ?? 0;
    last = null;
    return overlay(), follow();
  }
  const i = list.findIndex(t => by > 0 ? t[0] >= (sel?.t1 ?? at.tick) : t[0] >= (sel?.t0 ?? at.tick));
  const to = by > 0 ? list[i < 0 ? list.length - 1 : i] : list[Math.max(0, i - 1)];
  select(by > 0 && more && sel ? sel.s1 : s, to, more);
  if (!more && to[2]) hear(s, to[2].pitches);
  follow();
}

function moveStave(by) {
  at.stave = Math.max(0, Math.min(view.score.staves.length - 1, at.stave + by));
  last = null;
  tidyCursor(); show(); overlay(); follow();
}

// ---- Copy and paste

function copy() {
  if (!sel) return false;
  clip = {
    length: sel.t1 - sel.t0,
    staves: view.score.staves.slice(sel.s0, sel.s1 + 1).map(s => ({
      events: s.events.filter(e => e.start >= sel.t0 && e.start < sel.t1).map(e => {
        // What goes on past the end of what's selected is left behind
        let left = sel.t1 - e.start;
        const parts = e.parts.map(p => { const k = Math.min(p, left); left -= k; return k; }).filter(p => p > 0);
        return { start: e.start - sel.t0, parts, pitches: e.pitches };
      }),
      triplets: s.triplets.filter(t => t.start >= sel.t0 && t.start < sel.t1).map(t => ({ ...t, start: t.start - sel.t0 })),
    })),
  };
  return true;
}

async function paste(tick) {
  if (!clip) return say("nothing's been copied yet");
  const s = writing ? at.stave : sel?.s0 ?? at.stave, t = tick ?? here();
  const done = await edit({ op: "paste", stave: s, tick: t, clip });
  if (!done) return;
  writing = false;
  sel = anchor = { s0: s, s1: Math.min(s + clip.staves.length, view.score.staves.length) - 1, t0: t, t1: done.tick };
  show(); overlay(); follow();
}

// ---- Playing

async function toggle(fromStart) {
  const playing = play.playing;
  // With nothing left to hear from here (just after what's been written), from the start
  const after = view.score.staves.some(s => s.events.some(e => e.start + lasts(e) > here()));
  await post("/transport", { play: playing ? null : fromStart || !after ? 0 : here() });
  await state();
}

async function loop() {
  const bars = r => [Math.floor(r.t0 / view.bar) * view.bar, Math.ceil(r.t1 / view.bar) * view.bar];
  const want = sel && !writing ? bars(sel) : [0, view.used];
  const same = play.loop && play.loop[0] === want[0] && play.loop[1] === want[1];
  await post("/loop", { range: same || (play.loop && !sel) ? null : want });
  await state();
  overlay();
}

async function state() {
  const s = await (await fetch("/state")).json();
  const looped = JSON.stringify(s.loop) !== JSON.stringify(play.loop);
  play = { ...s, when: performance.now() };
  $("play").classList.toggle("on", s.playing);
  $("play").textContent = s.playing ? "■" : "▶";
  $("loop").classList.toggle("on", !!s.loop);
  if (s.trouble) say(s.trouble);
  if (looped) overlay();
}

async function mix(i, what) {
  const r = await post("/mix", { stave: i, ...what });
  if (r.ok) { r.staves.forEach((s, j) => Object.assign(view.score.staves[j], s)); show(); }
}

async function metronome() {
  view.click = !view.click;
  await post("/click", view.click);
  show();
}

/// The panel with the score as code, shown or not
function code(on) {
  $("code-panel").hidden = !on;
  $("code").classList.toggle("on", on);
  show();
  draw();
}

/// Dark paper, or light: kept by the server, which sends the page as it's to be next time
async function dark() {
  const on = document.documentElement.classList.toggle("dark");
  $("dark").setAttribute("aria-pressed", String(on));
  await post("/dark", on);
}

/// The File menu's, here and in the menu bar (src/window.rs, by these names)
function file(what) {
  then(async () => {
    $("file-items").hidden = true;
    $("file").setAttribute("aria-expanded", "false");
    document.activeElement?.blur?.();
    // Every change is saved as it's made: all there is to do is give it a name
    if (what === "save") {
      if (view.named) return say(`${view.file} is saved: every change is, as you make it`);
      what = "save_as";
    }
    const v = await (what === "new" ? post("/new") : post("/ask", what));
    if (!v.ok) return say(v.msg);
    if (v.cancelled) return;
    if (v.saved) return say(`exported ${v.saved}`);
    if (what !== "save_as") {
      writing = false; sel = anchor = last = null; at = { stave: 0, tick: 0 };
      $("paper").scrollTop = 0;
    }
    see(v);
    say(what === "save_as" ? `saved as ${v.file}` : "");
    await state();
    overlay();
  });
}

// ---- The panels

const glyph = {
  note(l) {
    const open = l >= 192, stem = l < 384, flags = Math.max(0, Math.log2(96 / l));
    let s = `<ellipse cx="6" cy="21" rx="4.300" ry="3" transform="rotate(-20 6 21)" stroke-width="1.600" fill="${open ? "none" : "currentColor"}"/>`;
    if (stem) s += `<path d="M10 20V3" stroke-width="1.400"/>`;
    for (let i = 0; i < flags; i++) s += `<path d="M10 ${3 + i * 4}q1 3 5 5" fill="none" stroke-width="1.700"/>`;
    return `<svg viewBox="0 0 17 26">${s}</svg>`;
  },
  dot: `<svg viewBox="0 0 17 26"><ellipse cx="5" cy="19" rx="4" ry="3" transform="rotate(-20 5 19)" fill="currentColor"/><path d="M9 18V3" stroke-width="1.400"/><circle cx="14" cy="18" r="1.500" fill="currentColor"/></svg>`,
  tie: `<svg viewBox="0 0 26 26" style="width:22px"><ellipse cx="5" cy="12" rx="3.500" ry="2.600" fill="currentColor"/><ellipse cx="21" cy="12" rx="3.500" ry="2.600" fill="currentColor"/><path d="M5 17q8 7 16 0" fill="none" stroke-width="1.800"/></svg>`,
};

function show() {
  const s = view.score;
  const set = (id, v) => { if (document.activeElement !== $(id)) $(id).value = v; };
  set("title", s.title); set("bpm", s.bpm); set("time", `${s.beats}/${s.beat_type}`); set("key", s.key); set("bars", s.bars);
  $("file-name").textContent = `${view.file}: saved as you go`;
  document.title = `${s.title} · LambdaStaff`;
  $("undo").disabled = !view.undo; $("redo").disabled = !view.redo;
  $("click").classList.toggle("on", view.click);
  $("write").classList.toggle("on", writing);
  $("sheet").style.cursor = writing ? "crosshair" : "";
  for (const b of $("lengths").children) b.classList.toggle("on", +b.dataset.length === length);
  $("dot").classList.toggle("on", dotted); $("triplet").classList.toggle("on", triplet);
  [["flat", -1], ["natural", 0], ["sharp", 1]].forEach(([id, a]) => $(id).classList.toggle("on", sign === a));
  if (!$("staves").contains(document.activeElement) || $("staves").children.length !== s.staves.length) showStaves();
  else [...$("staves").children].forEach((el, i) => marks(el, i));
  if (!$("code-panel").hidden) fetch("/song").then(r => r.text()).then(t => $("source").textContent = t);
}

function marks(el, i) {
  const s = stave(i);
  el.classList.toggle("here", i === at.stave);
  el.querySelector(".mute").classList.toggle("on", s.mute);
  el.querySelector(".solo").classList.toggle("on", s.solo);
}

let instruments = [];
function showStaves() {
  const families = { keys: "Keys and plucked", lead: "Leads", pad: "Pads", ebass: "Electric basses", pluckbass: "Plucked basses", synbass: "Synth basses" };
  const groups = {};
  for (const n of instruments) {
    const f = n.split("_")[0];
    (groups[n.includes("_") && families[f] || "More"] ??= []).push(n);
  }
  const named = n => n.replace(/^(keys|lead|pad|ebass|pluckbass|synbass)_/, "");
  const make = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
  $("staves").replaceChildren(...view.score.staves.map((s, i) => {
    const act = f => () => then(f);
    const name = make("input", { className: "name", value: s.name, spellcheck: false });
    name.onchange = act(() => edit({ op: "set_stave", stave: i, name: name.value }));
    const inst = make("select", { title: "Instrument" }, ...["Keys and plucked", "Leads", "Pads", "Electric basses", "Plucked basses", "Synth basses", "More"]
      .filter(g => groups[g]).map(g => make("optgroup", { label: g }, ...groups[g].map(n => make("option", { value: n, textContent: named(n) })))));
    inst.value = s.instrument;
    inst.onchange = act(async () => {
      inst.blur();
      await edit({ op: "set_stave", stave: i, instrument: inst.value });
      hear(i, [{ step: 4, alter: 0, oct: s.clef === "treble" ? 4 : 2 }]);
    });
    const clef = make("select", { title: "Clef" }, ...Object.entries(CLEFS).map(([v, [n]]) => make("option", { value: v, textContent: n })));
    clef.value = s.clef;
    clef.onchange = act(() => { clef.blur(); return edit({ op: "set_stave", stave: i, clef: clef.value }); });
    const volume = make("input", { type: "range", min: 0, max: 1.6, step: .01, value: s.volume, title: "Volume" });
    volume.oninput = act(() => mix(i, { volume: +volume.value }));
    volume.onchange = () => volume.blur();
    const el = make("div", { className: "stave" },
      make("div", { className: "row" }, name,
        make("button", { className: "mute", textContent: "M", title: "Mute (M)", onclick: act(() => mix(i, { mute: !stave(i).mute })) }),
        make("button", { className: "solo", textContent: "S", title: "Solo (S)", onclick: act(() => mix(i, { solo: !stave(i).solo })) })),
      make("div", { className: "row" }, inst),
      make("div", { className: "row" }, clef),
      make("div", { className: "row" }, volume,
        make("button", { textContent: "↑", title: "Move up", disabled: i === 0, onclick: act(() => edit({ op: "move_stave", stave: i, to: i - 1 })) }),
        make("button", { textContent: "×", title: "Remove this stave (undo brings it back)", disabled: view.score.staves.length === 1, onclick: act(() => edit({ op: "remove_stave", stave: i })) })));
    el.addEventListener("pointerdown", () => { if (at.stave !== i) { at.stave = i; last = null; [...$("staves").children].forEach(marks); overlay(); } });
    marks(el, i);
    return el;
  }));
}

// ---- The mouse

/// The stave and bar under a point, and how far up the stave it is (in steps, as line7)
function under(e) {
  if (!places) return null;
  const base = $("sheet").getBoundingClientRect(), x = e.clientX - base.left, y = e.clientY - base.top;
  let best = null;
  places.staves.forEach((bars, s) => bars.forEach((p, b) => {
    if (!p || x < p.l || x > p.r) return;
    const away = Math.abs(y - (p.t + p.b) / 2);
    if (!best || away < best.away) best = { s, b, p, away };
  }));
  if (!best || best.away > 75) return null;
  const { s, b, p } = best, half = (p.b - p.t) / 8;
  return { s, b, x, y, half, line: CLEFS[stave(s).clef][1] + Math.round((p.b - y) / half), p };
}

/// The nearest place to a point that a note could start
function tickUnder(u) {
  const start = u.b * view.bar, ticks = new Set();
  for (let t = start; t < start + view.bar; t += Math.max(12, length)) ticks.add(t);
  const inside = t => stave(u.s).triplets.some(r => t > r.start && t < r.start + 2 * r.unit);
  const all = [...ticks].filter(t => !inside(t)).concat(things(u.s).map(t => t[0]).filter(t => t >= start && t < start + view.bar));
  return all.reduce((a, b) => Math.abs(xOf(b, u.b).x - u.x) < Math.abs(xOf(a, u.b).x - u.x) ? b : a, start);
}

$("sheet").addEventListener("pointerdown", e => {
  if (e.button !== 0) return;
  document.activeElement?.blur?.();
  e.preventDefault();
  const id = e.target.closest?.("g.note, g.rest, g.chord")?.id;
  then(async () => {
    const u = under(e);
    if (!u) { if (!writing) { sel = anchor = null; overlay(); } return; }
    if (writing) {
      at = { stave: u.s, tick: tickUnder(u) };
      last = null;
      return put([pitch(u.line)]);
    }
    const i = view.items.find(i => i.id === id) ?? view.items.find(i => id?.startsWith(i.id + "n"));
    const thing = i && things(i.stave).find(t => i.tick >= t[0] && i.tick < t[1]);
    if (thing) {
      select(i.stave, thing, e.shiftKey);
      if (thing[2]) hear(i.stave, thing[2].pitches);
    } else {
      select(u.s, [u.b * view.bar, (u.b + 1) * view.bar], e.shiftKey);
    }
  });
});

let ghost = null;
$("sheet").addEventListener("pointermove", e => {
  ghost?.remove();
  if (!writing) return;
  const u = under(e), c = u && xOf(tickUnder(u), u.b);
  if (!c) return;
  ghost = document.createElement("div");
  ghost.className = "ghost";
  ghost.style.left = `${c.x - 6.5}px`;
  ghost.style.top = `${u.p.b - (u.line - CLEFS[stave(u.s).clef][1]) * u.half - 4.5}px`;
  $("over").append(ghost);
});
$("sheet").addEventListener("pointerleave", () => ghost?.remove());

// ---- The keys (by what they type, so any layout works)

const actions = {
  n: () => write(!writing),
  escape: () => { if (!$("code-panel").hidden) code(false); else if (writing) write(false); else { sel = anchor = null; overlay(); } },
  ".": () => { dotted = !dotted; return relength(); },
  u: () => { triplet = !triplet; show(); overlay(); },
  t: tie,
  0: () => writing ? put([]) : say("press N to write notes and rests"),
  "-": () => { sign = sign === -1 ? null : -1; show(); },
  "=": () => { sign = sign === 0 ? null : 0; show(); },
  "+": () => { sign = sign === 1 ? null : 1; show(); },
  j: () => change("respell"),
  l: loop,
  k: metronome,
  m: () => mix(at.stave, { mute: !stave().mute }),
  s: () => mix(at.stave, { solo: !stave().solo }),
  backspace: remove,
  delete: remove,
  "?": () => $("keys").showModal(),
};
for (const [l, k] of lengths) actions[k] = () => setLength(l);

document.addEventListener("keydown", e => {
  if ($("keys").open || e.altKey || !view) return;
  const el = document.activeElement;
  const typing = el?.matches("input:not([type=range]), textarea");
  if (typing) { if (e.key === "Enter" || e.key === "Escape") el.blur(); return; }
  if (el?.matches("select") && ["ArrowUp", "ArrowDown", "Enter", " "].includes(e.key)) return;
  const key = e.key.toLowerCase(), cmd = e.metaKey || e.ctrlKey;
  let f;
  if (cmd) {
    f = {
      z: async () => { see(await post(e.shiftKey ? "/redo" : "/undo")); last = null; tidyCursor(); overlay(); },
      c: () => { if (!copy()) say("select something to copy"); },
      x: () => copy() && edit({ op: "clear", range: sel }),
      v: () => paste(),
      d: () => { const t = sel?.t1; return !writing && copy() ? paste(t) : say("select something to duplicate"); },
      a: () => { writing = false; sel = anchor = { s0: 0, s1: view.score.staves.length - 1, t0: 0, t1: view.used }; show(); overlay(); },
      arrowup: () => change("shift", { semitones: 12 }),
      arrowdown: () => change("shift", { semitones: -12 }),
    }[key];
    // (Copying the code, when some of that's selected)
    if (key === "c" && String(getSelection())) return;
  } else if (key === "arrowup" || key === "arrowdown") {
    const by = key === "arrowup" ? 1 : -1;
    // With nothing to move up or down, it's to the stave above or below
    f = () => events(range()).length ? change("shift", e.shiftKey ? { steps: by } : { semitones: by }) : moveStave(-by);
  } else if (key === "arrowleft" || key === "arrowright") {
    f = () => move(key === "arrowright" ? 1 : -1, e.shiftKey);
  } else if (key === " ") {
    f = () => toggle(e.shiftKey);
  } else if (/^[a-g]$/.test(key)) {
    f = () => letter("cdefgab".indexOf(key), e.shiftKey);
  } else {
    f = actions[key];
  }
  if (!f) return;
  e.preventDefault();
  if (e.repeat && !/^arrow|backspace|delete|z/.test(key)) return;
  then(f);
});

// ---- Starting

function button(id, f) { $(id).onclick = () => { $(id).blur(); then(f); }; }

async function start() {
  instruments = await (await fetch("/instruments")).json();
  see(await (await fetch("/view")).json());
  // Longest first, each block narrower than the last as its note is shorter
  for (const [l, k, name] of [...lengths].reverse()) {
    const b = document.createElement("button");
    b.innerHTML = `${glyph.note(l)}<small>${k}</small>`; b.title = `${name} (${k})`; b.dataset.length = l;
    b.style.width = `${34 + 68 * Math.sqrt(l / 384) ** 1.5}px`;
    b.onclick = () => { b.blur(); then(() => setLength(l)); };
    $("lengths").append(b);
  }
  $("dot").innerHTML = glyph.dot; $("tie").innerHTML = glyph.tie;
  $("time").append(...["2/4", "3/4", "4/4", "5/4", "7/4", "3/8", "6/8", "7/8", "9/8", "12/8"].map(t => new Option(t)));
  const major = ["C♭", "G♭", "D♭", "A♭", "E♭", "B♭", "F", "C", "G", "D", "A", "E", "B", "F♯", "C♯"];
  const minor = ["A♭", "E♭", "B♭", "F", "C", "G", "D", "A", "E", "B", "F♯", "C♯", "G♯", "D♯", "A♯"];
  $("key").append(...major.map((m, i) => new Option(`${m} major, ${minor[i]} minor (${i === 7 ? "none" : Math.abs(i - 7) + (i < 7 ? "♭" : "♯")})`, i - 7)));
  button("write", () => write(!writing)); button("dot", actions["."]); button("triplet", actions.u); button("tie", tie);
  button("rest", actions[0]); button("flat", actions["-"]); button("natural", actions["="]); button("sharp", actions["+"]);
  button("respell", actions.j); button("play", () => toggle(false)); button("loop", loop); button("click", metronome);
  button("undo", async () => { see(await post("/undo")); last = null; tidyCursor(); overlay(); });
  button("redo", async () => { see(await post("/redo")); last = null; tidyCursor(); overlay(); });
  button("help", actions["?"]);
  button("dark", dark);
  $("dark").setAttribute("aria-pressed", String(document.documentElement.classList.contains("dark")));
  button("code", () => code($("code-panel").hidden));
  button("code-close", () => code(false));
  $("save-song").onclick = () => file("export");
  $("save-song").hidden = !view.window;
  $("file-menu").hidden = !view.window;
  $("file").onclick = () => {
    $("file-items").hidden = !$("file-items").hidden;
    $("file").setAttribute("aria-expanded", String(!$("file-items").hidden));
    $("file").blur();
  };
  for (const b of $("file-items").querySelectorAll("button")) b.onclick = () => file(b.dataset.do);
  document.addEventListener("pointerdown", e => { if (!$("file-menu").contains(e.target)) $("file-items").hidden = true; });
  button("add", () => edit({ op: "add_stave", name: `Stave ${view.score.staves.length + 1}`, instrument: "keys_kalimba", clef: "treble" }));
  const set = (id, f) => $(id).onchange = () => { const v = $(id).value; $(id).blur(); then(async () => { await edit(f(v)); show(); }); };
  set("title", v => ({ op: "set", title: v }));
  set("bpm", v => ({ op: "set", bpm: +v }));
  set("time", v => ({ op: "set", time: v.split("/").map(Number) }));
  set("key", v => ({ op: "set", key: +v }));
  set("bars", v => ({ op: "bars", bars: Math.round(+v) }));

  show();
  say("drawing…");
  await engraver;
  toolkit = new verovio.toolkit();
  say("");
  draw();
  new ResizeObserver(() => draw()).observe($("paper"));
  const tick = () => { if (play.playing) head(); requestAnimationFrame(tick); };
  tick();
  setInterval(() => state().catch(() => say("LambdaStaff isn't answering: is it still running?")), 100);
}
then(start);
