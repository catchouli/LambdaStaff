//! Mini-notation: TidalCycles' little language for a cycle of notes in a string
//!
//! - `c4 e4 g4`: steps sharing the cycle equally; `~` is a rest
//! - `[e4 g4]`: steps squeezed into one step; `[c4, e4]`: played together
//! - `<c4 e4>`: one per cycle, in turn
//! - `c4*2` (twice in its step), `c4/2` (over two of its steps), `c4@3` (three steps long),
//!   `c4!3` (three times), `c4 _ _` (held for three steps), `c4?` (half the time),
//!   `x(3,8)` (a Euclidean rhythm: 3 hits spread over 8 steps; `x(3,8,2)` turned by 2)
//! - Notes: `c4`, `eb3`, `f#5` (c4 is middle C, MIDI 60; without an octave, 4), or a MIDI
//!   number (`60`). Chords: `Dm`, `Bb`, `Gm7`, `Cmaj7`, `Fsus4`, `Adim`, `Eaug`, `C9`, with the
//!   root in octave 3 (`Dm'4` for octave 4). Hits for drums: `x` (and `X`, accented).
//! - A chord's voicing: `C'i` (first inversion: E G C), `C'ii`, `Cmaj7'iii`, `C'r` (root
//!   position, as with none), `C'o` (open: the second note from the bottom an octave up), and
//!   slash chords, `Bb/D` (the bass note: a chord tone's inversion, else that note under the
//!   chord). They go together: `Dm7'4'ii'o`, `F/G'o`. Under `voicelead`, a chord with no
//!   inversion (or slash) is voiced nearest the one before; one with them keeps them.

use crate::pattern::{MAX_DEPTH, MAX_EUCLID_STEPS, MAX_SPEED, Pattern, euclid};

/// The most times a step can be repeated (`!`), or steps long (`@`)
const MAX_REPEAT: f64 = 1024.0;

pub fn parse(src: &str) -> Result<Pattern, String> {
    parse_with(src, None)
}

/// Mini-notation whose chords are left as placeholders (each a note `placeholder(i)` standing
/// for `chords[i]`), for `voicelead` to voice
pub(crate) fn parse_chords(src: &str) -> Result<(Pattern, Vec<Chord>), String> {
    let mut chords = Vec::new();
    let pat = parse_with(src, Some(&mut chords))?;
    Ok((pat, chords))
}

/// The note standing for a chord in `parse_chords`' pattern (far below any real note)
pub(crate) const PLACEHOLDER: f64 = -1e7;

/// Which chord a placeholder note stands for, if it is one
pub(crate) fn placeholder(note: f64) -> Option<usize> {
    (note <= PLACEHOLDER).then_some((PLACEHOLDER - note) as usize)
}

fn parse_with(src: &str, chords: Option<&mut Vec<Chord>>) -> Result<Pattern, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut p = Mini { chars, at: 0, seed: 0, depth: 0, chords };
    let pat = p.stack(None)?;
    p.skip_space();
    if p.at < p.chars.len() {
        return Err(format!("unexpected `{}` in \"{src}\"", p.chars[p.at]));
    }
    if pat.depth() > MAX_DEPTH {
        return Err(format!("more than {MAX_DEPTH} patterns inside each other"));
    }
    Ok(pat)
}

struct Mini<'a> {
    chars: Vec<char>,
    at: usize,
    seed: u64,
    /// Brackets open
    depth: usize,
    /// Where chords go when they're left as placeholders (`parse_chords`)
    chords: Option<&'a mut Vec<Chord>>,
}

/// Brackets inside brackets, at most
const MAX_NESTING: usize = 64;

