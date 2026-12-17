//! Patterns, as TidalCycles has them: a pattern is a function from a span of time (in cycles;
//! a cycle is a bar) to the events in it. Everything that changes a pattern (`fast`, `rev`,
//! `every`, ...) makes a new function from the old, so patterns are infinite, cheap and pure.

use std::cell::Cell;
use std::sync::Arc;

/// A span of time in cycles, from `start` up to (not including) `end`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}

impl Span {
    pub fn new(start: f64, end: f64) -> Span {
        Span { start, end }
    }

    fn overlaps(&self, other: &Span) -> bool {
        self.start < other.end && other.start < self.end
    }

    fn intersect(&self, other: &Span) -> Option<Span> {
        let span = Span::new(self.start.max(other.start), self.end.min(other.end));
        (span.start < span.end).then_some(span)
    }

    fn map(&self, f: impl Fn(f64) -> f64) -> Span {
        Span::new(f(self.start), f(self.end))
    }

    /// The cycles this span touches (each a step of the query's work)
    fn cycles(&self) -> impl Iterator<Item = i64> {
        let first = self.start.floor() as i64;
        let last = (self.end.ceil() as i64).max(first.saturating_add(1));
        (first..last).take_while(|_| charge(1))
    }
}

/// A note: when it is (its whole span), its pitch (MIDI note number, 60 is middle C) and its
/// velocity (0 to 1). `legato` scales how long the note's held within its span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub whole: Span,
    pub note: f64,
    pub vel: f64,
    pub legato: f64,
}

type Query = dyn Fn(Span) -> Vec<Event> + Send + Sync;

/// A pattern: its query, and how many patterns deep it's made (querying it or dropping it
/// goes that deep, so a song's are kept under `MAX_DEPTH`)
#[derive(Clone)]
pub struct Pattern(Arc<Query>, u32);

/// The deepest a song's patterns can be made (patterns of patterns of ...)
pub const MAX_DEPTH: u32 = 1_000;

/// The most a pattern can be sped up (or slowed down) at once, and the most steps a Euclidean
/// rhythm can have
pub const MAX_SPEED: f64 = 1024.0;
pub const MAX_EUCLID_STEPS: i64 = 1024;

/// The work one query can do, counting each pattern asked, each cycle gone through and each
/// note found: past it, a query gives what it has (a pattern sped up a thousand times, a
/// thousand times over, mustn't stall the audio thread). The songs so far need at most a
/// thousand, for a bar.
pub const MAX_WORK: u32 = 20_000;

thread_local! {
    /// Work left in the query going on on this thread, if it's run out, and how deep in it is
    static WORK: Cell<u32> = const { Cell::new(0) };
    static RAN_OUT: Cell<bool> = const { Cell::new(false) };
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Takes `n` from the work left; false (and nothing taken) if there isn't that much
fn charge(n: u32) -> bool {
    let left = WORK.get();
    if left < n {
        RAN_OUT.set(true);
        WORK.set(0);
        return false;
    }
    WORK.set(left - n);
    true
}

impl std::fmt::Debug for Pattern {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "<pattern>")
    }
}

impl Pattern {
    /// A pattern that reads no others
    pub fn new(query: impl Fn(Span) -> Vec<Event> + Send + Sync + 'static) -> Pattern {
        Pattern(Arc::new(query), 1)
    }

    /// A pattern made from others, the deepest `depth` deep
    fn from(depth: u32, query: impl Fn(Span) -> Vec<Event> + Send + Sync + 'static) -> Pattern {
        Pattern(Arc::new(query), depth.saturating_add(1))
    }

    pub fn depth(&self) -> u32 {
        self.1
    }

    /// The events whose spans overlap `span` (as many as `MAX_WORK` allows)
    pub fn query(&self, span: Span) -> Vec<Event> {
        self.query_within(span, MAX_WORK).0
    }

