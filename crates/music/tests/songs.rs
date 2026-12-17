//! Every test song compiles and plays, within the limits a mod's song is held to

use std::path::Path;

#[test]
fn every_song_compiles_and_plays() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/songs");
    let mut count = 0;
    let songs = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
    for path in songs {
        if path.extension().is_none_or(|e| e != "song") {
            continue;
        }
        let src = std::fs::read_to_string(&path).unwrap();
        let mut song = music::compile(&src, 48000.0).unwrap_or_else(|e| panic!("{}:{e}", path.display()));
        music::keyboard(&src, 48000.0).unwrap_or_else(|e| panic!("{}: keyboard: {e}", path.display()));
        // A couple of seconds, all of it real numbers
        let mut out = vec![0.0; 48000 * 2 * 2];
        song.fill(&mut out);
        assert!(out.iter().all(|s| s.is_finite()), "{}", path.display());
        count += 1;
    }
    assert!(count >= 3, "only {count} songs in {}", dir.display());
}
