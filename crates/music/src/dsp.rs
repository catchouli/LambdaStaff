//! The sound-making graph: nodes in an order where each only reads nodes before it, each
//! filling a block of samples (one or two channels) at a time

// Sample loops read clearest indexed: several buffers move together
#![allow(clippy::needless_range_loop)]

use std::f32::consts::{PI, TAU};

/// Samples per block: the sequencer and the game's inputs change things at block edges
/// (notes start mid-block, to the sample)
pub const BLOCK: usize = 64;
pub type Buf = [f32; BLOCK];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wave {
    Sine,
    Saw,
    Square,
    Tri,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilterMode {
    Low,
    High,
    Band,
    Notch,
}

/// What a node does (without its state). The comment says what its inputs are, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Spec {
    Const(f32),
    /// Set by the sequencer: a voice's frequency or gate
    Control(usize),
    /// A value from outside (the game), smoothed
    Input(usize),
    /// a, b
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    /// Any number of inputs
    Sum,
    /// frequency, width (squares) [, gate: back to the start of its cycle at each note]
    Osc {
        wave: Wave,
        reset: bool,
        phase: f32,
    },
    /// frequency [, gate]: from 0 to 1 and back, as a sine
    Lfo {
        reset: bool,
    },
    Noise {
        seed: u32,
    },
    /// signal, cutoff (Hz), resonance (0 to 1)
    Filter(FilterMode),
    /// gate: rises to the gate's height while it's up, falls once it's down
    Adsr {
        attack: f32,
        decay: f32,
        sustain: f32,
        release: f32,
    },
    /// gate: rises and falls at each note, however long it's held
    Perc {
        attack: f32,
        decay: f32,
    },
    /// signal, position (-1 left to 1 right)
    Pan,
    /// signal, amount
    Drive,
    /// signal, time (s), feedback, wet level; ping-pong: the echoes going side to side
    Delay {
        ping: bool,
    },
    /// signal, wet level
    Reverb {
        size: f32,
        damping: f32,
    },
    /// signal, wet level
    Chorus {
        rate: f32,
        depth: f32,
    },
    /// signal: holds each sample (a sample-and-hold of `rate` Hz), for crunch
    Crush {
        rate: f32,
        bits: f32,
    },
    /// frequency, phase modulation (radians) [, gate]: a sine whose phase another signal
    /// pushes about, for FM bells, electric pianos and glassy plucks
    PmSine {
        reset: bool,
    },
    /// signal, time (s): follows the signal, taking about `time` to get most of the way
    /// (glide between notes, or smoothing anything)
    Slew,
    /// signal, cutoff, resonance: four poles, as Moog's ladder (saturating, so warm)
    Ladder,
    /// gate: the gate, kept up (at the height it was) for `secs` after it drops, so an
    /// instrument fed it releases that much later; a note starting meanwhile drops it for a
    /// sample first, so the instrument's envelopes still see the note start
    Linger {
        secs: f32,
    },
    /// signal: how loud it is, rising and falling at its own speeds
    Follow {
        attack: f32,
        release: f32,
    },
    /// signal: an equaliser band: a peak or dip at `freq`, or a shelf above or below it
    Biquad {
        kind: EqKind,
        freq: f32,
        db: f32,
        q: f32,
    },
    /// signal: loud parts turned down, above `threshold` (dB) by `ratio`
    Compress {
        threshold: f32,
        ratio: f32,
        attack: f32,
        release: f32,
    },
    /// Where the song is, in cycles (bars), sample by sample
    Clock,
    /// signal: held from one `every`-cycle boundary to the next, so a change waits for the bar
    Quantize {
        every: f32,
    },
    /// signal: the right side a few milliseconds behind the left, so a mono sound fills the
    /// stereo field (the Haas effect)
    Spread {
        time: f32,
    },
    /// signal: kept under `ceiling` (0 to 1), looking a little ahead so peaks don't get through
    Limiter {
        ceiling: f32,
    },
}

impl Spec {
    /// About how many bytes a node of this takes, at a sample rate: its buffers, and its
    /// delay lines (as `Graph::new` makes them), so a song's can be kept to a budget
    pub fn memory(&self, sr: f32) -> usize {
        let samples = |seconds: f32| (seconds * sr.max(0.0)) as usize * 4;
        // Its output, a node, what it reads, and what the song made it from
        let base = 2 * BLOCK * 4 + 256;
        base + match self {
            Spec::Delay { .. } => 2 * samples(4.0),
            Spec::Chorus { .. } => 2 * samples(0.1),
            Spec::Spread { .. } => samples(0.05),
            // Its longest lines (size 1), and its diffusers
            Spec::Reverb { .. } => samples(1.5 * 11024.0 / 44100.0) + samples(905.0 / 44100.0),
            Spec::Limiter { .. } => 3 * samples(0.0015),
            _ => 0,
        }
    }

    /// Whether this node's output is stereo, given whether its inputs are
    fn stereo(&self, inputs: &[bool]) -> bool {
        match self {
            Spec::Add | Spec::Sub | Spec::Mul | Spec::Div | Spec::Min | Spec::Max | Spec::Sum => {
                inputs.iter().any(|s| *s)
            }
            Spec::Filter(_)
            | Spec::Drive
            | Spec::Crush { .. }
            | Spec::Limiter { .. }
            | Spec::Slew
            | Spec::Ladder
            | Spec::Biquad { .. }
            | Spec::Compress { .. }
            | Spec::Quantize { .. } => inputs[0],
            Spec::Pan | Spec::Delay { .. } | Spec::Reverb { .. } | Spec::Chorus { .. } | Spec::Spread { .. } => true,
            _ => false,
        }
    }
}