    /// The events whose spans overlap `span`, as many as `work` allows, and whether it ran out
    pub fn query_within(&self, span: Span, work: u32) -> (Vec<Event>, bool) {
        if DEPTH.get() != 0 {
            return (self.query_in(span), false);
        }
        WORK.set(work);
        RAN_OUT.set(false);
        let events = self.query_in(span);
        (events, RAN_OUT.get())
    }

    fn query_in(&self, span: Span) -> Vec<Event> {
        let depth = DEPTH.get();
        // (Patterns can't be made deeper than MAX_DEPTH, but just in case)
        if depth > MAX_DEPTH || !charge(1) {
            return Vec::new();
        }
        DEPTH.set(depth + 1);
        let mut events = (self.0)(span);
        DEPTH.set(depth);
        let left = WORK.get() as usize;
        if events.len() > left {
            events.truncate(left);
            RAN_OUT.set(true);
        }
        WORK.set((left - events.len()) as u32);
        events
    }

    pub fn silence() -> Pattern {
        Pattern::new(|_| Vec::new())
    }

    /// One note filling every cycle
    pub fn pure(note: f64, vel: f64) -> Pattern {
        Pattern::new(move |span| {
            span.cycles()
                .map(|c| Event { whole: Span::new(c as f64, c as f64 + 1.0), note, vel, legato: 1.0 })
                .filter(|e| e.whole.overlaps(&span))
                .collect()
        })
    }

    pub fn stack(pats: Vec<Pattern>) -> Pattern {
        let depth = pats.iter().map(Pattern::depth).max().unwrap_or(0);
        Pattern::from(depth, move |span| pats.iter().flat_map(|p| p.query(span)).collect())
    }

    /// One pattern a cycle, in turn (each sees its own run of cycles: the third time round,
    /// a pattern plays its third cycle)
    pub fn slowcat(pats: Vec<Pattern>) -> Pattern {
        if pats.is_empty() {
            return Pattern::silence();
        }
        let n = pats.len() as i64;
        let depth = pats.iter().map(Pattern::depth).max().unwrap_or(0);
        Pattern::from(depth, move |span| {
            let mut out = Vec::new();
            for c in span.cycles() {
                let Some(sub) = span.intersect(&Span::new(c as f64, c as f64 + 1.0)) else { continue };
                let shift = (c - c.div_euclid(n)) as f64;
                let pat = &pats[c.rem_euclid(n) as usize];
                for mut e in pat.query(sub.map(|t| t - shift)) {
                    e.whole = e.whole.map(|t| t + shift);
                    out.push(e);
                }
            }
            out
        })
    }

    /// All the patterns squeezed into each cycle, one after another
    pub fn fastcat(pats: Vec<Pattern>) -> Pattern {
        let n = pats.len() as f64;
        Pattern::slowcat(pats).fast(n)
    }

    /// Patterns squeezed into each cycle, each taking a share of it by its weight
    pub fn timecat(steps: Vec<(f64, Pattern)>) -> Pattern {
        let total: f64 = steps.iter().map(|(w, _)| w).sum();
        if total <= 0.0 {
            return Pattern::silence();
        }
        let mut at = 0.0;
        let parts = steps
            .into_iter()
            .map(|(w, p)| {
                let part = p.compress(at / total, (at + w) / total);
                at += w;
                part
            })
            .collect();
        Pattern::stack(parts)
    }