impl Mini<'_> {
    fn skip_space(&mut self) {
        while self.at < self.chars.len() && self.chars[self.at].is_whitespace() {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Sequences separated by `,`, played together, up to `close`
    fn stack(&mut self, close: Option<char>) -> Result<Pattern, String> {
        let alternate = close == Some('>');
        let mut layers = Vec::new();
        loop {
            let steps = self.sequence(close)?;
            layers.push(if alternate {
                Pattern::slowcat(
                    steps.into_iter().flat_map(|(w, p)| std::iter::repeat_n(p, w.round().max(1.0) as usize)).collect(),
                )
            } else {
                Pattern::timecat(steps)
            });
            if self.peek() == Some(',') {
                self.at += 1;
                continue;
            }
            break;
        }
        if let Some(close) = close {
            if self.peek() != Some(close) {
                return Err(format!("expected `{close}`"));
            }
            self.at += 1;
        }
        Ok(if layers.len() == 1 { layers.pop().unwrap() } else { Pattern::stack(layers) })
    }

    /// Steps, with their weights
    fn sequence(&mut self, close: Option<char>) -> Result<Vec<(f64, Pattern)>, String> {
        let mut steps: Vec<(f64, Pattern)> = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                None => break,
                Some(c) if Some(c) == close || c == ',' => break,
                Some(']') | Some('>') => return Err(format!("unexpected `{}`", self.peek().unwrap())),
                Some('_') => {
                    self.at += 1;
                    let Some(last) = steps.last_mut() else { return Err("`_` needs a step before it".into()) };
                    last.0 += 1.0;
                }
                Some('!') if self.chars.get(self.at + 1).is_none_or(|c| c.is_whitespace()) => {
                    self.at += 1;
                    let Some(last) = steps.last().cloned() else { return Err("`!` needs a step before it".into()) };
                    steps.push(last);
                }
                _ => {
                    let mut pat = self.term()?;
                    let mut weight = 1.0;
                    let mut repeat = 1;
                    loop {
                        match self.peek() {
                            Some(c @ ('*' | '/')) => {
                                self.at += 1;
                                let n = self.number()?;
                                if !(n > 0.0 && n <= MAX_SPEED) {
                                    return Err(format!("`{c}{n}`: it should be more than 0 and at most {MAX_SPEED}"));
                                }
                                pat = if c == '*' { pat.fast(n) } else { pat.slow(n) };
                            }
                            Some('@') => {
                                self.at += 1;
                                weight = self.number()?;
                                if !(0.0..=MAX_REPEAT).contains(&weight) {
                                    return Err(format!("`@{weight}`: it should be from 0 to {MAX_REPEAT}"));
                                }
                            }
                            Some('!') => {
                                self.at += 1;
                                repeat = if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                                    let n = self.number()?;
                                    if n > MAX_REPEAT {
                                        return Err(format!("`!{n}`: at most {MAX_REPEAT} times"));
                                    }
                                    n as usize
                                } else {
                                    2
                                };
                            }
                            Some('?') => {
                                self.at += 1;
                                self.seed += 1;
                                pat = pat.degrade(0.5, self.seed);
                            }
                            Some('(') => {
                                self.at += 1;
                                let mut args = vec![self.number()?];
                                while self.peek() == Some(',') {
                                    self.at += 1;
                                    args.push(self.number()?);
                                }
                                if self.peek() != Some(')') {
                                    return Err("expected `)` after a Euclidean rhythm".into());
                                }
                                self.at += 1;
                                if args.len() < 2 {
                                    return Err("a Euclidean rhythm needs hits and steps: `x(3,8)`".into());
                                }
                                if args[1] > MAX_EUCLID_STEPS as f64 {
                                    return Err(format!("a Euclidean rhythm has at most {MAX_EUCLID_STEPS} steps"));
                                }
                                let rot = args.get(2).copied().unwrap_or(0.0) as i64;
                                let hits = euclid(args[0] as i64, args[1] as i64, rot);
                                let structure = Pattern::fastcat(
                                    hits.into_iter()
                                        .map(|h| if h { Pattern::pure(0.0, 1.0) } else { Pattern::silence() })
                                        .collect(),
                                );
                                pat = pat.restructure(structure);
                            }
                            _ => break,
                        }
                        if pat.depth() > MAX_DEPTH {
                            return Err(format!("more than {MAX_DEPTH} patterns inside each other"));
                        }
                    }
                    for _ in 0..repeat.max(1) {
                        steps.push((weight, pat.clone()));
                    }
                }
            }
        }
        Ok(steps)
    }

    fn number(&mut self) -> Result<f64, String> {
        self.skip_space();
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.' || c == '-') {
            self.at += 1;
        }
        let text: String = self.chars[start..self.at].iter().collect();
        match text.parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(n),
            _ => Err(format!("expected a number, not `{text}`")),
        }
    }

    fn term(&mut self) -> Result<Pattern, String> {
        match self.peek() {
            Some(open @ ('[' | '<')) => {
                if self.depth >= MAX_NESTING {
                    return Err(format!("brackets more than {MAX_NESTING} deep"));
                }
                self.at += 1;
                self.depth += 1;
                let p = self.stack(Some(if open == '[' { ']' } else { '>' }));
                self.depth -= 1;
                p
            }
            Some('~') => {
                self.at += 1;
                Ok(Pattern::silence())
            }
            _ => {
                let start = self.at;
                let chord = self.peek().is_some_and(|c| c.is_ascii_uppercase());
                loop {
                    match self.peek() {
                        Some(c) if c.is_alphanumeric() || matches!(c, '#' | '\'' | '.' | '-') => self.at += 1,
                        // A slash chord's bass (`Bb/D`); `/` and a number is slower (`C/2`)
                        Some('/') if chord && self.chars.get(self.at + 1).is_some_and(|c| ('A'..='G').contains(c)) => {
                            self.at += 1
                        }
                        _ => break,
                    }
                }
                if start == self.at {
                    return Err(format!("unexpected `{}`", self.peek().unwrap_or(' ')));
                }
                let word: String = self.chars[start..self.at].iter().collect();
                if let Some(chords) = self.chords.as_deref_mut()
                    && let Some(c) = chord_of(&word)?
                {
                    chords.push(c);
                    return Ok(Pattern::pure(PLACEHOLDER - (chords.len() - 1) as f64, 1.0));
                }
                let (notes, vel) = atom(&word)?;
                Ok(Pattern::stack(notes.into_iter().map(|n| Pattern::pure(n, vel)).collect()))
            }
        }
    }
}