enum State {
    None,
    Input(f32),
    /// `next`: where an oscillator starts its next note
    Osc {
        phase: f32,
        last_gate: f32,
        next: f32,
    },
    Noise(u32),
    Filter([[f32; 2]; 2]),
    Env(Env),
    Delay(DelayLine, DelayLine, [f32; 2]),
    Reverb(Box<Reverb>),
    Chorus(DelayLine, DelayLine, f32),
    Crush([f32; 2], f32),
    Slew([f32; 2]),
    Ladder([[f32; 4]; 2]),
    Follow(f32),
    /// Samples left to keep the gate up, the height it's kept at, and the input before
    Linger {
        left: f32,
        held: f32,
        last_in: f32,
    },
    Biquad([f32; 5], [[f32; 4]; 2]),
    Limiter(Box<Limiter>),
    Spread(DelayLine),
    Quantize([f32; 2], i64),
}

#[derive(Default)]
struct Env {
    stage: u8,
    level: f32,
    peak: f32,
    last_gate: f32,
}

struct Node {
    spec: Spec,
    state: State,
    inputs: Vec<usize>,
}

impl Node {
    /// Back to silence, as it was made (see `Graph::reset`)
    fn silence(&mut self) {
        match &mut self.state {
            State::None | State::Noise(_) => {}
            State::Input(v) => *v = f32::NAN,
            State::Osc { phase, last_gate, next } => {
                for x in [phase, next] {
                    if !x.is_finite() {
                        *x = 0.0;
                    }
                }
                *last_gate = 0.0;
            }
            State::Filter(ic) => *ic = [[0.0; 2]; 2],
            State::Env(e) => *e = Env::default(),
            State::Delay(l, r, lp) => {
                l.clear();
                r.clear();
                *lp = [0.0; 2];
            }
            State::Reverb(rv) => rv.clear(),
            State::Chorus(l, r, phase) => {
                l.clear();
                r.clear();
                *phase = 0.0;
            }
            State::Crush(held, t) => {
                *held = [0.0; 2];
                *t = 1.0;
            }
            State::Slew(y) => *y = [f32::NAN; 2],
            State::Ladder(z) => *z = [[0.0; 4]; 2],
            State::Follow(level) => *level = 0.0,
            State::Linger { left, held, last_in } => (*left, *held, *last_in) = (0.0, 0.0, 0.0),
            State::Biquad(_, z) => *z = [[0.0; 4]; 2],
            State::Limiter(lim) => lim.clear(),
            State::Spread(line) => line.clear(),
            State::Quantize(held, last) => {
                *held = [0.0; 2];
                *last = i64::MIN;
            }
        }
    }
}

pub struct Graph {
    nodes: Vec<Node>,
    stereo: Vec<bool>,
    bufs: Vec<[Buf; 2]>,
    /// How many things have put each node to sleep (a voice that's over, a layer that's off):
    /// asleep while any has, skipped, its output left silent
    asleep: Vec<u32>,
    sr: f32,
}

/// One-pole smoothing for the game's inputs: about 20 ms
const INPUT_SMOOTH: f32 = 0.02;

impl Graph {
    /// A graph from nodes, each with the indices of its inputs (all before it)
    pub fn new(specs: Vec<(Spec, Vec<usize>)>, sr: f32) -> Graph {
        let mut stereo = Vec::with_capacity(specs.len());
        let mut nodes = Vec::with_capacity(specs.len());
        for (spec, inputs) in specs {
            let ins: Vec<bool> = inputs.iter().map(|i| stereo[*i]).collect();
            stereo.push(spec.stereo(&ins));
            let state = match &spec {
                Spec::Input(_) => State::Input(f32::NAN),
                Spec::Osc { phase, .. } => State::Osc { phase: *phase, last_gate: 0.0, next: *phase },
                Spec::Lfo { .. } => State::Osc { phase: 0.0, last_gate: 0.0, next: 0.0 },
                Spec::Noise { seed } => State::Noise(seed | 1),
                Spec::Filter(_) => State::Filter([[0.0; 2]; 2]),
                Spec::Adsr { .. } | Spec::Perc { .. } => State::Env(Env::default()),
                Spec::Delay { .. } => State::Delay(DelayLine::new(sr * 4.0), DelayLine::new(sr * 4.0), [0.0; 2]),
                Spec::Reverb { size, damping } => State::Reverb(Box::new(Reverb::new(sr, *size, *damping))),
                Spec::Chorus { .. } => State::Chorus(DelayLine::new(sr * 0.1), DelayLine::new(sr * 0.1), 0.0),
                Spec::Crush { .. } => State::Crush([0.0; 2], 1.0),
                Spec::PmSine { .. } => State::Osc { phase: 0.0, last_gate: 0.0, next: 0.0 },
                Spec::Slew => State::Slew([f32::NAN; 2]),
                Spec::Quantize { .. } => State::Quantize([0.0; 2], i64::MIN),
                Spec::Ladder => State::Ladder([[0.0; 4]; 2]),
                Spec::Follow { .. } | Spec::Compress { .. } => State::Follow(0.0),
                Spec::Linger { .. } => State::Linger { left: 0.0, held: 0.0, last_in: 0.0 },
                Spec::Biquad { kind, freq, db, q } => {
                    State::Biquad(eq_coeffs(*kind, *freq, *db, *q, sr), [[0.0; 4]; 2])
                }
                Spec::Limiter { .. } => State::Limiter(Box::new(Limiter::new(sr))),
                Spec::Spread { .. } => State::Spread(DelayLine::new(sr * 0.05)),
                _ => State::None,
            };
            nodes.push(Node { spec, state, inputs });
        }
        let bufs = vec![[[0.0; BLOCK]; 2]; nodes.len()];
        let asleep = vec![0; nodes.len()];
        Graph { nodes, stereo, bufs, asleep, sr }
    }

