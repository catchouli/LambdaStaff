//! Voice leading: a progression's chords each voiced nearest the one before (`voicelead`), so
//! a pad moves as a player's hands would rather than in parallel blocks.
//!
//! The progression (mini-notation) is read once, when the song's compiled: its chords over the
//! bars until it repeats. Each chord can be voiced as any of its inversions (close, or open if
//! it's written `'o`; only the one asked for if it's written `'i`, `'ii` ..., or as a slash
//! chord whose bass is a chord tone), moved by octaves so its notes' middle is within 7
//! semitones of the progression's own middle (its chords as written), so it never drifts up or
//! down. Of all the ways through, the one moving least in all (each note to the nearest of the
//! next chord's, and back, so notes in common stay where they are) is taken, counting the step
//! from the last chord back round to the first: the loop comes round to the same voicing.

use crate::mini::{Chord, parse_chords, placeholder};
use crate::pattern::{Pattern, Span, order};

/// The most bars looked through for where the progression repeats
const LOOK: f64 = 128.0;
/// The longest a progression can be before it repeats (more, and its first `LOOK` bars loop)
const MAX_PERIOD: usize = 64;
/// How far (semitones) a voicing's middle can be from the progression's
const WINDOW: f64 = 7.0;
/// The most notes and chords looked through
const MAX_EVENTS: usize = 50_000;
/// The most chords voiced in a period
const MAX_CHORDS: usize = 4096;

/// `voicelead progression`: the progression with each chord voiced nearest the last
pub fn voicelead(src: &str) -> Result<Pattern, String> {
    let (pattern, chords) = parse_chords(src)?;
    let (mut events, ran_out) = pattern.query_within(Span::new(0.0, LOOK), 1_000_000);
    if ran_out || events.len() > MAX_EVENTS {
        return Err("that progression is too busy to voice-lead".into());
    }
    events.retain(|e| e.whole.start >= 0.0 && e.whole.start < LOOK);
    events.sort_by(|a, b| {
        order(a.whole.start, b.whole.start).then(order(a.whole.end, b.whole.end)).then(order(a.note, b.note))
    });
    let period = period(&events);
    events.retain(|e| e.whole.start < period);

    // The chords in order, and where each is
    let steps: Vec<usize> =
        events.iter().enumerate().filter(|(_, e)| placeholder(e.note).is_some()).map(|(i, _)| i).collect();
    if steps.len() > MAX_CHORDS {
        return Err(format!("a progression voice-led has at most {MAX_CHORDS} chords before it repeats"));
    }
    let written: Vec<&Chord> = steps.iter().map(|&i| &chords[placeholder(events[i].note).unwrap()]).collect();
    let voicings = lead(&written);

    let mut notes = Vec::new();
    for (i, e) in events.iter().enumerate() {
        match steps.iter().position(|&s| s == i) {
            Some(k) => {
                for &n in &voicings[k] {
                    notes.push((e.whole.start, e.whole.end, n as f64, e.vel));
                }
            }
            None => notes.push((e.whole.start, e.whole.end, e.note, e.vel)),
        }
    }
    Ok(Pattern::roll(period, notes))
}

/// The fewest bars after which the events repeat (whole bars, up to `MAX_PERIOD`; `LOOK` if
/// they don't)
fn period(events: &[crate::pattern::Event]) -> f64 {
    let same = |a: &crate::pattern::Event, b: &crate::pattern::Event, p: f64| {
        (a.whole.start + p - b.whole.start).abs() < 1e-9
            && (a.whole.end + p - b.whole.end).abs() < 1e-9
            && a.note == b.note
            && a.vel == b.vel
    };
    for p in 1..=MAX_PERIOD {
        let p = p as f64;
        let early: Vec<_> = events.iter().filter(|e| e.whole.start < LOOK - p).collect();
        let late: Vec<_> = events.iter().filter(|e| e.whole.start >= p).collect();
        if early.len() == late.len() && early.iter().zip(&late).all(|(a, b)| same(a, b, p)) {
            return p;
        }
    }
    LOOK
}

