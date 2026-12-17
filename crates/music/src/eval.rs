//! Evaluating a song: the language's values, its built-in functions, and turning what `main`
//! makes into a graph of nodes and the patterns that play it
//!
//! Evaluation happens once, when a song's loaded: signals are descriptions of nodes, so `saw
//! 220 |> lowpass 800 0.3` makes two nodes, and `play` evaluates its instrument once for each
//! voice. Nothing here runs while the music plays.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::dsp::{EqKind, FilterMode, Spec, Wave};
use crate::pattern::{ArpMode, MAX_EUCLID_STEPS, MAX_SPEED, Pattern, hash01};
use crate::syntax::{Binding, Error, Expr, ExprKind, Pos, Result};

/// A signal: a node, with what it reads and where in the song it's made
#[derive(Debug)]
pub struct SigDesc {
    pub spec: Spec,
    pub inputs: Vec<Sig>,
    pub pos: Pos,
    /// The longest chain of nodes it reads through (1 for a node reading nothing)
    pub depth: u32,
}

pub type Sig = Rc<SigDesc>;

#[derive(Clone)]
pub enum Value {
    Num(f64),
    Str(Rc<str>),
    /// Its items, and its depth (worked out once)
    List(Rc<Vec<Value>>, u32),
    Closure(Rc<Closure>),
    Builtin(Rc<Partial>),
    Sig(Sig),
    Pat(Pattern),
}

impl Value {
    /// How deeply nested it is: the longest chain of values in it, which dropping it or
    /// working through it follows (so it's kept under `MAX_CHAIN`)
    fn depth(&self) -> u32 {
        match self {
            Value::Num(_) | Value::Str(_) => 0,
            Value::List(_, depth) => *depth,
            Value::Closure(c) => c.depth,
            Value::Builtin(p) => 1 + p.args.iter().map(Value::depth).max().unwrap_or(0),
            Value::Sig(s) => s.depth,
            Value::Pat(p) => p.depth(),
        }
    }

    fn list(items: Vec<Value>) -> Value {
        let depth = 1 + items.iter().map(Value::depth).max().unwrap_or(0);
        Value::List(Rc::new(items), depth)
    }

    fn kind(&self) -> &'static str {
        match self {
            Value::Num(_) => "a number",
            Value::Str(_) => "a string",
            Value::List(..) => "a list",
            Value::Closure(_) | Value::Builtin(_) => "a function",
            Value::Sig(_) => "a signal",
            Value::Pat(_) => "a pattern",
        }
    }
}

pub struct Closure {
    param: String,
    body: Rc<Expr>,
    env: Env,
    depth: u32,
}

#[derive(Clone, Default)]
pub struct Env(Option<Rc<Frame>>);

struct Frame {
    name: String,
    value: Value,
    next: Env,
    /// The deepest of its values, and the frames under it
    depth: u32,
}

impl Env {
    fn with(&self, name: &str, value: Value) -> Env {
        let depth = 1 + value.depth().max(self.depth());
        Env(Some(Rc::new(Frame { name: name.into(), value, next: self.clone(), depth })))
    }

    fn depth(&self) -> u32 {
        self.0.as_ref().map_or(0, |f| f.depth)
    }

    fn get(&self, name: &str) -> Option<&Value> {
        let mut at = &self.0;
        while let Some(frame) = at {
            if frame.name == name {
                return Some(&frame.value);
            }
            at = &frame.next.0;
        }
        None
    }
}

type BuiltinFn = fn(&mut Interp, &[Value], Pos) -> Result<Value>;

pub struct Builtin {
    pub name: &'static str,
    pub arity: usize,
    f: BuiltinFn,
    /// What it's for, for the docs and (one day) the editor
    pub doc: &'static str,
}

pub struct Partial {
    builtin: &'static Builtin,
    args: Vec<Value>,
}

/// What `play` leaves for the sequencer: a pattern, and each voice's frequency and gate
pub struct TrackSpec {
    pub pattern: Pattern,
    /// A sound the game fires (`live`): its name. It plays the pattern's first cycle when it's fired
    pub live: Option<String>,
    /// Each voice's frequency and gate controls, and its sound
    pub voices: Vec<(usize, usize, Sig)>,
}

/// Limits, so a mod's song can't hang or eat the game (or whatever else is playing it)
const MAX_STEPS: u64 = 20_000_000;
/// Evaluation nested this deeply (each step into an expression or a function counts; the
/// songs so far go 30 deep)
pub const MAX_DEPTH: usize = 5_000;
pub const MAX_NODES: usize = 200_000;
/// Memory for the song's nodes (`Spec::memory`): about 170 delays, at 48 kHz (the songs so
/// far take up to 40 MB)
pub const MAX_MEMORY: usize = 256 << 20;
/// Voices, in all the song's `play`s
pub const MAX_VOICES: usize = 4096;
/// Items in all the lists a song makes, all told
pub const MAX_LIST_ITEMS: usize = 1_000_000;
/// The longest chain a value can be: signals through nodes, functions through what they
/// hold, lists in lists. Deeper, and dropping one or flattening it would follow too far
pub const MAX_CHAIN: u32 = 2_000;

pub struct Interp {
    globals: HashMap<String, (Rc<Expr>, Pos)>,
    cache: HashMap<String, Value>,
    evaluating: HashSet<String>,
    /// Top-level names in the order they're first finished, for taps
    pub finished: Vec<String>,
    pub tracks: Vec<TrackSpec>,
    pub controls: usize,
    pub inputs: Vec<(String, f32)>,
    /// The gate of the voice being made, while `play` makes one: oscillators restart at its notes
    gate: Option<Sig>,
    steps: u64,
    /// Items put in lists so far
    list_items: usize,
    /// Voices made so far, by `play` and the like
    voices: usize,
    /// Bytes the nodes made so far will take, at `sample_rate`
    memory: usize,
    sample_rate: f32,
    depth: usize,
    seed: u32,
    nodes: usize,
}

