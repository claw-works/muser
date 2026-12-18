# The yinse library: instruments and effect models installed on demand

> This page is written by `scripts/gen_skills.py`.

muser has the algorithms; **the measured data is in a separate library, muser-yinse** (github.com/claw-works/muser-yinse): instruments extracted from
recordings, and the models of amps, cabinets and pedals. Nothing of it is bundled with muser. A project names what it uses as `yinse:…`,
and you install what the project needs. Files are small JSON tables (no audio), a few KB to a few hundred KB.

| What | Written as | Where |
|---|---|---|
| An instrument: struck, plucked, blown, bowed, a drum kit | `"instrument": "yinse:<family>/<owner>/<name>"`, families `strike` `pluck` `blow` `bow` `kit` (a few have no owner: `yinse:strike/grand-piano`) | a track |
| An amp model | `{ "type": "amp", "model": "yinse:amp/<owner>/<name>" }` | an `amp` effect |
| A speaker cabinet | `"cabinet": "yinse:cabinet/<owner>/<name>"` on an `amp`, or `{ "type": "cabinet", "ir": "yinse:cabinet/<owner>/<name>" }` | `amp` / `cabinet` effect |
| A pedal (the sweep of a wah) | `{ "type": "wah", "model": "yinse:pedal/<owner>/<name>" }` | a `wah` effect |
| A spring reverb tank | `{ "type": "spring_reverb", "model": "yinse:pedal/<owner>/<name>" }` | a `spring_reverb` effect |
| A rotary speaker | `{ "type": "rotary", "model": "yinse:pedal/<owner>/<name>" }` | a `rotary` effect |
| A fuzz / distortion pedal (its clipping stages, bias, filters) | `{ "type": "distortion", "model": "yinse:pedal/<owner>/<name>", "drive_db": 36 }` (`mode` is then not used) | a `distortion` effect |

## Find, install, use

```bash
muser yinse list                      # what is on this machine (instruments and effect models)
muser yinse search                    # everything in the library on GitHub
muser yinse search guitar             # by words: name, description, licence; `amp`, `cabinet`, `pedal`, `kit` narrow it to a kind
muser yinse search amp --json         # machine-readable
muser yinse install pluck/freepats/electric-guitar-di
muser yinse install amp/freepats/clean        # an amp brings its cabinet
muser instruments yinse:pluck/freepats/electric-guitar-di   # range, techniques, parameters of an installed instrument
muser yinse remove amp/freepats/clean
```

`install` puts the files in this machine's library (`$MUSER_HOME/yinse`, by default `~/.local/share/muser/yinse`; shown by `muser yinse list`). A whole library can also be used
as a folder: clone the repository and put its path in `MUSER_YINSE_PATH` (several, separated like `PATH`); those are found first.
`--repo owner/name[@branch]`, a URL or a local folder searches and installs from another library.

## How to work with it

1. **Look before you write.** Never write a `yinse:` name from memory: take it from `muser yinse list` (on this machine) or
   `muser yinse search <words>` (installable). `search` needs the network; when it fails, use what `list` shows.
2. **Install what is missing, then write it.** When the sound the song needs is in `search` but not in `list`, run `muser yinse install <name>`
   and say in one line what you installed.
3. **A project that names something not installed still renders.** `muser validate` and `muser render` print a WARNING and play a stand-in:
   a plain built-in instrument of the same kind for a missing instrument, the plain built-in amp / cabinet / wah sweep / spring tank / rotary speaker for a missing effect model.
   The WARNING for an effect model carries the command (`install it: muser yinse install amp/…`): run it and render again.
   For an instrument, `muser yinse search <its name>` and install it. Do not leave a stand-in in a finished piece without telling the user.
4. **Tell the user the licence when it asks for credit.** `install` prints the source and licence; CC-BY ones need the author named when the music is published.
5. **Measured or not.** Effect models are marked `measured` / `not measured` in `search` and `list`: measured ones were fitted to recordings
   (what against is in the `meta.json` beside the file), the others are the usual figures for that kind of gear. Prefer a measured one when both fit.

## A guitar chain from the library

```json
{ "name": "rhythm guitar", "instrument": "yinse:pluck/freepats/electric-guitar-di", "instrument_params": { "strum": 9 },
  "effects": [
    { "type": "gate", "threshold_db": -50 },
    { "type": "amp", "model": "yinse:amp/cloudbeer/crunch", "gain": 6 },
    { "type": "reverb", "mix": 0.1 }
  ] }
```

`muser yinse install pluck/freepats/electric-guitar-di` and `muser yinse install amp/cloudbeer/crunch` make it play as written.
The effects themselves are described in [effects/amp.md](effects/amp.md), [effects/cabinet.md](effects/cabinet.md), [effects/wah.md](effects/wah.md), [effects/spring_reverb.md](effects/spring_reverb.md), [effects/rotary.md](effects/rotary.md).

The rule for what is in the library: an effect that is an algorithm in muser plus the numbers of one piece of gear has its gear there. An effect that is only an algorithm with knobs (delay, pitch_shift, graphic_eq, swell, feedback …) is in muser alone.

## Making your own

- An instrument from recordings: `muser yinse extract` (see [instruments/yinse-extract.md](instruments/yinse-extract.md)).
- An effect model is a small JSON file (an amp: its stages, drive range, input filters, tone circuit, voicing bands and cabinet; a cabinet: a list of filters;
  a wah: its sweep and peak). The formats are in the library's `docs/effects.md`. Install a file of your own with
  `muser yinse install my-amp.yinse.json --as amp/<you>/<name>`, or name it directly: `"model": "yinse:/path/to/my-amp.yinse.json"`.