fn pitch_class(c: char) -> Option<i32> {
    Some(match c.to_ascii_lowercase() {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    })
}

/// A note's MIDI number from a bare name with its octave, as a song can write one outside a
/// string: `c4`, `eb3`, `fs5` (`s` for sharp, as `#` can't be in a name). None if it isn't one.
pub fn note_name(word: &str) -> Option<f64> {
    let mut chars = word.chars();
    let first = chars.next()?;
    if !first.is_ascii_lowercase() {
        return None;
    }
    let mut pc = pitch_class(first)?;
    let rest = chars.as_str();
    let digits = rest.trim_start_matches(['b', 's']);
    for c in rest[..rest.len() - digits.len()].chars() {
        pc += if c == 's' { 1 } else { -1 };
    }
    if digits.len() != 1 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let octave: i32 = digits.parse().ok()?;
    Some((12 * (octave + 1) + pc) as f64)
}

/// The notes a word of mini-notation is (a note, a chord, a number), for `roll`
pub fn word_notes(word: &str) -> Result<Vec<f64>, String> {
    atom(word.trim()).map(|(notes, _)| notes)
}

/// A word's notes and velocity
fn atom(word: &str) -> Result<(Vec<f64>, f64), String> {
    match word {
        "x" => return Ok((vec![60.0], 0.7)),
        "X" => return Ok((vec![60.0], 1.0)),
        _ => {}
    }
    // (Only digits: Rust would read "nan", "inf" and "1e999" as numbers, none of them notes)
    if word.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') {
        return match word.parse::<f64>() {
            Ok(n) if n.is_finite() && n.abs() < 1e6 => Ok((vec![n], 1.0)),
            _ => Err(format!("`{word}` isn't a note number")),
        };
    }
    let bad = || format!("`{word}` isn't a note, chord or hit");
    let mut chars = word.chars().peekable();
    let first = chars.next().ok_or_else(bad)?;
    let mut pc = pitch_class(first).ok_or_else(bad)?;
    let mut rest: String = chars.collect();
    // Accidentals (an `s` is a sharp, but not the start of `sus`: `Gsus4`)
    loop {
        if let Some(r) = rest
            .strip_prefix('#')
            .or_else(|| rest.strip_prefix('s').filter(|r| !(first.is_uppercase() && r.starts_with("us"))))
        {
            pc += 1;
            rest = r.into();
        } else if let Some(r) = rest.strip_prefix('b') {
            pc -= 1;
            rest = r.into();
        } else {
            break;
        }
    }
    if first.is_lowercase() {
        let octave: i32 = if rest.is_empty() { 4 } else { rest.parse().map_err(|_| bad())? };
        return Ok((vec![(12 * (octave + 1) + pc) as f64], 1.0));
    }
    let chord = chord_of(word)?.ok_or_else(bad)?;
    Ok((chord.notes().into_iter().map(f64::from).collect(), 1.0))
}

