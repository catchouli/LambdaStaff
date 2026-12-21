//! A song, playing: the graph, and the sequencer turning patterns' notes into its voices'
//! frequencies and gates, to the sample

use std::collections::HashMap;
use std::rc::Rc;

use crate::dsp::{BLOCK, Buf, Graph, Spec};
use crate::eval::{Sig, SigDesc, TrackSpec};
use crate::harmony::Harmony;
use crate::pattern::{Pattern, Span, order};
use crate::syntax::Pos;

struct Voice {
    freq: usize,
    gate: usize,
    /// Its sound, and the nodes only it uses (asleep once it's silent, until its next note)
    out: usize,
    nodes: Vec<usize>,
    asleep: bool,
    quiet: u32,
    on_at: u64,
    off_at: u64,
    id: u64,
    /// Semitones from as written, if it's a live sound's note (so `release_note` finds it)
    transpose: f64,
}

struct Track {
    pattern: Pattern,
    voices: Vec<Voice>,
    /// Fired by the game (`Song::trigger`), rather than playing its pattern as the song goes:
    /// which live sound it's part of, and the notes it plays
    live: Option<(usize, Vec<LiveNote>)>,
}

/// A note of a live sound: as written, and when, in samples from when it's fired
#[derive(Clone, Copy)]
struct LiveNote {
    note: f64,
    vel: f64,
    from: u64,
    to: u64,
}

/// A control changing at a sample; a note's end is ignored if its voice has moved on
struct Change {
    at: u64,
    slot: usize,
    value: f32,
    note: Option<(usize, usize, u64)>,
}

/// A tap on a top-level signal (`pos` is its `let`): its level since it was last read
#[derive(Clone, Debug)]
pub struct Tap {
    pub name: String,
    pub pos: Pos,
    node: usize,
    pub peak: f32,
    sum_sq: f64,
    count: u64,
    /// Its last `WAVE` samples (left and right averaged), a ring written at `wave_at`
    wave: Vec<f32>,
    wave_at: usize,
}

/// Samples of each tap kept for a scope (about 85 ms)
pub const WAVE: usize = 4096;

impl Tap {
    /// Its last `n` samples (up to `WAVE`), oldest first
    pub fn recent(&self, n: usize) -> Vec<f32> {
        let n = n.min(WAVE);
        (0..n).map(|i| self.wave[(self.wave_at + WAVE - n + i) % WAVE]).collect()
    }

    pub fn rms(&self) -> f32 {
        if self.count == 0 { 0.0 } else { (self.sum_sq / self.count as f64).sqrt() as f32 }
    }
}

/// Below this (about -90 dB) a voice is silent
const SILENT: f32 = 3e-5;
/// Blocks a let-go voice must be silent for before it sleeps (about 40 ms)
const QUIET_BLOCKS: u32 = 30;

/// A part of the song with a fader on it (a layer): while it's all the way down, what only makes
/// the part is asleep. Its notes still come and go meanwhile, so it wakes with the song where it
/// is: a note being held starts as it wakes, as quietly as the fader is then.
struct Fader {
    /// The smoothed gain the part's multiplied by, and the nodes that sleep
    gain: usize,
    nodes: Vec<usize>,
    asleep: bool,
    quiet: u32,
}

