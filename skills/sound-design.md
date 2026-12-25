# Designing a new sound: splicing layers in time

A **spliced** instrument plays its layers one after another under a single key: a recorded pluck that becomes synthetic strings, a breath that opens into a bell,
a bass that changes its vowel in time with the song. It is the quickest way to a sound that is not in any library, and everything in it is done with commands.
Read [synth-design.md](synth-design.md) for what an oscillator, a filter or a macro is; this page is about deciding what to make and getting it right without ears.

## First decide, in one sentence each

1. **What is it for?** A lead, a pad, a bass, an effect; its register, how long its notes are at the song's tempo. A note shorter than the first steps never
   reaches the later ones: at 120 bpm an eighth note lasts 0.25 s.
2. **How does it begin?** The first 0.1 s tells the ear what is being played: struck, plucked, blown, bowed, or nothing known.
3. **What does it become, and how fast?** Under 0.15 s the two parts are heard as *one* instrument; 0.5 - 3 s as a change; a loop in beats as a rhythm.
4. **What stays the same?** Change one or two of colour, noise, brightness, width - and keep pitch, loudness and room. When everything changes at once it is
   heard as two instruments taking turns.

Say these four to the user in a line or two when you hand the sound over: it is what they will answer to.

## Making one

Look through what there is (`muser yinse search <word>`, `muser yinse list`), pick two to four that differ in the way question 4 allows, then:

```bash
muser yinse new struck-glass --project song.muser.json --from cloudbeer/tubular-bell
muser yinse set struck-glass --project song.muser.json layers+=cloudbeer/evolving-pad layer2.env.amp.attack=0.01 \
  'splice={"steps":[{"layer":1,"beats":1,"fade":0.75},{"layer":2}]}'
muser yinse show struck-glass --project song.muser.json
```