    /// For each of `outs`, the nodes only it needs: those it reads, directly or not, that
    /// nothing else reads (an out inside another's is that one's too). All at once, in one
    /// pass down the graph: each node's nearest out that every way to it from the graph's end
    /// goes through.
    pub fn owned_by(&self, outs: &[usize]) -> Vec<Vec<usize>> {
        let n = self.nodes.len();
        let mut readers: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, node) in self.nodes.iter().enumerate() {
            for &k in &node.inputs {
                readers[k].push(i);
            }
        }
        let mut is_out = vec![false; n];
        for &o in outs {
            is_out[o] = true;
        }
        // The nearest out (not the node itself) every way down to a node goes through
        let mut owner: Vec<Option<usize>> = vec![None; n];
        // An out and the outs it's inside, nearest first
        fn chain(owner: &[Option<usize>], mut at: Option<usize>) -> impl Iterator<Item = usize> + '_ {
            std::iter::from_fn(move || {
                let o = at?;
                at = owner[o];
                Some(o)
            })
        }
        // Readers come after what they read, so they're done first
        for i in (0..n).rev() {
            let Some((first, rest)) = readers[i].split_first() else { continue };
            let through = |r: usize| if is_out[r] { Some(r) } else { owner[r] };
            let nearest = chain(&owner, through(*first))
                .find(|o| rest.iter().all(|&r| chain(&owner, through(r)).any(|c| c == *o)));
            owner[i] = nearest;
        }
        let mut owned: Vec<Vec<usize>> = vec![Vec::new(); n];
        for i in 0..n {
            let mine = if is_out[i] { Some(i) } else { owner[i] };
            for o in chain(&owner, mine) {
                owned[o].push(i);
            }
        }
        outs.iter().map(|&o| owned[o].clone()).collect()
    }

    /// `owned_by` for one out, as it was worked out before: settling, a pass over the graph
    /// at a time (for checking the quick one)
    #[cfg(test)]
    pub(crate) fn owned_by_slowly(&self, out: usize) -> Vec<usize> {
        let mut readers: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            for &k in &n.inputs {
                readers[k].push(i);
            }
        }
        let mut owned = vec![false; self.nodes.len()];
        let mut stack = vec![out];
        while let Some(i) = stack.pop() {
            if !owned[i] {
                owned[i] = true;
                stack.extend(self.nodes[i].inputs.iter().copied());
            }
        }
        loop {
            let mut changed = false;
            for i in 0..self.nodes.len() {
                if owned[i] && i != out && readers[i].iter().any(|r| !owned[*r]) {
                    owned[i] = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        (0..self.nodes.len()).filter(|i| owned[*i]).collect()
    }

    /// Every node back to silence, as it was made (its oscillators where they were): after
    /// something's gone infinite or NaN, so it doesn't stay in a filter or an echo. Allocates
    /// nothing, so it's safe on the audio thread.
    pub fn reset(&mut self) {
        for node in &mut self.nodes {
            node.silence();
        }
        self.bufs.fill([[0.0; BLOCK]; 2]);
    }

    /// Some nodes back to silence, as `reset` does them all
    pub fn reset_nodes(&mut self, nodes: &[usize]) {
        for &i in nodes {
            self.nodes[i].silence();
            self.bufs[i] = [[0.0; BLOCK]; 2];
        }
    }

    /// Wakes nodes, or puts them to sleep (silent, their state kept as it was). Something that's
    /// put them to sleep has to be what wakes them: they're asleep till everything that has does
    pub fn set_awake(&mut self, nodes: &[usize], awake: bool) {
        for &i in nodes {
            if awake {
                self.asleep[i] = self.asleep[i].saturating_sub(1);
            } else {
                self.asleep[i] += 1;
                self.bufs[i] = [[0.0; BLOCK]; 2];
            }
        }
    }

    /// The parts of a song with a fader on them that can go all the way down (a layer's): for
    /// each, the fader (a smoothed gain something's multiplied by) and the nodes that only make
    /// what it's on, which needn't be worked out while it's down. Only parts with a voice in them
    /// (`voices`, each with what it owns), and not inside one. Left out, so they go on: slow
    /// sweeps that aren't a note's own (an lfo keeps its place in the song), and what they read.
    pub fn faders(&self, voices: &[(usize, Vec<usize>)]) -> Vec<(usize, Vec<usize>)> {
        let n = self.nodes.len();
        let mut readers = vec![0; n];
        for node in &self.nodes {
            for &k in &node.inputs {
                readers[k] += 1;
            }
        }
        let mut in_voice = vec![false; n];
        for &i in voices.iter().flat_map(|(_, nodes)| nodes) {
            in_voice[i] = true;
        }
        let (parts, gains): (Vec<usize>, Vec<usize>) = (0..n)
            .filter(|&i| !in_voice[i] && self.nodes[i].spec == Spec::Mul)
            .filter_map(|i| match self.nodes[i].inputs[..] {
                [part, gain] if self.nodes[gain].spec == Spec::Slew && readers[part] == 1 => Some((part, gain)),
                _ => None,
            })
            .unzip();
        let mut going_on = vec![false; n];
        for i in (0..n).rev() {
            if going_on[i] || (!in_voice[i] && matches!(self.nodes[i].spec, Spec::Lfo { reset: false })) {
                going_on[i] = true;
                for &k in &self.nodes[i].inputs {
                    going_on[k] = true;
                }
            }
        }
        let owned = self.owned_by(&parts);
        let mut found = Vec::new();
        for (gain, mut nodes) in gains.into_iter().zip(owned) {
            if voices.iter().any(|(out, _)| nodes.binary_search(out).is_ok()) {
                nodes.retain(|&i| !going_on[i]);
                found.push((gain, nodes));
            }
        }
        found
    }

    /// The loudest sample of a node's last block
    pub fn peak(&self, node: usize) -> f32 {
        let (l, r) = self.output(node);
        l.iter().chain(r.iter()).fold(0.0, |a, b| a.max(b.abs()))
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// A node's last block, as left and right (the same for a mono node)
    pub fn output(&self, node: usize) -> (&Buf, &Buf) {
        let b = &self.bufs[node];
        if self.stereo[node] { (&b[0], &b[1]) } else { (&b[0], &b[0]) }
    }

    /// Runs every node for a block: `controls` are the sequencer's, `inputs` the game's, and
    /// `clock` where the song is (in cycles) at each sample
    pub fn process(&mut self, controls: &[Buf], inputs: &[f32], clock: &Buf) {
        let sr = self.sr;
        for i in 0..self.nodes.len() {
            if self.asleep[i] > 0 {
                continue;
            }
            let (before, rest) = self.bufs.split_at_mut(i);
            let out = &mut rest[0];
            let node = &mut self.nodes[i];
            let stereo = &self.stereo;
            let get = |k: usize, ch: usize| -> &Buf {
                let n = node.inputs[k];
                &before[n][if stereo[n] { ch } else { 0 }]
            };
            let channels = if stereo[i] { 2 } else { 1 };
            match (&node.spec, &mut node.state) {
                (Spec::Const(c), _) => out[0] = [*c; BLOCK],
                (Spec::Clock, _) => out[0] = *clock,
                (Spec::Quantize { every }, State::Quantize(held, last)) => {
                    let every = every.max(1e-3);
                    for s in 0..BLOCK {
                        let index = (clock[s] / every).floor() as i64;
                        if index != *last {
                            *last = index;
                            for ch in 0..channels {
                                held[ch] = get(0, ch)[s];
                            }
                        }
                        for ch in 0..channels {
                            out[ch][s] = held[ch];
                        }
                    }
                }
                (Spec::Control(slot), _) => out[0] = controls[*slot],
                (Spec::Input(slot), State::Input(v)) => {
                    let target = inputs.get(*slot).copied().unwrap_or(0.0);
                    if v.is_nan() {
                        *v = target;
                    }
                    let k = 1.0 - (-1.0 / (INPUT_SMOOTH * sr)).exp();
                    for s in out[0].iter_mut() {
                        *v += (target - *v) * k;
                        *s = *v;
                    }
                }
                (Spec::Add | Spec::Sub | Spec::Mul | Spec::Div | Spec::Min | Spec::Max, _) => {
                    let spec = node.spec.clone();
                    for ch in 0..channels {
                        let (a, b) = (get(0, ch), get(1, ch));
                        let o = &mut out[ch];
                        match spec {
                            Spec::Add => (0..BLOCK).for_each(|s| o[s] = a[s] + b[s]),
                            Spec::Sub => (0..BLOCK).for_each(|s| o[s] = a[s] - b[s]),
                            Spec::Mul => (0..BLOCK).for_each(|s| o[s] = a[s] * b[s]),
                            Spec::Min => (0..BLOCK).for_each(|s| o[s] = a[s].min(b[s])),
                            Spec::Max => (0..BLOCK).for_each(|s| o[s] = a[s].max(b[s])),
                            _ => (0..BLOCK).for_each(|s| o[s] = if b[s].abs() < 1e-12 { 0.0 } else { a[s] / b[s] }),
                        }
                    }
                }
                (Spec::Sum, _) => {
                    for ch in 0..channels {
                        let mut acc = [0.0; BLOCK];
                        for k in 0..node.inputs.len() {
                            let x = get(k, ch);
                            (0..BLOCK).for_each(|s| acc[s] += x[s]);
                        }
                        out[ch] = acc;
                    }
                }
                (Spec::Osc { wave, reset, .. }, State::Osc { phase, last_gate, next }) => {
                    let (freq, width) = (get(0, 0), get(1, 0));
                    let gate = reset.then(|| get(2, 0));
                    for s in 0..BLOCK {
                        if let Some(g) = gate {
                            if g[s] > 0.0 && *last_gate <= 0.0 {
                                *phase = *next;
                                // Somewhere else next time, so stacked saws aren't the same every
                                // note (a sine stays put, so a kick is)
                                if *wave != Wave::Sine {
                                    *next = (*next + 0.618_034).fract();
                                }
                            }
                            *last_gate = g[s];
                        }
                        let dt = (freq[s] / sr).clamp(0.0, 0.5);
                        let p = *phase;
                        out[0][s] = match wave {
                            Wave::Sine => (TAU * p).sin(),
                            Wave::Saw => 2.0 * p - 1.0 - blep(p, dt),
                            Wave::Square => {
                                let w = width[s].clamp(0.01, 0.99);
                                let naive = if p < w { 1.0 } else { -1.0 };
                                // Less its average, so narrow pulses sit around zero too
                                naive + blep(p, dt) - blep((p - w).rem_euclid(1.0), dt) - (2.0 * w - 1.0)
                            }
                            Wave::Tri => 4.0 * (p - 0.5).abs() - 1.0,
                        };
                        *phase = (p + dt).fract();
                    }
                }
                (Spec::Lfo { reset }, State::Osc { phase, last_gate, .. }) => {
                    let rate = get(0, 0);
                    let gate = reset.then(|| get(1, 0));
                    for s in 0..BLOCK {
                        if let Some(g) = gate {
                            if g[s] > 0.0 && *last_gate <= 0.0 {
                                *phase = 0.0;
                            }
                            *last_gate = g[s];
                        }
                        // Starts at 0, at the bottom of its swing
                        out[0][s] = 0.5 - 0.5 * (TAU * *phase).cos();
                        *phase = (*phase + rate[s] / sr).fract();
                    }
                }
                (Spec::Noise { .. }, State::Noise(x)) => {
                    for s in out[0].iter_mut() {
                        *x ^= *x << 13;
                        *x ^= *x >> 17;
                        *x ^= *x << 5;
                        *s = (*x as f32 / u32::MAX as f32) * 2.0 - 1.0;
                    }
                }
                (Spec::Filter(mode), State::Filter(ic)) => {
                    let (cutoff, res) = (get(1, 0), get(2, 0));
                    // Worked out only when they've changed: most filters' settings don't, for
                    // long, and a tangent's the most expensive thing here
                    let mut coefficients = [[0.0f32; 4]; BLOCK];
                    let (mut last_cutoff, mut last_res, mut now) = (f32::NAN, f32::NAN, [0.0f32; 4]);
                    for s in 0..BLOCK {
                        if cutoff[s] != last_cutoff || res[s] != last_res {
                            (last_cutoff, last_res) = (cutoff[s], res[s]);
                            let g = (PI * cutoff[s].clamp(20.0, sr * 0.45) / sr).tan();
                            let k = 2.0 - 1.96 * res[s].clamp(0.0, 1.0);
                            let a1 = 1.0 / (1.0 + g * (g + k));
                            now = [k, a1, g * a1, g * g * a1];
                        }
                        coefficients[s] = now;
                    }
                    for (ch, ic) in ic.iter_mut().enumerate().take(channels) {
                        let x = get(0, ch);
                        for s in 0..BLOCK {
                            let [k, a1, a2, a3] = coefficients[s];
                            let v3 = x[s] - ic[1];
                            let v1 = a1 * ic[0] + a2 * v3;
                            let v2 = ic[1] + a2 * ic[0] + a3 * v3;
                            ic[0] = 2.0 * v1 - ic[0];
                            ic[1] = 2.0 * v2 - ic[1];
                            out[ch][s] = match mode {
                                FilterMode::Low => v2,
                                FilterMode::Band => v1,
                                FilterMode::High => x[s] - k * v1 - v2,
                                FilterMode::Notch => x[s] - k * v1,
                            };
                        }
                    }
                }
                (Spec::Adsr { attack, decay, sustain, release }, State::Env(e)) => {
                    let gate = get(0, 0);
                    let (up, dk, rk) = (step(*attack, sr), fall(*decay, sr), fall(*release, sr));
                    for s in 0..BLOCK {
                        let g = gate[s];
                        if g > 0.0 && e.last_gate <= 0.0 {
                            e.stage = 1;
                            e.peak = g;
                        } else if g <= 0.0 && e.last_gate > 0.0 {
                            e.stage = 3;
                        }
                        e.last_gate = g;
                        match e.stage {
                            1 => {
                                e.level += e.peak * up;
                                if e.level >= e.peak {
                                    e.level = e.peak;
                                    e.stage = 2;
                                }
                            }
                            2 => {
                                let target = sustain * e.peak;
                                e.level = target + (e.level - target) * dk;
                            }
                            3 => e.level *= rk,
                            _ => e.level = 0.0,
                        }
                        out[0][s] = e.level;
                    }
                }
                (Spec::Perc { attack, decay }, State::Env(e)) => {
                    let gate = get(0, 0);
                    let (up, dk) = (step(*attack, sr), fall(*decay, sr));
                    for s in 0..BLOCK {
                        let g = gate[s];
                        if g > 0.0 && e.last_gate <= 0.0 {
                            e.stage = 1;
                            e.peak = g;
                        }
                        e.last_gate = g;
                        if e.stage == 1 {
                            e.level += e.peak * up;
                            if e.level >= e.peak {
                                e.level = e.peak;
                                e.stage = 2;
                            }
                        } else {
                            e.level *= dk;
                        }
                        out[0][s] = e.level;
                    }
                }
                (Spec::Pan, _) => {
                    let pos = get(1, 0);
                    let (l, r) = (get(0, 0), get(0, 1));
                    for s in 0..BLOCK {
                        let angle = (pos[s].clamp(-1.0, 1.0) + 1.0) * PI / 4.0;
                        out[0][s] = l[s] * angle.cos() * std::f32::consts::SQRT_2;
                        out[1][s] = r[s] * angle.sin() * std::f32::consts::SQRT_2;
                    }
                }
                (Spec::Drive, _) => {
                    let amount = get(1, 0);
                    for ch in 0..channels {
                        let x = get(0, ch);
                        (0..BLOCK).for_each(|s| out[ch][s] = (x[s] * amount[s]).tanh());
                    }
                }
                (Spec::Delay { ping }, State::Delay(dl, dr, lp)) => {
                    let (time, fb, wet) = (get(1, 0), get(2, 0), get(3, 0));
                    let (xl, xr) = (get(0, 0), get(0, 1));
                    for s in 0..BLOCK {
                        let d = (time[s] * sr).clamp(1.0, dl.len() as f32 - 2.0);
                        let (yl, yr) = (dl.read(d), dr.read(d));
                        // A little darker each time round, as tape is
                        lp[0] += 0.35 * (yl - lp[0]);
                        lp[1] += 0.35 * (yr - lp[1]);
                        let f = fb[s].clamp(0.0, 0.98);
                        if *ping {
                            // Both sides in on the left; each echo crosses to the other side
                            dl.write(0.5 * (xl[s] + xr[s]) + lp[1] * f);
                            dr.write(lp[0] * f);
                        } else {
                            dl.write(xl[s] + lp[0] * f);
                            dr.write(xr[s] + lp[1] * f);
                        }
                        out[0][s] = xl[s] + yl * wet[s];
                        out[1][s] = xr[s] + yr * wet[s];
                    }
                }
                (Spec::Reverb { .. }, State::Reverb(rv)) => {
                    let wet = get(1, 0);
                    let (xl, xr) = (get(0, 0), get(0, 1));
                    for s in 0..BLOCK {
                        let (yl, yr) = rv.tick(0.5 * (xl[s] + xr[s]));
                        out[0][s] = xl[s] + yl * wet[s];
                        out[1][s] = xr[s] + yr * wet[s];
                    }
                }
                (Spec::Chorus { rate, depth }, State::Chorus(dl, dr, phase)) => {
                    let wet = get(1, 0);
                    let (xl, xr) = (get(0, 0), get(0, 1));
                    for s in 0..BLOCK {
                        let base = 0.012 * sr;
                        let swing = depth.clamp(0.0, 1.0) * 0.006 * sr;
                        let a = (TAU * *phase).sin();
                        let b = (TAU * *phase).cos();
                        dl.write(xl[s]);
                        dr.write(xr[s]);
                        out[0][s] = xl[s] + dl.read(base + swing * a) * wet[s];
                        out[1][s] = xr[s] + dr.read(base + swing * b) * wet[s];
                        *phase = (*phase + rate / sr).fract();
                    }
                }
                (Spec::Crush { rate, bits }, State::Crush(held, t)) => {
                    let levels = 2f32.powf(bits.clamp(1.0, 24.0) - 1.0);
                    let stepping = (rate / sr).clamp(0.0, 1.0);
                    for s in 0..BLOCK {
                        *t += stepping;
                        if *t >= 1.0 {
                            *t -= 1.0;
                            for (ch, h) in held.iter_mut().enumerate().take(channels) {
                                *h = (get(0, ch)[s] * levels).round() / levels;
                            }
                        }
                        for ch in 0..channels {
                            out[ch][s] = held[ch];
                        }
                    }
                }
                (Spec::PmSine { reset }, State::Osc { phase, last_gate, .. }) => {
                    let (freq, pm) = (get(0, 0), get(1, 0));
                    let gate = reset.then(|| get(2, 0));
                    for s in 0..BLOCK {
                        if let Some(g) = gate {
                            if g[s] > 0.0 && *last_gate <= 0.0 {
                                *phase = 0.0;
                            }
                            *last_gate = g[s];
                        }
                        out[0][s] = (TAU * *phase + pm[s]).sin();
                        *phase = (*phase + (freq[s] / sr).clamp(0.0, 0.5)).fract();
                    }
                }
                (Spec::Slew, State::Slew(y)) => {
                    let time = get(1, 0);
                    for ch in 0..channels {
                        let x = get(0, ch);
                        for s in 0..BLOCK {
                            if y[ch].is_nan() {
                                y[ch] = x[s];
                            }
                            let k = if time[s] <= 0.0 { 1.0 } else { 1.0 - (-1.0 / (time[s] * sr / 3.0)).exp() };
                            y[ch] += (x[s] - y[ch]) * k;
                            out[ch][s] = y[ch];
                        }
                    }
                }
                (Spec::Ladder, State::Ladder(st)) => {
                    let (cutoff, res) = (get(1, 0), get(2, 0));
                    let mut gains = [0.0f32; BLOCK];
                    let (mut last, mut g) = (f32::NAN, 0.0f32);
                    for s in 0..BLOCK {
                        if cutoff[s] != last {
                            last = cutoff[s];
                            g = 1.0 - (-TAU * cutoff[s].clamp(20.0, sr * 0.45) / sr).exp();
                        }
                        gains[s] = g;
                    }
                    for (ch, z) in st.iter_mut().enumerate().take(channels) {
                        let x = get(0, ch);
                        for s in 0..BLOCK {
                            let g = gains[s];
                            let k = 4.0 * res[s].clamp(0.0, 1.0);
                            let input = (x[s] - k * z[3]).tanh();
                            z[0] += g * (input - z[0]);
                            z[1] += g * (z[0] - z[1]);
                            z[2] += g * (z[1] - z[2]);
                            z[3] += g * (z[2] - z[3]);
                            // Resonance thins the sound out; some of that put back
                            out[ch][s] = z[3] * (1.0 + 0.5 * k);
                        }
                    }
                }
                (Spec::Follow { attack, release }, State::Follow(level)) => {
                    let (up, down) = (glide_coeff(*attack, sr), glide_coeff(*release, sr));
                    let (l, r) = (get(0, 0), get(0, 1));
                    for s in 0..BLOCK {
                        let x = l[s].abs().max(r[s].abs());
                        *level += (x - *level) * if x > *level { up } else { down };
                        out[0][s] = *level;
                    }
                }
                (Spec::Linger { secs }, State::Linger { left, held, last_in }) => {
                    let gate = get(0, 0);
                    let keep = secs.max(0.0) * sr;
                    for s in 0..BLOCK {
                        let g = gate[s];
                        out[0][s] = if g > 0.0 {
                            // A note starting while one lingers: down for this sample first
                            let restart = *last_in <= 0.0 && *left > 0.0;
                            (*left, *held) = (keep, g);
                            if restart { 0.0 } else { g }
                        } else if *left > 0.0 {
                            *left -= 1.0;
                            *held
                        } else {
                            0.0
                        };
                        *last_in = g;
                    }
                }
                (Spec::Biquad { .. }, State::Biquad(coeffs, st)) => {
                    let [b0, b1, b2, a1, a2] = *coeffs;
                    for (ch, z) in st.iter_mut().enumerate().take(channels) {
                        let x = get(0, ch);
                        for s in 0..BLOCK {
                            let y = b0 * x[s] + b1 * z[0] + b2 * z[1] - a1 * z[2] - a2 * z[3];
                            *z = [x[s], z[0], y, z[2]];
                            out[ch][s] = y;
                        }
                    }
                }
                (Spec::Compress { threshold, ratio, attack, release }, State::Follow(level)) => {
                    let (up, down) = (glide_coeff(*attack, sr), glide_coeff(*release, sr));
                    let ratio = ratio.max(1.0);
                    for s in 0..BLOCK {
                        let x = get(0, 0)[s].abs().max(get(0, 1)[s].abs());
                        *level += (x - *level) * if x > *level { up } else { down };
                        let over = 20.0 * level.max(1e-6).log10() - threshold;
                        let gain = if over > 0.0 { 10f32.powf(-over * (1.0 - 1.0 / ratio) / 20.0) } else { 1.0 };
                        for ch in 0..channels {
                            out[ch][s] = get(0, ch)[s] * gain;
                        }
                    }
                }
                (Spec::Spread { time }, State::Spread(line)) => {
                    let d = (time.clamp(0.0, 0.04) * sr).max(1.0);
                    let (l, r) = (get(0, 0), get(0, 1));
                    for s in 0..BLOCK {
                        line.write(r[s]);
                        out[0][s] = l[s];
                        out[1][s] = line.read(d);
                    }
                }
                (Spec::Limiter { ceiling }, State::Limiter(lim)) => {
                    let ceiling = ceiling.clamp(0.01, 1.0);
                    for s in 0..BLOCK {
                        let x = [get(0, 0)[s], get(0, 1)[s]];
                        let y = lim.tick(x, ceiling);
                        out[0][s] = y[0];
                        if channels == 2 {
                            out[1][s] = y[1];
                        }
                    }
                }
                _ => unreachable!("a node's state doesn't match what it is"),
            }
        }
    }
}

/// While it's held, tiny numbers (denormals: a filter or an echo dying away) are flushed to
/// zero, as they're very slow to work with on most CPUs; as it was again when it's dropped. On
/// x86-64, flush-to-zero and denormals-are-zero; on ARM64, flush-to-zero.
pub struct FlushDenormals {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    was: Option<u64>,
}

impl FlushDenormals {
    #[cfg(target_arch = "x86_64")]
    pub fn new() -> FlushDenormals {
        // MXCSR: FTZ is bit 15, DAZ bit 6 (every x86-64 CPU has both)
        let mut csr: u32 = 0;
        // SAFETY: stores MXCSR (the SSE control register, which x86-64 always has) to a u32
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack, preserves_flags)) };
        let flushing = csr | 0x8040;
        if flushing == csr {
            return FlushDenormals { was: None };
        }
        // SAFETY: loads MXCSR from a u32: only the two flush bits differ from what it was
        unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &flushing, options(nostack, preserves_flags)) };
        FlushDenormals { was: Some(csr as u64) }
    }

    #[cfg(target_arch = "aarch64")]
    pub fn new() -> FlushDenormals {
        // FPCR: FZ is bit 24
        let fpcr: u64;
        // SAFETY: reads the floating-point control register, which every ARM64 CPU has
        unsafe { std::arch::asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags)) };
        let flushing = fpcr | (1 << 24);
        if flushing == fpcr {
            return FlushDenormals { was: None };
        }
        // SAFETY: writes it back with only FZ changed
        unsafe { std::arch::asm!("msr fpcr, {}", in(reg) flushing, options(nomem, nostack, preserves_flags)) };
        FlushDenormals { was: Some(fpcr) }
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn new() -> FlushDenormals {
        FlushDenormals {}
    }
}