    /// Each cycle squeezed into the part of the cycle from `b` to `e` (fractions of it)
    pub fn compress(&self, b: f64, e: f64) -> Pattern {
        if !(0.0..1.0).contains(&b) || e <= b || e > 1.0 {
            return Pattern::silence();
        }
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut out = Vec::new();
            for c in span.cycles() {
                let cf = c as f64;
                let window = Span::new(cf + b, cf + e);
                let Some(sub) = span.intersect(&window) else { continue };
                let inner = sub.map(|t| cf + (t - cf - b) / (e - b));
                for mut ev in p.query(inner) {
                    ev.whole = ev.whole.map(|t| cf + b + (t - cf) * (e - b));
                    if ev.whole.overlaps(&sub) {
                        out.push(ev);
                    }
                }
            }
            out
        })
    }

    /// Played `factor` times as fast (a song's asked for at most `MAX_SPEED`, but `fastcat`
    /// goes as fast as it has patterns)
    pub fn fast(&self, factor: f64) -> Pattern {
        if factor <= 0.0 || !factor.is_finite() {
            return Pattern::silence();
        }
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut events = p.query(span.map(|t| t * factor));
            for e in &mut events {
                e.whole = e.whole.map(|t| t / factor);
            }
            events
        })
    }

    pub fn slow(&self, factor: f64) -> Pattern {
        self.fast(1.0 / factor)
    }

    /// Moved later by `t` cycles
    pub fn late(&self, t: f64) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut events = p.query(span.map(|x| x - t));
            for e in &mut events {
                e.whole = e.whole.map(|x| x + t);
            }
            events
        })
    }

    /// The first `n` cycles, over and over
    pub fn looping(&self, n: f64) -> Pattern {
        if n <= 0.0 || !n.is_finite() {
            return Pattern::silence();
        }
        let n = n.max(1.0 / MAX_SPEED);
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut out = Vec::new();
            let first = (span.start / n).floor() as i64;
            let last = (span.end / n).ceil() as i64;
            for k in (first..last).take_while(|_| charge(1)) {
                let base = k as f64 * n;
                let Some(sub) = span.intersect(&Span::new(base, base + n)) else { continue };
                for mut e in p.query(sub.map(|t| t - base)) {
                    if e.whole.start >= 0.0 && e.whole.start < n {
                        e.whole = e.whole.map(|t| t + base);
                        out.push(e);
                    }
                }
            }
            out
        })
    }

    /// Notes at exact times, repeating every `bars` cycles (a piano roll): each is its start
    /// and end in cycles from the loop's start, its note and velocity. A note starting at or
    /// after the loop's end isn't played, and one running past it is cut there, so each pass
    /// is what the roll shows. Notes may overlap.
    pub fn roll(bars: f64, notes: Vec<(f64, f64, f64, f64)>) -> Pattern {
        if bars <= 0.0 || !bars.is_finite() {
            return Pattern::silence();
        }
        let mut notes: Vec<(f64, f64, f64, f64)> = notes
            .into_iter()
            .filter(|n| n.0 >= 0.0 && n.0 < bars && n.1 > n.0)
            .map(|(s, e, note, vel)| (s, e.min(bars), note, vel))
            .collect();
        notes.sort_by(|a, b| order(a.0, b.0).then(order(a.2, b.2)));
        // The latest end of any note up to each: a long roll's notes already over are skipped at
        // once, not looked through for every block
        let mut latest = 0.0f64;
        let over_by: Arc<[f64]> = notes
            .iter()
            .map(|n| {
                latest = latest.max(n.1);
                latest
            })
            .collect();
        let notes: Arc<[(f64, f64, f64, f64)]> = notes.into();
        Pattern::new(move |span| {
            let mut out = Vec::new();
            let first = (span.start / bars).floor() as i64;
            let last = ((span.end / bars).ceil() as i64).max(first.saturating_add(1));
            for k in (first..last).take_while(|_| charge(1)) {
                let base = k as f64 * bars;
                // (Sorted by start: none from here on starts before the span's end)
                let upto = notes.partition_point(|n| base + n.0 < span.end);
                let from = over_by.partition_point(|end| base + end < span.start).min(upto);
                for &(s, e, note, vel) in &notes[from..upto] {
                    let whole = Span::new(base + s, base + e);
                    if whole.overlaps(&span) {
                        out.push(Event { whole, note, vel, legato: 1.0 });
                    }
                }
            }
            out
        })
    }

    /// Only the notes starting from cycle `from` up to (not including) `to`
    pub fn between(&self, from: f64, to: f64) -> Pattern {
        self.filter(move |e| e.whole.start >= from && e.whole.start < to)
    }

    /// Each cycle backwards
    pub fn rev(&self) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut out = Vec::new();
            for c in span.cycles() {
                let cf = c as f64;
                let Some(sub) = span.intersect(&Span::new(cf, cf + 1.0)) else { continue };
                let mirror = |t: f64| 2.0 * cf + 1.0 - t;
                for mut e in p.query(Span::new(mirror(sub.end), mirror(sub.start))) {
                    e.whole = Span::new(mirror(e.whole.end), mirror(e.whole.start));
                    out.push(e);
                }
            }
            out
        })
    }

    /// `other` every `n`th cycle (starting with the first), this pattern otherwise
    pub fn every(&self, n: i64, other: Pattern) -> Pattern {
        let p = self.clone();
        let n = n.max(1);
        Pattern::from(self.depth().max(other.depth()), move |span| {
            let mut out = Vec::new();
            for c in span.cycles() {
                let Some(sub) = span.intersect(&Span::new(c as f64, c as f64 + 1.0)) else { continue };
                let pat = if c.rem_euclid(n) == 0 { &other } else { &p };
                out.extend(pat.query(sub));
            }
            out
        })
    }

    pub fn map(&self, f: impl Fn(&mut Event) + Send + Sync + 'static) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut events = p.query(span);
            for e in &mut events {
                f(e);
            }
            events
        })
    }

    pub fn filter(&self, f: impl Fn(&Event) -> bool + Send + Sync + 'static) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth(), move |span| p.query(span).into_iter().filter(|e| f(e)).collect())
    }

    /// The notes of `self` where `structure` has events, with its timing: for each of its
    /// events, every note of `self` sounding as it starts
    pub fn restructure(&self, structure: Pattern) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth().max(structure.depth()), move |span| {
            let mut out = Vec::new();
            for s in structure.query(span) {
                let at = s.whole.start;
                for e in p.query(Span::new(at, at + 1e-9)) {
                    if e.whole.start <= at && at < e.whole.end {
                        out.push(Event { whole: s.whole, vel: e.vel * s.vel, ..e });
                    }
                }
            }
            out
        })
    }

    /// Notes that start together (a chord) played one after another across their span
    pub fn arp(&self, mode: ArpMode) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut events = p.query(span);
            events.sort_by(|a, b| {
                order(a.whole.start, b.whole.start).then(order(a.whole.end, b.whole.end)).then(order(a.note, b.note))
            });
            let mut out = Vec::new();
            for group in events.chunk_by(|a, b| a.whole == b.whole) {
                let mut notes: Vec<&Event> = group.iter().collect();
                match mode {
                    ArpMode::Up => {}
                    ArpMode::Down => notes.reverse(),
                    ArpMode::UpDown => {
                        let down: Vec<&Event> =
                            notes.iter().rev().skip(1).take(notes.len().saturating_sub(2)).copied().collect();
                        notes.extend(down);
                    }
                }
                let w = group[0].whole;
                let step = (w.end - w.start) / notes.len() as f64;
                for (i, e) in notes.into_iter().enumerate() {
                    let whole = Span::new(w.start + step * i as f64, w.start + step * (i + 1) as f64);
                    if whole.overlaps(&span) {
                        out.push(Event { whole, ..*e });
                    }
                }
            }
            out
        })
    }

    /// The lowest note of each chord
    pub fn root(&self) -> Pattern {
        let p = self.clone();
        Pattern::from(self.depth(), move |span| {
            let mut events = p.query(span);
            events.sort_by(|a, b| {
                order(a.whole.start, b.whole.start).then(order(a.whole.end, b.whole.end)).then(order(a.note, b.note))
            });
            events.dedup_by(|b, a| a.whole == b.whole);
            events
        })
    }

    /// Drops each note with probability `amount`, the same ones every time (by `seed`)
    pub fn degrade(&self, amount: f64, seed: u64) -> Pattern {
        self.filter(move |e| hash01(e.whole.start, e.note, seed) >= amount)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ArpMode {
    Up,
    Down,
    UpDown,
}

/// Numbers in order, as `partial_cmp` has them, but never failing: a NaN (there shouldn't be
/// one) goes at an end rather than panicking (-0 is 0, as `partial_cmp` has it)
pub(crate) fn order(a: f64, b: f64) -> std::cmp::Ordering {
    (a + 0.0).total_cmp(&(b + 0.0))
}

/// A number from 0 to 1 from a time, a note and a seed: deterministic "randomness"
pub fn hash01(t: f64, note: f64, seed: u64) -> f64 {
    let mut h =
        (t * 9973.0).round().to_bits() ^ note.to_bits().rotate_left(17) ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Which of `n` steps a Euclidean rhythm of `k` hits plays (Bjorklund's spacing), turned
/// left by `rot`
pub fn euclid(k: i64, n: i64, rot: i64) -> Vec<bool> {
    if n <= 0 {
        return Vec::new();
    }
    let n = n.min(MAX_EUCLID_STEPS);
    let k = k.clamp(0, n) as usize;
    let mut a: Vec<Vec<bool>> = vec![vec![true]; k];
    let mut b: Vec<Vec<bool>> = vec![vec![false]; n as usize - k];
    while b.len() > 1 && !a.is_empty() {
        let m = a.len().min(b.len());
        let joined: Vec<Vec<bool>> = (0..m).map(|i| [a[i].clone(), b[i].clone()].concat()).collect();
        let rest = if a.len() > m { a[m..].to_vec() } else { b[m..].to_vec() };
        a = joined;
        b = rest;
    }
    let steps: Vec<bool> = a.concat().into_iter().chain(b.concat()).collect();
    let rot = rot.rem_euclid(n);
    (0..n).map(|i| steps[((i + rot) % n) as usize]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(p: &Pattern, span: Span) -> Vec<(f64, f64)> {
        let mut v: Vec<(f64, f64)> = p.query(span).iter().map(|e| (e.whole.start, e.note)).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    }

    #[test]
    fn fastcat_and_slowcat() {
        let p = Pattern::fastcat(vec![Pattern::pure(60.0, 1.0), Pattern::pure(62.0, 1.0)]);
        assert_eq!(starts(&p, Span::new(0.0, 1.0)), vec![(0.0, 60.0), (0.5, 62.0)]);
        let p = Pattern::slowcat(vec![Pattern::pure(60.0, 1.0), Pattern::pure(62.0, 1.0)]);
        assert_eq!(starts(&p, Span::new(0.0, 3.0)), vec![(0.0, 60.0), (1.0, 62.0), (2.0, 60.0)]);
    }

    #[test]
    fn rev_and_arp() {
        let p = Pattern::fastcat(vec![Pattern::pure(1.0, 1.0), Pattern::pure(2.0, 1.0), Pattern::pure(3.0, 1.0)]);
        let r: Vec<f64> = starts(&p.rev(), Span::new(0.0, 1.0)).iter().map(|x| x.1).collect();
        assert_eq!(r, vec![3.0, 2.0, 1.0]);
        let chord = Pattern::stack(vec![Pattern::pure(64.0, 1.0), Pattern::pure(60.0, 1.0), Pattern::pure(67.0, 1.0)]);
        assert_eq!(starts(&chord.arp(ArpMode::Up), Span::new(0.0, 1.0)).len(), 3);
        assert_eq!(starts(&chord.arp(ArpMode::Up), Span::new(0.4, 0.5)), vec![(1.0 / 3.0, 64.0)]);
    }

    #[test]
    fn loops_and_bars() {
        let p = Pattern::slowcat((0..8).map(|i| Pattern::pure(i as f64, 1.0)).collect());
        let notes: Vec<f64> = starts(&p.looping(3.0), Span::new(0.0, 7.0)).iter().map(|x| x.1).collect();
        assert_eq!(notes, vec![0.0, 1.0, 2.0, 0.0, 1.0, 2.0, 0.0]);
        let notes: Vec<f64> = starts(&p.between(2.0, 4.0), Span::new(0.0, 8.0)).iter().map(|x| x.1).collect();
        assert_eq!(notes, vec![2.0, 3.0]);
    }

    /// A NaN can't be written now, but if one got in, sorting notes wouldn't panic
    #[test]
    fn nans_sort_without_panicking() {
        let chord = Pattern::stack(vec![Pattern::pure(f64::NAN, 1.0), Pattern::pure(60.0, 1.0)]);
        assert_eq!(chord.arp(ArpMode::UpDown).query(Span::new(0.0, 1.0)).len(), 2);
        assert_eq!(chord.root().query(Span::new(0.0, 1.0)).len(), 1);
    }

    /// A roll's notes: (start, end, note, velocity) of each overlapping the span
    fn roll_notes(p: &Pattern, span: Span) -> Vec<(f64, f64, f64, f64)> {
        let mut v: Vec<_> = p.query(span).iter().map(|e| (e.whole.start, e.whole.end, e.note, e.vel)).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    }

    #[test]
    fn roll_exact_times_and_overlaps() {
        // In cycles: a long c4 with an e4 over it, a short g4 later
        let p = Pattern::roll(1.0, vec![(0.0, 0.75, 60.0, 0.8), (0.125, 0.375, 64.0, 0.5), (0.8, 0.9, 67.0, 1.0)]);
        assert_eq!(
            roll_notes(&p, Span::new(0.0, 1.0)),
            vec![(0.0, 0.75, 60.0, 0.8), (0.125, 0.375, 64.0, 0.5), (0.8, 0.9, 67.0, 1.0)]
        );
        // A span in the middle of the long note still sees it (and the one over it)
        assert_eq!(roll_notes(&p, Span::new(0.3, 0.31)), vec![(0.0, 0.75, 60.0, 0.8), (0.125, 0.375, 64.0, 0.5)]);
        // Two the same at once both play
        let p = Pattern::roll(1.0, vec![(0.0, 0.5, 60.0, 1.0), (0.0, 0.25, 60.0, 0.5)]);
        assert_eq!(p.query(Span::new(0.0, 1.0)).len(), 2);
    }

    #[test]
    fn roll_repeats_every_its_bars() {
        let p = Pattern::roll(2.0, vec![(0.5, 1.0, 60.0, 1.0), (1.25, 1.5, 62.0, 1.0)]);
        let starts: Vec<f64> = roll_notes(&p, Span::new(0.0, 6.0)).iter().map(|n| n.0).collect();
        assert_eq!(starts, vec![0.5, 1.25, 2.5, 3.25, 4.5, 5.25]);
        // Asked in small pieces, each note's found where it starts
        let mut found = Vec::new();
        for i in 0..64 {
            let span = Span::new(i as f64 / 16.0, (i + 1) as f64 / 16.0);
            found.extend(p.query(span).into_iter().filter(|e| e.whole.start >= span.start).map(|e| e.whole.start));
        }
        assert_eq!(found, vec![0.5, 1.25, 2.5, 3.25]);
    }

    #[test]
    fn roll_notes_crossing_the_loop_end_are_cut_there() {
        // A one-bar roll: a note from 0.75 for a whole bar stops at the loop's end, and one
        // starting past the end isn't played
        let p = Pattern::roll(1.0, vec![(0.75, 1.75, 60.0, 1.0), (1.5, 2.0, 62.0, 1.0)]);
        assert_eq!(roll_notes(&p, Span::new(0.0, 2.0)), vec![(0.75, 1.0, 60.0, 1.0), (1.75, 2.0, 60.0, 1.0)]);
        // Nothing from one pass sounds into the next
        assert_eq!(roll_notes(&p, Span::new(1.0, 1.5)), vec![]);
    }

    #[test]
    fn euclid_rhythms() {
        let show = |v: Vec<bool>| v.iter().map(|b| if *b { 'x' } else { '.' }).collect::<String>();
        assert_eq!(show(euclid(3, 8, 0)), "x..x..x.");
        assert_eq!(show(euclid(5, 8, 0)), "x.xx.xx.");
    }
}
