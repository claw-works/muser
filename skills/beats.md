# Beats: drum machine, 808, slicing, rapping

For hip-hop, trap, drill, boom bap, jungle and anything else built from a drum machine, a sliding sub bass and chopped recordings.

## Drum machine

The kits are `drums.trap`, `drums.808`, `drums.909`, `drums.lofi` … (`muser instruments drums`); the pattern is a `grid` (see [notation.md](notation.md)).
What a beat needs beyond plain steps:

- **Rolls**: `[ ]` puts several hits into one step - `[xx]` two, `[xxx]` a triplet, `[xxxx]` four, `[3579]` four getting louder.
  A trap hat: `"hat": "x.x.x.x.[xx]x.x.x.x.x.[xxx]x[xx]"`.
- **Swing**: `"humanize": { "swing": 56, "swing_unit": 0.25 }` on the track (50 straight, 54 – 58 boom bap, 66.7 a triplet shuffle).
- **Half-time feel**: write the tempo twice as fast (140 for a 70-bpm trap song) and put the snare on beat 3 of the bar: hats then have room for rolls.
- **Ghost notes** `o` and velocities `1`–`9` keep a pattern from sounding typed.
- **The machines of the library** (`yinse:drum/cloudbeer/606`, `808`, `909`) have a machine's knobs on every piece, as `instrument_params`:
  `"kick.tune": -3` (semitones), `"kick.decay": 1.5` (times as long), `"snare.tone": 0.5` (the filters of the noise and the metal up or down, pitch
  untouched), `"snare.snap": 1.6` (how much noise: the snares, the hiss of a clap; 0 none), `"hat.level_db": -2`. All of them can be automated.

## 808

`yinse:synth/cloudbeer/808-bass` (the middle one), `808-sub` (clean, long, stays out of the way), `808-punch` (short, hard, driven - the 808 that is also the kick).

- They play **one note at a time and slide**: a note that starts before the one before has ended glides to its pitch. Write overlaps where you want
  slides and gaps where you want the knock again.
- Keep them between about E0 and G2 (keys 28 – 55); below that only large speakers answer.
- The 808 usually falls with the kick. Either leave the kick out where the 808 hits (`808-punch` has its own knock), or keep the kick short and
  duck the 808 under it (a `compressor` on the 808 with `"sidechain": "<kick track>"`).
- `muser yinse check yinse:synth/cloudbeer/808-punch --pitch 33` says what the note does in words (how long it rings, how deep the knock is).

## Slicing

```
muser yinse slice loop.wav --beats 8 --project song.muser.json          # cut at the hits
muser yinse slice vocal.wav --slices 16 --bpm 90 --name vox --project song.muser.json   # cut into equal parts
```

It copies the recording next to a small file and makes the instrument `yinse:slice/local/<name>`: slice 1 on key 36 (C2), slice 2 on 37 …; key 35 is
the whole recording. It prints every slice with its key and the beat it was on, and a clip that replays the slices where they were - rearranging
the notes of that clip is chopping. `--beats` (or `--bpm`) says how long the recording is in beats; without it the length is guessed and said so.
`--sensitivity` (0 … 1) takes more or fewer hits for slices.

`instrument_params`:

| | |
|---|---|
| `"stretch": 1` | every slice is stretched to the project's tempo, pitch unchanged: for voices and melodies. Without it slices play as recorded and only their places change (the way breaks are chopped: faster and the next slice cuts in, slower and there is air between them) |
| `"pitch": -5` | transpose in semitones; plays slower / faster like a record |
| `"hold": 1` | a slice sounds only as long as its note (otherwise it plays to its end) |
| `"choke": 0` | slices ring over one another (otherwise a new one cuts the one before) |
| `"reverse": 1` | slices play backwards |

Use only recordings you may use: your own playing or singing, something rendered with muser, or a source whose licence allows it (`--source` keeps
a note of it in the file). The recording stays next to the project (or in this machine's library without `--project`) and travels with
`muser export-project`.

## Rapping: the words

A clip of a vocal track can be written as rap: the words in their rhythm, and every syllable's pitch follows its tone instead of a melody.

```json
{ "name": "rap", "instrument": "yssinger:<your singer>",
  "clips": [{ "start": 0, "length": 8,
    "rap": "半夜 三点 屏幕 还亮 0 我在 写歌 0 / 键盘 敲出 鼓点 的 重量 - 0 0" }] }
```

- **Rhythm.** Every word (separated by spaces) takes one `unit` - half a beat by default - and its characters share it: `半夜` is two sixteenths,
  `听不见` a triplet, `的` alone an eighth. `-` holds the syllable before it for another cell, `0` (or `.`) is a rest, `|` a bar line for the eye.
  Eight words fill a bar of 4/4 at the default unit. `/` or a new line ends a phrase.
- **Pitch.** Not a melody: speech. Around `pitch` (the speaking pitch, MIDI, default 50 = D3) tone 1 is high and level, tone 2 rises, tone 3 is
  low, tone 4 falls, a neutral syllable follows the one before it; a phrase sinks by `fall` semitones (2) from its first syllable to its last.
  `range` (6) is the distance between the highest and the lowest tone. `"tones": false` chants everything on one pitch.
- **Readings.** Each character gets its most common reading; two third tones in a word, 一 and 不 change as in speech. Where another reading is
  meant write it: `重(chong2)`, `得(de5)`, `行(hang2)`. Pinyin and English go in as they are (`yo`, `go2`). `^` after a syllable accents it.
- **Check it without ears:** `muser rap "<text>"` prints every syllable with its reading, tone and beat, how many beats the text takes, and the
  characters that have another reading. Fit the count to the bars before rendering.
- **Ways of saying it** (`"style"`): `talk` - like speech, every syllable on its tone (the default); `chant` - everything on one pitch, a chant
  or a machine; `wide` - the tones twice as wide, exaggerated. All of them are meant to be used: pick by the song. `pitch` moves the whole voice
  (50 = D3 is low and close; 55 = G3 brighter).
- **Options** as an object: `"rap": { "text": "…", "style": "talk", "unit": 0.5, "pitch": 50, "range": 6, "fall": 2, "velocity": 1, "tones": true }`
  (`range` and `tones` written out override the style).

Which voice: a singer trained with `muser singer` (`yssinger:<name>`) is a chanting voice and suits this best; a recorded voicebank
(`ysvocal:<name>`) is silent on syllables it has no recording of (the render says which); `yinse.voice.*` always speaks, like a machine.
What it does not do: no stress beyond `^`, no change of voice quality (shouting, whispering), no rhythm finer than the cells you write; English
words are sung as written on the middle pitch. The tone values are the standard five-level ones for Mandarin (55, 35, 21(4), 51).