impl Interp {
    /// An interpreter for the prelude's bindings with the song's over them, making a song to
    /// play at `sample_rate`
    pub fn new(prelude: Vec<Binding>, song: Vec<Binding>, sample_rate: f32) -> Result<Interp> {
        let mut globals = HashMap::new();
        for b in prelude {
            globals.insert(b.name, (b.value, b.pos));
        }
        let mut seen = HashSet::new();
        for b in song {
            if !seen.insert(b.name.clone()) {
                return Err(Error::new(b.pos, format!("`{}` is defined twice", b.name)));
            }
            globals.insert(b.name, (b.value, b.pos));
        }
        Ok(Interp {
            globals,
            cache: HashMap::new(),
            evaluating: HashSet::new(),
            finished: Vec::new(),
            tracks: Vec::new(),
            controls: 0,
            inputs: Vec::new(),
            gate: None,
            steps: 0,
            list_items: 0,
            voices: 0,
            memory: 0,
            sample_rate,
            depth: 0,
            seed: 0,
            nodes: 0,
        })
    }

    pub fn has_global(&self, name: &str) -> bool {
        self.globals.contains_key(name)
    }

    /// A top-level binding's value (each worked out once)
    pub fn global(&mut self, name: &str, pos: Pos) -> Result<Value> {
        if let Some(v) = self.cache.get(name) {
            return Ok(v.clone());
        }
        let Some((expr, _)) = self.globals.get(name).cloned() else {
            return Err(Error::new(pos, format!("nothing is called `{name}`")));
        };
        if !self.evaluating.insert(name.to_string()) {
            return Err(Error::new(pos, format!("`{name}` is defined in terms of itself")));
        }
        // (Whoever asks first, it's no voice's: an LFO here mustn't restart with some note)
        let gate = self.gate.take();
        let v = self.eval(&expr, &Env::default());
        self.gate = gate;
        self.evaluating.remove(name);
        let v = v?;
        self.cache.insert(name.to_string(), v.clone());
        self.finished.push(name.to_string());
        Ok(v)
    }

    pub fn cached(&self, name: &str) -> Option<&Value> {
        self.cache.get(name)
    }