/// The ways a chord can be voiced, in the register around `middle`
fn candidates(chord: &Chord, middle: f64) -> Vec<Vec<i32>> {
    let ks: Vec<usize> = match (chord.bass_tone(), chord.inversion) {
        (Some(k), _) | (None, Some(k)) => vec![k],
        (None, None) => (0..chord.len()).collect(),
    };
    let mut out = Vec::new();
    for k in ks {
        let notes = chord.voiced(k);
        // Each octave it can be moved to with its middle within `WINDOW` of `middle` (one or two)
        let lowest = ((middle - WINDOW - mean(&notes)) / 12.0).ceil() as i32;
        for octave in lowest..lowest + 2 {
            let moved: Vec<i32> = notes.iter().map(|n| n + 12 * octave).collect();
            if (mean(&moved) - middle).abs() <= WINDOW {
                out.push(moved);
            }
        }
    }
    out
}

fn mean(notes: &[i32]) -> f64 {
    notes.iter().map(|&n| n as f64).sum::<f64>() / notes.len().max(1) as f64
}

/// How far the hands move from one voicing to the next: each note to the nearest of the other
/// chord's, both ways (a note held costs nothing)
fn movement(a: &[i32], b: &[i32]) -> f64 {
    let near = |n: i32, other: &[i32]| other.iter().map(|&m| (n - m).abs()).min().unwrap_or(0) as f64;
    a.iter().map(|&n| near(n, b)).sum::<f64>() + b.iter().map(|&n| near(n, a)).sum::<f64>()
}

