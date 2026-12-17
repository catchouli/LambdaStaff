//! The score as it's written down: each stave's notes cut up at the barlines into lengths that are
//! one note each, tied together, with rests between, beams, triplets' brackets and the accidentals
//! that need showing. As MEI, for Verovio to draw; and a list of what's where, for the page to know
//! what's been clicked.

use std::collections::HashMap;
use std::fmt::Write;

use serde::Serialize;

use crate::score::{Clef, Event, Pitch, QUARTER, Score, Stave, Triplet, key_alter, one_note};

/// One note, chord or rest as drawn
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Item {
    /// Its element's id
    pub id: String,
    /// The note it's (part of), or none for a rest
    pub event: Option<u32>,
    pub stave: usize,
    pub tick: u32,
    /// How long it lasts, in ticks
    pub length: u32,
}

/// A written note or rest in a bar: where, how long it lasts, and the length it's written as
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece<'a> {
    at: u32,
    lasts: u32,
    written: u32,
    event: Option<&'a Event>,
    /// Which of its event's pieces it is, and whether it's the last
    part: usize,
    last: bool,
    triplet: Option<Triplet>,
}

/// A length from `at` (ticks into the bar) as lengths that are each one note, splitting at the
/// strongest beats it can
fn split(mut at: u32, length: u32, longest: u32) -> Vec<u32> {
    let mut left = length;
    let mut out = Vec::new();
    while left > 0 {
        let fits = [384, 192, 96, 48, 24, 12, 6].into_iter().find(|l| *l <= left.min(longest) && at.is_multiple_of(*l));
        // (Nothing it can be is shorter than a 64th, outside a triplet)
        let l = fits.unwrap_or(left.min(6));
        out.push(l);
        at += l;
        left -= l;
    }
    out
}

/// The length of a beam's group, in eighths and shorter: a dotted quarter in 6/8 and its kind
fn group(score: &Score) -> u32 {
    if compound(score) { 3 * QUARTER / 2 } else { QUARTER }
}

fn compound(score: &Score) -> bool {
    score.beat_type == 8 && score.beats.is_multiple_of(3)
}

/// Rests from `a` to `b` (ticks from the score's start, in one bar, not across a triplet's edge)
fn rests<'a>(score: &Score, a: u32, b: u32, triplet: Option<Triplet>, out: &mut Vec<Piece<'a>>) {
    let bar = score.bar();
    let mut push = |at, lasts, written| {
        out.push(Piece { at, lasts, written, event: None, part: 0, last: true, triplet });
    };
    if let Some(t) = triplet {
        let mut at = a;
        // In the triplet's own time: three units of it
        for w in split((a - t.start) * 3 / 2, (b - a) * 3 / 2, t.unit) {
            push(at, w * 2 / 3, w);
            at += w * 2 / 3;
        }
        return;
    }
    let mut at = a;
    while at < b {
        // In 6/8, a beat at a time; in 3/4 nothing longer than a beat
        let (to, longest) = if compound(score) {
            let beat = group(score);
            (b.min((at / beat + 1) * beat), QUARTER)
        } else {
            (b, if score.beats.is_multiple_of(4) || score.beats == 2 { 384 } else { QUARTER })
        };
        if compound(score) && to - at == group(score) {
            push(at, to - at, to - at);
        } else {
            let mut p = at;
            for w in split(at % bar, to - at, longest) {
                push(p, w, w);
                p += w;
            }
        }
        at = to;
    }
}