impl Default for FlushDenormals {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FlushDenormals {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        if let Some(csr) = self.was {
            let csr = csr as u32;
            // SAFETY: MXCSR as it was before
            unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &csr, options(nostack, preserves_flags)) };
        }
        #[cfg(target_arch = "aarch64")]
        if let Some(fpcr) = self.was {
            // SAFETY: FPCR as it was before
            unsafe { std::arch::asm!("msr fpcr, {}", in(reg) fpcr, options(nomem, nostack, preserves_flags)) };
        }
    }
}

/// PolyBLEP: takes the corner off a jump in a waveform, so it doesn't alias
fn blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        0.0
    } else if t < dt {
        let x = t / dt;
        2.0 * x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + 2.0 * x + 1.0
    } else {
        0.0
    }
}

/// How far a linear rise goes each sample to take `secs`
fn step(secs: f32, sr: f32) -> f32 {
    if secs <= 0.0 { 1.0 } else { 1.0 / (secs * sr) }
}

/// What to multiply by each sample to fall to 1% in `secs`
fn fall(secs: f32, sr: f32) -> f32 {
    if secs <= 0.0 { 0.0 } else { (-4.6 / (secs * sr)).exp() }
}

/// One-pole smoothing coefficient to get most of the way (95%) in `secs`
fn glide_coeff(secs: f32, sr: f32) -> f32 {
    if secs <= 0.0 { 1.0 } else { 1.0 - (-3.0 / (secs * sr)).exp() }
}