/// Each chord's voicing, nearest the one before, round the loop
pub fn lead(chords: &[&Chord]) -> Vec<Vec<i32>> {
    if chords.is_empty() {
        return Vec::new();
    }
    let middle = chords.iter().map(|c| mean(&c.notes())).sum::<f64>() / chords.len() as f64;
    let options: Vec<Vec<Vec<i32>>> = chords.iter().map(|c| candidates(c, middle)).collect();
    // A whisker for being nearer the middle, so ties go to the more central voicing
    let pull = |v: &[i32]| (mean(v) - middle).abs() * 1e-3;
    let mut best: Option<(f64, Vec<usize>)> = None;
    // For each way of voicing the first chord, the cheapest way round and back to it
    for first in 0..options[0].len() {
        let mut cost: Vec<f64> = vec![f64::INFINITY; options[0].len()];
        cost[first] = pull(&options[0][first]);
        let mut from: Vec<Vec<usize>> = vec![vec![0; options[0].len()]];
        for i in 1..options.len() {
            let mut next = Vec::with_capacity(options[i].len());
            let mut came = Vec::with_capacity(options[i].len());
            for v in &options[i] {
                let (j, c) = cost
                    .iter()
                    .enumerate()
                    .map(|(j, c)| (j, c + movement(&options[i - 1][j], v)))
                    .min_by(|a, b| order(a.1, b.1).then(a.0.cmp(&b.0)))
                    .unwrap();
                next.push(c + pull(v));
                came.push(j);
            }
            cost = next;
            from.push(came);
        }
        let (last, total) = cost
            .iter()
            .enumerate()
            .map(|(j, c)| (j, c + movement(&options[options.len() - 1][j], &options[0][first])))
            .min_by(|a, b| order(a.1, b.1).then(a.0.cmp(&b.0)))
            .unwrap();
        if best.as_ref().is_none_or(|b| total < b.0 - 1e-9) {
            let mut path = vec![last];
            for i in (1..options.len()).rev() {
                path.push(from[i][*path.last().unwrap()]);
            }
            path.reverse();
            path[0] = first;
            best = Some((total, path));
        }
    }
    let (_, path) = best.unwrap();
    path.into_iter().enumerate().map(|(i, k)| options[i][k].clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chords' notes, a group per chord, in the first `bars`
    fn voiced(src: &str, bars: f64) -> Vec<Vec<i32>> {
        let mut events = voicelead(src).unwrap().query(Span::new(0.0, bars));
        events.retain(|e| e.whole.start >= 0.0);
        events.sort_by(|a, b| order(a.whole.start, b.whole.start).then(order(a.note, b.note)));
        events.chunk_by(|a, b| a.whole == b.whole).map(|g| g.iter().map(|e| e.note as i32).collect()).collect()
    }

    #[test]
    fn i_vi_iv_v_moves_least() {
        // C Am F G: C held through C-Am-F, B and D a step from it on the turn, back round
        let v = voiced("<C Am F G>", 8.0);
        assert_eq!(v[0], vec![48, 52, 55]); // C: C3 E3 G3
        assert_eq!(v[1], vec![48, 52, 57]); // Am: C3 E3 A3 (C and E held)
        assert_eq!(v[2], vec![48, 53, 57]); // F: C3 F3 A3 (C and A held)
        assert_eq!(v[3], vec![47, 50, 55]); // G: B2 D3 G3
        // It wraps: the second time round is the first
        assert_eq!(&v[4..], &v[..4]);
    }

    #[test]
    fn ii_v_i_keeps_common_tones() {
        let v = voiced("<Dm7 G7 Cmaj7>", 3.0);
        assert_eq!(v, vec![vec![53, 57, 60, 62], vec![53, 55, 59, 62], vec![52, 55, 59, 60]]);
        // Every chord moves only a few semitones in all
        for w in v.windows(2) {
            assert!(movement(&w[0], &w[1]) <= 6.0, "{w:?}");
        }
    }

    #[test]
    fn stays_in_its_register_and_wraps() {
        // Round the cycle of fifths, which would climb forever led greedily
        let src = "<C F Bb Eb Ab Db Gb B E A D G>";
        let v = voiced(src, 24.0);
        let middle: f64 = v[..12].iter().map(|c| mean(c)).sum::<f64>() / 12.0;
        for c in &v {
            assert!((mean(c) - middle).abs() <= 7.0, "{c:?} strays from {middle}");
        }
        assert_eq!(&v[12..], &v[..12]);
    }

    #[test]
    fn asked_for_voicings_are_kept() {
        // A first inversion asked for stays one; an open chord stays open; a slash chord keeps
        // its bass lowest
        let v = voiced("<C'i F'o Bb/D G>", 4.0);
        assert_eq!(v[0].iter().min().unwrap().rem_euclid(12), 4);
        assert!(v[1].iter().max().unwrap() - v[1].iter().min().unwrap() > 12);
        assert_eq!(v[2].iter().min().unwrap().rem_euclid(12), 2);
        // Rests and plain notes go through as they were
        assert_eq!(voiced("<C ~ e4 G>", 4.0)[1], vec![64]);
    }

    #[test]
    fn split_bars_and_long_loops() {
        // Two chords in a bar; the period is found (4 bars, not the 1 of its first bar)
        let v = voiced("<[C G] Am F G>", 5.0);
        assert_eq!(v.len(), 7);
        assert_eq!(&v[5..], &v[..2]);
        // Slash chords and open chords voice-led: the bass stays lowest
        assert_eq!(
            voiced("<C'i F'o Bb/D G>", 4.0),
            vec![vec![52, 55, 60], vec![53, 60, 69], vec![50, 53, 58], vec![50, 55, 59]]
        );
    }

    #[test]
    fn in_a_song() {
        let song = "let main = play pad_nebula (voicelead \"<C Am F G>\")";
        assert!(crate::compile(song, 48000.0).is_ok());
        let err = crate::compile("let main = play pad_nebula (voicelead (fast 2 \"<C Am>\"))", 48000.0).err().unwrap();
        assert!(err.to_string().contains("voicelead takes a progression"), "{err}");
        // Too busy, and never repeating: refused, not stalled
        assert!(voicelead("C?*512").is_err());
    }
}