/// A chord as written: its notes in root position, and how it's voiced
#[derive(Clone, Debug, PartialEq)]
pub struct Chord {
    /// Root position: the root (in its octave) and the quality's intervals over it, in order
    pub tones: Vec<i32>,
    /// A slash chord's bass note's pitch class (0 to 11)
    pub bass: Option<i32>,
    /// `'r`, `'i`, `'ii` ...: which chord tone is lowest (0, the root, with none)
    pub inversion: Option<usize>,
    /// `'o`: the second note from the bottom an octave up
    pub open: bool,
}

impl Chord {
    /// Its notes, voiced as written (with no inversion, spread or bass, the root position
    /// exactly as it's always been)
    pub fn notes(&self) -> Vec<i32> {
        self.voiced(self.inversion.unwrap_or(0))
    }

    /// The chord tone a slash chord's bass is, if it's one
    pub fn bass_tone(&self) -> Option<usize> {
        let b = self.bass?;
        self.tones.iter().position(|t| t.rem_euclid(12) == b)
    }

    /// Voiced with chord tone `k` lowest (unless the bass says otherwise), its spread and bass
    pub fn voiced(&self, k: usize) -> Vec<i32> {
        if self.bass.is_none() && k == 0 && !self.open {
            return self.tones.clone();
        }
        let k = self.bass_tone().unwrap_or(k).min(self.tones.len() - 1);
        let low = self.tones[k];
        let mut notes: Vec<i32> = self
            .tones
            .iter()
            .map(|&t| {
                let mut t = t;
                while t < low {
                    t += 12;
                }
                t
            })
            .collect();
        notes.sort();
        if self.open && notes.len() >= 3 {
            notes[1] += 12;
            notes.sort();
        }
        if let Some(b) = self.bass
            && self.bass_tone().is_none()
        {
            // The highest note of the bass's pitch class under the chord
            let mut under = notes[0] - (notes[0] - b).rem_euclid(12);
            if under == notes[0] {
                under -= 12;
            }
            notes.insert(0, under);
        }
        notes
    }

    /// How many inversions it has (its tones)
    pub fn len(&self) -> usize {
        self.tones.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tones.is_empty()
    }
}

