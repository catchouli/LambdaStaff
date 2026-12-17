//! Songs come from mods, so they're untrusted: whatever a song says, compiling it gives an
//! error (or a song, clamped where that's sensible), never a crash, a hang or all the memory

/// Compiles a song that should be refused, and says why it was
fn refused(src: &str) -> String {
    match music::compile(src, 48000.0) {
        Ok(_) => panic!("compiled, but shouldn't have: {src}"),
        Err(e) => e.msg,
    }
}

#[test]
fn recursing_forever_is_an_error() {
    let msg = refused("let f x = f x\nlet main = f 1");
    assert!(msg.contains("too deeply"), "{msg}");
    // And again, so a count left wrong by the first would show
    let msg = refused("let g x = 1 + g x\nlet main = g 1 + g 2");
    assert!(msg.contains("too deeply"), "{msg}");
}

/// Doubling a signal 2^17 times makes a chain of 131k nodes, under the node limit: refused
/// for its length, not flattened (or dropped) a node at a time down the thread's stack
#[test]
fn a_long_chain_of_signals_is_an_error() {
    let ts = "t (".repeat(17);
    let src = format!("let t f x = f (f x)\nlet sq x = x * x\nlet main = {ts}t sq{} (saw 1)", ")".repeat(17));
    let msg = refused(&src);
    assert!(msg.contains("more than"), "{msg}");
}

/// The same doubling, of functions: a chain of closures, each holding the one before
#[test]
fn a_long_chain_of_functions_is_an_error() {
    let ts = "t (".repeat(17);
    let src = format!("let t f x = f (f x)\nlet d f = \\x -> f x\nlet main = {ts}t d{} id 1", ")".repeat(17));
    refused(&src);
}

/// Of patterns, too
#[test]
fn a_long_chain_of_patterns_is_an_error() {
    let ts = "t (".repeat(17);
    let src = format!("let t f x = f (f x)\nlet r p = rev p\nlet main = play pluck ({ts}t r{} \"c4\")", ")".repeat(17));
    let msg = refused(&src);
    assert!(msg.contains("patterns inside each other"), "{msg}");
    // And in mini-notation
    let msg = refused(&format!("let main = play pluck \"c4{}\"", "*1".repeat(5000)));
    assert!(msg.contains("patterns inside each other"), "{msg}");
}

#[test]
fn deep_brackets_are_an_error() {
    for (open, close) in [("(", ")"), ("[", "]"), ("- ", ""), ("id <| ", ""), ("id $ ", ""), ("\\x -> ", "")] {
        let src = format!("let main = {}1{}", open.repeat(100_000), close.repeat(100_000));
        let msg = refused(&src);
        assert!(msg.contains("nested more than"), "{open}: {msg}");
    }
    for (open, close) in [("[", "]"), ("<", ">")] {
        let src = format!("let main = play pluck \"{}c4{}\"", open.repeat(100_000), close.repeat(100_000));
        let msg = refused(&src);
        assert!(msg.contains("brackets more than"), "{open}: {msg}");
    }
}

/// Long expressions with no brackets are deep too: `1 + 1 + 1 ...`
#[test]
fn long_expressions_are_an_error() {
    for op in [" + ", " * ", " |> id ", " "] {
        let src = format!("let main = 1{}", format!("{op}1").repeat(200_000));
        let msg = refused(&src);
        assert!(msg.contains("split it up"), "{op}: {msg}");
    }
}

/// But deep's fine up to a point
#[test]
fn reasonably_deep_is_fine() {
    let src = format!("let main = {}1{}", "(".repeat(150), ")".repeat(150));
    music::compile(&src, 48000.0).unwrap();
    let src = format!("let main = 1{}", " + 1".repeat(900));
    music::compile(&src, 48000.0).unwrap();
}

/// Compiles a song, if it does, and plays a few seconds of it: all quickly
fn quick(src: &str) -> Result<(), String> {
    let started = std::time::Instant::now();
    let r = music::compile(src, 48000.0).map(|mut song| {
        let mut out = vec![0.0; 48000 * 2 * 3];
        song.fill(&mut out);
        assert!(out.iter().all(|s| s.is_finite()));
    });
    let took = started.elapsed().as_secs_f64();
    assert!(took < 5.0, "{took:.1} s: {src}");
    r.map_err(|e| e.msg)
}

/// Patterns that would do no end of work are refused, or kept within bounds
#[test]
fn busy_patterns_are_bounded() {
    let refused = [
        "let main = play pluck (fast 1e9 \"c4\")",
        "let main = play pluck (slow 1e9 \"c4\")",
        "let main = play pluck (loop 1e-9 \"c4\")",
        "let main = play pluck (euclid 3 100000000 \"c4\")",
        "let main = play pluck \"c4*100000000\"",
        "let main = play pluck \"c4!100000000\"",
        "let main = play pluck \"c4@100000000 e4\"",
        "let main = play pluck \"<c4@100000000 e4>\"",
        "let main = play pluck \"x(3,100000000)\"",
        // Fast enough at each step, but far too fast all together
        "let main = play pluck (fast 1024 $ fast 1024 $ fast 1024 \"c4\")",
        "let main = play pluck \"[[[c4*1024]*1024]*1024]\"",
        "let main = play pluck \"[[[c4!1024]!1024]!1024]\"",
    ];
    for src in refused {
        assert!(quick(src).is_err(), "{src}");
    }
    // Euclidean rhythms turned a long way, and a harmony that goes on for ever, are fine
    quick("let main = play pluck \"x(3,8,9000000000000000000)\"").unwrap();
    quick("let length = 1e300\nlet harmony = \"<Dm Am>\"\nlet main = play pluck harmony").unwrap();
    quick("let harmony = fast 1024 \"c4*1024\"\nlet main = 0").unwrap();
}

