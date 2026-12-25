# Wavetable synth instruments (`yinse:synth/…`): use them, swap their tables, make your own

A wavetable synthesizer in the style of Serum, with its sounds kept as files in the yinse library. Two kinds of thing:

- A **synth instrument** `yinse:synth/<owner>/<name>`: the settings - two wavetable oscillators (position, unison, warp), sub oscillator, noise, filter,
  three envelopes (up to six), up to twelve LFOs (some of them random), a modulation matrix, up to four **macros** with names. It says which wavetables it uses.
- A **wavetable** `yinse:wavetable/<owner>/<name>`: a wav of single-cycle frames. It makes no sound by itself.

Because the two are kept apart, one synth instrument with another wavetable is another instrument.
`muser yinse list` shows what is on this machine; each instrument's README (in the library) says what its macros do and whether another table suits it.

## The short way: three commands and six knobs

You do not have to write an instrument's file. Make one, look at it, change it by name - each change is measured and reported in words:

```sh
muser yinse new night --kind pad bright=-0.3 space=0.4        # kinds: pad, pluck, keys, bass, lead, bell; or --from cloudbeer/pluck
muser yinse show night                                        # every layer in a few lines; the names shown are the paths `set` takes
muser yinse set night attack=-0.4 'effects+=phaser(rate_hz=0.2)' layers+=cloudbeer/fm-bell layer2.gain_db=-10 layer2.send=0.5 'aux+=reverb(mix=1, decay_seconds=5)'
```

`set` and `show` also work on your racks (`muser yinse set my-rack hall.decay_seconds=6 'devices+=echo:delay(mix=0.3)' 'cables+=hall>echo' iron=0.9`)
and drum machines (`muser yinse set my-drums kick.tones1.hz=48 snare.level_db=-3`); `new <name> --from yinse:rack/…` or `yinse:drum/…` copies one to start from.
The kind is kept in the instrument (`"kind": "pad"`; `muser yinse set night kind=keys` changes it): the instrument page groups synths by it.
It is then `yinse:synth/local/night` for every project on this machine (`--project song.muser.json` keeps it next to that project instead).
`set` answers with the instrument as it is now and a line like
`loudness -24.8 → -26.1 LUFS · brightness 1183 → 615 Hz · attack 3231 → 931 ms · width 46 → 36% · holds`, plus warnings (lines starting with `!`).
A mistyped name is refused with the names that exist; nothing is saved then.

**The six knobs** are on every wavetable synth instrument and mean the same on each; 0 is the sound as designed:

| knob | range | what it does |
|---|---|---|
| `bright` | -1 … 1 | the filter, up to three octaves down or up |
| `attack` | -1 … 1 | how the note begins: -1 at once, 1 a slow swell (30 times faster / slower) |
| `release` | -1 … 1 | how long it rings: decay and release, up to 8 times shorter / longer |
| `motion` | -1 … 1 | everything the LFOs do: -1 still, 1 twice as much |
| `width` | -1 … 1 | stereo: -1 mono, 1 twice as wide |
| `space` | 0 … 1 | a hall behind the sound: 0.3 some, 1 far away |

Turn them for one track in `instrument_params` (`{ "bright": 0.3, "space": 0.4 }`, automation works too), or for good with `muser yinse set`
(kept in the file as `"play": { … }`). In a layered instrument `2.bright` reaches one layer. A macro cannot take one of these six names.
Reach for the knobs first; go into `filter.cutoff`, `env.amp.attack`, `mod+=…` only for what they cannot do. The rest of this page is that detail.

## Playing one

```json
{ "name": "bass", "instrument": "yinse:synth/cloudbeer/wobble-bass",
  "instrument_params": { "wobble": 0.6, "table1": "yinse:wavetable/cloudbeer/vowels" },
  "automation": [{ "target": "instrument", "param": "wobble", "shape": "points", "points": [[0, 0.2], [16, 1]] }],
  "clips": [ … ] }
```

- **Macros** are the handles: write them by name in `instrument_params` (0 … 1) and automate them. `muser instruments yinse:synth/…` lists them.
- Also always there: `cutoff` (a multiple of the instrument's own; 0.5 = an octave darker), `resonance`, `position1` / `position2` (added to the oscillators'
  table positions), `level_db`, `glide`.
- **`table1` / `table2`** put another wavetable into oscillator 1 / 2: a library table, or the path of a wav (relative to the project).
  Tables are levelled when they are read, so the volume stays about the same (within some 3 dB after a filter).
- LFOs written in beats follow the project's tempo. A note's `bend` reaches two octaves. Mono instruments slide when notes overlap.
- The first ones in the library: `supersaw`, `reese-bass`, `wobble-bass`, `growl-bass`, `pluck`, `evolving-pad`, `sync-lead`, `808-bass`, `fm-bell`, `pwm-keys`,
  `ring-bell` (ring modulation), `sync-sweep-bass` (oscillator sync), `anthem-stack` (three layers).

## Putting it under the user's hands: `muser desk`

When the user wants to play ("open the instrument desk, I want a sound like raindrops that breathes"): find or make the sound, then put it on the sound card.
No browser is needed; a MIDI keyboard plugged into the machine plays it at once.

```bash
muser yinse new rain --kind pluck release=0.4 space=0.5 motion=0.6   # or choose one: muser yinse search / list
muser desk rain                 # on the sound card; prints the sound card, the latency and the MIDI keyboards found
muser desk space=0.7            # turn a knob of what is playing (the user is still playing)
muser yinse set rain filter.cutoff=1800 && muser desk rain   # changed the instrument itself: load it again
muser desk yinse:synth/cloudbeer/glass-choir                # another instrument; held keys carry over
muser desk                      # what is playing
muser desk --off                # stop; --quit also ends the background process
```

Any `"instrument"` a project can name works (built-in ones, sampled ones, racks, drum machines). If no keyboard is found, say so and give the page's
address (the computer keyboard plays there). You cannot hear it: say what you made in words (`muser yinse set` and `check` measure it) and ask.

## Making an instrument for a song

When the person describes a sound ("a bass that talks, with some metal in it"), make it next to the project, in `yinse/`:
the project finds it there first, and the project folder can be copied with its instruments.