/// A stave's pieces, bar by bar. An empty bar has none.
fn pieces<'a>(score: &Score, stave: &'a Stave) -> Vec<Vec<Piece<'a>>> {
    let bar = score.bar();
    let mut notes: Vec<Piece> = Vec::new();
    for e in &stave.events {
        let mut at = e.start;
        let first = notes.len();
        for part in &e.parts {
            let end = at + part;
            while at < end {
                let triplet = stave.triplet_at(at);
                let to = end.min((at / bar + 1) * bar);
                let length = to - at;
                let written = if triplet.is_some() { length * 3 / 2 } else { length };
                let lengths = match one_note(written) {
                    Some(_) => vec![written],
                    None => split(triplet.map_or(at % bar, |t| (at - t.start) * 3 / 2), written, 384),
                };
                for written in lengths {
                    let lasts = if triplet.is_some() { (written * 2 / 3).max(1) } else { written };
                    let part = notes.len() - first;
                    notes.push(Piece { at, lasts, written, event: Some(e), part, last: false, triplet });
                    at += lasts;
                }
            }
        }
        if let Some(p) = notes.last_mut() {
            p.last = true;
        }
    }

    let mut bars = Vec::new();
    let mut notes = notes.into_iter().peekable();
    for b in 0..score.bars {
        let (start, end) = (b * bar, (b + 1) * bar);
        let mut out = Vec::new();
        let mut at = start;
        let triplets: Vec<Triplet> =
            stave.triplets.iter().copied().filter(|t| (start..end).contains(&t.start)).collect();
        // The gap up to `to`, cut at the triplets' edges
        let fill = |mut at: u32, to: u32, out: &mut Vec<Piece<'a>>| {
            while at < to {
                let inside = stave.triplet_at(at);
                let until = match inside {
                    Some(t) => t.end(),
                    None => triplets.iter().map(|t| t.start).filter(|s| *s > at).min().unwrap_or(end),
                };
                rests(score, at, until.min(to), inside, out);
                at = until.min(to);
            }
        };
        while let Some(p) = notes.next_if(|p| p.at < end) {
            fill(at, p.at, &mut out);
            at = p.at + p.lasts;
            out.push(p);
        }
        if !out.is_empty() || !triplets.is_empty() {
            fill(at, end, &mut out);
        }
        bars.push(out);
    }
    bars
}

/// Which beam each piece belongs to: pieces next to each other with the same one are joined
fn beam(score: &Score, bar: &[Piece], start: u32, i: usize) -> Option<(bool, u32)> {
    let p = &bar[i];
    p.event?;
    if one_note(p.written).is_none_or(|(base, _)| base >= QUARTER) {
        return None;
    }
    if let Some(t) = p.triplet {
        return Some((true, t.start));
    }
    let at = p.at - start;
    // In 4/4, four plain eighths go together, half a bar at a time
    if score.beat_type == 4 && score.beats.is_multiple_of(4) {
        let half = at / (2 * QUARTER);
        let eighths = bar
            .iter()
            .filter(|q| (q.at - start) / (2 * QUARTER) == half)
            .all(|q| q.event.is_some() && q.written == QUARTER / 2 && q.triplet.is_none());
        if eighths {
            return Some((false, start + half * 2 * QUARTER));
        }
    }
    Some((false, start + at / group(score) * group(score)))
}

fn dur(written: u32) -> String {
    let (base, dots) = one_note(written).unwrap_or((6, 0));
    let mut s = format!("dur=\"{}\"", 384 / base);
    if dots > 0 {
        let _ = write!(s, " dots=\"{dots}\"");
    }
    s
}