It is then `"instrument": "yinse:synth/local/struck-glass"`. Use `layers+=` rather than writing the file by hand: it also takes instruments that have several
layers themselves (their first one). `splice=…` replaces the whole list, `splice=off` plays the layers together again, a mistake is refused with the reason
and nothing is saved. What each field means: [synth-design.md, Splice](synth-design.md#splice-layers-one-after-another).

Rules that hold nearly always:

- **Every layer that is not first gets `layerN.env.amp.attack=0.01`** (pads come with 0.5 s and more: the join would have a hole). `fade` makes the transition.
- **Same loudness on both sides of a join.** Measure each source alone in the register it will play: `muser yinse check yinse:synth/cloudbeer/… --pitch 60` gives LUFS (the full
  name here), and `layerN.gain_db` evens them out. For a struck sound going into a held one compare what is left of it at the join, not its peak.
- **One room for all**: `'common+=reverb(mix=0.2, decay_seconds=3)'`, and `layerN.effects=none` `aux=none` where a layer brings its own (the base's hall may be in either: see `show`). A layer with a hall of its own
  between two dry ones sounds like a cut in a film.
- **Something underneath** ties distant colours together: a layer that is not named in `steps` sounds all the way through (a sub, a soft pad, air) 8 - 12 dB down.
- **Far away** is less treble, more room, softer edges: `layerN.filter.cutoff` down to 1000 - 2000, a longer `decay_seconds` and more `mix`, a slow `fade`.
- **Loops**: let the beats of all steps add up to 1, 2 or 4, or the figure drifts against the bar. Repeat one layer often and let the others answer it.

## Or look for a sound nobody designed: explore

When the wish is "strange", "something I have not heard", or there is no picture of the sound yet, do not start from a recipe: let the machine propose.

```sh
muser yinse explore --kind strange --seed 7 -o found        # also bass, pluck, pad, lead: 240 tried, the 12 least alike kept, a few seconds; tune: held keys that play by themselves, on a scale
muser yinse explore --kind pad --want "dark,moving,wide" -o found      # only those; --like note.wav: near a recording
muser yinse explore --kind strange --from found/03/explore-03.yinse.json --from found/08/explore-08.yinse.json -o found2   # the next generation, near (and between) the liked ones
muser yinse new glass-engine --from yinse:$PWD/found2/05/explore-05.yinse.json       # keep one: an instrument of your own, to `set` further
```

- Each find is `NN.wav` (a short phrase) and `NN/explore-NN.yinse.json`; `list.json` has the recipe and the tags (in tune / bell-like / unpitched, harsh / bright / dark / warm, restless / moving / steady).
- **The user's ears choose.** Harsh or unpitched is a description, not a fault: it suits some music. Hand over the wavs with their tags and ask which ones they like; do not weed them out yourself.
- Two or three generations are usually enough; then tune by hand, or put two to four of them in the corners of one instrument (`muser yinse new x --corners … --corners …`) (`muser yinse show` says what it is made of). An unpitched one is for effects, hits and transitions, not for the melody.
- Want one of a kind to start from by hand instead? Stack four unlike wavetables in one oscillator and let it `drift` ([synth-design.md](synth-design.md)): `ripple` and `chaos` go furthest from anything familiar.
- An existing instrument works as `--from` too: a family of relatives of a sound the song already has. The same is in the edit page ("Explore").
- Every find answers the hand: aftertouch opens it and makes it shake, the modulation wheel and (in half of the long ones, instead of the pitch) the pitch wheel turn its colour.
- To do the whole of it alone, from a wish to three to choose from: [find-a-sound.md](find-a-sound.md).

## Or make one sound out of two: blend

A splice goes from one sound to another; a **blend** is both at every moment, as one instrument (one pitch, one set of harmonics). Choose it for "half X, half Y",
for a change without a seam, for a sound that answers the hand (soft X, hard Y) or the register. What each field means: [synth-design.md, Blend](synth-design.md#blend-two-recordings-made-into-one-sound).

```bash
# strings with the colour of a choir, half and half
muser yinse new string-choir --kind pad osc2.level=0 \
  'osc1.blend={"a":{"from":"yinse:synth/cloudbeer/string-machine","note":57},"b":{"from":"yinse:synth/cloudbeer/glass-choir","note":57}}'
# a pluck that turns into strings: from a to b in one second
muser yinse new pluck-to-strings --kind pluck env.amp.sustain=1 env.amp.release=0.4 env.env3.attack=1 env.env3.sustain=1 'mod+=env3>osc1.mix*1' \
  'osc1.blend={"mix":0,"a":{"from":"yinse:synth/cloudbeer/pluck","note":57,"attack":0.08},"b":{"from":"yinse:synth/cloudbeer/string-machine","note":57}}'
# soft is one, hard is the other
muser yinse set string-choir osc1.blend.mix=0 'mod+=velocity>osc1.mix*1'
```

- The two differ in *colour*, not in kind of motion, or one side takes `pitch` and `level` (`osc1.blend.level=a`): two vibratos averaged are none.
- Record both near the register the part is played in (`note`); more than an octave away the colour is a guess. A voice needs `"formant":true`.
- Take dry, single-voice sources: chorus, wide unison and long reverb blur the analysis. Add them to the result instead (`effects+=…`).
- Listen for each side alone first (`osc1.blend.mix=0`, then `1`): if one does not sound like its source, the blend will not either (wrong `root`, or `cycles`: 2).

## Recipes

Each one was rendered and measured; take one as the start and change what is in it.

**A real attack on a synthetic body** - the ear believes the first instant. The recording belongs to the user or is free to use; its file goes next to the instrument's.
`root` is the MIDI note it was played at; cut it so that it begins at the stroke.

```bash
muser yinse new harp-strings --project song.muser.json --from cloudbeer/pluck --no-check
cp harp-D4.wav yinse/instruments/synth/local/harp-strings/
muser yinse set harp-strings --project song.muser.json osc-=2 mod=[] 'osc1.sample={"wav":"harp-D4.wav","root":62}' osc1.unison.voices=1 \
  filter.cutoff=18000 env.amp.attack=0.001 env.amp.sustain=1 layers+=cloudbeer/string-machine layer2.env.amp.attack=0.01 \
  layer1.gain_db=-6 'splice={"steps":[{"layer":1,"seconds":0.12,"fade":0.12},{"layer":2}]}'
```

(`osc-=2`, `mod=[]`: what the base did besides must not sound along with the recording.)

**Breath, strike, bloom** - a swell for one beat, a bell exactly on the next, strings out of the bell. Write its notes one beat *early*: the strike is what is heard as the beat.

```bash
muser yinse new inhale --project song.muser.json --from cloudbeer/warm-pad env.amp.attack=0.45
muser yinse set inhale --project song.muser.json layers+=cloudbeer/crystal-bell layer2.gain_db=5 layers+=cloudbeer/string-machine layer3.env.amp.attack=0.01 \
  'splice={"steps":[{"layer":1,"beats":1},{"layer":2,"beats":1,"fade":0.75},{"layer":3}]}'
```

**A bass that speaks** - the same instrument three times with other settings: one voice, several syllables. Hard cuts (no `fade`), a figure of two beats.

```bash
muser yinse new talker --project song.muser.json --from cloudbeer/growl-bass filter.cutoff=500
muser yinse set talker --project song.muser.json layers+=cloudbeer/growl-bass layer2.filter.cutoff=2600 \
  layers+=cloudbeer/growl-bass layer3.osc1.warp.mode=sync layer3.osc1.warp.amount=0.5 \
  'splice={"loop":true,"steps":[{"layer":1,"beats":0.5},{"layer":2,"beats":0.25},{"layer":1,"beats":0.25},{"layer":3,"beats":0.5},{"layer":2,"beats":0.5}]}'
```

**One long note that travels** - voice, glass, strings; for a held chord of eight beats or more, where nothing else moves.

```bash
muser yinse new travel --project song.muser.json --from cloudbeer/choir-pad
muser yinse set travel --project song.muser.json layers+=cloudbeer/glass-choir layer2.env.amp.attack=0.01 layer2.gain_db=2 \
  layers+=cloudbeer/string-machine layer3.env.amp.attack=0.01 \
  'splice={"steps":[{"layer":1,"seconds":2.6,"fade":1.6},{"layer":2,"seconds":2.6,"fade":1.6},{"layer":3}]}'
```

Further ideas, not measured: a pluck that turns into its own frozen echo (`grain` with `speed` 0 on the same recording); a vowel per step (one table of vowels, another `position` in each
layer); a struck metal over a sung note; the last step an octave higher (`layerN.transpose=12`) so that every long note opens upwards.

## Checking it without ears

1. `muser yinse check yinse:synth/local/<name> --project song.muser.json --tempo <the song's> --pitch <a note of the part>`: *starts at once* where it should, *holds* when
   the last step is a held sound, no pitch warning (a bell layer an octave off is its nature; a recording an octave off is a wrong `root`).
2. Render one held note, then look at the level around each join (`ffmpeg -i note.wav -af astats=metadata=1:reset=10,ametadata=print:key=lavfi.astats.Overall.RMS_level -f null -`).
   Compare the lowest moment of the join with the level the next layer then settles at: more than 3 dB under it is a hole. The usual cause is that the first sound
   has died before the second is up: start the change earlier (a shorter step), let the first ring longer (`layer1.env.amp.sustain=0.3` or a longer `decay`), then a shorter
   attack in the next layer, then a longer `fade` (it can be at most as long as its step). A bump: that layer's `gain_db` down.
3. Render it in the part it is for. Are the notes long enough to reach the last step? If not, shorten the steps, not the notes.
4. `WARNING … could not be loaded, playing with the built-in …` in the render's output means you are listening to something else.

5. `muser yinse set <name> kind=pad 'description=…'`: the new sound still carries the kind and the description of what it was made from.

Then stop measuring and let the user hear it - alone, and in the song, with the version before it for comparison. Numbers find mistakes; whether it is beautiful
is theirs to say. Offer two or three that differ in question 2 or 3 rather than one that is polished.
