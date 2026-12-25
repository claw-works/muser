# Making a sound by yourself: from a wish to three to choose from

For an agent asked for a sound ("a pad that breathes, a bit broken", "something like this recording", "surprise me") with nobody turning the knobs.
You cannot hear. You can measure, try hundreds, compare, and remember what this person chose. That is enough to come back with something worth hearing.
What the parts of an instrument are: [synth-design.md](synth-design.md). Sounds spliced in time or blended: [sound-design.md](sound-design.md).

## The round

1. **Read what they liked before**: `$MUSER_HOME/yinse/taste.md` (default `~/.local/share/muser/yinse/taste.md`), if it is there. Keep the user's words for the wish as they said them.
2. **Say it in measurable words.** What it is for (`--kind`), and two to four of: in tune, bell-like, unpitched · harsh, bright, warm, dark · restless, moving, steady · wide, narrow ·
   soft (slow to begin), punchy · plucked (dies while held), held. More than four at once leaves little to choose from. What the words cannot say ("broken", "underwater") decides step 4.
3. **Get candidates from at least two roads** (a few seconds each):

   ```sh
   muser yinse list | grep -i choir                                                 # does it exist already? The quickest good answer (`yinse search` asks GitHub: slow)
   muser yinse explore --kind pad --want "dark,moving,wide" --seed 7 -o /tmp/a      # nobody designed these; another --seed, another dozen
   muser yinse explore --kind tune --seed 7 -o /tmp/t                               # held keys that play a tune of their own, on a scale
   muser yinse explore --kind lead --like note.wav -o /tmp/l                        # like a recording: one note, held as long as it matters
   muser yinse explore --kind pad --from mine --want "warm" -o /tmp/m               # near what this person kept before
   muser yinse new breathing --kind pad bright=-0.3 moves+=breathe                  # by design, when the wish names a movement
   ```

   Read `list.json` in the folder; under `picks` each find has its tags, recipe, `brightness_hz`, `attack_ms`, `side`, and `off` (how far from what was asked: 0 = every word met; with `--like` in dB per band).
4. **Take two or three that differ in kind, not in degree**, copy each (`muser yinse new <name> --from <spec, or yinse:/full/path/…/explore-03.yinse.json>`) and bring them to the wish. One change, then read the numbers:

   ```sh
   muser yinse set mist release=0.4              # answers with loudness · brightness · attack · width before → after
   muser yinse check yinse:synth/local/mist      # plain sentences; lines with ! want attention
   ```

   What only the hand moves (`pressure`, `wheel`, `bend`) is not in these numbers: `set` says "nothing here moved enough to be heard", and that is right. Measure it pressed and not pressed:
   `check <spec> --params '{"pressure":0}'`, then `'{"pressure":1}'`. Watch the loudness line too: louder is not the same as more torn. (Pressure and the wheel can move an effect's `mix`; velocity cannot.)
   Check at the pitch of the part (`--pitch`): a find tagged "in tune" was measured on one note. For something slow hold it longer (`--beats 24`): over 8 beats a slow drift "holds still".
   Anything else that moved nothing did nothing: find out why, or take it back. A change that moved something nobody asked for: take it back too.
   Several good ones and no winner? `muser yinse new four --corners a --corners b --corners c` puts them in the corners of one instrument, a point travelling between them.
5. **Stop rule.** The numbers are where the wish says, `check` has no `!` that matters for its use, or three changes in a row did not bring it nearer: then go back to step 3 with another seed or road, once. Do not polish.
6. **Hand over three**, each as a short render in the register and tempo it is for, equally loud, with one sentence each: what it does, not how good it is. Say which numbers you went by and what you could not judge.
   The same small project for all three, only the instrument changed; `muser render a.muser.json -o a.wav`, read the loudness, bring them together with `"instrument_params": { "level_db": … }`:

   ```json
   { "schema_version": 1, "name": "a", "tempo": 72, "tracks": [{ "name": "a", "instrument": "yinse:synth/local/mist",
     "clips": [{ "start": 0, "length": 16, "notes": [{ "pitch": 52, "start": 0, "length": 8, "velocity": 0.8 }, { "pitch": 59, "start": 0, "length": 8, "velocity": 0.8 }] }],
     "automation": [{ "target": "instrument", "param": "pressure", "shape": "points", "points": [[0, 0], [8, 0], [14, 1]] }] }] }
   ```
7. **Write down what they said** (below), then vary the one they chose: `muser yinse explore --kind … --from <chosen> -o …`.

## Words that are not on the list

| they say | go for |
|---|---|
| broken, glitchy, digital | `--want "restless,harsh"`; `osc1.join` xor; an LFO `step` on it; drift `hop`. Broken *and* slow or gentle: leave those two words out and add the damage by hand, small |
| old radio, telephone, far speaker | `filter.model=bp12 filter.cutoff=1300`, a little `noise.level`, `filter.drive_db=6`; ring or xor for the crackle |
| harder makes it tear | `mod+=pressure>osc1.join*0.5` (fold, xor) and the same from `velocity` or `wheel` for keyboards without aftertouch |
| alive, organic, old | `lfo+=wander@0.4` on `osc1.pitch` (0.05 … 0.15) and `filter.cutoff` (0.3 … 0.8): small |
| underwater, far, foggy | dark, soft, `filter.cutoff` 400 … 900, `space=0.5` |
| crowd, choir, swarm | drift `wander` with `spread` 1 and 3 … 5 unison voices over unlike tables |
| turning, dizzy | `moves+=swirl`, `moves+=hollow`; `vector` |
| opens, blooms | `moves+=open`; oscillators entering one after another, `env.env3` … `env6` on `osc2.level` … |
| talks, cries | a vowel table with its position moved; `fold`; `pressure` on it |
| plays by itself | `--kind tune`; or `osc1.snap` with a `step` LFO |

## What the numbers do not say

- `--want` and `--like` measure one held note at one pitch. Play the low and the high end of the part as well (`check --pitch`).
- `--like` compares the spectrum over time, loudness over time and motion. It does not hear consonants, bow noise or a room, and under about 2 dB per band "nearer" means little: listen, or let them.
  For the *colour* of a recording rather than its behaviour, make a wavetable of it (`muser yinse wavetable make --from-recording`); for the sound itself, `blend`.
  The phrases explore writes are not at the recording's pitch: render the found instrument on the note it names before comparing the two by ear.
- "bell-like" and "unpitched" are measured on purpose, not faults. For a melody or chords ask for "in tune".
- Never write that something sounds warm, beautiful or better. You know that the spectrum's centre is lower.

## Remembering: taste.md

After every choice, add one line to `$MUSER_HOME/yinse/taste.md` (make it if it is not there). This is how the next session starts nearer.

```
2026-12-25 · pad for a night scene · took: mist (dark, moving, wide; drift wander over vowels, cutoff 700) · refused: 2nd "too shrill" (brightness 2100 Hz) · their words: "like fog"
```

- What was taken *and* what was refused, with the measured value that differs and their own words. A refusal with a number is worth more than a favourite without one.
- After five or six lines, put on top what keeps coming back ("under 900 Hz for pads", "never harsh in leads, welcome in effects"), and start from it - as a first guess to test, not a rule: say so when you use it.
- One of the three you offer should always be outside what they usually take.
- Only about sounds. Nothing personal goes in there, and it stays on this machine.

## Practice, when there is time and no wish

Pick a library sound, hide its file from yourself, render one note, and get there: `--like` first, then by hand with `set`. Then open the original (`muser yinse show`) and see what you missed.
Two or three rounds teach more about what `join`, `drift` and `via` do than the reference does. Write what you learned in general, not the settings.