fn accidental(alter: i8) -> &'static str {
    match alter {
        -2 => "ff",
        -1 => "f",
        1 => "s",
        2 => "x",
        _ => "n",
    }
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The score as MEI, and where everything in it is
pub fn mei(score: &Score) -> (String, Vec<Item>) {
    let mut items = Vec::new();
    let staves: Vec<_> = score.staves.iter().map(|s| pieces(score, s)).collect();
    let key = match score.key {
        0 => "0".to_string(),
        k if k > 0 => format!("{k}s"),
        k => format!("{}f", -k),
    };
    let mut x = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mei xmlns=\"http://www.music-encoding.org/ns/mei\" meiversion=\"5.0\"><meiHead><fileDesc><titleStmt><title/></titleStmt><pubStmt/></fileDesc></meiHead><music><body><mdiv><score>",
    );
    let _ = write!(
        x,
        "<scoreDef keysig=\"{key}\" meter.count=\"{}\" meter.unit=\"{}\"><staffGrp symbol=\"bracket\" bar.thru=\"true\">",
        score.beats, score.beat_type
    );
    for (i, s) in score.staves.iter().enumerate() {
        let (shape, line) = if s.clef == Clef::Treble { ("G", 2) } else { ("F", 4) };
        let name = escape(&s.name);
        let _ = write!(
            x,
            "<staffDef n=\"{}\" lines=\"5\" clef.shape=\"{shape}\" clef.line=\"{line}\"><label>{name}</label></staffDef>",
            i + 1
        );
    }
    x.push_str("</staffGrp></scoreDef><section>");
    for b in 0..score.bars as usize {
        let start = b as u32 * score.bar();
        let right = if b + 1 == score.bars as usize { " right=\"end\"" } else { "" };
        let _ = write!(x, "<measure xml:id=\"b{b}\" n=\"{}\"{right}>", b + 1);
        let mut ties = String::new();
        for (si, stave) in staves.iter().enumerate() {
            let _ = write!(x, "<staff xml:id=\"s{si}b{b}\" n=\"{}\"><layer n=\"1\">", si + 1);
            let bar = &stave[b];
            if bar.is_empty() {
                let id = format!("r{si}t{start}");
                let _ = write!(x, "<mRest xml:id=\"{id}\"/>");
                items.push(Item { id, event: None, stave: si, tick: start, length: score.bar() });
            }
            // What each line of the stave has been made by an accidental so far
            let mut lines: HashMap<i32, i8> = HashMap::new();
            let beams: Vec<_> = (0..bar.len()).map(|i| beam(score, bar, start, i)).collect();
            for (i, p) in bar.iter().enumerate() {
                let before = i.checked_sub(1).map(|j| (bar[j].triplet, beams[j]));
                let after = bar.get(i + 1).map(|q| (q.triplet, beams[i + 1]));
                if p.triplet.is_some() && before.is_none_or(|(t, _)| t != p.triplet) {
                    x.push_str("<tuplet num=\"3\" numbase=\"2\">");
                }
                let joined = |to: Option<(_, Option<_>)>| beams[i].is_some() && to.is_some_and(|(_, b)| b == beams[i]);
                if !joined(before) && joined(after) {
                    x.push_str("<beam>");
                }
                let id = match p.event {
                    Some(e) => format!("e{}k{}", e.id, p.part),
                    None => format!("r{si}t{}", p.at),
                };
                match p.event {
                    None => {
                        let _ = write!(x, "<rest xml:id=\"{id}\" {}/>", dur(p.written));
                    }
                    Some(e) => {
                        let chord = e.pitches.len() > 1;
                        if chord {
                            let _ = write!(x, "<chord xml:id=\"{id}\" {}>", dur(p.written));
                        }
                        for (n, pitch) in e.pitches.iter().enumerate() {
                            let head = if chord { format!("{id}n{n}") } else { id.clone() };
                            let length = if chord { String::new() } else { dur(p.written) };
                            note(&mut x, &head, *pitch, &length, p.part > 0, score.key, &mut lines);
                            if !p.last {
                                let next = format!("e{}k{}", e.id, p.part + 1);
                                let next = if chord { format!("{next}n{n}") } else { next };
                                let _ = write!(ties, "<tie startid=\"#{head}\" endid=\"#{next}\"/>");
                            }
                        }
                        if chord {
                            x.push_str("</chord>");
                        }
                    }
                }
                if joined(before) && !joined(after) {
                    x.push_str("</beam>");
                }
                if p.triplet.is_some() && after.is_none_or(|(t, _)| t != p.triplet) {
                    x.push_str("</tuplet>");
                }
                items.push(Item { id, event: p.event.map(|e| e.id), stave: si, tick: p.at, length: p.lasts });
            }
            x.push_str("</layer></staff>");
        }
        x.push_str(&ties);
        x.push_str("</measure>");
    }
    x.push_str("</section></score></mdiv></body></music></mei>");
    (x, items)
}