pub struct Song {
    graph: Graph,
    faders: Vec<Fader>,
    out: usize,
    tracks: Vec<Track>,
    controls: Vec<Buf>,
    control_now: Vec<f32>,
    pending: Vec<Change>,
    input_names: Vec<String>,
    inputs: Vec<f32>,
    pub bpm: f64,
    /// How many bars the song is, if it says (`let length = 32`): for an editor's timeline
    pub length: Option<f64>,
    sr: f64,
    sample: u64,
    /// All its sounds are fired by the game: with none sounding, it does nothing at all
    only_live: bool,
    /// Blocks its output has been silent
    quiet_blocks: u32,
    live_names: Vec<String>,
    harmony: Harmony,
    block: [Buf; 2],
    block_at: usize,
    taps: Vec<Tap>,
    peak: f32,
    /// Whether silent voices, and layers that are off, sleep (they should sound the same either way)
    pub sleep_voices: bool,
    /// Times the graph's been reset, its sound gone infinite or NaN
    resets: u32,
    /// Just jumped: notes already sounding where it landed start too (held chords carry
    /// across a reload rather than going quiet till the next)
    resuming: bool,
    /// How fast it plays, as a share of its own tempo (1 as written; 2 twice as fast), and where
    /// that was last set: a sample and the bar it was at. Its bars run on from there at this rate
    rate: f64,
    anchor: (u64, f64),
}

/// Flattens signals into the graph's order, each node once (with a stack of its own, not
/// the thread's: a chain of nodes can be long)
fn flatten(sig: &Sig, index: &mut HashMap<*const SigDesc, usize>, specs: &mut Vec<(Spec, Vec<usize>)>) -> usize {
    // Each node twice: first to put its inputs on the stack, then (they're done) itself
    let mut stack: Vec<(&Sig, bool)> = vec![(sig, false)];
    while let Some((s, inputs_done)) = stack.pop() {
        let key = Rc::as_ptr(s);
        if index.contains_key(&key) {
            continue;
        }
        if inputs_done {
            let inputs = s.inputs.iter().map(|i| index[&Rc::as_ptr(i)]).collect();
            specs.push((s.spec.clone(), inputs));
            index.insert(key, specs.len() - 1);
        } else {
            stack.push((s, true));
            stack.extend(s.inputs.iter().rev().map(|i| (i, false)));
        }
    }
    index[&Rc::as_ptr(sig)]
}

/// Starts a note on a track's voice: a free one (free longest), or the one that started longest ago
fn start_note(
    graph: &mut Graph,
    pending: &mut Vec<Change>,
    ti: usize,
    track: &mut Track,
    (on, off): (u64, u64),
    hz: f32,
    vel: f32,
) -> Option<usize> {
    let held = off == HELD;
    let off = off.max(on + 2);
    let free = track.voices.iter().enumerate().filter(|(_, v)| v.off_at <= on).min_by_key(|(_, v)| v.off_at);
    let vi = match free {
        Some((i, _)) => i,
        None => track.voices.iter().enumerate().min_by_key(|(_, v)| v.on_at).map(|(i, _)| i).unwrap_or(0),
    };
    let v = track.voices.get_mut(vi)?;
    if v.asleep {
        graph.set_awake(&v.nodes, true);
        v.asleep = false;
    }
    v.quiet = 0;
    v.id += 1;
    v.on_at = on;
    v.off_at = off;
    // The gate drops for a sample so envelopes see each note start
    pending.push(Change { at: on, slot: v.gate, value: 0.0, note: None });
    pending.push(Change { at: on, slot: v.freq, value: hz, note: None });
    pending.push(Change { at: on + 1, slot: v.gate, value: vel, note: None });
    if !held {
        pending.push(Change { at: off, slot: v.gate, value: 0.0, note: Some((ti, vi, v.id)) });
    }
    Some(vi)
}

/// Blocks of silence (about a second) before live sounds stop being worked out
const IDLE_BLOCKS: u32 = 750;

/// The furthest from 0 an input can be set
pub const MAX_INPUT: f32 = 1e6;

/// A note's end that means it's held until `Song::release`
const HELD: u64 = u64::MAX;