/// An equaliser band's coefficients (Robert Bristow-Johnson's cookbook), normalised:
/// b0, b1, b2, a1, a2
/// (`db` within `MAX_EQ_DB` of 0, `q` from 0.05 to 50: beyond, they're no use and the
/// numbers go infinite; anything that isn't a number leaves the sound as it is)
pub fn eq_coeffs(kind: EqKind, freq: f32, db: f32, q: f32, sr: f32) -> [f32; 5] {
    const FLAT: [f32; 5] = [1.0, 0.0, 0.0, 0.0, 0.0];
    if !(freq.is_finite() && db.is_finite() && q.is_finite()) {
        return FLAT;
    }
    let a = 10f32.powf(db.clamp(-MAX_EQ_DB, MAX_EQ_DB) / 40.0);
    let w = TAU * freq.clamp(10.0, sr * 0.45) / sr;
    let (sin, cos) = w.sin_cos();
    let alpha = sin / (2.0 * q.clamp(0.05, 50.0));
    let (b0, b1, b2, a0, a1, a2) = match kind {
        EqKind::Peak => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
        EqKind::LowShelf => {
            let k = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) - (a - 1.0) * cos + k),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - k),
                (a + 1.0) + (a - 1.0) * cos + k,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - k,
            )
        }
        EqKind::HighShelf => {
            let k = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) + (a - 1.0) * cos + k),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - k),
                (a + 1.0) - (a - 1.0) * cos + k,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - k,
            )
        }
    };
    let c = [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0];
    if c.iter().all(|x| x.is_finite()) { c } else { FLAT }
}