```
song.muser.json
yinse/
  wavetables/local/metal/metal.wav  + meta.json        ← muser yinse wavetable make … --name metal --project song.muser.json
  instruments/synth/local/talking-bass/talking-bass.yinse.json
```

1. **Pick the instrument to start from**: the one whose behaviour is what is wanted (a wobble, a pluck, a pad …); the table gives the colour.
2. **Make the wavetable from words** (next section), look at what the command prints (frames, how bright each is, whether it brightens along the table).
3. **Write the instrument file**: a few lines on top of a library instrument.

   ```json
   { "format": "muser-yinse-synth", "name": "talking-bass",
     "base": "yinse:synth/cloudbeer/growl-bass",
     "tables": { "a": "yinse:wavetable/local/metal" },
     "filter": { "cutoff": 1900 }, "macros": { "talk": 0.2 } }
   ```

   `base` takes everything from that instrument; what is written here replaces it (objects field by field, `osc` and `lfo` entry by entry,
   `macros` as `{ name: value }`). The table names (`a`, `b`) are the base's: see its file.
4. **Check it without ears**: `muser yinse check yinse:synth/local/talking-bass --project song.muser.json --tempo <the song's>`.
5. Use it in the project (`"instrument": "yinse:synth/local/talking-bass"`), automate its macros, **render and let the person listen**.
   The check only rules out what is plainly wrong; whether it sounds right is theirs to say.

For a person there is a page: `muser yinse edit --project song.muser.json --open` (the "Synth" tab of `muser studio`). It shows the tables, the filter, the envelopes and
the LFOs on one screen as pictures to drag (they move with the sounding note; modulation, effects, arpeggiator and layers have a tab each), plays live from the computer or a MIDI keyboard, runs the check, and saves into this machine's library
(`$MUSER_HOME/yinse/instruments/synth/local/<name>/`, by default under `~/.local/share/muser`; found by every project as `yinse:synth/local/<name>`) - the files it writes are the ones described
here (an instrument made from a library one keeps its `base` and only what was changed).

