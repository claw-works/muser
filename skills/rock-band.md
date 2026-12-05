# A rock band: guitars, bass, drums, amp and pedals

Everything here is in muser and the yinse library; nothing needs a plugin. The sounds are extracted from recordings (see [yinse.md](yinse.md)),
the amp and the pedals are effects ([effects/amp.md](effects/amp.md) and the pages it links to). Install the library once
(`git clone` muser-yinse and put it on `MUSER_YINSE_PATH`), or what a project names: `muser yinse install pluck/freepats/electric-guitar-di`.

## The instruments

| Part | Instrument | Notes |
|---|---|---|
| Electric guitar, bright | `yinse:pluck/freepats/electric-guitar-di` | bridge pickup, recorded direct: put an `amp` after it. Lowest note A1, so drop tunings work (write the low notes) |
| Electric guitar, thick | `yinse:pluck/karoryfer/emily-guitar-di` | both pickups, flatwound strings; quieter into the amp (needs more gain for the same dirt) |
| Bass, pick | `yinse:pluck/karoryfer/babyblue-bass` | five-string, down to B0 |
| Bass, fingers | `yinse:pluck/karoryfer/darkblack-bass` | darker; ghost notes and staccato as articulations |
| Drums | `yinse:kit/tchackpoum/tchimera` | rock / pop kit. Its keys are its own: kick 36 (damped) / 35 (open), snare 38, side stick 37, toms 48 45 41 31, hi-hat 42 / 23 (half) / 46 (open) / 44 (pedal), crashes 55 and 52 (edge) 49 and 57 (bow), trash 32, ride 51 / 53 (bell) / 59 (edge) |
| Drums, heavier | `yinse:kit/muldjord/rock-kit` | General MIDI keys, two kicks (35, 36), china 52 |
| Steel-string acoustic | `yinse:pluck/meta/steel-guitar` | strumming and fingerpicking; no amp |
| Nylon-string | `yinse:pluck/meta/nylon-guitar`, `yinse:pluck/freepats/classical-guitar` | on the Meta one velocities up to 0.5 are fingerstyle, above that picked |
| Piano | `yinse:strike/meta/upright-piano`, `yinse:strike/grand-piano` | |
| Organ | `organ.jazz` / `organ.full` with a `rotary` effect | |

Extracted cymbals are the weak part of a kit (some dozens of resonances and noise): fine in a band, thin when exposed.

## Playing techniques (note fields; details in [instruments/yinse-extract.md](instruments/yinse-extract.md))

- Palm mute `"mute": true`; how hard the palm presses is the track's `"mute"` in `instrument_params` (0.85 tight chugs for fast riffs; 0.5 for the chugs of a
  breakdown or a half-time riff, which keep their pitch and ring - automate it between sections). Let slow chugs last until the next one; do not write them short.
- Dead notes `"articulation": "dead"` (funk strumming), natural harmonics `"articulation": "harmonic"`, pinch harmonics `"articulation": "pinch"` (the squeal of a lead).
- Bends and vibrato with `bend` (up to two octaves); grace notes, mordents, fermatas as note fields (see SKILLS.md).
- Chords: `"strum": 6` in `instrument_params` (milliseconds between strings) rolls every chord, down on the beats and up between them.
  A power chord is root, fifth, octave. In an arpeggio let every note ring to the end of the bar.
- A whammy bar: a `pitch_shift` effect with `semitones` automated ([effects/pitch_shift.md](effects/pitch_shift.md)).

## Rigs (the `effects` of a guitar track)

```json
"rhythm, high gain":  [ { "type": "distortion", "mode": "overdrive", "drive_db": 8, "low_cut_hz": 250, "tone_hz": 4500, "cabinet": "none" },
                        { "type": "amp", "model": "yinse:amp/freepats/metal", "gain": 5.5, "bass": 8, "mid": 6.5, "treble": 4.5, "presence": 4 } ],
"rhythm, crunch":     [ { "type": "amp", "model": "yinse:amp/cloudbeer/crunch", "gain": 6.5 } ],
"clean":              [ { "type": "compressor", "threshold_db": -22, "ratio": 4, "makeup_db": 3 },
                        { "type": "amp", "model": "yinse:amp/freepats/clean", "gain": 4 },
                        { "type": "chorus", "voices": 1, "rate_hz": 0.6, "depth_ms": 3, "delay_ms": 8, "mix": 0.35 } ],
"lead":               [ { "type": "distortion", "mode": "overdrive", "drive_db": 8, "low_cut_hz": 250, "tone_hz": 4500, "cabinet": "none" },
                        { "type": "amp", "model": "yinse:amp/freepats/metal", "gain": 4, "mid": 7, "treble": 4, "presence": 4 },
                        { "type": "eq", "shape": "lowpass", "frequency": 5500, "q": 0.7 },
                        { "type": "delay", "time_beats": 0.75, "feedback": 0.3, "mix": 0.18, "tone_hz": 3000 } ],
"blues lead":         [ { "type": "amp", "model": "yinse:amp/cloudbeer/crunch", "gain": 8, "treble": 5.5 },
                        { "type": "spring_reverb", "mix": 0.18, "decay_seconds": 1.8 } ]
```

- The overdrive in front is a boost, not the distortion: little drive, lows cut, mids pushed into the amp; the amp's own gain can then come down.
- High gain eats the low end of the tone: turn the amp's `bass` up and `treble` / `presence` down until 120-250 Hz is at least as strong as 1-3 kHz.
- No `gate`: these guitars have no noise of their own, and a gate only cuts holes between the notes. It is for recordings of real guitars.
- More in the pedal pages: `wah`, `phaser`, `flanger`, `rotary`, `graphic_eq`, `swell`, `feedback`, `pitch_shift`, `tremolo`.

A metal bass is two tracks with the same notes: one clean and low (`compressor`, then `eq` lowpass 220 Hz), one for the bite
(`eq` highpass 300 Hz, `distortion` drive 36 without cabinet, `eq` lowpass 3 kHz, a `compressor` at ratio 10). One track with half the
distortion mixed in makes the higher notes buzz far more than the low ones.

## Mixing a band (what listening settled)

- **Rhythm guitars sit about 5 LU under the drum bus each** (`muser mix-report`, loudest three seconds). A distorted guitar is a wall without gaps;
  at the same loudness reading as the drums it buries them: the kick and snare are still there below 300 Hz, but their attack at 2-6 kHz is under the guitars.
- **Double-track with two different guitars**, panned wide: the same instrument playing the same notes left and right is nearly one sound, not two takes.
- **Drums on four tracks** (kick, snare, toms, cymbals - the same kit on each, each with its own notes): kick with an `eq` peak near 3.5 kHz
  (the beater: +3 dB for soft music, +6 rock, +10 metal) and a `compressor`; snare with peaks at 200 Hz and 5 kHz; cymbals highpassed at 300 Hz
  and outside the drum bus compression.
- A little short room reverb on a bus (guitars and drums sent to it) fills the space between the notes; a compressor (ratio 2.5) and a limiter on the master.
  A finished band lands near -13 to -14 LUFS.
- Drums for an acoustic song: half the velocity (the kit's soft layer) and another 6 LU down.
