# Requirements: the whole app

From 2026-12-17. "Done" is in the prototype; the rest is what it should grow into.

**What it's for:** composing, for someone who plays and improvises and wants a good tool to get from
there to written music. Making it work, and very usable, comes before everything else.

## Notation

- Sheet music is the way notes are put in and read, not a piano roll. (Done)
- G sharp and A flat, and the like, are different notes and stay as they were written. (Done)
- Every key signature. (Done: 7 flats to 7 sharps)
- Notes and rests from a whole down to a 32nd, dotted too, with ties and triplets. (Done)
- As many staves as the piece has instruments. (Done, up to 32)
- No bass tab.
- **Loops**, in standard notation: a phrase that goes round, written as a loop in the song too rather than
  as its notes over and over. (Wishlist, 2026-12-17; not needed for a first version)
- MuseScore's pieces brought in, by MusicXML. (Later)

## Putting notes in

- As in MuseScore, or near it, from the keyboard and with the mouse. Keys go by the letter they
  type, so any layout works. (A start)

## Playing

- Each stave's instrument is chosen from the library. (Done)
- Play, loop, mute and solo, as in a DAW: Ableton Live is the reference for how they should feel. (A start)

## Files

- A score saved in its own format, losing nothing, and opened again; and exported as a `.song`. (Done)
- It works on its own, without the repo the sound engine came from. (Done)

## The language

- Later, in the app: define your own instruments, arpeggios and more. First the app has to be good.
- The score is in the app's own format (`.lstaff`), and is turned into a `.song` for the sound engine: seen
  with the λ button, and exported from the File menu. One way only: a `.song` isn't read back. (Done)

## The look

- Its own, not MuseScore's (2026-12-17): the keys and the way it works stay as they are, as they're what
  makes it quick to use, but how it looks is ours. What's selected is in brackets, note lengths are a
  strip of narrowing blocks along the bottom, and the colours are plum and marigold, with raspberry
  for what's being worked on.
- Dark paper, for dark rooms (2026-12-19): the moon button next to the ?, remembered for next time. Plum
  paper and dimmed warm ink rather than white on black, as thin bright lines on black glow. (Done)
- The logo: staff lines, with a lambda where the clef would be.
