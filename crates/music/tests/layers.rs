//! Layers (`layer` in the prelude): a part comes in from a `level` on, unless it's held on or off
//! (the input "layer:NAME")

const RATE: f32 = 48000.0;

/// The level of the fifth second, with `inputs` set from the start
fn loudness(src: &str, inputs: &[(&str, f32)]) -> f32 {
    let mut song = music::compile(src, RATE).unwrap();
    for (name, value) in inputs {
        assert!(song.set_input(name, *value), "the song reads {name}");
    }
    let mut out = vec![0.0; RATE as usize * 2 * 5];
    song.fill(&mut out);
    let last = &out[RATE as usize * 2 * 4..];
    (last.iter().map(|s| s * s).sum::<f32>() / last.len() as f32).sqrt()
}

#[test]
fn a_layer_comes_in_by_level_unless_held() {
    let src = r#"
let level = input "level" 1
let main = mix [sine 220 |> amp 0.1, sine 660 |> amp 0.1 |> layer "high" 3]
"#;
    let song = music::compile(src, RATE).unwrap();
    assert!(song.input_names().iter().any(|n| n == "layer:high"), "{:?}", song.input_names());
    let one = loudness(src, &[("level", 1.0)]);
    let both = loudness(src, &[("level", 3.0)]);
    assert!(both > one * 1.3, "in from level 3: {one} then {both}");
    let held_off = loudness(src, &[("level", 6.0), ("layer:high", 0.0)]);
    let held_on = loudness(src, &[("level", 1.0), ("layer:high", 1.0)]);
    let unheld = loudness(src, &[("level", 3.0), ("layer:high", -1.0)]);
    assert!((held_off - one).abs() < one * 0.01, "held off: {held_off} against {one}");
    assert!((held_on - both).abs() < both * 0.01, "held on: {held_on} against {both}");
    assert!((unheld - both).abs() < both * 0.01, "-1 follows the level");
}

/// How loud a song is over the next `seconds`
fn next(song: &mut music::Song, seconds: f32) -> f32 {
    let mut out = vec![0.0; (RATE * seconds) as usize * 2];
    song.fill(&mut out);
    (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt()
}

/// A layer turned on or off waits for the next bar (2 s at 120 bpm) and fades; 3 and 2, for
/// listening, are at once
#[test]
fn a_hold_waits_for_the_bar_unless_its_for_listening() {
    let src = "let main = sine 440 |> layer \"a\" 9";
    let mut song = music::compile(src, RATE).unwrap();
    song.set_input("layer:a", 0.0);
    assert!(next(&mut song, 0.5) < 1e-4);
    song.set_input("layer:a", 1.0);
    assert!(next(&mut song, 1.4) < 1e-4, "not before the bar");
    let coming = next(&mut song, 0.6);
    assert!(coming > 1e-3 && coming < 0.5, "fading in from it: {coming}");
    next(&mut song, 5.0);
    assert!(next(&mut song, 0.5) > 0.65, "all in");
    // At once
    song.set_input("layer:a", music::eval::layer_now(false));
    next(&mut song, 0.5);
    assert!(next(&mut song, 0.2) < 0.02);
    song.set_input("layer:a", music::eval::layer_now(true));
    next(&mut song, 0.5);
    assert!(next(&mut song, 0.2) > 0.65);
}

/// A layer that's off isn't worked out, and a song sounds as loud as if it were: with sweeps
/// still in step, and notes held since before it came on
#[test]
fn a_layer_thats_off_sleeps_and_wakes_in_place() {
    let src = r#"
let tone f g = sine f * adsr 0.01 0.1 1 0.05 g * 0.2
let sweep = lfo 0.21
let held = play tone "<a3 c4>" |> amp (0.2 + 0.8 * sweep) |> layer "held" 9
let hits = play tone "a5*8" |> layer "hits" 9
let main = mix [play tone "a2*4", held, hits]
"#;
    let start = |sleep: bool| {
        let mut song = music::compile(src, RATE).unwrap();
        song.sleep_voices = sleep;
        song
    };
    let (mut asleep, mut awake) = (start(true), start(false));
    next(&mut asleep, 1.0);
    next(&mut awake, 1.0);
    assert_eq!(asleep.layers_asleep(), (2, 2));
    assert_eq!(awake.layers_asleep(), (0, 2));
    // On and off, each from partway through a bar, and round again
    for (i, (held, hits)) in [(1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0), (1.0, 1.0)].into_iter().enumerate() {
        for song in [&mut asleep, &mut awake] {
            song.set_input("layer:held", held);
            song.set_input("layer:hits", hits);
        }
        for tenth in 0..173 {
            let (a, b) = (next(&mut asleep, 0.1), next(&mut awake, 0.1));
            assert!((a - b).abs() < 0.05 * b + 2e-3, "{a} against {b}, {tenth} tenths after change {i}");
        }
        let off = [held, hits].iter().filter(|x| **x == 0.0).count();
        assert_eq!(asleep.layers_asleep().0, off, "after change {i}");
    }
}

/// What a layer only shares goes on while it's off: a part another reads too
#[test]
fn what_a_layer_shares_stays_awake() {
    let src = r#"
let tone f g = sine f * adsr 0.01 0.1 1 0.05 g * 0.3
let part = play tone "a3"
let main = mix [part, part |> lowpass 400 0 |> layer "filtered" 9]
"#;
    let mut song = music::compile(src, RATE).unwrap();
    next(&mut song, 1.0);
    assert!(next(&mut song, 0.5) > 0.1, "the part still plays");
}

/// A layer comes back with none of the echoes it had when it went
#[test]
fn a_layer_comes_back_without_its_old_echoes() {
    // A note in the first bar of every 16 (2 s a bar), echoing for a long time
    let src = r#"
let tone f g = sine f * adsr 0.01 0.1 1 0.05 g
let main = play tone (roll 16 [[0, 1, a4, 1]]) |> delay 0.5 0.95 1 |> layer "echo" 9
"#;
    let mut song = music::compile(src, RATE).unwrap();
    song.set_input("layer:echo", music::eval::layer_now(true));
    next(&mut song, 3.0);
    assert!(next(&mut song, 1.0) > 0.1, "echoing");
    song.set_input("layer:echo", music::eval::layer_now(false));
    next(&mut song, 8.0);
    assert_eq!(song.layers_asleep(), (1, 1));
    song.set_input("layer:echo", music::eval::layer_now(true));
    next(&mut song, 1.0);
    assert!(next(&mut song, 2.0) < 1e-4, "the old echoes are gone");
}
