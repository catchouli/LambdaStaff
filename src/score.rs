//! The score: what's written, and the edits made to it. Sound and drawing are both made from this
//! (song.rs, notate.rs); nothing about either is kept here.
//!
//! Times are whole numbers of ticks, so every length is exact: 96 to a quarter note, which a 64th
//! (6), a triplet 64th (4) and dotted lengths all divide into evenly.
//!
//! Rests aren't kept: they're wherever there's no note, and written out when it's drawn. A note's
//! length is kept in the `parts` it was entered in, so a quarter tied to an eighth stays written as
//! that rather than turning into a dotted quarter.

use serde::{Deserialize, Serialize};

pub const QUARTER: u32 = 96;
pub const WHOLE: u32 = 4 * QUARTER;
pub const MAX_BARS: u32 = 2000;

/// A note's name as it's written: F sharp and G flat are different
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pitch {
    /// 0 to 6, C to B
    pub step: u8,
    /// Semitones sharp (or flat, under 0): -2 to 2
    pub alter: i8,
    pub oct: i8,
}

const SEMITONES: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];

impl Pitch {
    pub fn midi(self) -> i32 {
        12 * (self.oct as i32 + 1) + SEMITONES[self.step as usize] + self.alter as i32
    }

    /// Steps of the staff from C0, whatever its accidental
    pub fn line(self) -> i32 {
        self.oct as i32 * 7 + self.step as i32
    }

    fn valid(self) -> bool {
        self.step < 7 && (-2..=2).contains(&self.alter) && (0..=9).contains(&self.oct)
    }

    /// A semitone (or a few) away, spelt as the key has it, or else sharp going up, flat going down
    fn shifted(self, semitones: i32, key: i8) -> Pitch {
        let midi = self.midi() + semitones;
        let spelt = |alter: i32, natural_to_key: bool| {
            (0..7u8).find_map(|step| {
                let a = if natural_to_key { key_alter(key, step) as i32 } else { alter };
                let rest = midi - SEMITONES[step as usize] - a;
                (rest.rem_euclid(12) == 0).then(|| Pitch { step, alter: a as i8, oct: (rest.div_euclid(12) - 1) as i8 })
            })
        };
        let side = if semitones > 0 { 1 } else { -1 };
        spelt(0, true).or_else(|| spelt(0, false)).or_else(|| spelt(side, false)).unwrap_or(self)
    }

    /// Its other name, on the next line up or down: G sharp and A flat, E sharp and F. As it is if
    /// it hasn't one without a double sharp or flat (D, G, A).
    fn respelt(self) -> Pitch {
        let on = |line: i32| {
            let (step, oct) = (line.rem_euclid(7) as u8, line.div_euclid(7) as i8);
            let natural = Pitch { step, alter: 0, oct };
            let alter = self.midi() - natural.midi();
            (-1..=1).contains(&alter).then_some(Pitch { alter: alter as i8, ..natural }).filter(|p| p.valid())
        };
        // A sharp's other name is above it, a flat's below; a natural's is whichever there is
        let (first, second) = if self.alter < 0 { (-1, 1) } else { (1, -1) };
        on(self.line() + first).or_else(|| on(self.line() + second)).unwrap_or(self)
    }

    /// Steps of the key's scale away
    fn stepped(self, steps: i32, key: i8) -> Pitch {
        let line = self.line() + steps;
        let step = line.rem_euclid(7) as u8;
        Pitch { step, alter: key_alter(key, step), oct: line.div_euclid(7) as i8 }
    }
}

/// What a key signature (sharps, or flats under 0) does to a step
pub fn key_alter(key: i8, step: u8) -> i8 {
    // F C G D A E B, the order sharps come in; flats the other way
    const SHARPS: [u8; 7] = [3, 0, 4, 1, 5, 2, 6];
    let place = SHARPS.iter().position(|s| *s == step).unwrap() as i8;
    if place < key {
        1
    } else if 6 - place < -key {
        -1
    } else {
        0
    }
}

/// A note, or a chord
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: u32,
    pub start: u32,
    /// Its length, as the lengths it was entered in, tied together
    pub parts: Vec<u32>,
    /// Lowest first
    pub pitches: Vec<Pitch>,
}