    fn eval(&mut self, expr: &Rc<Expr>, env: &Env) -> Result<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            // Back as it was: every call this unwinds through takes its own off
            self.depth -= 1;
            return Err(Error::new(expr.pos, "functions call each other too deeply (recursing forever?)"));
        }
        let v = self.eval_in(expr, env);
        self.depth -= 1;
        v
    }

    /// A value made deeper than `MAX_CHAIN` is an error (and dropped while it's still shallow
    /// enough to drop), as is a number that's infinite or NaN
    fn shallow(v: Value, pos: Pos) -> Result<Value> {
        if let Value::Num(n) = v
            && !n.is_finite()
        {
            return Err(Error::new(pos, "this works out to a number too big to use (or not a number at all)"));
        }
        if let Value::Pat(p) = &v
            && p.depth() > crate::pattern::MAX_DEPTH
        {
            let most = crate::pattern::MAX_DEPTH;
            return Err(Error::new(
                pos,
                format!("this pattern is made of more than {most} patterns inside each other"),
            ));
        }
        if v.depth() > MAX_CHAIN {
            return Err(Error::new(
                pos,
                format!(
                    "this makes something more than {MAX_CHAIN} deep (signals, functions or lists inside each other)"
                ),
            ));
        }
        Ok(v)
    }

    fn eval_in(&mut self, expr: &Rc<Expr>, env: &Env) -> Result<Value> {
        match &expr.kind {
            ExprKind::Num(n) => Ok(Value::Num(*n)),
            ExprKind::Str(s) => Ok(Value::Str(s.clone())),
            ExprKind::Var(name) => {
                if let Some(v) = env.get(name) {
                    return Ok(v.clone());
                }
                if self.globals.contains_key(name) {
                    let v = self.global(name, expr.pos)?;
                    // A top-level function's definition is shared; a signal made by one call is not
                    return Ok(v);
                }
                match BUILTINS.iter().find(|b| b.name == name) {
                    Some(b) if b.arity == 0 => (b.f)(self, &[], expr.pos),
                    Some(b) => Ok(Value::Builtin(Rc::new(Partial { builtin: b, args: Vec::new() }))),
                    // A note's name with its octave (`a4`, `eb3`, `fs5`), when nothing's called that,
                    // is its MIDI number: for `roll`, and `hz a4`
                    None => match crate::mini::note_name(name) {
                        Some(n) => Ok(Value::Num(n)),
                        None => Err(Error::new(expr.pos, format!("nothing is called `{name}`"))),
                    },
                }
            }
            ExprKind::App(f, x) => {
                let f = self.eval(f, env)?;
                let x = self.eval(x, env)?;
                self.apply(f, x, expr.pos)
            }
            ExprKind::Lambda(param, body) => {
                let (param, body, env) = (param.clone(), body.clone(), env.clone());
                let depth = env.depth() + 1;
                Self::shallow(Value::Closure(Rc::new(Closure { param, body, env, depth })), expr.pos)
            }
            ExprKind::Let(name, value, body) => {
                let v = self.eval(value, env)?;
                self.eval(body, &env.with(name, v))
            }
            ExprKind::List(items) => {
                let items = items.iter().map(|i| self.eval(i, env)).collect::<Result<Vec<_>>>()?;
                self.listed(items.len(), expr.pos)?;
                Self::shallow(Value::list(items), expr.pos)
            }
        }
    }

    pub fn apply(&mut self, f: Value, x: Value, pos: Pos) -> Result<Value> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(Error::new(pos, "the song takes too long to work out (is something recursing forever?)"));
        }
        match f {
            Value::Closure(c) => self.eval(&c.body, &c.env.with(&c.param, x)),
            Value::Builtin(p) => {
                let mut args = p.args.clone();
                args.push(x);
                let v = if args.len() == p.builtin.arity {
                    (p.builtin.f)(self, &args, pos)?
                } else {
                    Value::Builtin(Rc::new(Partial { builtin: p.builtin, args }))
                };
                Self::shallow(v, pos)
            }
            other => Err(Error::new(pos, format!("{} isn't a function, so it can't be given anything", other.kind()))),
        }
    }

    /// Counts items put in a list, against `MAX_LIST_ITEMS`
    fn listed(&mut self, n: usize, pos: Pos) -> Result<()> {
        self.list_items += n;
        if self.list_items > MAX_LIST_ITEMS {
            return Err(Error::new(pos, format!("the song makes more than {MAX_LIST_ITEMS} things in lists")));
        }
        Ok(())
    }

    fn node(&mut self, spec: Spec, inputs: Vec<Sig>, pos: Pos) -> Result<Value> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Error::new(pos, format!("the song makes more than {MAX_NODES} nodes")));
        }
        self.memory += spec.memory(self.sample_rate);
        if self.memory > MAX_MEMORY {
            let mb = MAX_MEMORY >> 20;
            return Err(Error::new(
                pos,
                format!("the song needs more than {mb} MB (a delay takes 1.5 MB, a reverb 0.2)"),
            ));
        }
        let depth = 1 + inputs.iter().map(|s| s.depth).max().unwrap_or(0);
        if depth > MAX_CHAIN {
            return Err(Error::new(
                pos,
                format!("this signal goes through more than {MAX_CHAIN} nodes, one after another"),
            ));
        }
        Ok(Value::Sig(Rc::new(SigDesc { spec, inputs, pos, depth })))
    }

    fn sig(&mut self, v: &Value, pos: Pos) -> Result<Sig> {
        match v {
            Value::Sig(s) => Ok(s.clone()),
            Value::Num(n) if !(*n as f32).is_finite() => {
                Err(Error::new(pos, format!("{n} is too big a number for a signal")))
            }
            Value::Num(n) => match self.node(Spec::Const(*n as f32), Vec::new(), pos)? {
                Value::Sig(s) => Ok(s),
                _ => unreachable!(),
            },
            other => Err(Error::new(pos, format!("expected a signal or a number, but this is {}", other.kind()))),
        }
    }

    fn next_seed(&mut self) -> u32 {
        self.seed += 1;
        (hash01(self.seed as f64, 0.0, 7) * u32::MAX as f64) as u32
    }

    /// A pattern-making function applied to a pattern
    fn apply_pat(&mut self, f: &Value, p: Pattern, pos: Pos) -> Result<Pattern> {
        let v = self.apply(f.clone(), Value::Pat(p), pos)?;
        pat(&v, pos)
    }

    /// `play` with `poly` voices
    fn play(&mut self, poly: usize, inst: &Value, p: &Value, live: Option<String>, pos: Pos) -> Result<Value> {
        let pattern = pat(p, pos)?;
        let mut outs = Vec::new();
        let mut voices = Vec::new();
        let poly = poly.clamp(1, 64);
        self.voices += poly;
        if self.voices > MAX_VOICES {
            return Err(Error::new(pos, format!("the song plays more than {MAX_VOICES} voices, all told")));
        }
        for _ in 0..poly {
            let (fs, gs) = (self.controls, self.controls + 1);
            self.controls += 2;
            let freq = self.sig_of(Spec::Control(fs), pos)?;
            let gate = self.sig_of(Spec::Control(gs), pos)?;
            let saved = self.gate.replace(gate.clone());
            let r = self.apply(inst.clone(), Value::Sig(freq), pos).and_then(|f| self.apply(f, Value::Sig(gate), pos));
            self.gate = saved;
            let out = r?;
            let out = self.sig(&out, pos)?;
            outs.push(out.clone());
            voices.push((fs, gs, out));
        }
        self.tracks.push(TrackSpec { pattern, live, voices });
        self.node(Spec::Sum, outs, pos)
    }

    fn sig_of(&mut self, spec: Spec, pos: Pos) -> Result<Sig> {
        match self.node(spec, Vec::new(), pos)? {
            Value::Sig(s) => Ok(s),
            _ => unreachable!(),
        }
    }

    fn osc(&mut self, wave: Wave, freq: &Value, width: &Value, pos: Pos) -> Result<Value> {
        let freq = self.sig(freq, pos)?;
        let width = self.sig(width, pos)?;
        let mut inputs = vec![freq, width];
        let reset = self.gate.is_some();
        inputs.extend(self.gate.clone());
        // A sine starts at zero (so kicks click the same each time); others somewhere of their own,
        // and somewhere else at each note (see `Spec::Osc`)
        let phase = if wave == Wave::Sine { 0.0 } else { self.next_seed() as f32 / u32::MAX as f32 };
        self.node(Spec::Osc { wave, reset, phase }, inputs, pos)
    }
}

fn num(v: &Value, pos: Pos) -> Result<f64> {
    match v {
        Value::Num(n) => Ok(*n),
        other => Err(Error::new(pos, format!("expected a number, but this is {}", other.kind()))),
    }
}

/// A number for a node's setting: one an f32 can hold
fn num32(v: &Value, pos: Pos) -> Result<f32> {
    let n = num(v, pos)? as f32;
    if !n.is_finite() {
        return Err(Error::new(pos, "that number's too big for this"));
    }
    Ok(n)
}

