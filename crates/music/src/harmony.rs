//! What chord a song's on, for sounds that should land in key: a song's `harmony` pattern, read
//! once when it's compiled into a table, so the game can ask without running the pattern.

use crate::pattern::{Pattern, Span, order};

/// The most bars of a song's `harmony` read, and chords kept: it repeats after
const MAX_BARS: f64 = 1024.0;
const MAX_CHORDS: usize = 8192;

/// A song's chords over its length, repeating
#[derive(Clone, Debug, Default)]
pub struct Harmony {
    /// Start and end, in cycles (bars), and the MIDI notes sounding
    chords: Vec<(f64, f64, Vec<f64>)>,
    period: f64,
}

/// How a sound chooses its note from the chord
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tune {
    /// As it's written
    Fixed,
    /// The chord's root, in the octave nearest this note
    Root(f64),
    /// One chord note, the next each time (`count`), upward from nearest this note
    Climb(f64),
    /// Every note of the chord, upward from nearest this note, `gap` seconds apart
    Chord(f64, f64),
}

/// The note with `note`'s pitch class nearest `around`
fn nearest(note: f64, around: f64) -> f64 {
    around + (note - around + 6.0).rem_euclid(12.0) - 6.0
}

impl Harmony {
    /// From a pattern's first `bars` (at most `MAX_BARS`, and `MAX_CHORDS` chords)
    pub(crate) fn from_pattern(pattern: &Pattern, bars: f64) -> Harmony {
        let bars = if bars.is_finite() { bars.min(MAX_BARS) } else { MAX_BARS };
        let (mut events, _) = pattern.query_within(Span::new(0.0, bars), 1_000_000);
        events.sort_by(|a, b| order(a.whole.start, b.whole.start).then(order(a.whole.end, b.whole.end)));
        // The notes starting and ending together are a chord
        let mut chords: Vec<(f64, f64, Vec<f64>)> = Vec::new();
        for group in events.chunk_by(|a, b| a.whole == b.whole) {
            let mut notes: Vec<f64> = group.iter().map(|e| e.note).collect();
            notes.sort_by(f64::total_cmp);
            notes.dedup();
            chords.push((group[0].whole.start, group[0].whole.end, notes));
        }
        chords.truncate(MAX_CHORDS);
        Harmony { chords, period: bars }
    }

    /// The notes sounding at a cycle (bars from the song's start): lowest first, none if the
    /// song has no `harmony`
    pub fn at(&self, cycle: f64) -> &[f64] {
        if self.period <= 0.0 {
            return &[];
        }
        let cycle = cycle.rem_euclid(self.period);
        self.chords.iter().find(|c| c.0 <= cycle && cycle < c.1).map_or(&[], |c| c.2.as_slice())
    }

    /// (MIDI note, seconds later) for each note a sound should play. An empty result means play
    /// it as written: there's no chord to follow
    pub fn notes(&self, cycle: f64, tune: Tune, count: usize) -> Vec<(f64, f64)> {
        let chord = self.at(cycle);
        if chord.is_empty() {
            return Vec::new();
        }
        // The chord's distinct pitches, upward from nearest `around`
        let upward = |around: f64| {
            let mut notes: Vec<f64> = chord.iter().map(|n| nearest(*n, around)).collect();
            notes.sort_by(f64::total_cmp);
            notes.dedup();
            notes
        };
        match tune {
            Tune::Fixed => Vec::new(),
            Tune::Root(around) => vec![(nearest(chord[0], around), 0.0)],
            Tune::Climb(around) => {
                let notes = upward(around);
                vec![(notes[count % notes.len()], 0.0)]
            }
            Tune::Chord(around, gap) => {
                upward(around).into_iter().enumerate().map(|(i, n)| (n, i as f64 * gap)).collect()
            }
        }
    }
}