impl Event {
    pub fn length(&self) -> u32 {
        self.parts.iter().sum()
    }
    pub fn end(&self) -> u32 {
        self.start + self.length()
    }
    fn cut_to(&mut self, length: u32) {
        let mut left = length;
        self.parts.retain_mut(|p| {
            *p = (*p).min(left);
            left -= *p;
            *p > 0
        });
    }
    fn tidy(&mut self) {
        self.pitches.sort_by_key(|p| (p.line(), p.alter));
        self.pitches.dedup();
    }
}

/// Where a triplet is: three `unit`s (as written) in the time of two, from `start`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triplet {
    pub start: u32,
    pub unit: u32,
}

impl Triplet {
    pub fn end(self) -> u32 {
        self.start + 2 * self.unit
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clef {
    Treble,
    Bass,
    /// A bass clef, sounding an octave lower than it's written, as bass guitar music is
    BassGuitar,
}

impl Clef {
    /// Semitones from what's written to what's heard
    pub fn sounds(self) -> i32 {
        if self == Clef::BassGuitar { -12 } else { 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stave {
    pub id: u32,
    pub name: String,
    pub instrument: String,
    pub clef: Clef,
    pub volume: f64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub triplets: Vec<Triplet>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub title: String,
    /// Quarter notes a minute
    pub bpm: f64,
    /// The time signature: 6, 8 for 6/8
    pub beats: u32,
    pub beat_type: u32,
    /// Sharps in the key, or flats under 0
    pub key: i8,
    pub bars: u32,
    pub staves: Vec<Stave>,
    pub next_id: u32,
}

/// Staves `s0` to `s1` (by place, both included), notes starting from `t0` up to `t1`
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Range {
    pub s0: usize,
    pub s1: usize,
    pub t0: u32,
    pub t1: u32,
}

/// Something copied: each stave's notes and triplets, from the start of what was copied
#[derive(Clone, Debug, Deserialize)]
pub struct Clip {
    pub length: u32,
    pub staves: Vec<ClipStave>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ClipStave {
    pub events: Vec<ClipEvent>,
    pub triplets: Vec<Triplet>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ClipEvent {
    pub start: u32,
    pub parts: Vec<u32>,
    pub pitches: Vec<Pitch>,
}

/// An edit, as the page asks for it
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Edit {
    /// A note, chord or (with no pitches) rest, over whatever's there. `length` is as written:
    /// with `triplet`, it lasts two thirds of it
    Put {
        stave: usize,
        tick: u32,
        length: u32,
        triplet: bool,
        pitches: Vec<Pitch>,
    },
    /// Another note in a chord
    Chord {
        stave: usize,
        event: u32,
        pitch: Pitch,
    },
    /// The note going on for another length, tied
    Tie {
        stave: usize,
        event: u32,
        length: u32,
        triplet: bool,
    },
    Shift {
        range: Range,
        #[serde(default)]
        semitones: i32,
        #[serde(default)]
        steps: i32,
    },
    /// The other way to write the same notes: G sharp as A flat
    Respell {
        range: Range,
    },
    Clear {
        range: Range,
    },
    Paste {
        stave: usize,
        tick: u32,
        clip: Clip,
    },
    Bars {
        bars: u32,
    },
    Set {
        title: Option<String>,
        bpm: Option<f64>,
        time: Option<(u32, u32)>,
        key: Option<i8>,
    },
    AddStave {
        name: String,
        instrument: String,
        clef: Clef,
    },
    RemoveStave {
        stave: usize,
    },
    MoveStave {
        stave: usize,
        to: usize,
    },
    SetStave {
        stave: usize,
        name: Option<String>,
        instrument: Option<String>,
        clef: Option<Clef>,
    },
}

/// What an edit did: where the next note goes, and the note it made
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Done {
    pub tick: Option<u32>,
    pub event: Option<u32>,
}

type Result<T> = std::result::Result<T, String>;

/// Whether a length (as written) is one note: a plain, dotted or double-dotted one. Its base and dots.
pub fn one_note(length: u32) -> Option<(u32, u32)> {
    [384, 192, 96, 48, 24, 12, 6].into_iter().find_map(|base| match length {
        l if l == base => Some((base, 0)),
        l if 2 * l == 3 * base => Some((base, 1)),
        l if 4 * l == 7 * base => Some((base, 2)),
        _ => None,
    })
}

impl Stave {
    pub fn triplet_at(&self, tick: u32) -> Option<Triplet> {
        self.triplets.iter().copied().find(|t| (t.start..t.end()).contains(&tick))
    }

    /// Makes room from `a` to `b`: notes there taken out, one running into it cut short
    fn clear(&mut self, a: u32, b: u32) {
        for e in &mut self.events {
            if e.start < a && e.end() > a {
                e.cut_to(a - e.start);
            }
        }
        self.events.retain(|e| e.start < a || e.start >= b);
        // A triplet with nothing left in it goes
        let events = &self.events;
        self.triplets
            .retain(|t| t.end() <= a || t.start >= b || events.iter().any(|e| e.start < t.end() && e.end() > t.start));
    }

    /// Makes room from `a` to `b` for notes that aren't in triplets: any there go whole
    fn clear_straight(&mut self, a: u32, b: u32) {
        let gone: Vec<Triplet> = self.triplets.iter().copied().filter(|t| t.start < b && t.end() > a).collect();
        for t in gone {
            self.triplets.retain(|u| *u != t);
            self.clear(t.start, t.end());
        }
        self.clear(a, b);
    }
}

impl Score {
    pub fn bar(&self) -> u32 {
        self.beats * WHOLE / self.beat_type
    }

    pub fn length(&self) -> u32 {
        self.bars * self.bar()
    }

    /// The end of the last bar with anything in it (at least one)
    pub fn used(&self) -> u32 {
        let last = self.staves.iter().flat_map(|s| &s.events).map(Event::end).max().unwrap_or(0);
        last.div_ceil(self.bar()).max(1) * self.bar()
    }

    fn stave(&mut self, at: usize) -> Result<&mut Stave> {
        self.staves.get_mut(at).ok_or_else(|| "there's no such stave".into())
    }

    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    /// Enough bars to hold up to `end`
    fn reach(&mut self, end: u32) -> Result<()> {
        let bars = end.div_ceil(self.bar());
        if bars > MAX_BARS {
            return Err(format!("that's past bar {MAX_BARS}, the most a score can have"));
        }
        self.bars = self.bars.max(bars);
        Ok(())
    }

    /// Room made at `tick` for a note `length` long as written, and how long it lasts: in a triplet
    /// if it's asked for or there's one there already, and else over whatever's there
    fn make_room(&mut self, stave: usize, tick: u32, length: u32, triplet: bool) -> Result<u32> {
        // (Down to a dotted 32nd, which keeps everything on a grid of 64ths)
        if one_note(length).is_none() || !length.is_multiple_of(6) {
            return Err("that isn't a length a note can have".into());
        }
        let bar = self.bar();
        if tick >= MAX_BARS * bar {
            return Err(format!("that's past bar {MAX_BARS}, the most a score can have"));
        }
        let s = self.stave(stave)?;
        let inside = s.triplet_at(tick);
        let grid = inside.map_or(tick % 6, |t| (tick - t.start) % 4);
        if grid != 0 {
            return Err("a note can't start there: it's between the beats' divisions".into());
        }
        // Straight from a triplet's start: in place of it. Further in, a note joins it.
        let lasts = if triplet || inside.is_some_and(|t| t.start != tick) {
            let lasts = length / 3 * 2;
            let t = match inside {
                Some(t) => t,
                None => {
                    let t = Triplet { start: tick, unit: length };
                    if one_note(length).is_none_or(|(_, dots)| dots > 0) {
                        return Err("a triplet starts with a note that isn't dotted".into());
                    }
                    if tick % bar + 2 * length > bar {
                        return Err("a triplet that long doesn't fit in what's left of the bar".into());
                    }
                    s.clear_straight(t.start, t.end());
                    s.triplets.push(t);
                    s.triplets.sort_by_key(|t| t.start);
                    t
                }
            };
            if tick + lasts > t.end() {
                return Err("that's longer than what's left of the triplet".into());
            }
            // (Not `clear`: the triplet just made is empty, and stays)
            for e in &mut s.events {
                if e.start < tick && e.end() > tick {
                    e.cut_to(tick - e.start);
                }
            }
            s.events.retain(|e| e.start < tick || e.start >= tick + lasts);
            lasts
        } else {
            s.clear_straight(tick, tick + length);
            length
        };
        self.reach(tick + lasts)?;
        Ok(lasts)
    }

    /// Makes an edit. If it can't be, the score may be half changed: the caller keeps the one before.
    pub fn edit(&mut self, edit: Edit) -> Result<Done> {
        match edit {
            Edit::Put { stave, tick, length, triplet, pitches } => {
                if pitches.iter().any(|p| !p.valid()) {
                    return Err("that note's too high or too low".into());
                }
                let lasts = self.make_room(stave, tick, length, triplet)?;
                let mut event = None;
                if !pitches.is_empty() {
                    let id = self.id();
                    let mut e = Event { id, start: tick, parts: vec![lasts], pitches };
                    e.tidy();
                    let s = self.stave(stave)?;
                    s.events.push(e);
                    s.events.sort_by_key(|e| e.start);
                    event = Some(id);
                }
                Ok(Done { tick: Some(tick + lasts), event })
            }
            Edit::Chord { stave, event, pitch } => {
                if !pitch.valid() {
                    return Err("that note's too high or too low".into());
                }
                let e = self.event(stave, event)?;
                e.pitches.push(pitch);
                e.tidy();
                Ok(Done { tick: None, event: Some(event) })
            }
            Edit::Tie { stave, event, length, triplet } => {
                let end = self.event(stave, event)?.end();
                let lasts = self.make_room(stave, end, length, triplet)?;
                // (Making room for a straight note can take out a whole triplet, this note with it)
                self.event(stave, event).map_err(|_| "that would tie over its own triplet")?.parts.push(lasts);
                Ok(Done { tick: Some(end + lasts), event: Some(event) })
            }
            Edit::Shift { range, semitones, steps } => {
                let key = self.key;
                self.each(range, |e| {
                    for p in &mut e.pitches {
                        // Whole octaves keep their spelling
                        *p = if semitones % 12 == 0 && semitones != 0 {
                            Pitch { oct: p.oct.saturating_add((semitones / 12) as i8), ..*p }
                        } else if semitones != 0 {
                            p.shifted(semitones, key)
                        } else {
                            p.stepped(steps, key)
                        };
                    }
                    e.tidy();
                    e.pitches.iter().all(|p| p.valid())
                })
                .then_some(Done::default())
                .ok_or_else(|| "that would be too high or too low".into())
            }
            Edit::Respell { range } => {
                self.each(range, |e| {
                    for p in &mut e.pitches {
                        *p = p.respelt();
                    }
                    e.tidy();
                    true
                });
                Ok(Done::default())
            }
            Edit::Clear { range } => {
                for s in self.staves.iter_mut().take(range.s1.saturating_add(1)).skip(range.s0) {
                    s.clear(range.t0, range.t1);
                }
                Ok(Done::default())
            }
            Edit::Paste { stave, tick, clip } => self.paste(stave, tick, clip),
            Edit::Bars { bars } => {
                if !(1..=MAX_BARS).contains(&bars) {
                    return Err(format!("a score has from 1 to {MAX_BARS} bars"));
                }
                self.bars = bars;
                let end = self.length();
                for s in &mut self.staves {
                    s.clear(end, u32::MAX);
                }
                Ok(Done::default())
            }
            Edit::Set { title, bpm, time, key } => {
                if let Some(title) = title {
                    self.title = title;
                }
                if let Some(bpm) = bpm {
                    if !(20.0..=400.0).contains(&bpm) {
                        return Err("the tempo can be from 20 to 400".into());
                    }
                    self.bpm = bpm;
                }
                if let Some(key) = key {
                    if !(-7..=7).contains(&key) {
                        return Err("a key has up to 7 sharps or flats".into());
                    }
                    self.key = key;
                }
                if let Some((beats, beat_type)) = time {
                    if !(1..=15).contains(&beats) || ![2, 4, 8, 16].contains(&beat_type) {
                        return Err("that time signature isn't one it can do".into());
                    }
                    let end = self.length();
                    (self.beats, self.beat_type) = (beats, beat_type);
                    self.bars = end.div_ceil(self.bar()).max(1);
                    let bar = self.bar();
                    if self.staves.iter().flat_map(|s| &s.triplets).any(|t| t.start / bar != (t.end() - 1) / bar) {
                        return Err("a triplet would be split across a barline in that time signature".into());
                    }
                }
                Ok(Done::default())
            }
            Edit::AddStave { name, instrument, clef } => {
                if self.staves.len() >= 32 {
                    return Err("32 staves is the most for now".into());
                }
                let id = self.id();
                self.staves.push(Stave {
                    id,
                    name,
                    instrument,
                    clef,
                    volume: 0.8,
                    mute: false,
                    solo: false,
                    events: Vec::new(),
                    triplets: Vec::new(),
                });
                Ok(Done::default())
            }
            Edit::RemoveStave { stave } => {
                self.stave(stave)?;
                if self.staves.len() == 1 {
                    return Err("a score needs a stave".into());
                }
                self.staves.remove(stave);
                Ok(Done::default())
            }
            Edit::MoveStave { stave, to } => {
                self.stave(stave)?;
                let s = self.staves.remove(stave);
                self.staves.insert(to.min(self.staves.len()), s);
                Ok(Done::default())
            }
            Edit::SetStave { stave, name, instrument, clef } => {
                let s = self.stave(stave)?;
                if let Some(name) = name {
                    s.name = name;
                }
                if let Some(instrument) = instrument {
                    s.instrument = instrument;
                }
                if let Some(clef) = clef {
                    s.clef = clef;
                }
                Ok(Done::default())
            }
        }
    }

    fn event(&mut self, stave: usize, id: u32) -> Result<&mut Event> {
        self.stave(stave)?.events.iter_mut().find(|e| e.id == id).ok_or_else(|| "that note's gone".into())
    }

    /// Does `f` to every note starting in a range; whether it was true of them all
    fn each(&mut self, r: Range, mut f: impl FnMut(&mut Event) -> bool) -> bool {
        let staves = self.staves.iter_mut().take(r.s1.saturating_add(1)).skip(r.s0);
        staves.flat_map(|s| &mut s.events).filter(|e| (r.t0..r.t1).contains(&e.start)).all(&mut f)
    }

    fn paste(&mut self, stave: usize, tick: u32, clip: Clip) -> Result<Done> {
        let bar = self.bar();
        let end = tick.checked_add(clip.length).ok_or("that's too long to paste")?;
        self.stave(stave)?;
        self.reach(end)?;
        // (More staves copied than there are from here down: the rest are left out)
        for (i, from) in clip.staves.into_iter().enumerate().take(self.staves.len() - stave) {
            let mut events = Vec::new();
            for e in from.events {
                let length = e.parts.iter().try_fold(0u32, |a, p| a.checked_add(*p));
                let fits = length.and_then(|l| l.checked_add(e.start)).is_some_and(|l| l <= clip.length);
                if !fits || e.parts.contains(&0) || e.pitches.is_empty() || e.pitches.iter().any(|p| !p.valid()) {
                    return Err("what was copied isn't right".into());
                }
                events.push(Event { id: self.id(), start: tick + e.start, parts: e.parts, pitches: e.pitches });
            }
            let s = &mut self.staves[stave + i];
            s.clear_straight(tick, end);
            for t in from.triplets {
                if t.start + 2 * t.unit > clip.length {
                    return Err("that cuts a triplet in half".into());
                }
                let t = Triplet { start: tick + t.start, unit: t.unit };
                if t.start / bar != (t.end() - 1) / bar {
                    return Err("a triplet would go across a barline there".into());
                }
                s.triplets.push(t);
            }
            s.triplets.sort_by_key(|t| t.start);
            s.events.extend(events);
            s.events.sort_by_key(|e| e.start);
        }
        Ok(Done { tick: Some(end), event: None })
    }

    /// Whether a score read from a file makes sense, before anything's made from it
    pub fn check(&self) -> Result<()> {
        let fine = (1..=15).contains(&self.beats)
            && [2, 4, 8, 16].contains(&self.beat_type)
            && (1..=MAX_BARS).contains(&self.bars)
            && (20.0..=400.0).contains(&self.bpm)
            && (-7..=7).contains(&self.key)
            && !self.staves.is_empty();
        if !fine {
            return Err("its tempo, time, key, bars or staves aren't right".into());
        }
        for s in &self.staves {
            let mut at = 0;
            for e in &s.events {
                let long =
                    e.parts.iter().try_fold(e.start, |a, p| a.checked_add(*p)).is_some_and(|l| l <= self.length());
                if !long || e.start < at || e.parts.is_empty() || e.parts.contains(&0) {
                    return Err(format!("the notes of \"{}\" overlap or go past the end", s.name));
                }
                if e.pitches.is_empty() || e.pitches.iter().any(|p| !p.valid()) {
                    return Err(format!("\"{}\" has a note that's too high or too low", s.name));
                }
                at = e.end();
            }
            let mut at = 0;
            for t in &s.triplets {
                let whole = one_note(t.unit).is_some_and(|(_, dots)| dots == 0) && t.start <= self.length();
                if !whole
                    || t.start < at
                    || t.end() > self.length()
                    || t.start / self.bar() != (t.end() - 1) / self.bar()
                {
                    return Err(format!("the triplets of \"{}\" overlap or go across a barline", s.name));
                }
                at = t.end();
            }
        }
        Ok(())
    }

    /// A score to start from: a bass and a lead
    pub fn new() -> Score {
        let mut s = Score {
            title: "Untitled".into(),
            bpm: 100.0,
            beats: 4,
            beat_type: 4,
            key: 0,
            bars: 8,
            staves: Vec::new(),
            next_id: 0,
        };
        for (name, instrument, clef) in
            [("Lead", "lead_soft", Clef::Treble), ("Bass", "ebass_finger", Clef::BassGuitar)]
        {
            s.edit(Edit::AddStave { name: name.into(), instrument: instrument.into(), clef }).expect("a stave");
        }
        s
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn p(name: &str) -> Pitch {
        let b = name.as_bytes();
        let alter = match &name[1..name.len() - 1] {
            "#" => 1,
            "b" => -1,
            _ => 0,
        };
        Pitch {
            step: b"cdefgab".iter().position(|c| *c == b[0]).unwrap() as u8,
            alter,
            oct: (b[b.len() - 1] - b'0') as i8,
        }
    }

    pub fn put(s: &mut Score, stave: usize, tick: u32, length: u32, triplet: bool, name: &str) -> Result<Done> {
        let pitches = if name.is_empty() { vec![] } else { vec![p(name)] };
        s.edit(Edit::Put { stave, tick, length, triplet, pitches })
    }

    fn spans(s: &Score) -> Vec<(u32, u32)> {
        s.staves[0].events.iter().map(|e| (e.start, e.length())).collect()
    }

    #[test]
    fn pitches() {
        assert_eq!((p("c4").midi(), p("a4").midi(), p("f#5").midi(), p("bb3").midi()), (60, 69, 78, 58));
        // Up from F in C: sharp; down from B: flat; into the key when it has the note
        assert_eq!(p("f4").shifted(1, 0), p("f#4"));
        assert_eq!(p("b4").shifted(-1, 0), p("bb4"));
        assert_eq!(p("a4").shifted(1, -1), p("bb4"));
        assert_eq!(p("b3").shifted(1, 0), p("c4"));
        // Round the octave when it's spelt over it: C flat and B sharp
        assert_eq!(p("bb3").shifted(1, -6), p("cb4"));
        assert_eq!(p("cb4").midi(), 59);
        // Both names, there and back
        for (a, b) in [("g#4", "ab4"), ("c#4", "db4"), ("b3", "cb4"), ("e4", "fb4"), ("b#3", "c4"), ("f4", "e#4")] {
            assert_eq!((p(a).respelt(), p(b).respelt(), p(a).midi()), (p(b), p(a), p(b).midi()), "{a} {b}");
        }
        assert_eq!(p("d4").respelt(), p("d4"));
        assert_eq!(p("e4").stepped(1, 1), p("f#4"));
        assert_eq!(key_alter(1, 3), 1);
        assert_eq!((key_alter(-2, 6), key_alter(-2, 2), key_alter(-2, 5)), (-1, -1, 0));
    }

    #[test]
    fn a_note_goes_over_whats_there() {
        let mut s = Score::new();
        put(&mut s, 0, 0, 192, false, "c4").unwrap();
        put(&mut s, 0, 192, 96, false, "d4").unwrap();
        // Half way through the first: it's cut short
        let done = put(&mut s, 0, 96, 48, false, "e4").unwrap();
        assert_eq!(done.tick, Some(144));
        assert_eq!(spans(&s), [(0, 96), (96, 48), (192, 96)]);
        // A rest over the lot
        put(&mut s, 0, 0, 384, false, "").unwrap();
        assert_eq!(spans(&s), []);
    }

    #[test]
    fn triplets() {
        let mut s = Score::new();
        let mut at = 0;
        for n in ["c4", "d4", "e4"] {
            at = put(&mut s, 0, at, 48, true, n).unwrap().tick.unwrap();
        }
        assert_eq!(at, 96);
        assert_eq!(spans(&s), [(0, 32), (32, 32), (64, 32)]);
        assert_eq!(s.staves[0].triplets, [Triplet { start: 0, unit: 48 }]);
        // A quarter and an eighth in an eighth triplet
        put(&mut s, 0, 0, 96, true, "g4").unwrap();
        assert_eq!(spans(&s), [(0, 64), (64, 32)]);
        // Too long for what's left of it
        assert!(put(&mut s.clone(), 0, 64, 96, true, "g4").is_err());
        // Straight, from its start: the triplet goes
        put(&mut s, 0, 0, 48, false, "a4").unwrap();
        assert_eq!((spans(&s), s.staves[0].triplets.len()), (vec![(0, 48)], 0));
        // Not across a barline
        assert!(put(&mut s, 0, 288, 96, true, "c4").is_err());
        // Its rests alone don't keep one once its notes are cleared
        put(&mut s, 0, 96, 48, true, "c4").unwrap();
        s.edit(Edit::Clear { range: Range { s0: 0, s1: 0, t0: 96, t1: 192 } }).unwrap();
        assert!(s.staves[0].triplets.is_empty());
    }

    #[test]
    fn ties_keep_what_was_entered_and_add_bars() {
        let mut s = Score::new();
        s.edit(Edit::Bars { bars: 1 }).unwrap();
        let e = put(&mut s, 0, 288, 96, false, "c4").unwrap().event.unwrap();
        let done = s.edit(Edit::Tie { stave: 0, event: e, length: 48, triplet: false }).unwrap();
        assert_eq!((done.tick, s.bars), (Some(432), 2));
        assert_eq!(s.staves[0].events[0].parts, [96, 48]);
    }

    #[test]
    fn pasting() {
        let mut s = Score::new();
        put(&mut s, 0, 0, 48, true, "c4").unwrap();
        let clip = || Clip {
            length: 384,
            staves: vec![ClipStave {
                events: vec![ClipEvent { start: 0, parts: vec![32], pitches: vec![p("c4")] }],
                triplets: vec![Triplet { start: 0, unit: 48 }],
            }],
        };
        s.edit(Edit::Paste { stave: 1, tick: 384 * 9, clip: clip() }).unwrap();
        assert_eq!((s.bars, s.staves[1].events[0].start), (10, 384 * 9));
        // Half a beat before a barline, the triplet won't go
        assert!(s.clone().edit(Edit::Paste { stave: 1, tick: 336, clip: clip() }).is_err());
        s.check().unwrap();
    }

    #[test]
    fn six_eight() {
        let mut s = Score::new();
        s.edit(Edit::Set { title: None, bpm: None, time: Some((6, 8)), key: None }).unwrap();
        assert_eq!((s.bar(), s.bars), (288, 11));
    }
}