/// How much faster or slower: more than 0, at most `MAX_SPEED`
fn speed(v: &Value, pos: Pos) -> Result<f64> {
    let n = num(v, pos)?;
    if !(n > 0.0 && n <= MAX_SPEED) {
        return Err(Error::new(pos, format!("{n} times as fast or slow? It's more than 0 and at most {MAX_SPEED}")));
    }
    Ok(n)
}

fn list(v: &Value, pos: Pos) -> Result<Rc<Vec<Value>>> {
    match v {
        Value::List(l, _) => Ok(l.clone()),
        other => Err(Error::new(pos, format!("expected a list, but this is {}", other.kind()))),
    }
}

/// A pattern from a pattern, a string of mini-notation, or a number (a note each cycle)
pub(crate) fn pat(v: &Value, pos: Pos) -> Result<Pattern> {
    match v {
        Value::Pat(p) => Ok(p.clone()),
        Value::Str(s) => crate::mini::parse(s).map_err(|e| Error::new(pos, e)),
        Value::Num(n) => Ok(Pattern::pure(*n, 1.0)),
        Value::List(items, _) => Ok(Pattern::fastcat(items.iter().map(|i| pat(i, pos)).collect::<Result<_>>()?)),
        other => Err(Error::new(pos, format!("expected a pattern, but this is {}", other.kind()))),
    }
}

fn is_pat(v: &Value) -> bool {
    matches!(v, Value::Pat(_) | Value::Str(_))
}

fn arith(it: &mut Interp, a: &Value, b: &Value, pos: Pos, op: char) -> Result<Value> {
    if let (Value::Num(x), Value::Num(y)) = (a, b) {
        return Ok(Value::Num(match op {
            '+' => x + y,
            '-' => x - y,
            '*' => x * y,
            'm' => x.min(*y),
            'M' => x.max(*y),
            _ => {
                if *y == 0.0 {
                    return Err(Error::new(pos, "dividing by zero"));
                }
                x / y
            }
        }));
    }
    // A pattern plus or minus a number is transposed
    if matches!(op, '+' | '-') {
        let sign = if op == '+' { 1.0 } else { -1.0 };
        match (a, b) {
            (p, Value::Num(n)) if is_pat(p) => {
                let n = *n * sign;
                return Ok(Value::Pat(pat(p, pos)?.map(move |e| e.note += n)));
            }
            (Value::Num(n), p) if is_pat(p) && op == '+' => {
                let n = *n;
                return Ok(Value::Pat(pat(p, pos)?.map(move |e| e.note += n)));
            }
            _ => {}
        }
    }
    let (sa, sb) = (it.sig(a, pos)?, it.sig(b, pos)?);
    let spec = match op {
        '+' => Spec::Add,
        '-' => Spec::Sub,
        '*' => Spec::Mul,
        'm' => Spec::Min,
        'M' => Spec::Max,
        _ => Spec::Div,
    };
    it.node(spec, vec![sa, sb], pos)
}

fn filter(it: &mut Interp, mode: FilterMode, a: &[Value], pos: Pos) -> Result<Value> {
    let inputs = vec![it.sig(&a[2], pos)?, it.sig(&a[0], pos)?, it.sig(&a[1], pos)?];
    it.node(Spec::Filter(mode), inputs, pos)
}

fn arp_mode(v: &Value, pos: Pos) -> Result<ArpMode> {
    match v {
        Value::Str(s) => match &**s {
            "up" => Ok(ArpMode::Up),
            "down" => Ok(ArpMode::Down),
            "updown" => Ok(ArpMode::UpDown),
            _ => Err(Error::new(pos, format!("`{s}` isn't an arpeggio: \"up\", \"down\" or \"updown\""))),
        },
        other => Err(Error::new(pos, format!("expected \"up\", \"down\" or \"updown\", but this is {}", other.kind()))),
    }
}

/// `roll bars [[start, length, note, velocity], ...]`: times in beats (four a bar), a note a
/// number, a bare name (`a4`, which is a number by then) or a string of mini-notation (`"f#5"`,
/// or a chord, `"Dm"`), the velocity 0 to 1 (1 if it's left out)
fn roll(bars: &Value, notes: &Value, pos: Pos) -> Result<Value> {
    let bars = num(bars, pos)?;
    if !(1.0 / MAX_SPEED..=1e6).contains(&bars) {
        return Err(Error::new(pos, format!("`roll {bars}`: a roll is from 1/{MAX_SPEED} of a bar to a million bars")));
    }
    let mut out = Vec::new();
    for (i, item) in list(notes, pos)?.iter().enumerate() {
        let which = i + 1;
        let fields = match item {
            Value::List(f, _) if f.len() == 3 || f.len() == 4 => f.clone(),
            _ => {
                return Err(Error::new(
                    pos,
                    format!("note {which} of the roll should be [start, length, note, velocity] (beats)"),
                ));
            }
        };
        let (start, length) = (num(&fields[0], pos)?, num(&fields[1], pos)?);
        if start < 0.0 || length <= 0.0 {
            return Err(Error::new(
                pos,
                format!("note {which} of the roll: it starts at 0 or later and lasts more than 0"),
            ));
        }
        let vel = match fields.get(3) {
            Some(v) => num(v, pos)?,
            None => 1.0,
        };
        if !(0.0..=1.0).contains(&vel) {
            return Err(Error::new(pos, format!("note {which} of the roll: its velocity is 0 to 1, not {vel}")));
        }
        let pitches = match &fields[2] {
            Value::Num(n) => vec![*n],
            Value::Str(s) => {
                crate::mini::word_notes(s).map_err(|e| Error::new(pos, format!("note {which} of the roll: {e}")))?
            }
            other => {
                return Err(Error::new(
                    pos,
                    format!("note {which} of the roll: expected a note, but this is {}", other.kind()),
                ));
            }
        };
        for note in pitches {
            out.push((start / 4.0, (start + length) / 4.0, note, vel));
        }
    }
    Ok(Value::Pat(Pattern::roll(bars, out)))
}

