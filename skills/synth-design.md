# Wavetable synth instruments (`yinse:synth/…`): use them, swap their tables, make your own

A wavetable synthesizer in the style of Serum, with its sounds kept as files in the yinse library. Two kinds of thing:

- A **synth instrument** `yinse:synth/<owner>/<name>`: the settings - two wavetable oscillators (position, unison, warp), sub oscillator, noise, filter,
  three envelopes, four LFOs, a modulation matrix, up to four **macros** with names. It says which wavetables it uses.
- A **wavetable** `yinse:wavetable/<owner>/<name>`: a wav of single-cycle frames. It makes no sound by itself.

Because the two are kept apart, one synth instrument with another wavetable is another instrument.
`muser yinse list` shows what is on this machine; each instrument's README (in the library) says what its macros do and whether another table suits it.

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

For a person there is a page: `muser yinse edit --project song.muser.json --open` (the "Synth" tab of `muser studio`). It shows the tables, the envelopes and
the LFOs as pictures to drag, plays live from the computer keyboard, runs the check, and saves into this machine's library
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
| several instruments under one key | `layers` (below): a pad under a pluck, a sub under a lead |
| glide between notes | `"voice": { "mono": true, "legato": true, "glide": 0.05 }` and notes that overlap |
| weight under a bass | `sub.level` 0.4 – 0.6 (a sine an octave below) |
| one knob for the person | a macro: `"macros": [{ "name": "growl", "value": 0 }]` and `{ "source": "growl", "target": "filter.cutoff", "amount": 2 }` in `mod` |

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

- **between the two oscillators**: `fm` (the other one drives this one's phase: bells, growl), `am` (its level follows the other), `ring` (the two multiplied:
  what sounds is the sum and the difference of their pitches - clangorous; keep both near a sine), `"sync": true` (the other oscillator restarts this one every
  cycle: the pitch is the other's, this one's own pitch only shapes the tone - sweep it with an envelope on `osc1.pitch` for the tearing sync sound).
  The other oscillator can have `level` 0 and still do this.
- **warp modes**: `sync` (the table is read 1 … 8 times a cycle: the classic sync sweep), `bend`, `squeeze` (pulse width), `mirror`, `quantize` (steps, digital), `asym`.
- **filter models**: `off`, `lp12`, `lp24`, `hp12`, `hp24`, `bp12`, `notch`.
- **LFO shapes**: `sine`, `triangle`, `saw_up`, `saw_down`, `square`, or points `[[x, y], …]` (both 0 … 1). `rate` in Hz, or `beats` per cycle. `once` plays it one time: a drawn envelope.
- **mod sources**: `env2`, `env3`, `lfo1` … `lfo4`, `velocity`, `key` (octaves from C4), `wheel` (CC1), `random` (per note), a macro by name.
- **mod targets** (amount in the target's unit): `osc1.position` (0 … 1), `osc1.warp` (0 … 1), `osc1.level`, `osc1.pitch` (semitones), `osc1.pan`, `osc1.detune`, `osc1.fm`, `osc1.ring`
  (and `osc2.…`), `pitch` (semitones), `filter.cutoff` (octaves), `filter.resonance`, `sub.level`, `noise.level`, `level`.
- `level_db`: set it so that a phrase sits near the library's other instruments (`muser yinse check` says when it is far off).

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

Cables: **sound** goes from a device to a device (`"to": "hall"`, with `gain_db`), to a math input (`"times.a"`) or to `"out"`; it may fork and join, not go
round in a circle. A **control signal** (an lfo, a follower, a macro of the rack) goes to a knob, `"<device>.<parameter>"`, with `amount` in that
parameter's own unit; it swings around the value written on the device (so write the parameter there). Several cables on one knob add up.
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