/// A word's chord (an upper-case first letter), None if it's something else (a note, a hit)
pub fn chord_of(word: &str) -> Result<Option<Chord>, String> {
    let bad = || format!("`{word}` isn't a note, chord or hit");
    let mut chars = word.chars();
    let Some(first) = chars.next() else { return Ok(None) };
    if !first.is_ascii_uppercase() || matches!(first, 'X') {
        return Ok(None);
    }
    let mut pc = pitch_class(first).ok_or_else(bad)?;
    // The slash chord's bass, wherever it is (`Bb/D'o`, `Bb'o/D`)
    let mut text: String = chars.collect();
    let mut bass = None;
    if let Some(at) = text.find('/') {
        let after = &text[at + 1..];
        let end = after.find('\'').unwrap_or(after.len());
        let name = &after[..end];
        let mut nc = name.chars();
        let mut b =
            nc.next().and_then(|c| c.is_ascii_uppercase().then_some(c)).and_then(pitch_class).ok_or_else(|| {
                format!("`{word}`: a slash chord's bass is a note's name, upper case (`Bb/D`, `C/F#`)")
            })?;
        for c in nc {
            match c {
                '#' | 's' => b += 1,
                'b' => b -= 1,
                _ => {
                    return Err(format!(
                        "`{word}`: a slash chord's bass is a note's name, upper case (`Bb/D`, `C/F#`)"
                    ));
                }
            }
        }
        bass = Some(b.rem_euclid(12));
        text = format!("{}{}", &text[..at], &after[end..]);
    }
    let mut rest = text.as_str();
    // Accidentals (an `s` is a sharp, but not the start of `sus`: `Gsus4`)
    loop {
        if let Some(r) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('s').filter(|r| !r.starts_with("us"))) {
            pc += 1;
            rest = r;
        } else if let Some(r) = rest.strip_prefix('b') {
            pc -= 1;
            rest = r;
        } else {
            break;
        }
    }
    // The quality, then 'octave, 'inversion and 'o, in any order
    let mut parts = rest.split('\'');
    let quality = parts.next().unwrap_or("");
    let (mut octave, mut inversion, mut open) = (3, None, false);
    for m in parts {
        match m {
            "r" => inversion = Some(0),
            "i" => inversion = Some(1),
            "ii" => inversion = Some(2),
            "iii" => inversion = Some(3),
            "iv" => inversion = Some(4),
            "o" => open = true,
            _ => {
                octave = m.parse::<i32>().map_err(|_| {
                    format!("`{word}`: after a chord's `'` comes an octave (`'4`), an inversion (`'r`, `'i`, `'ii`, `'iii`) or `'o` (open)")
                })?
            }
        }
    }
    let intervals: &[i32] = match quality {
        "" | "maj" => &[0, 4, 7],
        "m" | "min" => &[0, 3, 7],
        "7" => &[0, 4, 7, 10],
        "m7" => &[0, 3, 7, 10],
        "maj7" => &[0, 4, 7, 11],
        "6" => &[0, 4, 7, 9],
        "m6" => &[0, 3, 7, 9],
        "9" => &[0, 4, 7, 10, 14],
        "m9" => &[0, 3, 7, 10, 14],
        "add9" => &[0, 4, 7, 14],
        "madd9" => &[0, 3, 7, 14],
        "sus2" => &[0, 2, 7],
        "sus4" | "sus" => &[0, 5, 7],
        "dim" => &[0, 3, 6],
        "aug" => &[0, 4, 8],
        "5" => &[0, 7],
        _ => return Err(format!("`{word}`: I don't know the chord quality `{quality}`")),
    };
    let root = 12 * (octave + 1) + pc;
    let chord = Chord { tones: intervals.iter().map(|i| root + i).collect(), bass, inversion, open };
    if let Some(k) = inversion
        && k >= chord.len()
    {
        return Err(format!(
            "`{word}`: a chord of {} notes has inversions up to `'{}`",
            chord.len(),
            ["r", "i", "ii", "iii", "iv"][chord.len() - 1]
        ));
    }
    if inversion.is_some() && chord.bass_tone().is_some() {
        return Err(format!("`{word}`: a slash chord's bass is its inversion already"));
    }
    Ok(Some(chord))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::Span;

    fn notes(src: &str, span: Span) -> Vec<(f64, f64)> {
        let mut v: Vec<(f64, f64)> = parse(src)
            .unwrap()
            .query(span)
            .iter()
            .filter(|e| e.whole.start >= span.start)
            .map(|e| (e.whole.start, e.note))
            .collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    }

    #[test]
    fn steps_and_groups() {
        assert_eq!(notes("c4 [e4 g4]", Span::new(0.0, 1.0)), vec![(0.0, 60.0), (0.5, 64.0), (0.75, 67.0)]);
        assert_eq!(notes("c4 ~ e4 _", Span::new(0.0, 1.0)), vec![(0.0, 60.0), (0.5, 64.0)]);
        assert_eq!(notes("<c4 d4> e4", Span::new(1.0, 2.0)), vec![(1.0, 62.0), (1.5, 64.0)]);
        assert_eq!(notes("c4*2", Span::new(0.0, 1.0)), vec![(0.0, 60.0), (0.5, 60.0)]);
        assert_eq!(
            notes("x(3,8)", Span::new(0.0, 1.0)).iter().map(|e| e.0).collect::<Vec<_>>(),
            vec![0.0, 0.375, 0.75]
        );
    }

    #[test]
    fn notes_and_chords() {
        assert_eq!(atom("eb3").unwrap().0, vec![51.0]);
        assert_eq!(atom("f#5").unwrap().0, vec![78.0]);
        assert_eq!(atom("b").unwrap().0, vec![71.0]);
        assert_eq!(atom("Dm").unwrap().0, vec![50.0, 53.0, 57.0]);
        assert_eq!(atom("Bb").unwrap().0, vec![58.0, 62.0, 65.0]);
        assert_eq!(atom("Gm7'2").unwrap().0, vec![43.0, 46.0, 50.0, 53.0]);
        assert!(atom("Dq").is_err());
        // `sus` isn't a sharp and `us`
        assert_eq!(atom("Gsus4").unwrap().0, vec![55.0, 60.0, 62.0]);
        assert_eq!(atom("Fssus2").unwrap().0, vec![54.0, 56.0, 61.0]);
        assert_eq!(note_name("c4"), Some(60.0));
        assert_eq!(note_name("eb3"), Some(51.0));
        assert_eq!(note_name("fs5"), Some(78.0));
        assert_eq!(note_name("bb0"), Some(22.0));
        for not in ["c", "bb", "h4", "C4", "c44", "c4x", "main", "e", "s4"] {
            assert_eq!(note_name(not), None, "{not}");
        }
    }

    #[test]
    fn inversions_spread_and_slash_chords() {
        // Inversions: that chord tone lowest, the others above it
        assert_eq!(atom("C'r").unwrap().0, vec![48.0, 52.0, 55.0]);
        assert_eq!(atom("C'i").unwrap().0, vec![52.0, 55.0, 60.0]);
        assert_eq!(atom("C'ii").unwrap().0, vec![55.0, 60.0, 64.0]);
        assert_eq!(atom("Cmaj7'iii").unwrap().0, vec![59.0, 60.0, 64.0, 67.0]);
        assert_eq!(atom("C9'iv").unwrap().0, vec![62.0, 64.0, 67.0, 70.0, 72.0]);
        assert_eq!(atom("Dm7'4'i").unwrap().0, vec![65.0, 69.0, 72.0, 74.0]);
        // Open: the second note from the bottom an octave up
        assert_eq!(atom("C'o").unwrap().0, vec![48.0, 55.0, 64.0]);
        assert_eq!(atom("C'i'o").unwrap().0, vec![52.0, 60.0, 67.0]);
        // Slash chords: a chord tone in the bass is its inversion; another note goes under it
        assert_eq!(atom("Bb/D").unwrap().0, vec![62.0, 65.0, 70.0]);
        assert_eq!(atom("C/E").unwrap().0, atom("C'i").unwrap().0);
        assert_eq!(atom("C/Bb").unwrap().0, vec![46.0, 48.0, 52.0, 55.0]);
        assert_eq!(atom("F/G").unwrap().0, vec![43.0, 53.0, 57.0, 60.0]);
        assert_eq!(atom("Am7/F#").unwrap().0, vec![54.0, 57.0, 60.0, 64.0, 67.0]);
        assert_eq!(atom("Ebmaj7/Bb'4").unwrap().0, atom("Ebmaj7'4'ii").unwrap().0);
        assert_eq!(atom("F/G'o").unwrap().0, vec![43.0, 53.0, 60.0, 69.0]);
        // In mini-notation: a slash chord's a step; `/` and a number is still slower
        assert_eq!(notes("<C Bb/D>", Span::new(1.0, 2.0)), vec![(1.0, 62.0), (1.0, 65.0), (1.0, 70.0)]);
        assert_eq!(notes("[Bb/D F/C]", Span::new(0.0, 1.0)).len(), 6);
        let slow = parse("C/2").unwrap().query(Span::new(0.0, 1.0));
        assert!(slow.len() == 3 && slow.iter().all(|e| e.whole == Span::new(0.0, 2.0)));
        for bad in ["C'v", "C5'ii", "C/E'i", "C/H", "C/e", "C'x", "C'", "Bb/"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        // Without any of it, as always
        assert_eq!(chord_of("Gm7'2").unwrap().unwrap().notes(), vec![43, 46, 50, 53]);
        assert_eq!(chord_of("e4").unwrap(), None);
    }
}