/// The most an EQ band boosts or cuts, in dB
pub const MAX_EQ_DB: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EqKind {
    Peak,
    LowShelf,
    HighShelf,
}

struct DelayLine {
    buf: Vec<f32>,
    at: usize,
}

impl DelayLine {
    fn new(len: f32) -> DelayLine {
        DelayLine { buf: vec![0.0; (len as usize).max(4)], at: 0 }
    }

    fn len(&self) -> usize {
        self.buf.len()
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }

    fn write(&mut self, x: f32) {
        self.buf[self.at] = x;
        self.at += 1;
        if self.at == self.buf.len() {
            self.at = 0;
        }
    }

    /// The sample written `d` samples ago (between samples, interpolated)
    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, n as f32 - 2.0);
        let i = d.floor();
        let frac = d - i;
        let wrap = |p: usize| if p >= n { p - n } else { p };
        let a = self.buf[wrap(self.at + n - i as usize)];
        let b = self.buf[wrap(self.at + n - i as usize - 1)];
        a + (b - a) * frac
    }
}

/// A feedback delay network: four allpasses smear the input, then eight delay lines feed
/// into each other through a Hadamard mix, darker each time round
struct Reverb {
    diffusers: Vec<(Vec<f32>, usize)>,
    lines: Vec<(Vec<f32>, usize)>,
    gains: [f32; 8],
    lows: [f32; 8],
    damping: f32,
}

