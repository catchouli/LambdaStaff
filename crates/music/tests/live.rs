//! Live sounds run on the audio thread, so firing and playing them must never allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The tests take turns, so one's allocations aren't counted against another
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn firing_and_playing_live_sounds_never_allocates() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/songs/effects.song")).unwrap();
    let mut song = music::compile(&source, 48000.0).unwrap();
    let count = song.live_names().len();
    let mut out = vec![0.0f32; 512];
    song.fill(&mut out);
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let mut loudest = 0.0f32;
    for round in 0..400 {
        // Everything at once, over and over: the worst it can be
        if round % 10 == 0 {
            for live in 0..count {
                song.trigger(live, (round % 12) as f64, 1.0, 0);
                song.hold(live, 0.0, 1.0);
            }
        }
        if round % 10 == 5 {
            for live in 0..count {
                song.release(live);
            }
        }
        song.fill(&mut out);
        loudest = out.iter().fold(loudest, |a, x| a.max(x.abs()));
    }
    let made = ALLOCATIONS.load(Ordering::Relaxed) - before;
    assert_eq!(made, 0, "{made} allocations");
    assert!(loudest > 0.01 && loudest <= 1.0, "loudest {loudest}");
}

/// With nothing sounding, live sounds do no work, and still answer at once when fired
#[test]
fn idle_live_sounds_wake_up_when_fired() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/songs/effects.song")).unwrap();
    let mut song = music::compile(&source, 48000.0).unwrap();
    let mut out = vec![0.0f32; 512];
    for _ in 0..600 {
        song.fill(&mut out);
    }
    assert!(out.iter().all(|s| *s == 0.0), "idle and silent");
    let blip = song.live_names().iter().position(|n| n == "blip").unwrap();
    song.trigger(blip, 0.0, 1.0, 0);
    song.fill(&mut out);
    assert!(out.iter().any(|s| s.abs() > 1e-4), "heard straight away");
}

#[test]
fn a_song_says_what_chord_it_is_on() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let song = music::compile("let bpm = 120\nlet length = 4\nlet harmony = \"<Am F>\"\nlet main = sine 110", 48000.0)
        .unwrap();
    let harmony = song.harmony();
    assert_eq!(harmony.at(0.5)[0], 57.0);
    assert_eq!(harmony.at(1.5)[0], 53.0);
    assert_eq!(harmony.at(4.5)[0], 57.0, "and round again");
    // A chord's notes, in turn, each nearest what's asked for
    let first = harmony.notes(0.5, music::Tune::Climb(76.0), 0)[0].0;
    let second = harmony.notes(0.5, music::Tune::Climb(76.0), 1)[0].0;
    assert_ne!(first, second);
    assert!((first - 76.0).abs() <= 6.0);
}

/// Letting go of a held sound with the queue of changes full doesn't grow it on the audio thread
#[test]
fn letting_go_with_the_queue_full_never_allocates() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let src = "let tone f g = sine f * adsr 0 0 1 0.01 g\nlet main = mix [live \"held\" 4 tone \"c4\", live \"flood\" 64 tone \"c4\"]";
    let mut song = music::compile(src, 48000.0).unwrap();
    let mut out = vec![0.0f32; 512];
    song.fill(&mut out);
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..4 {
        song.hold(0, 0.0, 1.0);
    }
    // Far off, so they wait in the queue, until it's full
    for _ in 0..5000 {
        song.trigger(1, 0.0, 1.0, 10_000_000);
    }
    song.release(0);
    song.fill(&mut out);
    let made = ALLOCATIONS.load(Ordering::Relaxed) - before;
    assert_eq!(made, 0, "{made} allocations");
}

/// Let go of in the block it was held in (both came while the audio thread was busy), a sound stops
#[test]
fn held_and_let_go_of_at_once_stops() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/songs/effects.song")).unwrap();
    let mut song = music::compile(&source, 48000.0).unwrap();
    for live in 0..song.live_names().len() {
        song.hold(live, 0.0, 1.0);
        song.release(live);
    }
    let mut out = vec![0.0f32; 48000];
    for _ in 0..20 {
        song.fill(&mut out);
    }
    let left = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
    assert!(left < 0.001, "still sounding: {left}");
}