/// A range can't go on for ever (adding 1 to 1e17 leaves it 1e17), nor lists fill memory
#[test]
fn ranges_and_lists_are_bounded() {
    let many = format!("let r = range 1 10000\nlet main = cat [{}]", vec!["map id r"; 200].join(", "));
    for src in ["let main = mix (range 1e17 1e17)", "let main = mix (range 0 1e12)", &many] {
        let msg = quick(src).expect_err(src);
        assert!(msg.contains("range") || msg.contains("lists"), "{msg}");
    }
    quick("let main = mix (map sine (range 100 103)) * 0.1").unwrap();
    quick("let main = mix (range 3 1)").unwrap();
}

/// Thousands of voices over a big graph: working out what each owns is one pass, not one a
/// voice (that took hours), and there's a limit to voices
#[test]
fn many_voices_compile_quickly() {
    let inst =
        "let inst f g = (saw f + saw (f * 1.01) + saw (f * 0.99)) |> lowpass 2000 0.2 |> amp (adsr 0.01 0.1 0.5 0.2 g)";
    let plays = vec!["poly 64 inst \"c4 e4\""; 60].join(", ");
    quick(&format!("{inst}\nlet main = mix [{plays}] * 0.01")).unwrap();
    let plays = vec!["poly 64 inst \"c4 e4\""; 70].join(", ");
    let msg = quick(&format!("{inst}\nlet main = mix [{plays}] * 0.01")).unwrap_err();
    assert!(msg.contains("voices"), "{msg}");
}

/// Each delay takes 1.5 MB, and few nodes: memory has a budget of its own
#[test]
fn memory_is_bounded() {
    let msg = refused("let d x = delay 0.3 0.4 0.3 x\nlet main = mix (map (\\i -> d (sine 440)) (range 1 1000))");
    assert!(msg.contains("MB"), "{msg}");
    quick("let d x = delay 0.3 0.4 0.3 x\nlet main = mix (map (\\i -> d (sine 440)) (range 1 20)) * 0.01").unwrap();
}

/// An EQ pushed to absurd lengths is clamped, not infinite
#[test]
fn eq_is_clamped() {
    for src in [
        "let main = sine 1000 * 0.1 |> peak 1000 2000 1",
        "let main = sine 1000 * 0.1 |> peak 1000 (-2000) 0.0001",
        "let main = sine 1000 * 0.1 |> lowshelf 100 1e30",
        "let main = sine 1000 * 0.1 |> highshelf 100 (-1e30)",
    ] {
        quick(src).unwrap();
    }
}

/// Inputs from outside are kept to numbers, and if the sound goes infinite anyway it's reset
/// rather than poisoned for good (an echo would keep the NaN for ever)
#[test]
fn infinities_in_the_sound_are_reset() {
    let src = "let x = input \"x\" 0.1\nlet main = sine 440 * x * x * x * x * x * x * x |> delay 0.1 0.9 0.5";
    let mut song = music::compile(src, 48000.0).unwrap();
    let mut out = vec![0.0; 9600];
    song.set_input("x", f32::NAN);
    song.fill(&mut out);
    assert_eq!(song.input("x"), Some(0.1));
    song.set_input("x", f32::INFINITY);
    assert_eq!(song.input("x"), Some(music::engine::MAX_INPUT));
    // 1e6 to the 7th is infinite in an f32; times a sine's zero, NaN
    song.fill(&mut out);
    assert!(out.iter().all(|s| s.is_finite()));
    assert!(song.resets() > 0);
    song.set_input("x", 0.5);
    for _ in 0..10 {
        song.fill(&mut out);
    }
    assert!(out.iter().all(|s| s.is_finite()));
    assert!(out.iter().any(|s| s.abs() > 0.001), "it should sound again");
}

/// Infinities and NaNs never get in: they'd poison the sound, or panic a sort
#[test]
fn numbers_are_finite() {
    let huge = format!("let main = play pluck \"c4*{}\"", "9".repeat(400));
    for src in [
        "let main = sine 1e999",
        "let main = sine (1e300 * 1e300)",
        "let main = sine (hz 1e5)",
        "let main = db 1e5 * sine 440",
        "let main = 1e300",
        "let main = play pluck (arp \"up\" \"nan inf\")",
        "let main = play pluck \"1e999\"",
        "let main = play pluck \"infinity\"",
        &huge,
    ] {
        refused(src);
    }
}