impl Reverb {
    fn new(sr: f32, size: f32, damping: f32) -> Reverb {
        let size = size.clamp(0.0, 1.0);
        let scale = sr / 44100.0;
        let diffusers =
            [142.0, 107.0, 379.0, 277.0].iter().map(|l: &f32| (vec![0.0; (l * scale) as usize + 1], 0)).collect();
        let rt60 = 0.4 + 7.0 * size * size;
        let mut gains = [0.0; 8];
        let base = [1557.0, 1617.0, 1491.0, 1422.0, 1277.0, 1356.0, 1188.0, 1116.0];
        let lines = base
            .iter()
            .enumerate()
            .map(|(i, l): (usize, &f32)| {
                let len = (l * scale * (0.5 + size)) as usize + 1;
                gains[i] = 10f32.powf(-3.0 * len as f32 / (rt60 * sr));
                (vec![0.0; len], 0)
            })
            .collect();
        Reverb { diffusers, lines, gains, lows: [0.0; 8], damping: damping.clamp(0.0, 0.99) }
    }

    fn clear(&mut self) {
        for (buf, _) in self.diffusers.iter_mut().chain(&mut self.lines) {
            buf.fill(0.0);
        }
        self.lows = [0.0; 8];
    }

    fn tick(&mut self, x: f32) -> (f32, f32) {
        let mut x = x;
        for (buf, at) in &mut self.diffusers {
            let delayed = buf[*at];
            let v = x + 0.6 * delayed;
            buf[*at] = v;
            *at += 1;
            if *at == buf.len() {
                *at = 0;
            }
            x = delayed - 0.6 * v;
        }
        let mut o = [0.0; 8];
        for (i, (buf, at)) in self.lines.iter().enumerate() {
            let y = buf[*at];
            self.lows[i] += (1.0 - self.damping) * (y - self.lows[i]);
            o[i] = self.lows[i] * self.gains[i];
        }
        let out = (o[0] - o[2] + o[4] - o[6], o[1] - o[3] + o[5] - o[7]);
        // Hadamard: three rounds of sums and differences, then normalised
        let mut h = o;
        let mut span = 1;
        while span < 8 {
            for i in (0..8).step_by(span * 2) {
                for j in i..i + span {
                    let (a, b) = (h[j], h[j + span]);
                    h[j] = a + b;
                    h[j + span] = a - b;
                }
            }
            span *= 2;
        }
        for (i, (buf, at)) in self.lines.iter_mut().enumerate() {
            buf[*at] = h[i] / std::f32::consts::SQRT_2 / 2.0 + x;
            *at += 1;
            if *at == buf.len() {
                *at = 0;
            }
        }
        (out.0 * 0.35, out.1 * 0.35)
    }
}