fn note(x: &mut String, id: &str, p: Pitch, length: &str, tied: bool, key: i8, lines: &mut HashMap<i32, i8>) {
    let now = lines.get(&p.line()).copied().unwrap_or(key_alter(key, p.step));
    let _ =
        write!(x, "<note xml:id=\"{id}\" {length} pname=\"{}\" oct=\"{}\"", b"cdefgab"[p.step as usize] as char, p.oct);
    // Tied from a note before, it's that note's accidental still
    if p.alter != now && !tied {
        let _ = write!(x, " accid=\"{}\"", accidental(p.alter));
        lines.insert(p.line(), p.alter);
    } else if p.alter != 0 {
        let sounds = if p.alter == 2 { "ss" } else { accidental(p.alter) };
        let _ = write!(x, " accid.ges=\"{sounds}\"");
    }
    x.push_str("/>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::tests::{p, put};
    use crate::score::{Edit, Range};

    /// A bar's pieces, in brief: `n` or `r` and the length written, `t` in a triplet, `~` tied on
    fn bar(s: &Score, b: usize) -> String {
        let all = pieces(s, &s.staves[0]);
        let brief = |p: &Piece| {
            let kind = if p.event.is_some() { "n" } else { "r" };
            let t = if p.triplet.is_some() { "t" } else { "" };
            format!("{kind}{}{t}{}", p.written, if p.last { "" } else { "~" })
        };
        all[b].iter().map(brief).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn rests_fill_the_gaps() {
        let mut s = Score::new();
        assert_eq!(bar(&s, 0), "");
        put(&mut s, 0, 48, 48, false, "c4").unwrap();
        assert_eq!(bar(&s, 0), "r48 n48 r96 r192");
        s.edit(Edit::Clear { range: Range { s0: 0, s1: 0, t0: 0, t1: 384 } }).unwrap();
        put(&mut s, 0, 372, 12, false, "c4").unwrap();
        assert_eq!(bar(&s, 0), "r192 r96 r48 r24 r12 n12");
    }

    #[test]
    fn notes_split_at_the_barline_and_stay_as_entered() {
        let mut s = Score::new();
        // A dotted quarter on an off beat stays one; a whole note on beat 3 is two halves
        put(&mut s, 0, 48, 144, false, "c4").unwrap();
        put(&mut s, 0, 192, 384, false, "d4").unwrap();
        assert_eq!((bar(&s, 0), bar(&s, 1)), ("r48 n144 n192~".into(), "n192 r192".into()));
        // Entered as a quarter and an eighth
        let e = put(&mut s, 0, 768, 96, false, "c4").unwrap().event.unwrap();
        s.edit(Edit::Tie { stave: 0, event: e, length: 48, triplet: false }).unwrap();
        assert_eq!(bar(&s, 2), "n96~ n48 r48 r192");
    }

    #[test]
    fn triplets_are_written_in_their_own_time() {
        let mut s = Score::new();
        put(&mut s, 0, 0, 48, true, "c4").unwrap();
        assert_eq!(bar(&s, 0), "n48t r48t r48t r96 r192");
        put(&mut s, 0, 32, 96, true, "c4").unwrap();
        assert_eq!(bar(&s, 0), "n48t n96t r96 r192");
        // Sixteenths inside, and one tied out of it to a straight note
        put(&mut s, 0, 64, 24, true, "c4").unwrap();
        let e = put(&mut s, 0, 80, 24, true, "c4").unwrap().event.unwrap();
        s.edit(Edit::Tie { stave: 0, event: e, length: 96, triplet: false }).unwrap();
        assert_eq!(bar(&s, 0), "n48t n48t n24t n24t~ n96 r192");
    }

    #[test]
    fn six_eight_rests_go_by_the_beat() {
        let mut s = Score::new();
        s.edit(Edit::Set { title: None, bpm: None, time: Some((6, 8)), key: None }).unwrap();
        put(&mut s, 0, 0, 48, false, "c4").unwrap();
        assert_eq!(bar(&s, 0), "n48 r48 r48 r144");
    }

    /// Every bar adds up, whatever's been put in it
    #[test]
    fn bars_always_add_up() {
        for time in [(4, 4), (3, 4), (6, 8), (5, 4), (7, 8), (12, 8)] {
            let mut s = Score::new();
            s.edit(Edit::Set { title: None, bpm: None, time: Some(time), key: None }).unwrap();
            let mut r = 12345u32;
            let mut next = |n: u32| {
                r = r.wrapping_mul(1103515245).wrapping_add(12345);
                (r >> 16) % n
            };
            for _ in 0..8000 {
                let length = [384, 192, 144, 96, 72, 48, 36, 24, 18, 12][next(10) as usize];
                // (Every place a note could be, and some it can't)
                let tick = next(s.length() / 2) * 2;
                let kept = s.clone();
                let triplet = next(3) == 0;
                let put = put(&mut s, 0, tick, length, triplet, if next(4) == 0 { "" } else { "c4" });
                let tied = match put {
                    Ok(crate::score::Done { event: Some(e), .. }) if next(3) == 0 => {
                        s.edit(Edit::Tie { stave: 0, event: e, length: 48, triplet: next(2) == 0 }).map(|_| ())
                    }
                    other => other.map(|_| ()),
                };
                if tied.is_err() {
                    s = kept;
                }
                s.check().unwrap();
                for (b, bar) in pieces(&s, &s.staves[0]).iter().enumerate().filter(|(_, b)| !b.is_empty()) {
                    let mut at = b as u32 * s.bar();
                    for p in bar {
                        assert!(one_note(p.written).is_some(), "{time:?} bar {b}: {p:?}");
                        assert_eq!(p.at, at, "{time:?} bar {b}");
                        at += p.lasts;
                    }
                    assert_eq!(at, (b as u32 + 1) * s.bar(), "{time:?} bar {b}");
                }
                mei(&s);
            }
        }
    }

    /// G sharp and A flat are drawn as themselves in every key, and each key's own notes need no sign
    #[test]
    fn every_key_spells_its_notes() {
        for key in -7..=7i8 {
            let mut s = Score::new();
            s.edit(Edit::Set { title: None, bpm: None, time: None, key: Some(key) }).unwrap();
            for step in 0..7u8 {
                let pitches = vec![Pitch { step, alter: key_alter(key, step), oct: 4 }];
                s.edit(Edit::Put { stave: 0, tick: step as u32 * 48, length: 48, triplet: false, pitches }).unwrap();
            }
            assert!(!mei(&s).0.contains(" accid="), "{key}");
            put(&mut s, 0, 384, 96, false, "g#4").unwrap();
            put(&mut s, 0, 480, 96, false, "ab4").unwrap();
            let x = mei(&s).0;
            let sign = |step: char, sign: &str, has: bool| {
                let shown = x.contains(&format!("pname=\"{step}\" oct=\"4\" accid=\"{sign}\""));
                assert_eq!(shown, !has, "{key} {step}");
            };
            sign('g', "s", key_alter(key, 4) == 1);
            sign('a', "f", key_alter(key, 5) == -1);
        }
    }

    #[test]
    fn accidentals_show_once_a_bar() {
        let mut s = Score::new();
        s.edit(Edit::Set { title: None, bpm: None, time: None, key: Some(1) }).unwrap();
        for (i, n) in ["f#4", "f4", "f4", "f#4"].iter().enumerate() {
            put(&mut s, 0, i as u32 * 96, 96, false, n).unwrap();
        }
        put(&mut s, 0, 384, 96, false, "f4").unwrap();
        let (x, _) = mei(&s);
        let shown: Vec<&str> = x.split("<note ").skip(1).map(|n| n.split("/>").next().unwrap()).collect();
        let accid = |i: usize| shown[i].split_once("accid=").map(|(_, a)| &a[1..2]);
        assert_eq!((0..5).map(accid).collect::<Vec<_>>(), [None, Some("n"), None, Some("s"), Some("n")]);
        assert!(shown[0].contains("accid.ges=\"s\""));
        let _ = p("c4");
    }
}