Where an instrument lives: next to the project (`yinse/`, as above) when it belongs to that one song and must travel with it; in this machine's library when
it is to be reused. `muser export-project song.muser.json -o folder` makes the travelling copy at any time: the project file plus every `yinse:` sound it
uses (with bases, layers, wavetables, an amp's cabinet), copied into `folder/yinse/`. A name found next to the project wins over the same name elsewhere.

## Wavetables from words

`muser yinse wavetable make '<description>' --name <name> --project song.muser.json` (or `--library <folder>`, or `-o file.wav`).
`muser yinse wavetable show <table>` prints the same summary for any table. A description is JSON:

| description | what it is |
|---|---|
| `"saw"` · `"sine"` `"triangle"` `"square"` `"pulse:0.25"` `"saw_n:8"` | one frame of a basic shape (`saw_n:8` = a saw of 8 harmonics) |
| `{ "frames": ["sine", { "harmonics": [1, 0.5, 0, 0.25] }, { "points": [[0, -1], [0.3, 1], [1, -1]] }] }` | key frames: names, harmonic levels, or a drawn shape; positions between them cross-fade |
| `{ "partials": "1 / k * exp(-((k - 1 - 20 * t) / 6) ^ 2)", "count": 64, "frames": 8 }` | the level of harmonic `k` in frame `t` (0 … 1). Never aliases; the easiest to reason about |
| `{ "wave": "sin(2*pi*x) + t * tanh(4 * sin(6*pi*x))", "frames": 8 }` | the waveform at `x` (0 … 1 of the cycle) in frame `t` |
| `{ "wav": "file.wav", "frame": 2048 }` · `"yinse:wavetable/…"` | an existing table (Serum / Vital wavetable wavs are this) |
| `{ "combine": "or", "a": <table>, "b": <table> }` | two tables into one, harmonic by harmonic |

Formulas know `+ - * / ^`, `pi`, `sin cos tan tanh abs sqrt exp ln floor fract sign min max pow` and `saw(x) tri(x) square(x)`.
Three to eight key frames are enough: the oscillator cross-fades between neighbours, more frames only make the file larger.

**Combining** (`combine`): `and` keeps what both have (darker, hollower); `or` keeps what either has (both characters, cleaner than adding);
`multiply` colours one with the other; `odd_even` takes odd harmonics from a, even ones from b; `split` takes harmonics up to `at` from a, the rest from b;
`morph` glides from a to b along the table (`frames`).

How harmonics translate: few harmonics = dark, round · levels falling as 1/k = saw-like, full · only odd ones = hollow (square, clarinet) ·
a bump that moves up along the table = a filter sweep built into the table · two bumps = a vowel · harmonics at 7, 11, 13 … strong = metallic, bell-like ·
a table whose frames differ strongly from one another "talks" when swept.

## Wavetables from a recording

```
muser yinse wavetable make --from-recording a.wav o.wav e.wav i.wav u.wav --frames 5 --name my-voice --project song.muser.json
muser yinse wavetable make --from-recording cello-long-note.wav --frames 8 --name cello --project song.muser.json
```

Each file is one held, pitched sound (a sung vowel, a long note of an instrument; `--start` / `--end` in seconds pick a stretch of a longer file).
Frames are taken evenly along the steady part; each is rebuilt from the harmonics measured there, so noise and room are gone and the frames cross-fade
smoothly. Several files follow one another in the table: a file per vowel makes a table that talks when swept. The command prints the pitch it found and
where it took the frames - if the pitch is an octave off or the stretch is short, the recording was not steady enough.
What it keeps is the timbre at each moment, not the sound: breath, attack and vibrato are not in a wavetable.

## What to change for what you want

| wanted | change |
|---|---|
| darker / brighter | `filter.cutoff` (or `cutoff` in the project); a table with fewer / more harmonics; `position` on a table sorted dark → bright |
| it should move | an LFO or envelope on `osc1.position`, `filter.cutoff` or `osc1.warp` in `mod`; slow and free (`"retrigger": false`, `rate` 0.1 – 0.3) for pads |
| a wobble in time | an LFO with `"beats": 0.5` (twice a beat) … `2`, shape `[[0, 0], [0.5, 1], [1, 0]]`, on `filter.cutoff` (amount in octaves, 2 – 4) |
| a pluck | `env2` with a short `decay` (0.08 – 0.2) and `sustain` 0 on `filter.cutoff` (3 – 5 octaves); amp `sustain` 0 |
| fatter, wider | `unison.voices` 5 – 9, `detune` 0.1 – 0.3 (semitones), `spread`. The voices are evenly spaced (the regular, slightly phasing supersaw); `"jitter": 0.08` spaces them unevenly for a less regular beating |
| more aggressive | `filter.drive_db` 6 – 15; `warp` `sync` or `bend`; `fm` from the other oscillator (0.1 – 0.5); a little `resonance` |
| it should talk / growl | a table of vowels (or any table with very different frames), position swept by an LFO in beats, `warp.sync` a little, drive |
| a knock at the start (808) | `env2` with `decay` 0.03 – 0.06 on `pitch`, 6 – 12 semitones |
| a hollow, thin, moving key sound | `warp.squeeze` moved by a slow LFO (pulse-width modulation) |
| metallic, bell, gong | `ring` between two sines a fifth or more apart (see `ring-bell`); or `fm` with the other oscillator at an odd interval |
| the tearing sweep of oscillator sync | `"sync": true` on oscillator 1, `env2` on `osc1.pitch` (12 – 24 semitones, decay 0.2 – 0.5); see `sync-sweep-bass` |
| one new instrument out of two sounds (half trombone, half cello; a harp that becomes a voice) | `osc[].blend` (below) |
| a sound that breathes, opens, turns, pumps by itself | a ready-made movement: `moves+=breathe` (below) |
| width without detuning, or width that moves | `osc1.stereo` 0.1 … 0.25; `mod+=lfo1>width*0.6` |
| four sounds turning into each other in a circle, a pad that never stands still | `vector` (below) |
| one sound that turns into another, a rhythm inside a held note | `splice` (below); [sound-design.md](sound-design.md) |
| several instruments under one key | `layers` (below): a pad under a pluck, a sub under a lead |
| glide between notes | `"voice": { "mono": true, "legato": true, "glide": 0.05 }` and notes that overlap |
| weight under a bass | `sub.level` 0.4 – 0.6 (a sine an octave below) |
| one knob for the person | a macro: `"macros": [{ "name": "growl", "value": 0 }]` and `{ "source": "growl", "target": "filter.cutoff", "amount": 2 }` in `mod` |

## When they give you a word: too dull, too thin, too stiff

One word, one change, then let them choose: `muser yinse set <instrument> bright=0.5 --try /tmp/try` saves nothing and writes `A-now.wav` and `B-tried.wav`, the same phrase at the same loudness
(louder always sounds better, so an uneven comparison decides nothing). Works on library instruments too. Give them both files, say what to listen for, and only then run it without `--try`.

Measured on fourteen library synths (basses, leads, keys, plucks, pads, a bell), at equal loudness, the middle one of the fourteen:

| they say | first try | what it does | when it does nothing |
|---|---|---|---|
| too bright, harsh | `bright=-0.5` | above 6 kHz -11 dB, 2.5 … 6 kHz -4 dB. `-0.3` is half of that | always works (it adds a filter if there is none). To keep the body and lose only the top: `common+="eq(shape=high_shelf, frequency=4000, gain_db=-5)"` (-5 dB above 6 kHz, nothing below 2.5) |
| too dull, muffled | `bright=0.5` | above 6 kHz +4.5 dB, 2.5 … 6 kHz +2 | 3 in 14: the filter is off or open already. Then the same shelf with `gain_db=5`, or another table |
| too thin | `sub.level=0.25`; for body higher up `common+="eq(shape=peak, frequency=300, gain_db=4, q=0.8)"` | under 120 Hz +8 dB (on a lead with nothing there: +28, a new sound); the peak: 120 … 800 Hz +1, the top -2 | a sub is heard on headphones, hardly on a phone: use the peak there |
| muddy, boxy | the same peak at `gain_db=-5`; in a mix `common+="eq(shape=highpass, frequency=150)"` | 120 … 300 Hz -2, the top +2; the high-pass: under 120 Hz -8 and nothing else | - |
| no punch, soft at the front | `common+="transient_shaper(attack_db=6)"` | the start +4 dB against what follows | `attack=-0.7` alone moved only half of them: most begin at once already, it is for pads |
| too clean, polite | `filter.model=lp12 filter.drive_db=10` | adds harmonics on chords and hot levels, little on one quiet note | **`drive_db` with the filter `off` does nothing at all** (9 in 14); then the effect `distortion` |
| too dry | `space=0.3` | a tail 28 dB louder after the last note, the held sound untouched | `0.6` also widens and softens the front |
| too far, washed out | `release=-0.6`, less `mix` in its reverb and delay | shorter tails | `space` cannot go under the instrument's own effects: see them in `show` |
| too narrow | `width=0.5`, or `osc1.stereo=0.15` | the sides from a fifth of the middle to about twice that | not on a bass |
| too wide, hollow in mono | `width=-0.5` | the sides cut to a quarter | mono already |
| stiff, lifeless | `moves+=breathe`, or `velocity` and `pressure` wired to something they can play | the brightness swells and sinks | `motion=1` only enlarges LFOs that are there: no effect on half of them |

- **The word may be about the song, not the sound.** "Too bright" under a voice is often a level or an EQ on the track; change the instrument when it is wrong alone, the track when it is wrong together.
- **How small is nothing?** The same instrument renders to the same samples every time, so any difference in the numbers is real, but not every difference is heard: under 1 dB of loudness, 5 % of brightness,
  5 points of width there is nothing to report. `yinse set` says so when a change stays under that ("nothing here moved enough to be heard"): look for the cause (a filter that is off, a level of 0, an effect with `mix` 0) before turning it further.
- **One change at a time.** Two changes and one listen cannot be told apart. After three tries that miss, say so and offer another starting instrument.
- Numbers say what moved, never that it is better. Do not tell them it "sounds warmer now"; say what changed and let them hear it.

## The instrument file

```json
{ "format": "muser-yinse-synth", "version": 1, "name": "…", "description": "…", "range": [24, 60],
  "tables": { "a": "yinse:wavetable/cloudbeer/vowels", "b": { "frames": ["saw"] } },
  "osc": [ { "table": "a", "position": 0.1, "level": 0.8, "octave": 0, "semi": 0, "fine": 0, "pan": 0,
             "unison": { "voices": 3, "detune": 0.08, "blend": 0.5, "spread": 0.5, "jitter": 0 },
             "warp": { "mode": "sync", "amount": 0.08 }, "phase": 0, "random_phase": 0, "fm": 0.12, "am": 0, "ring": 0, "sync": false, "reverse": false },
           { "table": "b", "level": 0.25, "octave": 1 } ],
  "sub": { "wave": "sine", "level": 0.5, "octave": -1 }, "noise": { "level": 0, "color": "white" },
  "filter": { "model": "lp24", "cutoff": 1500, "resonance": 0.35, "drive_db": 14, "keytrack": 0.2 },
  "env": { "amp": { "attack": 0.004, "hold": 0, "decay": 0.2, "sustain": 1, "release": 0.07, "curve": 3 }, "env2": { … }, "env3": { … } },
  "lfo": [ { "shape": [[0, 0], [0.3, 1], [1, 0]], "beats": 1, "retrigger": true, "bipolar": false, "once": false, "delay": 0, "rise": 0 } ],
  "mod": [ { "source": "lfo1", "target": "osc1.position", "amount": 0.85 } ],
  "macros": [ { "name": "talk", "value": 0 } ],
  "voice": { "polyphony": 8, "mono": true, "legato": true, "glide": 0.04 }, "level_db": -3, "velocity": 0.5 }
```

- **between oscillators** (an instrument has one to four): `fm` (another one drives this one's phase: bells, growl), `am` (its level follows the other), `ring` (the two multiplied:
  what sounds is the sum and the difference of their pitches - clangorous; keep both near a sine), `"sync": true` (the other oscillator restarts this one every
  cycle: the pitch is the other's, this one's own pitch only shapes the tone - sweep it with an envelope on `osc1.pitch` for the tearing sync sound).
  The other oscillator can have `level` 0 and still do this.
  **Which one is "the other"**: the next oscillator (the last one's is the first) - with two, each other; with three or four a chain, 1 ← 2 ← 3 ← 4:
  oscillator 1 sounds, 2 shapes it, 3 shapes 2 (electric pianos, bells and basses of the eighties' FM synthesizers: sines at ratios 1, 2, 3, 14 …,
  the modulators' `level` 0, their depth from an envelope: `mod+=env2>osc1.fm*0.8`). `"by": 3` names another; `"by"` its own number is feedback
  (a sine turning into a saw as `fm` rises). Three oscillators with `fm` 0 are simply three sounds: saws an octave and a fifth apart, or three slightly detuned.
  `muser yinse set x "osc+=copy" osc3.octave=-1 osc3.level=0.5` adds one; four oscillators with sixteen unison voices each cost twice what two do.
- **join** (`"join": { "mode": "fold", "amount": 0.4 }`): this oscillator and the other made into one wave by a rule, instead of simply added. `amount` 0 is the
  plain oscillator, more is deeper; move it (`mod+=lfo1>osc1.join*0.4`, an envelope, a macro): the movement is most of the charm.
  `shift`: minus itself, moved along the cycle (a saw becomes a pulse whose width is the amount; needs no other oscillator, no effect on recordings and blends) ·
  `fold`: the two added, what is too big folded back (rich, vowel-like, from sines too) · `compare`: at each moment the higher of the two (hollow, reedy; two pitches interlock) ·
  `xor`: the two as binary numbers, bit by bit (digital, harsh, metallic) · `switch`: heard only while the other is high (a gate at audio rate: buzzy, sync-like).
  A simple ratio between the two (`semi` 0, 7, 12, 19) stays in tune; `fine` a few cents makes the join itself drift slowly; an odd ratio rings like a bell or loses its pitch. The other's `level` can be 0.
  Files with a join are version 3.
- **drift** (`"drift": { "tables": ["sine", "yinse:wavetable/akwf/oboe"], "mode": "wander", "layer": 0.5, "depth": 1, "rate": 0.5, "spread": 0.5 }`): more wavetables stacked in
  this one oscillator (`table` is layer 1, `tables` the ones above it, eight in all), and the frame that sounds drifts between them. It is one oscillator with one pitch: the layers never play at once, the tone *is* somewhere between two of them.
  `mode`: `wander` (at random, lingering near the ends) · `orbit` (there and back, evenly) · `spin` (there and back, twice as fast every two seconds) · `ripple` (each harmonic drifts on its own, a wave
  running from low to high: the lows can be in one table while the highs are in another) · `hop` (another layer every cycle, 2 … 5 cycles to a pattern: rough, with tones below the note) ·
  `inside` (several times within each cycle: new harmonics) · `chaos` (circles near one end, then flips to the other, never the same) · `none` (stays; push it with `osc1.layer`).
  `layer` 0 … 1 is where it is centred, `depth` how far it goes, `rate` rounds a second (or `beats` a round), `spread` how far apart the unison voices go (1: a swarm, every voice elsewhere).
  Four or more tables that differ in *kind* (sine, a vowel, saw, glass) say much more than two; for chords use 3 … 5 unison voices with `spread` 1.
  Edit: `muser yinse set x osc1.drift.tables+=square osc1.drift.mode=ripple`. Not for recordings and blends; a wav has to be in the library first; a project's `table1` does not replace the stack. Files with it are version 3.
- **warp modes**: `sync` (the table is read 1 … 8 times a cycle: the classic sync sweep), `bend`, `squeeze` (pulse width), `mirror`, `quantize` (steps, digital), `asym`.
- **filter models**: `off`, `lp12`, `lp24`, `hp12`, `hp24`, `bp12`, `notch`.
- **LFO shapes**: `sine`, `triangle`, `saw_up`, `saw_down`, `square`, or points `[[x, y], …]` (both 0 … 1). `rate` in Hz, or `beats` per cycle. `once` plays it one time: a drawn envelope.
- **LFOs that never repeat**: `wander` drifts to a new place each cycle, `step` jumps to one and stays, `chaos` circles and suddenly swings over. `rate` / `beats` say how often. Each note goes its own way; `"retrigger": false`: one for all the notes
  (needed for effects and `vector`). The same song renders the same every time. Small and slow they keep a sound alive (`lfo+=wander@0.4 mod+=lfo1>osc1.pitch*0.06 mod+=lfo1>filter.cutoff*0.3`); large, they are the event.
- **`osc[].snap`**: the oscillator's transposition (`octave`, `semi` and whatever modulates `oscN.pitch`) lands on the nearest note of a scale. `osc1.snap=minor-pentatonic` counts from the key played, `osc1.snap=minor@A` is A minor whatever is played,
  `osc1.snap=[0,3,7]` your own, `osc1.snap=off`. In the file `{ "notes": [0, 3, 5, 7, 10], "root": 9 }` (`root` 0 = C, left out = the key). `pitch`, `fine`, glide and bends stay smooth. A held note that plays a tune: `lfo+=step@4 lfo1.delay=0.25 mod+=lfo1>osc1.pitch*12 osc1.snap=minor-pentatonic`
  (`delay` lets the note itself be heard first; in a song use `lfo1.beats=0.5`). In harmony that changes, give `root` the song's key; two oscillators with different LFOs make two voices.
- **more envelopes**: `env.env4.attack=0.5` adds `env4` (up to `env6`), a source like `env2`.
- **mod sources**: `env2` … `env6`, `lfo1` … `lfo12`, `velocity`, `key` (octaves from C4), `wheel` (CC1), `bend` (the pitch wheel: two semitones = 1; `pitch_bend=0` stops it bending the pitch as well), `pressure` (aftertouch: pressing on into the key, one for all or key by key), `random` (per note), a macro by name.
  In a song nobody turns a wheel: draw it. `wheel` and `pressure` (0 … 1) are `instrument_params` and track `automation` like `cutoff`:
  `{"target": "instrument", "param": "pressure", "shape": "points", "points": [[0, 0], [2, 0], [4, 1]], "curve": "smooth"}` swells into the end of a held note.
- **`via` and `curve`** on a modulation: `{ "source": "lfo1", "target": "pitch", "amount": 0.4, "via": "pressure" }` - the second source says how much of the first gets through (press harder, deeper vibrato; or `via` a macro, `env2`,
  `velocity`). `"curve"` -1 … 1 bends the source: 0 straight, 0.5 gentle then steep (velocity that opens the filter only on hard notes), -0.5 there at a touch. On the command line `mod+=lfo1>pitch*0.4,via=pressure`, `mod+=velocity>filter.cutoff*3,curve=0.5`, `mod1.curve=0.5`.
  An expressive lead: `lfo+=sine@5.5 mod+=lfo1>pitch*0.4,via=pressure mod+=pressure>filter.cutoff*1.5`, and draw `pressure` on the long notes. Files with these are version 3.
- **mod targets** (amount in the target's unit): `osc1.position` (0 … 1), `osc1.warp` (0 … 1), `osc1.level`, `osc1.pitch` (semitones), `osc1.pan`, `osc1.detune`, `osc1.fm`, `osc1.mix` (a blend: 0 … 1), `osc1.ring`, `osc1.join`, `osc1.layer` and `osc1.drift` (stacked tables: which one, how far),
  `osc1.spread` (how far apart its unison voices sit), `osc1.phase` (cycles), `osc1.stereo` (cycles between left and right)
  (and `osc2.…`), `pitch` (semitones), `filter.cutoff` (octaves), `filter.resonance`, `sub.level`, `noise.level`, `level`, `width` (-1 mono, 0 as it is, 1 twice as wide).
  From a macro, an LFO, the wheel or the pressure only: `vector.x`, `vector.y`, `vector.depth`, and the effects (`effects1.mix`).
- **phase and width**: `osc1.phase` alone cannot be heard; against a second, equal oscillator it moves a comb through the sound (half a cycle: the odd harmonics vanish). `osc[].stereo` (-0.5 … 0.5) lets the right ear
  read that far behind the left: wide with one voice and no beating. In mono it thins out: keep it under 0.25, and at 0 on a bass. Neither does anything to an oscillator that plays a recording. `width` needs sides to work on
  (unison `spread`, `pan`, `stereo`); it does not touch the effects.
- **ready-made movements** (`muser yinse set x moves+=breathe`; in the edit page a row of buttons under "Modulation"): `breathe` (brightness, slowly up and down) · `open` (each note begins narrow and dark, and opens) ·
  `swirl` (left and right turn around each other) · `hollow` (a copy of oscillator 1 slides through it) · `sway` (wide and narrow over eight beats) · `pump` (ducks on each beat).
  Each is one LFO and a few modulations, printed when added: change them afterwards (`lfo1.rate=0.3`, `mod1.amount=0.5`, `mod-=1`). It adds what it needs: a filter if there is none, some stereo if the sound is mono.
- **where a movement belongs**: how the sound moves by itself goes in the instrument; when and how much in a song goes on the track (`automation` of `motion`, `bright`, `width`, `vector_x` or a macro). Tie the two with a macro: the instrument says what it moves, the song draws it.
- `level_db`: set it so that a phrase sits near the library's other instruments (`muser yinse check` says when it is far off).

## Effects inside the instrument

```json
{ "format": "muser-yinse-synth", "name": "wide-keys",
  "layers": [
    { "base": "yinse:synth/cloudbeer/pluck", "effects": [ { "type": "delay", "time_beats": 0.75, "feedback": 0.3, "mix": 0.25 } ], "send": 0.3 },
    { "base": "yinse:synth/cloudbeer/supersaw", "gain_db": -6, "keys": [0, 71], "send": 0.5, "send_pre": true } ],
  "effects": [ { "type": "compressor", "threshold_db": -14, "ratio": 3 } ],
  "aux": [ { "type": "reverb", "size": 0.8, "decay_seconds": 3, "mix": 1 } ] }
```

`effects` is a chain written as on a track of a project, and it travels with the instrument (any track, any rack that plays it gets it).
A plain synth file has one chain. With `layers` the sound goes: each layer → its own `effects` → its `gain_db` → all layers added → the outer
`effects` (common to all). Beside that runs `aux`: every layer sends a share of itself there (`send` 0 … 1, tapped after its effects and gain, or
before its effects with `"send_pre": true`), and the output of `aux` is added to the whole - set those effects fully wet (`mix` 1).
A layer with a `base` inherits that instrument's effects unless it writes its own list.
An effect's parameter can be moved by a macro, an LFO or the wheel (not by a note's own envelope or velocity - effects come after all the notes):
`"mod": [{ "source": "echo", "target": "effects2.mix", "amount": 0.5 }]` (`effects1` is the layer's first effect; `common1.…`, `aux1.…` the outer chains;
`amount` in the parameter's own unit, added to the value written on the effect). Delay times in beats follow the project's tempo.
On the Synth page: the layer tabs (A B C D, "+ layer…"), the layer strip (level, transpose, keys, velocities, send), and the units
"Effects", "Effects for all layers" and "Aux effects".

## An arpeggiator, or a sequence, inside the instrument

```json
"arp": { "mode": "up", "rate": 0.25, "gate": 0.6, "octaves": 2, "steps": [1, 0, 0.6, 1], "transpose": [0, 0, 12, 7] }
```

With `arp` the keys that are held are played one after another in time with the project: `mode` `up`, `down`, `updown`, `random`, `played`
(the order they were pressed) or `chord` (all of them on every step); `rate` is a step in beats (0.25 a sixteenth, 0.333 an eighth triplet), `gate`
the share of the step a note lasts, `octaves` 1 … 4, `swing` 0 … 0.5. `steps` turns it into a sequence: a level for every step (0 is a rest),
`transpose` semitones for every step, both going round - hold one key and a phrase runs. This is what "sequence" presets of other synths are.
In a project write the chord as long notes; the instrument does the rest (and the notes sound in the render exactly as when played).
**Accompaniment patterns** (0.10.1): `pick` says which of the held notes a step plays - 1 the lowest, 2 the next … (past the chord it goes on an octave
higher: with a triad 4 is the root an octave up), 0 by `mode`, -1 all of them together, -2 all but the lowest - and `hold` how many steps a step's
note lasts. `"pick": [1, 3, 2, 3]` is an Alberti bass, `"pick": [1, -2, -2]` at `rate` 1 a waltz. The common ones have names:
`muser yinse set name arp.pattern=alberti` (also `broken-up`, `broken-updown`, `ballad`, `guitar-pick` (strings 5 3 2 3 1 3 2 3), `guitar-pick-held`, `sweep`, `waltz`, `oom-pah`, `chords-8`, `offbeat`,
`strum-16`, `tresillo`, `son-clave`, `gallop`, `octave-bass`, `fifth-octave`; a wrong name lists them with what they are). For playing live on
any instrument: `muser desk --arp waltz` (`--arp off`), or "pattern…" in the arpeggiator block of the instrument page.
A pattern has a length in beats (Alberti 1, waltz 3, ballad 4 …): use one that divides the bar, or write `"bar": 3` (beats in a bar) and the phrase
starts again at every bar line whatever its length. The phrase also starts again whenever a chord is struck after all keys were up, so chords
written bar by bar are in step anyway. Up to two bars belong in an arpeggiator; a longer written phrase is a loop or a clip.
`muser yinse set name arp.mode=updown 'arp.steps=[1,0,1,1]'` makes or changes it, `arp=off` removes it. In a layered file `arp` is written outside
the layers. Any other instrument gets one by being saved as a new instrument (a preset, `"arp"` beside its `params`); a rack has its own `"arp"`. On the instrument page the arpeggiator belongs to the playing (any instrument, live); a synth keeps it when the box is ticked on saving.

## An oscillator that plays a recording

```json
"osc": [ { "level": 0.8, "sample": { "wav": "breath.wav", "root": 60, "start": 0.2, "end": 0.7, "loop": true, "loop_start": 0.3, "loop_end": 0.9 } } ]
```

Instead of reading a wavetable an oscillator can play a recording (a voice, a hit, a noise). `start` … `end` frame the stretch of the file that is
used (0 … 1 of the file); it plays from the start of that stretch when a key is pressed, faster or slower with the pitch (`root` is the key at which
it plays as recorded), once, or with `loop` going round between `loop_start` and `loop_end` while the key is held - those two are measured
*inside the stretch* (0 its start, 1 its end). Level, tuning, unison, pan, AM and ring from the other oscillator, the filter, the envelopes and the modulation matrix all apply;
`table`, `position`, warp, FM and sync do not. The file sits next to the instrument's file - it is your own sound on your own machine, not something
for the yinse library. Pitching far up brings some aliasing. On the Synth page: the oscillator's details, "Recording".
`"play": false` in `sample` keeps the recording noted while the oscillator reads its wavetable again (the page does this when you switch between
"Built-in wavetables" and "My sound", and between the two ways of using your sound: rebuilt as a wavetable, or played as audio).

How it plays (`mode`), for making a short recording into a note that lasts:

| `mode` | what it does | for |
|---|---|---|
| `play` | as recorded; with `loop` it goes back at the loop's end, the seam blended over `loop_fade` (a share of the loop, 0 … 0.5; 0 = a hard seam that clicks) | recordings that are already steady |
| `pingpong` | turns round at both ends of the loop: no seam at all | steady tones; the turn can be heard on sounds with a clear direction |
| `grain` | short overlapping grains (`grain_ms`); time and pitch come apart: `speed` is how fast it moves through the recording (1 as recorded, 0 frozen on one moment, negative backwards), the key gives the pitch; `spray` scatters the grains | pads and endless tones out of anything |

A held lead or pad: `grain` with `speed` 0 … 0.3 and a slow amp envelope. A pluck or piano kind of note that dies away: `play` with a loop and an amp
envelope with `sustain` 0 and a long `decay` - the envelope makes the dying away, the loop only keeps the sound from running out.
The page has both as one-click starts, and "Find a smooth seam", which moves the loop's end to where the wave matches the loop's start.

Cleanest of all: take the recording apart into harmonics and build it again as a wavetable (`muser yinse wavetable make --from-recording`, or the
two "Harmonics →" buttons on the page). Then nothing loops: the tone is perfectly steady, and `position` moves through how the sound changed
(a slow LFO for a held tone; an envelope from the first frame to the last for a pluck). Lost: noise, the attack, partials that are not harmonics.

A wav that *is* a wavetable (single cycles in a row) is loaded there too: "Load a wav…" beside the table list, with the samples per frame.

## Layers: several instruments in one

```json
{ "format": "muser-yinse-synth", "name": "anthem-stack", "description": "…", "range": [36, 96], "level_db": -4,
  "layers": [ { "base": "yinse:synth/cloudbeer/supersaw" },
              { "base": "yinse:synth/cloudbeer/pluck", "transpose": 12, "gain_db": -5 },
              { "base": "yinse:synth/cloudbeer/808-bass", "transpose": -12, "gain_db": -4, "keys": [0, 59] } ] }
```

Up to four layers play the same note and are added together. Each layer is a whole instrument: a `base` with what it changes (tables, filter, macros …), or
written out in full. A layer may have `gain_db`, `transpose` (semitones), `keys: [lowest, highest]` (it sounds only there) and `velocities: [softest, hardest]`.
A macro reaches every layer that has one of that name; in a project `"2.cutoff"`, `"2.table1"`, `"2.<macro>"` reach the second layer only
(`table1` / `table2` without a number are the first layer's). Three layers cost three times the computing.

## Blend: two recordings made into one sound

`osc[].blend` plays, instead of a wavetable, one new sound made from two recordings. Each is taken apart (every 5 ms: up to 200 harmonics, pitch, loudness, noise in 14
bands), the parts are mixed, and one sound is made again: one set of harmonics, one pitch, one loudness curve. Two layers at once are two instruments; a blend is one.

```json
"osc": [ { "level": 0.8, "blend": { "a": { "wav": "trombone.wav" }, "b": { "wav": "cello.wav", "root": 50 }, "mix": 0.5 } } ],
"mod": [ { "source": "env2", "target": "osc1.mix", "amount": 1 } ]
```

- `a`, `b`: one pitched note each, 0.15-8 s, dry (reverb is analysed as noise), one voice (a chord has no single pitch). `wav`; `start`, `end` (0-1, the part used);
  `root` (the recorded key: measured when left out; write it when the measure fails or is an octave off). A library instrument has to be recorded first:
  `muser yinse set <name> 'osc1.blend={"a":{"from":"yinse:synth/cloudbeer/glass-choir","note":57},"b":{"wav":"/path/voice.wav"}}'` does it (4 s of that key, kept beside the instrument).
- `mix`: 0 is all a, 1 all b. The modulation target `oscN.mix` moves it: `env2` / `env3` over time, `velocity`, `key` (amount = change per octave from middle C, where `mix` applies), an LFO, the wheel, a macro.
- `keep`: `both` mixes in decibels, a harmonic stays only as far as both have it (the most like a new instrument); `either` in amplitude: use it when one side is nearly a
  sine (an 808, a flute), which would erase the other's harmonics.
- `pitch`, `level`: whose vibrato / glide and whose loudness curve: `mix`, `a` or `b`. A growl with an 808's body: `"keep": "either", "pitch": "b", "level": "b"`.
- Per side: `hold` (true: keeps sounding while the key is down, going back and forth between `hold_start` and `hold_end`; false: plays to its end; left out: a sound that dies
  away by itself is not held), `formant` (true for voices: the vowel stays where it is when the key changes), `attack` (0-0.3 s of the real noise of the attack: 0.05-0.1 for a pluck),
  `cycles` (4; 2 keeps a growl).
- Table, position, warp and fm do nothing here; filter, envelopes, unison, layers, splice and effects work as always. `"play": false` keeps the blend in the file but plays the table.
- Needs file `"version": 3`.

## Vector: a layer in each corner, a point travelling between them

```json
"layers": [ { … }, { … }, { … }, { … } ],
"vector": { "path": "circle", "beats": 8, "x": 0.5, "y": 0.5, "depth": 1 }
```

- Layers 1 … 4 sit at the top left, top right, bottom right, bottom left (three: the third is the whole bottom; two: left and right). The nearer the point, the louder the layer; the total stays even.
- `path`: `circle` · `eight` · `step` (jumps corner to corner, one layer at a time: a rhythm) · `wander` (at random) · `chaos` (circles, then flips). `rate` rounds a second, or `beats` a round.
- `x`, `y` are the middle of the path (0 … 1), `depth` how far it goes; `depth` 0 stands still there: a fixed mix.
- **By hand**: with `depth` 0 the point is a joystick. In a song draw it: `vector_x`, `vector_y`, `vector_depth` (-1 … 1, added to the instrument's own) work in `instrument_params` and in track `automation`
  (put `x` and `y` at 0 to reach every corner with 0 … 1). In the instrument push it with a macro, an LFO or the wheel: `mod+=wheel>vector.x*1`.
- The point belongs to the song, not to a key: all notes change together, and `beats` stays on the grid from the start of the piece (a splice is per key). Both can be used at once.
- Match the layers' loudness first, or the circle pulses. Layers with a slow, even sustain work best; plucks die before the point comes round (for them use `step` with short `beats`, and play often).
- `muser yinse set x vector=circle vector.beats=8`, `vector=off`. Not the same as an oscillator's `drift`: there one oscillator reads between wavetables, here whole instruments are mixed.

## Splice: layers one after another

Without `splice` the layers sound together. With it a held key plays them in turn: a real attack, then a synthetic body; a voice that turns into glass and
then into strings; or a loop of short steps in time with the song. How to design such a sound, with recipes made by commands only: [sound-design.md](sound-design.md).

```json
{ "format": "muser-yinse-synth", "version": 3, "name": "struck-strings",
  "layers": [ { "version": 3, "base": "yinse:synth/cloudbeer/pluck" }, { "base": "yinse:synth/cloudbeer/string-machine", "env": { "amp": { "attack": 0.01 } } } ],
  "splice": { "steps": [ { "layer": 1, "seconds": 0.08, "fade": 0.05 }, { "layer": 2 } ] } }
```

- A step is a `layer` (from 1) and its length in `seconds` or `beats` (beats follow the project's tempo). The last step may have no length: it sounds until the
  key is up. `"loop": true` goes back to the first step; then every step needs a length. Up to 64 steps; a layer may come back in several.
- `fade` (same unit as the step's length, at most that long): when the step's time is up, the next one starts and the two cross-fade for this long. 0 is a hard cut
  (2 ms, no click). A sustained sound wants 0.3-1 s, a recorded attack 0.03-0.08 s, a rhythm 0.
- Each time a step comes its layer is struck again: a recording plays from its start, the envelopes restart. In a cross-fade a slow `attack` of the next layer
  leaves a hole: give that layer a short attack and let `fade` do the work.
- Every key has its own timeline, starting when it goes down. Layers not named in `steps` sound all the way through, under the splice.
- A layer's `base` is an instrument of one layer. From one that has `layers` or `aux` itself (choir-pad, glass-choir) take a layer with `muser yinse set <name> layers+=…`, which writes it out; by hand, copy it into your file.
- Match the layers' loudness first (`gain_db`; `muser yinse check` each `base`): a step 6 dB louder reads as a bump, not a change of colour.
- `"version": 3` at the top and in the first layer makes a muser before 0.10.2 ask for an update instead of playing all layers at once.

## Racks: devices wired together

A rack is a file of its own kind (`"format": "muser-yinse-rack"`, played as `yinse:rack/<owner>/<name>`): several devices and the cables between them.

```json
{ "format": "muser-yinse-rack", "name": "breathing-keys", "range": [36, 96], "macros": [{ "name": "space", "value": 0.3 }],
  "devices": [
    { "id": "pluck", "type": "instrument", "instrument": "yinse:synth/cloudbeer/pluck", "transpose": 12 },
    { "id": "pad",   "type": "instrument", "instrument": "yinse:synth/cloudbeer/evolving-pad", "params": { "level_db": -6 } },
    { "id": "ear",   "type": "follower", "attack": 0.004, "release": 0.5 },
    { "id": "hall",  "type": "effect", "effect": { "type": "reverb", "size": 0.85, "decay_seconds": 4.0, "mix": 0.2 } } ],
  "cables": [
    { "from": "pluck", "to": "hall" }, { "from": "pad", "to": "hall" }, { "from": "hall", "to": "out" },
    { "from": "pluck", "to": "ear" }, { "from": "ear", "to": "pad.level_db", "amount": 9 },
    { "from": "space", "to": "hall.mix", "amount": 0.4 } ] }
```

| device | what it is | fields |
|---|---|---|
| `instrument` | any muser instrument: built-in, `yinse:…`, `sfz:…`, another rack | `instrument`, `params`, `transpose`, `keys: [lo, hi]`, `velocities`, `gain_db` |
| `effect` | any muser effect | `effect: { "type": …, … }` |
| `mix` | adds what comes in; a place to fork and join | `gain_db` |
| `math` | two sounds, sample by sample: `add`, `subtract`, `multiply`, `min`, `max` | `op`; its inputs are `<id>.a` and `<id>.b` |
| `lfo` | a slow control signal, one for the whole rack | `shape`, `rate` (Hz) or `beats`, `bipolar` |
| `follower` | a control signal that follows how loud a sound is | `attack`, `release` (seconds) |

Cables: **sound** goes from a device to a device (`"to": "hall"`, with `gain_db`), to a math input (`"times.a"`) or to `"out"`; it may fork and join, and
go round in a circle (feedback: the sound sent back is one block, 64 samples, late; give the cable back a negative `gain_db` - every device's output is
held within limits in such a rack, so a loop that grows saturates instead of running away). A **control signal** (an lfo, a follower, a macro of the rack) goes to a knob, `"<device>.<parameter>"`, with `amount` in that
parameter's own unit; it swings around the value written on the device (so write the parameter there). Several cables on one knob add up.
A rack can also be **an effect**: sound cables from `"in"` carry what comes into it, and a track uses it as
`{ "type": "rack", "rack": "yinse:rack/local/my-room", "mix": 0.5 }` (64 samples of latency; a rack without a cable from `in` is refused there).
A rack may have an `"arp": { … }` of its own (as a synth: the held keys go through it before they reach the instruments).
Notes reach every instrument device. In a project the rack's macros and `"<device>.<parameter>"` are `instrument_params` and can be automated.
`muser yinse check yinse:rack/…` measures a rack like a synth, macro by macro. Knobs move every 64 samples; a follower hears the block before.
In the library: `breathing-keys` (a follower), `split-stage` (two instruments on two halves of the keyboard, each with its effect, one lfo on both),
`iron-choir` (two whole instruments multiplied).

## Reading `muser yinse check`

```
yinse:synth/cloudbeer/wobble-bass · F#2 held 8 beats at 140 bpm, velocity 0.8
  - warm: the centre of the spectrum is at 382 Hz, 4.1 times the fundamental
  - the brightness swings over 2.8 octaves (160 … 1082 Hz), once every 0.50 beats (2.0 times a beat at 140 bpm)
  - macro `wobble` from 0 to 1: 0.6 octaves brighter
  ! macro `scream` from 0 to 1 changes nothing that was measured
```

Compare it with what was asked: "dark" against the brightness line, "wobbles twice a beat" against the period, "plucky" against "starts bright and is dull within a moment",
"a knock" against the pitch at the start, "wide" against the width. Lines with `!` are things to fix or to explain: a macro that changes nothing (a wrong target, a
silent oscillator), a pitch that is off, a level far from the library's. `--json` gives the numbers. `--params '{"table1": "…"}'` checks a swap before it goes into the project.

It measures; it does not judge. "Sounds like metal" or "sounds good" is for the person who listens.

## Sharing

An instrument is a folder: the `.yinse.json`, a `meta.json` (name, owner, description, source and licence, for a synth also what the macros do and whether another
table suits it) and, for a wavetable, the wav. Put such folders into a repository of your own in the library's layout (`instruments/synth/<owner>/<name>/`,
`wavetables/<owner>/<name>/`) and others can point `MUSER_YINSE_PATH` at a clone of it, or install from it: `muser yinse install synth/<owner>/<name> --repo <owner>/<repository>`.
Installing a synth instrument brings what it needs - its wavetables, the instrument it is based on, each layer's. A repository registered in the official
library (its `registry.json`) needs no `--repo`: `muser yinse search` lists its sounds and `muser yinse install` fetches them from there.