/// A peak limiter: the signal's delayed by a millisecond and a half, and the gain falls
/// over that time to meet any peak coming, then recovers over about 150 ms
struct Limiter {
    delay: Vec<[f32; 2]>,
    peaks: Vec<f32>,
    /// The loudest of `peaks`
    loudest: f32,
    at: usize,
    gain: f32,
    attack: f32,
    release: f32,
}

impl Limiter {
    fn new(sr: f32) -> Limiter {
        let n = ((0.0015 * sr) as usize).max(1);
        Limiter {
            delay: vec![[0.0; 2]; n],
            peaks: vec![0.0; n],
            loudest: 0.0,
            at: 0,
            gain: 1.0,
            attack: 1.0 - (-2.0 / n as f32).exp(),
            release: 1.0 - (-1.0 / (0.15 * sr)).exp(),
        }
    }

    fn clear(&mut self) {
        self.delay.fill([0.0; 2]);
        self.peaks.fill(0.0);
        self.loudest = 0.0;
        self.gain = 1.0;
    }

    fn tick(&mut self, x: [f32; 2], ceiling: f32) -> [f32; 2] {
        let y = self.delay[self.at];
        self.delay[self.at] = x;
        // The loudest peak still on its way through: looked for again only if it's just left
        let (arriving, leaving) = (x[0].abs().max(x[1].abs()), self.peaks[self.at]);
        self.peaks[self.at] = arriving;
        self.at += 1;
        if self.at == self.delay.len() {
            self.at = 0;
        }
        if arriving >= self.loudest {
            self.loudest = arriving;
        } else if leaving == self.loudest {
            self.loudest = self.peaks.iter().fold(0.0f32, |a, b| a.max(*b));
        }
        let peak = self.loudest;
        let target = if peak > ceiling { ceiling / peak } else { 1.0 };
        let k = if target < self.gain { self.attack } else { self.release };
        self.gain += (target - self.gain) * k;
        // Anything the smoothing let through, caught
        let g = self.gain.min(if y[0].abs().max(y[1].abs()) > ceiling {
            ceiling / y[0].abs().max(y[1].abs())
        } else {
            1.0
        });
        [y[0] * g, y[1] * g]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Denormals flush to zero while it's held, and don't after
    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn denormals_flush_to_zero_while_held() {
        let tiny = || std::hint::black_box(1e-30f32) * std::hint::black_box(1e-10f32);
        assert!(tiny() != 0.0);
        {
            let _flush = FlushDenormals::new();
            assert_eq!(tiny(), 0.0);
            // Held twice, it's still held after the inner one goes
            drop(FlushDenormals::new());
            assert_eq!(tiny(), 0.0);
        }
        assert!(tiny() != 0.0);
    }
}