/// What a layer's hold is called as an input: `layer:drums` (see `layer` in the prelude)
pub const LAYER_PREFIX: &str = "layer:";

/// A hold that's heard at once, rather than from the next bar: for listening to a song's layers
/// (the Composer, the editor's Solo), never a level's own
pub fn layer_now(on: bool) -> f32 {
    if on { 3.0 } else { 2.0 }
}

/// The input `name` (made the first time it's asked for, with `default`)
fn input(it: &mut Interp, name: String, default: f32, pos: Pos) -> Result<Value> {
    let slot = match it.inputs.iter().position(|(n, _)| *n == name) {
        Some(i) => i,
        None => {
            it.inputs.push((name, default));
            it.inputs.len() - 1
        }
    };
    it.node(Spec::Input(slot), Vec::new(), pos)
}

macro_rules! builtin {
    ($name:literal, $arity:literal, $doc:literal, $f:expr) => {
        Builtin { name: $name, arity: $arity, f: $f, doc: $doc }
    };
}

pub static BUILTINS: &[Builtin] = &[
    // Arithmetic
    builtin!("+", 2, "adds numbers or signals; a pattern plus a number is transposed", |it, a, p| arith(
        it, &a[0], &a[1], p, '+'
    )),
    builtin!("-", 2, "subtracts; a pattern minus a number is transposed down", |it, a, p| arith(
        it, &a[0], &a[1], p, '-'
    )),
    builtin!("*", 2, "multiplies numbers or signals", |it, a, p| arith(it, &a[0], &a[1], p, '*')),
    builtin!("/", 2, "divides numbers or signals", |it, a, p| arith(it, &a[0], &a[1], p, '/')),
    builtin!("min", 2, "min a b: the smaller, of numbers or signals", |it, a, p| arith(it, &a[0], &a[1], p, 'm')),
    builtin!("max", 2, "max a b: the larger, of numbers or signals", |it, a, p| arith(it, &a[0], &a[1], p, 'M')),
    builtin!("negate", 1, "minus x", |it, a, p| arith(it, &Value::Num(0.0), &a[0], p, '-')),
    builtin!("hz", 1, "a MIDI note number's frequency: hz 69 is 440", |_, a, p| {
        Ok(Value::Num(440.0 * 2f64.powf((num(&a[0], p)? - 69.0) / 12.0)))
    }),
    // Sources
    builtin!("sine", 1, "a sine wave at a frequency (Hz)", |it, a, p| it.osc(Wave::Sine, &a[0], &Value::Num(0.5), p)),
    builtin!("saw", 1, "a sawtooth wave: bright and buzzy", |it, a, p| it.osc(Wave::Saw, &a[0], &Value::Num(0.5), p)),
    builtin!("square", 1, "a square wave: hollow", |it, a, p| it.osc(Wave::Square, &a[0], &Value::Num(0.5), p)),
    builtin!(
        "pulse",
        2,
        "pulse width freq: a pulse wave, width 0 to 1 (0.5 is square); the width can be a signal",
        |it, a, p| { it.osc(Wave::Square, &a[1], &a[0], p) }
    ),
    builtin!("tri", 1, "a triangle wave: soft", |it, a, p| it.osc(Wave::Tri, &a[0], &Value::Num(0.5), p)),
    builtin!("cycle", 0, "where the song is, in bars (cycles), as a signal", |it, _, p| it.node(
        Spec::Clock,
        Vec::new(),
        p
    )),
    builtin!(
        "quantize",
        2,
        "quantize bars x: x held until the next multiple of that many bars: changes wait for the bar",
        |it, a, p| {
            let every = num32(&a[0], p)?;
            let x = it.sig(&a[1], p)?;
            it.node(Spec::Quantize { every }, vec![x], p)
        }
    ),
    builtin!("noise", 0, "white noise (each `noise` its own)", |it, _, p| {
        let seed = it.next_seed();
        it.node(Spec::Noise { seed }, Vec::new(), p)
    }),
    builtin!("pm", 2, "pm phase freq: a sine whose phase `phase` (radians) pushes about: FM", |it, a, p| {
        let mut inputs = vec![it.sig(&a[1], p)?, it.sig(&a[0], p)?];
        let reset = it.gate.is_some();
        inputs.extend(it.gate.clone());
        it.node(Spec::PmSine { reset }, inputs, p)
    }),
    builtin!("lfo", 1, "lfo rate: swings from 0 to 1 and back, rate times a second", |it, a, p| {
        let mut inputs = vec![it.sig(&a[0], p)?];
        let reset = it.gate.is_some();
        inputs.extend(it.gate.clone());
        it.node(Spec::Lfo { reset }, inputs, p)
    }),
    builtin!("input", 2, "input name default: a value from the game (smoothed), or default", |it, a, p| {
        let Value::Str(name) = &a[0] else { return Err(Error::new(p, "an input's name is a string")) };
        let default = num32(&a[1], p)?;
        input(it, name.to_string(), default, p)
    }),
    builtin!(
        "layer_hold",
        1,
        "layer_hold name: a level's hold on the layer `name` (the input \"layer:NAME\"): 1 on, 0 off, -1 (unset) to follow `level`; 3 on and 2 off at once, for listening",
        |it, a, p| {
            let Value::Str(name) = &a[0] else { return Err(Error::new(p, "a layer's name is a string")) };
            input(it, format!("{LAYER_PREFIX}{name}"), -1.0, p)
        }
    ),
    // Shaping
    builtin!(
        "lowpass",
        3,
        "lowpass cutoff resonance x: keeps what's below cutoff (Hz); resonance 0 to 1",
        |it, a, p| { filter(it, FilterMode::Low, a, p) }
    ),
    builtin!("highpass", 3, "highpass cutoff resonance x: keeps what's above cutoff", |it, a, p| filter(
        it,
        FilterMode::High,
        a,
        p
    )),
    builtin!("bandpass", 3, "bandpass cutoff resonance x: keeps what's near cutoff", |it, a, p| filter(
        it,
        FilterMode::Band,
        a,
        p
    )),
    builtin!("notch", 3, "notch cutoff resonance x: takes out what's near cutoff", |it, a, p| filter(
        it,
        FilterMode::Notch,
        a,
        p
    )),
    builtin!("ladder", 3, "ladder cutoff resonance x: a Moog-style lowpass, warm and saturating", |it, a, p| {
        let inputs = vec![it.sig(&a[2], p)?, it.sig(&a[0], p)?, it.sig(&a[1], p)?];
        it.node(Spec::Ladder, inputs, p)
    }),
    builtin!("glide", 2, "glide time x: x followed smoothly, taking about `time` seconds (portamento)", |it, a, p| {
        let inputs = vec![it.sig(&a[1], p)?, it.sig(&a[0], p)?];
        it.node(Spec::Slew, inputs, p)
    }),
    builtin!("follow", 3, "follow attack release x: how loud x is, as a signal (for ducking)", |it, a, p| {
        let (attack, release) = (num32(&a[0], p)?, num32(&a[1], p)?);
        let x = it.sig(&a[2], p)?;
        it.node(Spec::Follow { attack, release }, vec![x], p)
    }),
    builtin!("peak", 4, "peak freq db q x: an EQ band, up or down db around freq (q 1 is broad)", |it, a, p| {
        let (freq, db, q) = (num32(&a[0], p)?, num32(&a[1], p)?, num32(&a[2], p)?);
        let x = it.sig(&a[3], p)?;
        it.node(Spec::Biquad { kind: EqKind::Peak, freq, db, q }, vec![x], p)
    }),
    builtin!("lowshelf", 3, "lowshelf freq db x: everything below freq up or down db", |it, a, p| {
        let (freq, db) = (num32(&a[0], p)?, num32(&a[1], p)?);
        let x = it.sig(&a[2], p)?;
        it.node(Spec::Biquad { kind: EqKind::LowShelf, freq, db, q: 0.707 }, vec![x], p)
    }),
    builtin!("highshelf", 3, "highshelf freq db x: everything above freq up or down db", |it, a, p| {
        let (freq, db) = (num32(&a[0], p)?, num32(&a[1], p)?);
        let x = it.sig(&a[2], p)?;
        it.node(Spec::Biquad { kind: EqKind::HighShelf, freq, db, q: 0.707 }, vec![x], p)
    }),
    builtin!(
        "compress",
        3,
        "compress threshold ratio x: above threshold (dB), turned down by ratio (4 is firm)",
        |it, a, p| {
            let (threshold, ratio) = (num32(&a[0], p)?, num32(&a[1], p)?);
            let x = it.sig(&a[2], p)?;
            it.node(Spec::Compress { threshold, ratio, attack: 0.005, release: 0.12 }, vec![x], p)
        }
    ),
    builtin!(
        "linger",
        2,
        "linger secs gate: the gate kept up for secs after it drops (a longer release for an instrument fed it)",
        |it, a, p| {
            let secs = num32(&a[0], p)?;
            let gate = it.sig(&a[1], p)?;
            it.node(Spec::Linger { secs }, vec![gate], p)
        }
    ),
    builtin!("adsr", 5, "adsr attack decay sustain release gate: an envelope (times in seconds)", |it, a, p| {
        let (attack, decay) = (num32(&a[0], p)?, num32(&a[1], p)?);
        let (sustain, release) = (num32(&a[2], p)?, num32(&a[3], p)?);
        let gate = it.sig(&a[4], p)?;
        it.node(Spec::Adsr { attack, decay, sustain, release }, vec![gate], p)
    }),
    builtin!("perc", 3, "perc attack decay gate: an envelope that rises and dies away at each note", |it, a, p| {
        let (attack, decay) = (num32(&a[0], p)?, num32(&a[1], p)?);
        let gate = it.sig(&a[2], p)?;
        it.node(Spec::Perc { attack, decay }, vec![gate], p)
    }),
    builtin!("amp", 2, "amp gain x: x times gain", |it, a, p| arith(it, &a[1], &a[0], p, '*')),
    builtin!("pan", 2, "pan position x: -1 left, 0 centre, 1 right", |it, a, p| {
        let inputs = vec![it.sig(&a[1], p)?, it.sig(&a[0], p)?];
        it.node(Spec::Pan, inputs, p)
    }),
    builtin!("drive", 2, "drive amount x: saturates (soft clipping); 1 is gentle, 10 is fuzz", |it, a, p| {
        let inputs = vec![it.sig(&a[1], p)?, it.sig(&a[0], p)?];
        it.node(Spec::Drive, inputs, p)
    }),
    builtin!("crush", 3, "crush rate bits x: lower sample rate and bit depth, for crunch", |it, a, p| {
        let (rate, bits) = (num32(&a[0], p)?, num32(&a[1], p)?);
        let x = it.sig(&a[2], p)?;
        it.node(Spec::Crush { rate, bits }, vec![x], p)
    }),
    // Effects (stereo)
    builtin!("delay", 4, "delay time feedback wet x: echoes, time in seconds (beats bpm for beats)", |it, a, p| {
        let inputs = vec![it.sig(&a[3], p)?, it.sig(&a[0], p)?, it.sig(&a[1], p)?, it.sig(&a[2], p)?];
        it.node(Spec::Delay { ping: false }, inputs, p)
    }),
    builtin!("pingpong", 4, "pingpong time feedback wet x: echoes bouncing left and right", |it, a, p| {
        let inputs = vec![it.sig(&a[3], p)?, it.sig(&a[0], p)?, it.sig(&a[1], p)?, it.sig(&a[2], p)?];
        it.node(Spec::Delay { ping: true }, inputs, p)
    }),
    builtin!("reverb", 3, "reverb size wet x: a room (size 0) to a hall (size 1)", |it, a, p| {
        let size = num32(&a[0], p)?;
        let inputs = vec![it.sig(&a[2], p)?, it.sig(&a[1], p)?];
        it.node(Spec::Reverb { size, damping: 0.35 }, inputs, p)
    }),
    builtin!("chorus", 2, "chorus wet x: thickens and widens", |it, a, p| {
        let inputs = vec![it.sig(&a[1], p)?, it.sig(&a[0], p)?];
        it.node(Spec::Chorus { rate: 0.3, depth: 0.5 }, inputs, p)
    }),
    builtin!(
        "spread",
        2,
        "spread seconds x: the right side that much behind (0.01 or so): a mono sound made wide",
        |it, a, p| {
            let time = num32(&a[0], p)?;
            let x = it.sig(&a[1], p)?;
            it.node(Spec::Spread { time }, vec![x], p)
        }
    ),
    builtin!(
        "limit",
        2,
        "limit ceiling x: keeps x's peaks under ceiling (0 to 1), for the end of a song",
        |it, a, p| {
            let ceiling = num32(&a[0], p)?;
            let x = it.sig(&a[1], p)?;
            it.node(Spec::Limiter { ceiling }, vec![x], p)
        }
    ),
    builtin!("db", 1, "db x: a gain from decibels: db (-6) is about 0.5", |_, a, p| Ok(Value::Num(
        10f64.powf(num(&a[0], p)? / 20.0)
    ))),
    builtin!("mix", 1, "mix [a, b, ...]: signals added together", |it, a, p| {
        let items = list(&a[0], p)?;
        let sigs = items.iter().map(|i| it.sig(i, p)).collect::<Result<Vec<_>>>()?;
        it.node(Spec::Sum, sigs, p)
    }),
    // Patterns
    builtin!("seq", 1, "seq \"c4 e4 g4\": a pattern from mini-notation", |_, a, p| Ok(Value::Pat(pat(&a[0], p)?))),
    builtin!("fast", 2, "fast n pattern: n times as fast", |_, a, p| Ok(Value::Pat(
        pat(&a[1], p)?.fast(speed(&a[0], p)?)
    ))),
    builtin!("slow", 2, "slow n pattern: n times as slow", |_, a, p| Ok(Value::Pat(
        pat(&a[1], p)?.slow(speed(&a[0], p)?)
    ))),
    builtin!("rev", 1, "rev pattern: each cycle backwards", |_, a, p| Ok(Value::Pat(pat(&a[0], p)?.rev()))),
    builtin!("late", 2, "late t pattern: later by t cycles", |_, a, p| Ok(Value::Pat(
        pat(&a[1], p)?.late(num(&a[0], p)?)
    ))),
    builtin!("every", 3, "every n f pattern: f applied every nth cycle", |it, a, p| {
        let n = num(&a[0], p)? as i64;
        let base = pat(&a[2], p)?;
        let changed = it.apply_pat(&a[1], base.clone(), p)?;
        Ok(Value::Pat(base.every(n, changed)))
    }),
    builtin!("off", 3, "off t f pattern: the pattern, with f of it t cycles later on top", |it, a, p| {
        let t = num(&a[0], p)?;
        let base = pat(&a[2], p)?;
        let changed = it.apply_pat(&a[1], base.late(t), p)?;
        Ok(Value::Pat(Pattern::stack(vec![base, changed])))
    }),
    builtin!("cat", 1, "cat [a, b, ...]: one pattern a cycle, in turn", |_, a, p| {
        let items = list(&a[0], p)?;
        Ok(Value::Pat(Pattern::slowcat(items.iter().map(|i| pat(i, p)).collect::<Result<_>>()?)))
    }),
    builtin!("fastcat", 1, "fastcat [a, b, ...]: all the patterns in each cycle, in turn", |_, a, p| {
        let items = list(&a[0], p)?;
        Ok(Value::Pat(Pattern::fastcat(items.iter().map(|i| pat(i, p)).collect::<Result<_>>()?)))
    }),
    builtin!("stack", 1, "stack [a, b, ...]: patterns played together (or signals mixed)", |it, a, p| {
        let items = list(&a[0], p)?;
        if items.iter().all(|i| matches!(i, Value::Sig(_) | Value::Num(_))) {
            let sigs = items.iter().map(|i| it.sig(i, p)).collect::<Result<Vec<_>>>()?;
            return it.node(Spec::Sum, sigs, p);
        }
        Ok(Value::Pat(Pattern::stack(items.iter().map(|i| pat(i, p)).collect::<Result<_>>()?)))
    }),
    builtin!(
        "bars",
        3,
        "bars a b pattern: only in bars a to b (counting from 1): `bars 5 8` is four bars",
        |_, a, p| {
            let (from, to) = (num(&a[0], p)?, num(&a[1], p)?);
            Ok(Value::Pat(pat(&a[2], p)?.between(from - 1.0, to)))
        }
    ),
    builtin!(
        "loop",
        2,
        "loop n pattern: the first n bars over and over (for a song's whole arrangement)",
        |_, a, p| {
            let n = num(&a[0], p)?;
            if !(1.0 / MAX_SPEED..=1e6).contains(&n) {
                return Err(Error::new(
                    p,
                    format!("`loop {n}`: it loops from 1/{MAX_SPEED} of a bar to a million bars"),
                ));
            }
            Ok(Value::Pat(pat(&a[1], p)?.looping(n)))
        }
    ),
    builtin!(
        "roll",
        2,
        "roll bars [[start, length, note, velocity], ...]: a piano roll, notes at exact times (in beats from the loop's start; they can overlap), repeating every `bars` bars",
        |_, a, p| roll(&a[0], &a[1], p)
    ),
    builtin!("up", 2, "up n pattern: transposed up n semitones", |_, a, p| {
        let n = num(&a[0], p)?;
        Ok(Value::Pat(pat(&a[1], p)?.map(move |e| e.note += n)))
    }),
    builtin!("oct", 2, "oct n pattern: moved n octaves (down if negative)", |_, a, p| {
        let n = num(&a[0], p)? * 12.0;
        Ok(Value::Pat(pat(&a[1], p)?.map(move |e| e.note += n)))
    }),
    builtin!("arp", 2, "arp mode pattern: chords played a note at a time (\"up\", \"down\", \"updown\")", |_, a, p| {
        Ok(Value::Pat(pat(&a[1], p)?.arp(arp_mode(&a[0], p)?)))
    }),
    builtin!(
        "voicelead",
        1,
        "voicelead progression: its chords each voiced nearest the last (common notes held, in the chords' own register, the same voicing each time round); `'i`, `'o` and `Bb/D` on a chord still hold",
        |_, a, p| match &a[0] {
            Value::Str(s) => crate::voicing::voicelead(s).map(Value::Pat).map_err(|e| Error::new(p, e)),
            other => Err(Error::new(
                p,
                format!("voicelead takes a progression in mini-notation (a string), but this is {}", other.kind())
            )),
        }
    ),
    builtin!("root", 1, "root pattern: the lowest note of each chord", |_, a, p| Ok(Value::Pat(pat(&a[0], p)?.root()))),
    builtin!("euclid", 3, "euclid hits steps pattern: the pattern's notes on a Euclidean rhythm", |_, a, p| {
        let steps = num(&a[1], p)?;
        if steps > MAX_EUCLID_STEPS as f64 {
            return Err(Error::new(p, format!("a Euclidean rhythm has at most {MAX_EUCLID_STEPS} steps")));
        }
        let hits = crate::pattern::euclid(num(&a[0], p)? as i64, steps as i64, 0);
        let structure = Pattern::fastcat(
            hits.into_iter().map(|h| if h { Pattern::pure(0.0, 1.0) } else { Pattern::silence() }).collect(),
        );
        Ok(Value::Pat(pat(&a[2], p)?.restructure(structure)))
    }),
    builtin!("degrade", 2, "degrade amount pattern: drops notes at random (the same each time)", |it, a, p| {
        let seed = it.next_seed() as u64;
        Ok(Value::Pat(pat(&a[1], p)?.degrade(num(&a[0], p)?, seed)))
    }),
    builtin!("legato", 2, "legato x pattern: notes held x of their length (1 is all of it)", |_, a, p| {
        let x = num(&a[0], p)?;
        Ok(Value::Pat(pat(&a[1], p)?.map(move |e| e.legato *= x)))
    }),
    builtin!("vel", 2, "vel v pattern: velocity (how hard each note's played, 0 to 1)", |_, a, p| {
        let v = num(&a[0], p)?;
        Ok(Value::Pat(pat(&a[1], p)?.map(move |e| e.vel *= v)))
    }),
    builtin!(
        "play",
        2,
        "play instrument pattern: an instrument (\\freq gate -> signal) playing a pattern, 8 voices",
        |it, a, p| { it.play(8, &a[0], &a[1], None, p) }
    ),
    builtin!("poly", 3, "poly voices instrument pattern: play with that many voices", |it, a, p| {
        let n = num(&a[0], p)? as usize;
        it.play(n, &a[1], &a[2], None, p)
    }),
    builtin!(
        "live",
        4,
        "live name voices instrument pattern: a sound the game fires by name, playing the pattern's first bar",
        |it, a, p| {
            let Value::Str(name) = &a[0] else { return Err(Error::new(p, "a live sound's name is a string")) };
            let n = num(&a[1], p)? as usize;
            it.play(n, &a[2], &a[3], Some(name.to_string()), p)
        }
    ),
    // Lists
    builtin!("map", 2, "map f [a, b, ...]: [f a, f b, ...]", |it, a, p| {
        let items = list(&a[1], p)?;
        let out = items.iter().map(|i| it.apply(a[0].clone(), i.clone(), p)).collect::<Result<Vec<_>>>()?;
        it.listed(out.len(), p)?;
        Ok(Value::list(out))
    }),
    builtin!("range", 2, "range a b: [a, a+1, ..., b]", |it, a, p| {
        let (lo, hi) = (num(&a[0], p)?, num(&a[1], p)?);
        // (Counted, not added up to: past 2^53, adding 1 doesn't move a number)
        if lo.abs() > 1e9 || hi.abs() > 1e9 {
            return Err(Error::new(p, "a range's ends should be within a billion of 0"));
        }
        if hi - lo > 10_000.0 {
            return Err(Error::new(p, "that range is too long"));
        }
        let count = if hi < lo { 0 } else { (hi - lo).floor() as u64 + 1 };
        it.listed(count as usize, p)?;
        Ok(Value::list((0..count).map(|i| Value::Num(lo + i as f64)).collect()))
    }),
    builtin!("id", 1, "id x: x", |_, a, _| Ok(a[0].clone())),
];