impl Song {
    pub(crate) fn new(
        main: &Sig,
        taps: Vec<(String, Pos, Sig)>,
        tracks: Vec<TrackSpec>,
        controls: usize,
        inputs: Vec<(String, f32)>,
        bpm: f64,
        sample_rate: f32,
    ) -> Song {
        let mut index = HashMap::new();
        let mut specs = Vec::new();
        let out = flatten(main, &mut index, &mut specs);
        // Taps on things main doesn't use aren't in the graph
        let taps = taps
            .into_iter()
            .filter_map(|(name, pos, sig)| {
                let node = *index.get(&Rc::as_ptr(&sig))?;
                Some(Tap { name, pos, node, peak: 0.0, sum_sq: 0.0, count: 0, wave: vec![0.0; WAVE], wave_at: 0 })
            })
            .collect();
        let graph = Graph::new(specs, sample_rate);
        // A live sound's notes are worked out now, so firing one needn't run a pattern
        let mut live_names: Vec<String> = Vec::new();
        let seconds_a_cycle = 240.0 / bpm;
        let live_of = |live: &Option<String>, pattern: &Pattern, names: &mut Vec<String>| {
            let name = live.as_ref()?;
            let id = names.iter().position(|n| n == name).unwrap_or_else(|| {
                names.push(name.clone());
                names.len() - 1
            });
            let samples = |cycles: f64| (cycles * seconds_a_cycle * sample_rate as f64).round() as u64;
            let notes = pattern
                .query(Span::new(0.0, 1.0))
                .into_iter()
                .filter(|e| e.whole.start >= 0.0 && e.whole.start < 1.0)
                .map(|e| LiveNote {
                    note: e.note,
                    vel: e.vel,
                    from: samples(e.whole.start),
                    to: samples(e.whole.start + (e.whole.end - e.whole.start) * e.legato),
                })
                .collect();
            Some((id, notes))
        };
        // What each voice owns, worked out for them all at once (a voice main doesn't use
        // isn't in the graph)
        let outs: Vec<usize> = tracks
            .iter()
            .flat_map(|t| &t.voices)
            .filter_map(|(_, _, sig)| index.get(&Rc::as_ptr(sig)).copied())
            .collect();
        let mut owned = graph.owned_by(&outs).into_iter();
        let tracks: Vec<Track> = tracks
            .into_iter()
            .map(|t| Track {
                live: live_of(&t.live, &t.pattern, &mut live_names),
                pattern: t.pattern,
                voices: t
                    .voices
                    .into_iter()
                    .filter_map(|(freq, gate, sig)| {
                        let out = *index.get(&Rc::as_ptr(&sig))?;
                        let nodes = owned.next().unwrap_or_default();
                        Some(Voice {
                            freq,
                            gate,
                            out,
                            nodes,
                            asleep: false,
                            quiet: 0,
                            on_at: 0,
                            off_at: 0,
                            id: 0,
                            transpose: 0.0,
                        })
                    })
                    .collect(),
            })
            .filter(|t: &Track| !t.voices.is_empty())
            .collect();
        let voices: Vec<_> = tracks.iter().flat_map(|t| &t.voices).map(|v| (v.out, v.nodes.clone())).collect();
        let faders = graph
            .faders(&voices)
            .into_iter()
            .map(|(gain, nodes)| Fader { gain, nodes, asleep: false, quiet: 0 })
            .collect();
        let tracks_empty = tracks.is_empty();
        let live_only = tracks.iter().all(|t| t.live.is_some());
        Song {
            graph,
            faders,
            out,
            tracks,
            controls: vec![[0.0; BLOCK]; controls],
            control_now: vec![0.0; controls],
            pending: Vec::with_capacity(4096),
            only_live: !tracks_empty && live_only,
            quiet_blocks: 0,
            live_names,
            harmony: Default::default(),
            input_names: inputs.iter().map(|(n, _)| n.clone()).collect(),
            inputs: inputs.iter().map(|(_, v)| *v).collect(),
            bpm,
            length: None,
            sr: sample_rate as f64,
            sample: 0,
            rate: 1.0,
            anchor: (0, 0.0),
            block: [[0.0; BLOCK]; 2],
            block_at: BLOCK,
            taps,
            peak: 0.0,
            sleep_voices: true,
            resuming: false,
            resets: 0,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sr as f32
    }

    pub fn nodes(&self) -> usize {
        self.graph.len()
    }

    /// Voices sounding (or not yet silent), of all the voices
    pub fn voices_awake(&self) -> (usize, usize) {
        let all = self.tracks.iter().flat_map(|t| &t.voices);
        (all.clone().filter(|v| !v.asleep).count(), all.count())
    }

    /// Parts with a fader all the way down (layers that are off), so asleep, of all those with one
    pub fn layers_asleep(&self) -> (usize, usize) {
        (self.faders.iter().filter(|f| f.asleep).count(), self.faders.len())
    }

    /// The sounds the game can fire (`live`)
    pub fn live_names(&self) -> &[String] {
        &self.live_names
    }

    /// The song's chords (its `harmony`, if it has one)
    pub fn harmony(&self) -> &Harmony {
        &self.harmony
    }

    pub(crate) fn set_harmony(&mut self, harmony: Harmony) {
        self.harmony = harmony;
    }

    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    /// Fires a live sound (by its place in `live_names`), `transpose` semitones from as it's
    /// written, `delay` samples from now. Allocates nothing, so it's safe on the audio thread.
    pub fn trigger(&mut self, live: usize, transpose: f64, vel: f64, delay: u64) {
        self.fire(live, transpose, vel, delay, false);
    }

    /// Fires a live sound and holds it until `release` (for a sound that goes on: a loop's hum)
    pub fn hold(&mut self, live: usize, transpose: f64, vel: f64) {
        self.fire(live, transpose, vel, 0, true);
    }

    /// Lets go of a live sound that's held
    pub fn release(&mut self, live: usize) {
        self.release_where(live, None);
    }

    /// Lets go of a live sound held at one transpose, leaving any held at others (a key let go
    /// of while others are held)
    pub fn release_note(&mut self, live: usize, transpose: f64) {
        self.release_where(live, Some(transpose));
    }

    fn release_where(&mut self, live: usize, transpose: Option<f64>) {
        let now = self.sample;
        for track in &mut self.tracks {
            if track.live.as_ref().is_none_or(|(id, _)| *id != live) {
                continue;
            }
            let at = |v: &&mut Voice| v.off_at == HELD && transpose.is_none_or(|t| v.transpose == t);
            for v in track.voices.iter_mut().filter(at) {
                // (As `fire`: rather than growing on the audio thread, it's let go of at its
                // next note, if there's no room to let go of it now)
                if self.pending.len() == self.pending.capacity() {
                    return;
                }
                // (Never before its gate's opened, a sample after it starts: let go of in the block it
                // was held in, it opened after it was shut, and sounded for ever)
                let at = now.max(v.on_at + 2);
                v.off_at = at;
                self.pending.push(Change { at, slot: v.gate, value: 0.0, note: None });
            }
        }
    }

    fn fire(&mut self, live: usize, transpose: f64, vel: f64, delay: u64, held: bool) {
        let now = self.sample + delay;
        for (ti, track) in self.tracks.iter_mut().enumerate() {
            let Some((id, count)) = track.live.as_ref().map(|(id, notes)| (*id, notes.len())) else { continue };
            if id != live {
                continue;
            }
            for n in 0..count {
                // (A flood of sounds is dropped, rather than this growing on the audio thread)
                if self.pending.len() + 4 > self.pending.capacity() {
                    return;
                }
                let note = track.live.as_ref().unwrap().1[n];
                let hz = (440.0 * 2f64.powf((note.note + transpose - 69.0) / 12.0)) as f32;
                let vi = start_note(
                    &mut self.graph,
                    &mut self.pending,
                    ti,
                    track,
                    (now + note.from, if held { HELD } else { now + note.to }),
                    hz,
                    (note.vel * vel).max(0.001) as f32,
                );
                if let Some(v) = vi.and_then(|vi| track.voices.get_mut(vi)) {
                    v.transpose = transpose;
                }
            }
        }
    }

    /// Where the song is, in samples (from its start; blocks are counted as they're begun)
    pub fn position(&self) -> u64 {
        self.sample - (BLOCK - self.block_at) as u64
    }

    /// Where the song is, in cycles (bars)
    pub fn cycle(&self) -> f64 {
        self.cycle_of(self.position())
    }

    fn cycles_per_second(&self) -> f64 {
        self.bpm / 240.0
    }

    /// The bar it's at (or will be) at a sample, at the rate it's playing
    fn cycle_of(&self, sample: u64) -> f64 {
        self.anchor.1 + (sample as f64 - self.anchor.0 as f64) * self.cycles_per_second() * self.rate / self.sr
    }

    /// How fast it plays, as a share of its own tempo (see `set_rate`)
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Plays it faster or slower than it's written, from the next block on (a few ms: blocks are
    /// short): `rate` is a share of its own tempo, 2 twice as fast, 0.5 half (kept within 1/64
    /// and 64). Only the tempo changes, not the pitch: its notes start and end in time with the
    /// new rate, and whatever's sounding plays on. For a game whose music follows the player
    /// (the tempo of a rhythm road driven faster or slower). Its bars carry on from where they
    /// are, so a rate set every frame is smooth.
    pub fn set_rate(&mut self, rate: f64) {
        if !rate.is_finite() {
            return;
        }
        let rate = rate.clamp(1.0 / 64.0, 64.0);
        // (From the next block: notes this block's already started were timed at the rate before)
        self.anchor = (self.sample, self.cycle_of(self.sample));
        self.rate = rate;
    }

    /// Jumps to a bar (counting from 0, fractions allowed), keeping the rate it's playing at: as
    /// `seek`, but by bar, so it's right whatever the rate
    pub fn seek_cycle(&mut self, cycle: f64) {
        let at = self.sample_at(cycle);
        self.seek(at);
    }

    /// Jumps to a sample (another song's position after reloading, or anywhere in this one):
    /// notes sounding are let go of, and notes already sounding where it lands start
    pub fn seek(&mut self, sample: u64) {
        // (A sample's bar is as written: where it would be at its own tempo; from there it runs
        // on at the rate it's playing at)
        self.anchor = (sample, sample as f64 * self.cycles_per_second() / self.sr);
        self.sample = sample;
        self.block_at = BLOCK;
        self.pending.clear();
        self.resuming = sample > 0;
        for track in &mut self.tracks {
            for v in &mut track.voices {
                self.control_now[v.gate] = 0.0;
                v.id += 1;
                v.on_at = v.on_at.min(sample);
                v.off_at = v.off_at.min(sample);
                v.quiet = 0;
            }
        }
    }

    /// A bar (counting from 0, fractions allowed) as a sample, at the song's own tempo (for `seek`)
    pub fn sample_at(&self, cycle: f64) -> u64 {
        (cycle.max(0.0) * self.sr / self.cycles_per_second()).round() as u64
    }

    /// The names of the inputs the song reads (`input "speed" 0`)
    pub fn input_names(&self) -> &[String] {
        &self.input_names
    }

    /// Sets an input by name; false if the song doesn't read it. (A NaN is ignored, and
    /// values kept within `MAX_INPUT` of 0.)
    pub fn set_input(&mut self, name: &str, value: f32) -> bool {
        match self.input_names.iter().position(|n| n == name) {
            Some(i) => {
                self.set_input_at(i, value);
                true
            }
            None => false,
        }
    }

    /// Sets an input by its place in `input_names` (for a caller that's looked it up once)
    pub fn set_input_at(&mut self, index: usize, value: f32) {
        if let Some(v) = self.inputs.get_mut(index)
            && !value.is_nan()
        {
            *v = value.clamp(-MAX_INPUT, MAX_INPUT);
        }
    }

    /// Times the sound's gone infinite or NaN, and been started afresh
    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// An input's value, as last set (or its default)
    pub fn input(&self, name: &str) -> Option<f32> {
        self.input_names.iter().position(|n| n == name).map(|i| self.inputs[i])
    }

    pub fn taps(&self) -> &[Tap] {
        &self.taps
    }

    /// The loudest sample so far (before clipping), and back to zero
    pub fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    pub fn reset_taps(&mut self) {
        for t in &mut self.taps {
            t.peak = 0.0;
            t.sum_sq = 0.0;
            t.count = 0;
        }
    }

    /// Fills interleaved stereo frames (left, right, left, ...)
    pub fn fill(&mut self, out: &mut [f32]) {
        let _flush = crate::dsp::FlushDenormals::new();
        for frame in out.as_chunks_mut::<2>().0 {
            if self.block_at == BLOCK {
                self.step();
                self.block_at = 0;
            }
            frame[0] = self.block[0][self.block_at].clamp(-1.0, 1.0);
            frame[1] = self.block[1][self.block_at].clamp(-1.0, 1.0);
            self.block_at += 1;
        }
    }

    fn step(&mut self) {
        let (s0, s1) = (self.sample, self.sample + BLOCK as u64);
        // Live sounds with nothing sounding, their echoes long gone: there's nothing to work out
        if self.only_live
            && self.quiet_blocks >= IDLE_BLOCKS
            && self.pending.is_empty()
            && self.tracks.iter().all(|t| t.voices.iter().all(|v| v.asleep))
        {
            self.block = [[0.0; BLOCK]; 2];
            self.sample = s1;
            return;
        }
        // (Copied out, so the closures don't hold the song)
        let (anchor, per_sample) = (self.anchor, self.cycles_per_second() * self.rate / self.sr);
        let to_cycle = move |s: u64| anchor.1 + (s as f64 - anchor.0 as f64) * per_sample;
        let to_sample = move |t: f64| (anchor.0 as f64 + (t - anchor.1) / per_sample).round().max(0.0) as u64;
        let span = Span::new(to_cycle(s0), to_cycle(s1));
        for (ti, track) in self.tracks.iter_mut().enumerate() {
            if track.live.is_some() {
                continue;
            }
            let resuming = self.resuming;
            let mut events: Vec<_> = track
                .pattern
                .query(span)
                .into_iter()
                .filter(|e| {
                    let held = e.whole.start + (e.whole.end - e.whole.start) * e.legato;
                    (e.whole.start >= span.start || (resuming && held > span.start)) && e.whole.start < span.end
                })
                .collect();
            events.sort_by(|a, b| order(a.whole.start, b.whole.start).then(order(a.note, b.note)));
            events.dedup_by(|a, b| a.whole == b.whole && a.note == b.note);
            for e in events {
                // A note's four changes: with no room for them, it's dropped rather than
                // growing on the audio thread (a thousand notes a block, say)
                if self.pending.len() + 4 > self.pending.capacity() {
                    break;
                }
                let on = to_sample(e.whole.start).max(s0);
                let off = to_sample(e.whole.start + (e.whole.end - e.whole.start) * e.legato);
                let hz = (440.0 * 2f64.powf((e.note - 69.0) / 12.0)) as f32;
                let _ =
                    start_note(&mut self.graph, &mut self.pending, ti, track, (on, off), hz, e.vel.max(0.001) as f32);
            }
        }
        self.resuming = false;
        for (slot, buf) in self.controls.iter_mut().enumerate() {
            *buf = [self.control_now[slot]; BLOCK];
        }
        self.pending.sort_unstable_by_key(|c| c.at);
        let due = self.pending.partition_point(|c| c.at < s1);
        for c in self.pending.drain(..due) {
            if let Some((ti, vi, id)) = c.note
                && self.tracks[ti].voices[vi].id != id
            {
                continue;
            }
            let offset = c.at.saturating_sub(s0) as usize;
            self.control_now[c.slot] = c.value;
            self.controls[c.slot][offset..].fill(c.value);
        }
        let mut clock = [0.0; BLOCK];
        for (s, c) in clock.iter_mut().enumerate() {
            *c = to_cycle(s0 + s as u64) as f32;
        }
        self.graph.process(&self.controls, &self.inputs, &clock);
        // Something gone infinite or NaN (a filter pushed too far, say) would stay in the
        // graph's state, and its echoes, for good: silence, and start the sound afresh
        let (l, r) = self.graph.output(self.out);
        if !l.iter().chain(r).all(|x| x.is_finite()) {
            self.graph.reset();
            self.resets += 1;
        }
        // Voices let go of and silent for a while go to sleep
        for track in &mut self.tracks {
            for v in &mut track.voices {
                if !self.sleep_voices || v.asleep || v.off_at > s1 || self.control_now[v.gate] > 0.0 {
                    continue;
                }
                if self.graph.peak(v.out) < SILENT {
                    v.quiet += 1;
                    if v.quiet >= QUIET_BLOCKS {
                        self.graph.set_awake(&v.nodes, false);
                        v.asleep = true;
                    }
                } else {
                    v.quiet = 0;
                }
            }
        }
        // So do layers once they've faded right down, until they start to come back up (a block
        // late, and by then no louder than this). They start afresh: no echoes of what was
        // playing when they went
        for f in &mut self.faders {
            let down = self.sleep_voices && self.graph.peak(f.gain) < SILENT;
            f.quiet = if down { f.quiet.saturating_add(1) } else { 0 };
            if !down && f.asleep {
                self.graph.set_awake(&f.nodes, true);
                f.asleep = false;
            } else if f.quiet >= QUIET_BLOCKS && !f.asleep {
                self.graph.reset_nodes(&f.nodes);
                self.graph.set_awake(&f.nodes, false);
                f.asleep = true;
            }
        }
        if self.graph.peak(self.out) < SILENT {
            self.quiet_blocks = self.quiet_blocks.saturating_add(1);
        } else {
            self.quiet_blocks = 0;
        }
        let (l, r) = self.graph.output(self.out);
        self.block = [*l, *r];
        for s in 0..BLOCK {
            self.peak = self.peak.max(l[s].abs()).max(r[s].abs());
        }
        for tap in &mut self.taps {
            let (l, r) = self.graph.output(tap.node);
            for s in 0..BLOCK {
                let x = 0.5 * (l[s] + r[s]);
                tap.peak = tap.peak.max(l[s].abs()).max(r[s].abs());
                tap.sum_sq += (x * x) as f64;
                tap.wave[tap.wave_at] = x;
                tap.wave_at = (tap.wave_at + 1) % WAVE;
            }
            tap.count += BLOCK as u64;
        }
        self.sample = s1;
    }
}

#[cfg(test)]
mod tests {
    /// What each voice owns, worked out all at once, is what it was worked out one by one:
    /// for every song, and for voices inside voices
    #[test]
    fn voices_own_what_they_did() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/songs");
        let mut sources: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap()).collect();
        sources.push("let inner f g = poly 2 (\\f2 g2 -> sine (f + f2) * g2 * g) \"c4 e4\"\nlet main = poly 3 inner \"c4 e4 g4\"".into());
        sources
            .push("let drone = saw 55 |> lowpass 400 0\nlet main = poly 4 (\\f g -> drone + sine f * g) \"c4\"".into());
        for src in sources {
            let song = crate::compile(&src, 48000.0).unwrap();
            let voices: Vec<_> = song.tracks.iter().flat_map(|t| &t.voices).collect();
            assert!(!voices.is_empty());
            for v in voices {
                assert_eq!(v.nodes, song.graph.owned_by_slowly(v.out));
            }
        }
    }
}
