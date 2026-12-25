//! muser CLI —— AI/用户驱动引擎的命令行接口。
//!
//! 这是「AI 接口层」的 CLI 形态。每个子命令都是一个明确的、可被 AI 通过 shell
//! 调用的工具。将来 MCP server 会把这些能力再包一层给 agent 直接调用。
//!
//! 子命令：
//! - `render <project.json> [-o out.wav]`  读工程 JSON，离线渲染出 WAV
//! - `validate <project.json>`             校验工程 JSON 是否合法
//! - `instruments [name] [--family F] [--json]`  列出乐器 / 查看某乐器详情
//! - `effects [name] [--json]`              列出效果器 / 查看某效果器参数
//! - `mix-report <project.json> [--json]`  各轨/总线/主总线响度，用来平衡音量
//! - `new [-o project.json]`                生成一个示例工程 JSON（供 AI 参考格式）

mod clipedit;
mod desk;
mod export_project;
mod live;
mod loop_edit;
mod lyrics;
#[cfg(feature = "device")]
mod midi_in;
mod play;
mod poly;
mod self_update;
mod singer;
mod slice_cmd;
mod studio;
mod synth_cmd;
mod synth_edit;
mod synth_explore;
mod synth_install;
mod takes;
mod view;
mod voice;
mod wavetable;
mod web;
mod zipfile;

use std::fs;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use muser_core::{Clip, Note, Project, Track};
use muser_engine::{render_to_wav_with_progress, RenderSettings};

#[derive(Parser)]
#[command(name = "muser", version, about = "A headless music-arrangement engine CLI for AI agents")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Read a project JSON and render it offline to WAV.
    Render {
        /// Project file path (.json).
        project: String,
        /// Output path: .wav (16-bit) or .mp3 (320 kbit/s).
        #[arg(short, long, default_value = "out.wav")]
        output: String,
        /// Sample rate.
        #[arg(long, default_value_t = 48_000)]
        sample_rate: u32,
        /// Seconds of tail to render at the end.
        #[arg(long, default_value_t = 2.0)]
        tail: f64,
        /// Temporarily override the project's random seed (the file is not changed): re-rolls humanize and random automation.
        #[arg(long)]
        seed: Option<u64>,
        /// Export stems to this directory instead of the full mix (one 24-bit WAV per unmuted track, with its effects and its sends to buses, without master effects or their automation). The full mix (-o .wav) is 16-bit.
        #[arg(long, value_name = "DIR")]
        stems: Option<String>,
    },
    /// Export a standard MIDI file (one MIDI track per instrument track; notes include humanize, legato and drummer expansion; pedal as CC64).
    Midi {
        /// Project file path.
        project: String,
        /// Output .mid path; default: the project's name with .mid.
        #[arg(short, long)]
        output: Option<String>,
        /// Temporarily override the project's random seed (the file is not changed): re-rolls humanize and the drummer.
        #[arg(long)]
        seed: Option<u64>,
    },
    /// Export ABC notation (for models and notation software that read ABC): standard multi-voice ABC 2.1, or YuE2-native with --yue2.
    Abc {
        /// Project file path.
        project: String,
        /// Output .abc path; default: print to stdout.
        #[arg(short, long)]
        output: Option<String>,
        /// YuE2-native notation: two monophonic voices, Vocal / Ins, with chord symbols on Vocal (for cot=full; add --no-chords for cot=melody).
        #[arg(long)]
        yue2: bool,
        /// Write chord symbols (analyzed from the accompaniment; off by default in standard mode, on in YuE2).
        #[arg(long, conflicts_with = "no_chords")]
        chords: bool,
        /// Do not write chord symbols.
        #[arg(long)]
        no_chords: bool,
        /// Standard mode: export only this track (repeatable); default: all instrument tracks.
        #[arg(long = "track")]
        tracks: Vec<String>,
        /// YuE2: the track(s) carrying the sung melody; when the melody passes between several instruments, list them with commas (the highest note at each moment is taken).
        /// Default: picked by name (vocal / lead / melody...), otherwise the one sounding longest in the higher register.
        #[arg(long, value_delimiter = ',')]
        vocal: Vec<String>,
        /// YuE2: the track(s) for the instrumental line (comma-separated; default: all rests).
        #[arg(long, value_delimiter = ',')]
        ins: Vec<String>,
        /// Sections, written as % comments: e.g. intro:4,verse:8,chorus:8 (bar counts).
        #[arg(long)]
        sections: Option<String>,
        /// Key signature (e.g. G, F#m); default: the K: of the ABC in the clip, otherwise estimated from pitch.
        #[arg(long)]
        key: Option<String>,
        /// YuE2: shift the Vocal voice by this many octaves (e.g. 1: written in the lowercase note-name range).
        #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
        vocal_octave: i32,
    },
    /// Listening report: per section, density, register, chords, repetition, clashes and suggestions; --audio also renders for loudness and band shares.
    Analyze {
        /// Project file path.
        project: String,
        /// Also render, adding each section's loudness, spectral centroid and low / mid / high shares (slower).
        #[arg(long)]
        audio: bool,
        #[arg(long)]
        json: bool,
    },
    /// Validate a project JSON.
    Validate {
        /// Project file path.
        project: String,
    },
    /// List the available instruments; with a name, show that instrument's details.
    Instruments {
        /// Instrument name (e.g. guitar.nylon / poly.moog_bass); default: list all.
        name: Option<String>,
        /// Only one family (drums / synth / guitar / bass / organ / mallet / strings / wind / choir / poly).
        #[arg(long)]
        family: Option<String>,
        /// Output as JSON (easy for AI to parse).
        #[arg(long)]
        json: bool,
    },
    /// Play an instrument live without opening a browser: it goes on this machine's sound card and a MIDI keyboard plays it (muser reads the keyboard
    /// itself; plug it in at any time). Run it again to change the instrument or turn a knob while playing. `muser desk yinse:synth/cloudbeer/dub-pluck
    /// bright=0.3 space=0.5` starts (any "instrument" a project can name; a name alone is one of your own: `muser yinse new rain --kind pluck …` then
    /// `muser desk rain`); `muser desk bright=-0.2` turns a knob of what is playing; `muser desk` says what is playing and which keyboards there are;
    /// `--off` stops the sound, `--quit` ends it. Behind it is the instrument page's process (started in the background if it is not running): the
    /// page at the address it prints shows the same instrument, but does not have to be open.
    Desk {
        /// An instrument, and/or name=value for its knobs (the six: bright attack release motion width space; its own macros; anything `instrument_params` takes).
        args: Vec<String>,
        /// Tempo for what follows the beat (LFOs in beats, echoes, the arpeggiator).
        #[arg(long)]
        tempo: Option<f64>,
        /// Play held chords in an accompaniment pattern (the performance arpeggiator): alberti, broken-up, broken-updown, ballad, guitar-pick, guitar-pick-held, sweep, waltz, oom-pah,
        /// chords-8, offbeat, strum-16, tresillo, son-clave, gallop, octave-bass, fifth-octave; "off" stops it.
        #[arg(long)]
        arp: Option<String>,
        /// A project: the instruments in the yinse/ folder next to it are found too (only when this starts the desk).
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 8747)]
        port: u16,
        /// Stop playing (the sound card is let go; the desk stays for the next instrument).
        #[arg(long)]
        off: bool,
        /// Stop playing and end the desk's background process.
        #[arg(long)]
        quit: bool,
        /// Also open the page in the browser.
        #[arg(long)]
        open: bool,
        #[arg(long)]
        json: bool,
    },
    /// Rap: show what a clip's "rap" text expands to - every syllable with its reading and tone, where it falls and how long it is, and how many
    /// beats the text takes. Words separated by spaces take half a beat each and their characters share it; - holds, 0 rests, | is a bar line for the
    /// eye, / or a new line ends a phrase, ^ accents the syllable before it, 重(chong2) gives a reading. Characters with several readings are marked: check them.
    Rap {
        /// The text, e.g. "今天 的 风 有点 大 0 | 吹得 我 头发 乱了 - 0 0".
        text: String,
        /// Beats per word.
        #[arg(long, default_value_t = 0.5)]
        unit: f64,
        #[arg(long)]
        json: bool,
    },
    /// Luogu (锣鼓经, the spoken notation of Peking-opera percussion): list the syllables and named patterns, or show what a text expands to and how many beats it takes.
    Luogu {
        /// A luogu text, e.g. "大 台 | 仓 才 | 仓 才台 | 仓 -" or "@急急风*8"; default: list syllables and patterns.
        text: Option<String>,
        /// Beats per word.
        #[arg(long, default_value_t = 1.0)]
        unit: f64,
    },
    /// List the available effects; with a name, show that effect's parameters, ranges, defaults and examples.
    Effects {
        /// Effect name (e.g. reverb); default: list all.
        name: Option<String>,
        /// Output as JSON (easy for AI to parse).
        #[arg(long)]
        json: bool,
    },
    /// Play the project once from the start on the local sound card, then exit: a quick listen to a draft (no web page).
    Play {
        /// Project file path.
        project: String,
        /// Temporarily override the project's random seed (re-rolls humanize / random automation); the file is not changed.
        #[arg(long)]
        seed: Option<u64>,
        /// Start at this many seconds.
        #[arg(long, default_value_t = 0.0)]
        from: f64,
    },
    /// Loop / motif library: edit opens the editor, list lists, show prints a clip to put in a project, play auditions, save stores a project clip as a loop, share copies to global.
    Loop {
        #[command(subcommand)]
        command: play::LoopCommand,
    },
    /// poly synth sounds: edit opens the sound editor, list / show fetch sounds from the sound library (for agents to put in a project).
    Poly {
        #[command(subcommand)]
        command: poly::PolyCommand,
    },
    /// Sounds on this machine: list the usable sounds (built-in, SFZ, instrument plugins), or "listen" to one and write a text card (cached locally).
    Sounds {
        #[command(subcommand)]
        command: SoundsCommand,
    },
    /// Make your own instrument from recordings: extract a small modal instrument from single-note audio files, and compare it with them.
    Yinse {
        #[command(subcommand)]
        command: YinseCommand,
    },
    /// Your own singing voice: record opens a guided recorder in the browser (count-in, guide note, every take checked and labelled), label measures recordings made elsewhere, list prints the recording list. The folder is a voicebank for "instrument": "ysvocal:<folder>".
    Voice {
        #[command(subcommand)]
        command: voice::VoiceCommand,
    },
    /// A singer trained on your voice: prep puts a song's lines on the recording list, record opens the page to chant them (and to check and train), align finds every syllable in the takes, train runs muser-singer and exports the model, list shows the singers. The trained model sings as "instrument": "yssinger:<name>".
    Singer {
        #[command(subcommand)]
        command: singer::SingerCommand,
    },
    /// Lyrics and the sung melody: edit opens a piano roll with the syllable on every note (drag timing, length, pitch, velocity; preview with a built-in voice), write makes the lyric file next to the project.
    Lyrics {
        #[command(subcommand)]
        command: lyrics::LyricsCommand,
    },
    /// All the pages for people in one: a home page that opens local projects, and a menu to switch between mixing and recording (muser view),
    /// live, the lyric editor, the voicebank recorder and the loop / humming editor at any time (local web page, 127.0.0.1 only).
    Studio {
        /// Project to open (optional: you can open one on the page).
        project: Option<String>,
        /// Port.
        #[arg(long, default_value_t = 8740)]
        port: u16,
        /// Open the page in the system browser after starting.
        #[arg(long)]
        open: bool,
    },
    /// External plugins (VST3 / CLAP / LV2): scan this machine, show info, list parameters.
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
    /// Audition: set one parameter of an instrument or effect to several values in turn, render a test tone for each, and report loudness, brightness, attack, tail and other features.
    Audition {
        /// Instrument name (e.g. poly.moog_bass, sfz:/x.sfz, plugin:/x.clap#id); give this or --effect.
        #[arg(long)]
        instrument: Option<String>,
        /// Effect JSON (e.g. '{"type":"reverb"}' or '{"type":"plugin","path":"..."}'); give this or --instrument.
        #[arg(long)]
        effect: Option<String>,
        /// Instrument that makes the sound when testing an effect.
        #[arg(long, default_value = "synth.poly")]
        source: String,
        /// Base parameters of the instrument (a JSON object).
        #[arg(long)]
        params: Option<String>,
        /// Parameter to try (a built-in parameter name, an effect field name or a plugin parameter name). Omit to render just the unchanged version.
        #[arg(long)]
        param: Option<String>,
        /// Values, comma-separated; numbers are treated as numbers, the rest is passed to the plugin as text to parse (e.g. "200 Hz,2000 Hz").
        /// Text that a plugin displays as a plain number goes in double quotes (e.g. '"200.0","800.0"'); for negative numbers write --values=-12,0.
        #[arg(long, value_delimiter = ',')]
        values: Vec<String>,
        /// Test pitch (MIDI; GM drum keys for drum kits).
        #[arg(long, default_value_t = 60)]
        pitch: u8,
        /// Velocity 0-1.
        #[arg(long, default_value_t = 0.8)]
        velocity: f32,
        /// Note length (seconds).
        #[arg(long, default_value_t = 1.0)]
        hold: f64,
        /// How long to keep recording after the note ends (seconds).
        #[arg(long, default_value_t = 1.5)]
        tail: f64,
        /// Directory to write each version to as a wav.
        #[arg(long)]
        out: Option<String>,
        /// Record the audition results into the plugin's user profile (external plugins only).
        #[arg(long)]
        record: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// A playback page for people: starts a local server (listening on 127.0.0.1 only); play in the browser, see the timeline, adjust volume / mute / solo,
    /// changes are re-rendered by the engine; Save writes back to the project. If the project file changes it is re-rendered and the page refreshes automatically.
    /// When listening on this machine add --device: sound comes straight from this machine's sound card and volume / mute / solo take effect instantly (the page is only a remote control);
    /// remotely (over SSH port forwarding) use the default browser playback.
    View {
        /// Project file path.
        project: String,
        /// Port.
        #[arg(long, default_value_t = 8737)]
        port: u16,
        /// Open the page in the system browser after starting.
        #[arg(long)]
        open: bool,
        /// Sample rate.
        #[arg(long, default_value_t = 48_000)]
        sample_rate: u32,
        /// Seconds of tail to render at the end.
        #[arg(long, default_value_t = 2.0)]
        tail: f64,
        /// Play on the local sound card (sound comes out of the machine running muser).
        #[arg(long)]
        device: bool,
    },

    /// Live session: the agent writes section after section ahead, and muser keeps the music going (out of the local sound card) without gaps.
    /// `muser live start <template>` stays resident (started by the agent, in the background); send / status / wait / autoplay / stop control it.
    Live {
        #[command(subcommand)]
        command: LiveCommand,
    },

    /// Mix report: render the whole piece and list the loudness of every track / bus / master (dry before the effect chain, after the fader),
    /// each track's difference from the loudest track, how much peak the master effect chain removed, and what to watch out for. Use it to balance each track's gain_db.
    MixReport {
        /// Project file path.
        project: String,
        /// Sample rate.
        #[arg(long, default_value_t = 48_000)]
        sample_rate: u32,
        /// Seconds of tail to render at the end.
        #[arg(long, default_value_t = 2.0)]
        tail: f64,
        /// Output as JSON (easy for AI to parse).
        #[arg(long)]
        json: bool,
    },
    /// Inspect an audio file: format, duration, sample rate, channels; with --tempo also converts to beats (for the length of an audio clip).
    Audio {
        /// Audio file (WAV, AIFF, FLAC, Ogg Vorbis, Opus, MP3; on macOS / Windows also AAC, ALAC).
        file: String,
        /// Convert the duration to beats at this tempo.
        #[arg(long)]
        tempo: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// Print the project's signal flow: where each track / bus goes, send amounts, sidechains, processing order.
    Routing {
        /// Project file path.
        project: String,
    },
    /// Generate an example project JSON (a format reference for AI).
    New {
        /// Output path; default: print to stdout.
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Export the whole project as a folder that can be moved to another machine: the project file, the yinse sounds it uses (instruments, wavetables,
    /// effect models - found in this machine's libraries and copied into <folder>/yinse/, with what they are based on), and the files it refers to by
    /// relative path (recorded takes, samples). What cannot be copied (plugins, voicebanks, trained singers, absolute paths) is listed.
    ExportProject {
        project: String,
        /// The folder to write (default: <project name>-export).
        #[arg(short, long)]
        output: Option<String>,
        /// Write into a folder that is not empty.
        #[arg(long)]
        force: bool,
    },
    /// Export for a DAW (Ableton Live, Cubase, Logic...): a folder with the MIDI of all tracks, a stem WAV per track (24-bit), the full mix and import notes.
    ExportDaw {
        /// Project file path (.json).
        project: String,
        /// Output folder.
        #[arg(short, long)]
        output: String,
        /// Sample rate.
        #[arg(long, default_value_t = 48_000)]
        sample_rate: u32,
        /// Seconds of tail to render at the end.
        #[arg(long, default_value_t = 2.0)]
        tail: f64,
    },
    /// Export data for visualization (JSON): notes per track (seconds), sections, automation curves; with --fps also renders, adding per-frame overall / low-frequency volume envelopes (dB).
    ExportData {
        /// Project file path (.json).
        project: String,
        /// Output path; default: print to stdout.
        #[arg(short, long)]
        output: Option<String>,
        /// Volume envelope frames per second (e.g. 30); not rendered if omitted.
        #[arg(long)]
        fps: Option<u32>,
    },
    /// Split and move clips on audio tracks (edits the project file): split cuts at a beat, move shifts a clip to a beat or by some milliseconds.
    Clip {
        #[command(subcommand)]
        command: ClipCommand,
    },
    /// The vocal takes (recorded in muser view, in recordings/): length, loudness, the part actually sung, whether the project uses it; --clean deletes unused ones.
    Takes {
        /// Project file path (.json).
        project: String,
        /// Delete recordings the project does not use (ask the user first).
        #[arg(long)]
        clean: bool,
        /// Check timing line by line: how many milliseconds the project's vocals differ from the guide melody (the track with lyric).
        #[arg(long)]
        timing: bool,
    },
    /// Convert a project written for an older muser to the current version (it sounds the same as in the old version). By default only lists the changes; add --write to write them back.
    Migrate {
        /// Project JSON file(s) (one or more).
        #[arg(required = true)]
        projects: Vec<String>,
        /// The version the project was written for, e.g. 0.3.0.
        #[arg(long)]
        from: String,
        /// Write the changes back to the project file.
        #[arg(long)]
        write: bool,
    },
    /// Update to the latest version on GitHub (runs the official install script: download, SHA256 check, version switch; needs curl).
    SelfUpdate {
        /// Only check for a new version; do not install.
        #[arg(long)]
        check: bool,
        /// Install this version (e.g. v0.4.0) instead of the latest.
        #[arg(long)]
        version: Option<String>,
    },
}

#[derive(Subcommand)]
enum ClipCommand {
    /// Split the audio clip at beat `at` into two.
    Split {
        project: String,
        /// Track name.
        #[arg(long)]
        track: String,
        /// Beat to cut at (project beats, from 0).
        #[arg(long)]
        at: f64,
    },
    /// Move an audio clip: --to starts it at a beat, or --by-ms shifts it by milliseconds (negative = earlier).
    Move {
        project: String,
        #[arg(long)]
        track: String,
        /// Clip index (the order of this track's clips, from 0).
        #[arg(long)]
        clip: usize,
        #[arg(long)]
        to: Option<f64>,
        #[arg(long, allow_hyphen_values = true)]
        by_ms: Option<f64>,
    },
}

#[derive(Subcommand)]
enum YinseCommand {
    /// Extract an instrument from single-note recordings (one note per file, or whole takes with --split; struck or plucked sounds that ring away by themselves).
    /// Pitch comes from the file name (A4, Eb3, C#5 or a MIDI number) or is measured; velocity from the name (v80, vel100, v0.7, pp ... ff)
    /// or, per pitch, from the loudness order. The result is a small JSON of partial tables (no audio): play it as "instrument": "yinse:<file>".
    /// Cut a recording (a drum loop, a sung phrase, a melodic loop) into slices and make an instrument of it: every slice on a key from C2 up, to be
    /// played in a new order. Cuts at the hits (energy rising in any of eight bands) or into equal parts; the recording is copied next to the
    /// instrument's small file. Prints the slices and a clip that replays them where they were.
    Slice {
        /// The recording (wav, flac, mp3 …).
        audio: String,
        /// [owner/]name of the instrument (default: the file's name).
        #[arg(long)]
        name: Option<String>,
        /// Cut into this many equal parts instead of at the hits (16 on a two-bar loop = eighth notes).
        #[arg(long)]
        slices: Option<usize>,
        /// The length of the recording in beats (default: guessed from its duration).
        #[arg(long, conflicts_with = "bpm")]
        beats: Option<f64>,
        /// Or its tempo.
        #[arg(long)]
        bpm: Option<f64>,
        /// How readily a hit is taken for a new slice, 0 … 1.
        #[arg(long, default_value_t = 0.5)]
        sensitivity: f64,
        /// Put it next to this project (yinse/ in its folder): it travels with the project. Default: this machine's library.
        #[arg(long, conflicts_with = "library")]
        project: Option<String>,
        /// Put it into this yinse library.
        #[arg(long)]
        library: Option<std::path::PathBuf>,
        #[arg(long)]
        description: Option<String>,
        /// Where the recording is from and its licence (kept in the file).
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Open the editor page for wavetable instruments: see the tables, drag the position, draw envelopes and LFOs, wire modulation, listen and check.
    /// Library instruments can be looked at and played; "make my own" writes one into this machine's library (yinse:synth/local/<name>, found by
    /// every project) that is based on the library one and records only what was changed. `muser export-project` copies them along with a project.
    Edit {
        /// The project being worked on: the instruments in the yinse/ folder next to it are listed and can be edited too.
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 8747)]
        port: u16,
        /// Open the page in the browser.
        #[arg(long)]
        open: bool,
    },
    /// Make a wavetable synth instrument without writing its file: from a recipe for a use (--kind pad, pluck, keys, bass, lead, bell) or from another
    /// instrument (--from: only what you change is recorded). It goes into this machine's library as yinse:synth/local/<name> (every project finds it),
    /// or next to a project (--project). Changes may follow at once: `muser yinse new warm --kind pad bright=-0.3 space=0.4`.
    /// Every such instrument has the same six knobs, 0 = as designed: bright, attack, release, motion, width (-1 … 1) and space (0 … 1).
    New {
        /// Its name: lower-case letters, digits, - and _.
        name: String,
        /// The recipe to start from (default pad).
        #[arg(long)]
        kind: Option<String>,
        /// Start from this instrument instead: yinse:synth/<owner>/<name>, <owner>/<name>, or the name of one of yours.
        #[arg(long)]
        from: Option<String>,
        /// Make it of two to four others, one in each corner, a point travelling between them: --corners a --corners b … (single-layer synths, or found
        /// .yinse.json files). `muser yinse set <name> vector.beats=4` changes the way it moves.
        #[arg(long, conflicts_with = "from")]
        corners: Vec<String>,
        /// Put it next to this project (in <project folder>/yinse/), so that it travels with the project.
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        zh: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Replace one of the same name.
        #[arg(long)]
        force: bool,
        /// Skip the measurement at the end.
        #[arg(long)]
        no_check: bool,
        /// Changes to make at once, as for `muser yinse set`.
        sets: Vec<String>,
    },
    /// Find sounds nobody designed: put a few hundred synth instruments together at random (waves joined by fold, compare, xor, switch, shift; FM, ring, sync, warps,
    /// moving filters), play and measure each, and keep the dozen that are least like each other, each as an instrument file with a short phrase to listen to.
    /// Only silent ones are thrown away: harsh or out of tune is said in words, not judged. --from the ones you like makes the next generation near them.
    Explore {
        /// bass, pluck, pad, lead or strange (what it is for: how long the notes are, which phrase is played).
        #[arg(long, default_value = "pluck")]
        kind: String,
        /// How many to keep.
        #[arg(long, default_value_t = 12)]
        count: usize,
        /// How many to try.
        #[arg(long, default_value_t = 240)]
        tries: usize,
        /// The same seed finds the same sounds again.
        #[arg(long)]
        seed: Option<u64>,
        /// Vary this instrument (a found .yinse.json, or any wavetable synth); several: mix them too.
        /// `mine`: all of your own instruments of this kind (what was kept before says what is liked).
        #[arg(long)]
        from: Vec<String>,
        /// Only sounds like this, in words separated by commas: in tune, bell-like, unpitched, harsh, bright, warm, dark, restless, moving, steady, wide, narrow,
        /// soft (slow to begin), punchy, plucked (dies away while held), held. The dozen least alike among those that come closest; how far off is said.
        #[arg(long, value_delimiter = ',')]
        want: Vec<String>,
        /// Look for a sound like this recording (one note, a wav): the library's own sounds and random ones, then five generations of variations of the nearest.
        #[arg(long)]
        like: Option<std::path::PathBuf>,
        /// The folder to make (default: explore-<kind>-<seed>).
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Say in a few lines what a wavetable synth instrument is now: each layer's oscillators, filter, envelopes, LFOs, modulations, macros and
    /// effects, the six knobs, the effects common to all layers and on the aux path. The names shown are the paths `muser yinse set` takes.
    Show {
        /// yinse:synth/<owner>/<name>, <owner>/<name>, or the name of one of yours.
        instrument: String,
        #[arg(long)]
        project: Option<String>,
        /// The whole thing as JSON (every value, defaults filled in).
        #[arg(long)]
        json: bool,
    },
    /// Change one of your wavetable synth instruments by name=value, then measure it and say what changed (loudness, brightness, attack, width, whether it dies away).
    /// The six knobs: bright=0.4 attack=-0.5 release=0.3 motion=1 width=-0.2 space=0.3. A macro by its name: growl=0.6.
    /// Anything `muser yinse show` names: filter.cutoff=1200 osc1.level=0.5 osc2.octave=1 env.amp.attack=0.3 lfo1.rate=0.2 voice.mono=true level_db=-3
    /// osc1.table=yinse:wavetable/akwf/epiano (or saw, square, sine, triangle). Lists: mod+=lfo1>filter.cutoff*0.5 mod-=2 lfo+=sine@0.2 macros+=growl osc+=copy.
    /// Effects: effects+="reverb(mix=0.3, decay_seconds=4)" effects1.mix=0.5 effects-=1 effects=none; for all layers common+=… ; the side path aux+=… .
    /// Layers: layers+=cloudbeer/pluck layers-=2 layer2.gain_db=-6 layer2.transpose=12 layer2.keys=[0,59] layer2.send=0.4 layer2.send_pre=true; layer2.filter.cutoff=900
    /// reaches one layer, without `layerN.` the knobs go to every layer and the rest to the first.
    /// Two sounds made into one: 'osc1.blend={"a":{"from":"yinse:synth/cloudbeer/glass-choir","note":57},"b":{"wav":"/path/voice.wav"}}', osc1.blend.mix=0.3, osc1.blend=off.
    /// Layers one after another: 'splice={"steps":[{"layer":1,"seconds":0.1,"fade":0.1},{"layer":2}]}' (beats instead of seconds, "loop":true), splice=off.
    /// Layers in the corners, a point travelling between them: vector=circle (eight, step, wander, chaos), vector.beats=4, vector=off.
    /// Ready-made movements, wired as an LFO and modulations you can change afterwards: moves+=breathe (open, swirl, hollow, sway, pump).
    /// A modulation can bend and can go through another source: mod+=velocity>filter.cutoff*3,curve=0.5 mod+=lfo1>pitch*0.4,via=pressure (press harder, deeper vibrato).
    /// Something that never repeats: lfo+=wander@0.5 (step, chaos), then mod+=lfo1>osc1.position*0.5. A tune of its own: lfo+=step@4 mod+=lfo1>osc1.pitch*12
    /// osc1.snap=minor-pentatonic (its transposition lands on that scale above the key; osc1.snap=minor@A: on A minor; osc1.snap=off).
    /// More envelopes: env.env4.attack=0.5 (up to env6); up to 12 LFOs. The pitch wheel as a source: mod+=bend>filter.cutoff*2 pitch_bend=0.
    /// Not sure? --try <folder> saves nothing and writes the old and the new sound playing the same phrase equally loud, for a person to choose.
    /// mod targets for width and phase: width, osc1.spread, osc1.phase, osc1.stereo; vector.x, vector.y, vector.depth.
    Set {
        instrument: String,
        /// name=value, list+=item, list-=number.
        #[arg(required = true)]
        sets: Vec<String>,
        #[arg(long)]
        project: Option<String>,
        /// Skip the measurement.
        #[arg(long)]
        no_check: bool,
        /// The note held for the measurement (MIDI; default: the middle of the range).
        #[arg(long)]
        pitch: Option<u8>,
        /// Save nothing: write A-now.wav and B-tried.wav into this folder, the same phrase at the same loudness. Works on library instruments too.
        #[arg(long = "try", value_name = "FOLDER")]
        attempt: Option<std::path::PathBuf>,
    },
    /// Check a yinse synth instrument without ears: hold a note and measure loudness, brightness and how the brightness moves in time (still, swinging with the beat, falling like a pluck), attack and tail, width, pitch (in tune, a knock at the start, vibrato), how much of the sound lies beside the harmonics; then what each macro, velocity and the register change. Ends with a few plain sentences; lines starting with ! want attention.
    Check {
        /// The instrument: yinse:synth/<owner>/<name> (also one in the yinse/ folder next to a project: give --project or run it in that folder).
        instrument: String,
        /// instrument_params (JSON), e.g. '{"table1": "yinse:wavetable/local/metal", "wobble": 0.5}'.
        #[arg(long)]
        params: Option<String>,
        /// The note to hold (MIDI; default: the middle of the instrument's range).
        #[arg(long)]
        pitch: Option<u8>,
        /// Tempo (LFOs in beats follow it; periods are also reported in beats).
        #[arg(long, default_value_t = 120.0)]
        tempo: f64,
        /// How many beats the note is held.
        #[arg(long, default_value_t = 8.0)]
        beats: f64,
        /// The project whose own yinse/ folder the instrument is in.
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Wavetables for the yinse synth instruments: make one from a description (harmonic tables, formulas, two tables combined), look at what is in one.
    Wavetable {
        #[command(subcommand)]
        command: wavetable::WavetableCommand,
    },
    Extract {
        /// Audio files or folders of them (wav / flac / aiff / ogg / mp3).
        #[arg(required_unless_present = "from")]
        inputs: Vec<std::path::PathBuf>,
        /// Instead of recordings, play an instrument muser can play and extract from that: an SFZ library (sfz:/path/Piano.sfz),
        /// a plugin (plugin:..., with --params '{"@state": ...}') or a built-in one.
        #[arg(long)]
        from: Option<String>,
        /// With --from: instrument_params for it (JSON).
        #[arg(long)]
        params: Option<String>,
        /// With --from: pitches to play: "21-108/3" (from-to, every 3 semitones) or "45,57,69".
        #[arg(long, default_value = "36-96/3")]
        pitches: String,
        /// With --from: velocities, comma-separated (0-1).
        #[arg(long, default_value = "0.35,0.65,0.95")]
        velocities: String,
        /// With --from: how long each note is held (seconds); only that part is analysed.
        #[arg(long, default_value_t = 5.0)]
        hold: f64,
        /// The inputs are whole takes, not single notes: find the notes in each (one note played at a time, one after another)
        /// and extract from the clean ones. A note is used when the one before it has died down (20 dB below it), it rings
        /// at least 0.5 s before the next and has one clear pitch; the pitch is measured. Of several takes of a pitch the
        /// long ones are used, one each for soft, medium and loud (takes within 3 dB count as the same velocity).
        #[arg(long, conflicts_with = "from")]
        split: bool,
        /// With --from or --split: keep the single notes in this folder (to `compare` against later); otherwise they are deleted.
        #[arg(long)]
        notes_dir: Option<std::path::PathBuf>,
        /// Extract a percussion kit instead of a pitched instrument: the inputs are single hits, one per file, named
        /// <piece>_v<velocity>.wav (kick_v100.wav, snare_v60.wav, 49_gong_ff.wav: a leading number is the key, otherwise the piece name
        /// must be a GM one such as kick / snare / closed_hat / crash, or be listed in a kit.json in the folder); several velocities
        /// per piece. With --from, every key of --keys is played at every velocity. Play the result as "yinse:kit/<name>" after
        /// `muser yinse install <file>`.
        #[arg(long, conflicts_with = "split")]
        kit: bool,
        /// With --kit --from: the keys to play: "35-59" or "36,38,42,46,49" (keys that make no sound are skipped).
        #[arg(long, default_value = "35-59")]
        keys: String,
        /// With --kit: a built-in drum kit (drums.acoustic ...) that plays the keys this kit does not have.
        #[arg(long)]
        fallback: Option<String>,
        /// Extract a held instrument (sax, flute, xiao, organ, strings: sounds that are blown or bowed, not struck): the inputs
        /// are long notes, one per file, 2 s or more each, named with pitch and dynamic (A2_p.wav, A2_f.wav, C4_v100.wav); several
        /// dynamics per pitch become layers the instrument moves between. With --from, every pitch of --pitches is played at
        /// every velocity of --velocities, or at every layer of --layers. Install the result as blow/<name> or bow/<name>.
        #[arg(long, conflicts_with_all = ["split", "kit"])]
        held: bool,
        /// With --held --from, for libraries whose dynamics are a controller, not velocity: the layers as JSON,
        /// each with the dynamic it stands for and the instrument_params that select it:
        /// '[{"at": 0.25, "params": {"cc": {"1": 30}}}, {"at": 1.0, "params": {"cc": {"1": 127}}}]'.
        #[arg(long)]
        layers: Option<String>,
        /// With --held: the instrument plays several notes at once (organ, ensemble); by default it is a solo instrument
        /// and overlapping notes are slurred.
        #[arg(long)]
        poly: bool,
        /// With --held: how fast slurred notes reach the next pitch (time constant in seconds; 0.005 for winds, 0.03-0.08 for strings).
        #[arg(long)]
        glide: Option<f64>,
        /// With --held: the instrument's usual vibrato, "depth,rate,delay" (cents, Hz, seconds), e.g. "12,5.5,0.2": the default
        /// of its vibrato_* parameters. The long notes are recorded without vibrato; without this the instrument plays straight.
        #[arg(long)]
        vibrato: Option<String>,
        /// For plucked or struck instruments whose notes are stopped when they end (bass guitar, a damped string): how long a
        /// released note takes to die (seconds, e.g. 0.2). Without it notes ring on (harp, bells); with --from it is measured
        #[arg(long)]
        release: Option<f64>,
        /// For instruments whose touch changes neither loudness nor tone (harpsichord): every note is played as recorded,
        /// whatever its velocity
        #[arg(long)]
        fixed_velocity: bool,
        /// With --held: the recordings are a section (several players in unison): every note is played by this many voices,
        /// slightly apart in pitch (as far apart as measured) and not vibrating together. Implies --poly
        #[arg(long)]
        ensemble: Option<usize>,
        /// With --held: a folder of short strokes of the same instrument (spiccato, staccato). The timbre still comes from the
        /// long notes; the attack, the decay and how long each stroke sounds come from these, and every note of the
        /// instrument is one such stroke whatever its written length
        #[arg(long)]
        strokes: Option<std::path::PathBuf>,
        /// With --held: the recordings are tremolo (the bow going back and forth as fast as it can): how many strokes a second,
        /// how far the level drops between them and how uneven they are is measured, and every note of the instrument is
        /// played that way
        #[arg(long)]
        tremolo: bool,
        /// Output file (suggested extension .yinse.json).
        #[arg(short, long)]
        output: std::path::PathBuf,
        /// Instrument name (default: the output file name).
        #[arg(long)]
        name: Option<String>,
    },
    /// Instruments and effect models (amps, cabinets, pedals) in a yinse library repository (default claw-works/muser-yinse on GitHub): spec, name, range, license.
    Search {
        /// Keywords (all must appear in the spec, name, description or license).
        query: Vec<String>,
        /// Library: owner/name[@branch] on GitHub, a URL to its root, or a local folder.
        #[arg(long, default_value = DEFAULT_YINSE_REPO)]
        repo: String,
        #[arg(long)]
        json: bool,
    },
    /// Install an instrument or an effect model into this machine's yinse library, so "yinse:<family>/<name>" finds it:
    /// a name from the repository (strike/grand-piano, amp/freepats/clean - an amp brings its cabinet), or any .yinse.json file or URL (with --as).
    Install {
        /// <family>/<name> from the repository, or a .yinse.json path / URL.
        what: String,
        #[arg(long, default_value = DEFAULT_YINSE_REPO)]
        repo: String,
        /// For a file or URL: the <family>/<name> to install it as (default local/<file name>).
        #[arg(long = "as")]
        as_name: Option<String>,
        /// Replace an installed instrument of the same name.
        #[arg(long)]
        force: bool,
    },
    /// Instruments on this machine: this machine's yinse library and the libraries on $MUSER_YINSE_PATH.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Remove an instrument from this machine's yinse library (not from $MUSER_YINSE_PATH libraries).
    Remove {
        /// <family>/<name>
        name: String,
    },
    /// Play every recording's pitch and velocity on an extracted instrument and compare: spectral difference, decay and stereo.
    Compare {
        /// The extracted instrument (.yinse.json).
        instrument: String,
        /// The recordings (files or folders).
        #[arg(required = true)]
        inputs: Vec<std::path::PathBuf>,
        /// Also take each recorded pitch out of the instrument, play it blended from its neighbours and compare:
        /// how far off the pitches that were not recorded are.
        #[arg(long)]
        between: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum SoundsCommand {
    /// Where the sound libraries are looked for on this machine: for every kind, its environment variable (several folders, separated by `:` -
    /// `;` on Windows) and the folders in the order they are searched, ending with the one under $MUSER_HOME.
    Paths {
        #[arg(long)]
        json: bool,
    },
    /// List the sounds usable on this machine: built-in instruments, SFZ in $MUSER_SFZ_PATH, scanned instrument plugins; ones already listened to carry a one-line card description.
    List {
        /// Only one kind: builtin / sfz / yinse (instruments extracted from recordings, in the libraries on $MUSER_YINSE_PATH) / plugin.
        #[arg(long)]
        kind: Option<String>,
        /// Keyword filter (name, category, description, path; every space-separated word must appear).
        #[arg(long)]
        filter: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List an instrument plugin's built-in sounds (VST3 standard presets, Surge .fxp, Kontakt .nki...) and whether they are directly usable (auto / captured / manual).
    Presets {
        /// Plugin: plugin:<path>#<id>, or a path.
        plugin: String,
        /// Keyword filter (name, category, sound library, tags).
        #[arg(long)]
        filter: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Get the plugin state file for a built-in sound (in the local sound library; generated directly when it can be converted automatically) and print how to write it in a project.
    State {
        plugin: String,
        /// Sound name or file path (listed by `sounds presets`).
        preset: String,
    },
    /// Save a plugin state into the local sound library as one of "my sounds" (e.g. a state saved by `muser plugin edit`, or a tuned loop kit); after that
    /// `sounds presets` and the sound drawer in muser view can use it directly. Overwrites a sound of the same name.
    Save {
        plugin: String,
        /// Name (e.g. "Alter Kit").
        name: String,
        /// State file (.muserstate).
        state: String,
    },
    /// Identify which built-in sound a plugin state has loaded (compares the sound files byte for byte; works for Kontakt .nki).
    Identify {
        plugin: String,
        /// State file (.muserstate).
        state: String,
    },
    /// Capture (macOS, Windows): open the plugin window and load this sound in it (with the plugin's own browser / search box);
    /// after the window is closed the state is saved to the local sound library and `sounds state` can use it directly. A person clicks, or the agent uses computer use.
    Capture { plugin: String, preset: String },
    /// Listen to a sound: render probe tones (5 registers + soft velocity; common drum keys for drum kits) and measure brightness, attack, sustain, tail, range, velocity response, stereo and pitch,
    /// then write a text card and cache it locally (read from the cache while the sound, parameters and files are unchanged).
    Describe {
        /// Sound: a built-in instrument name, sfz:<path> or plugin:<path>#<id>.
        sound: String,
        /// instrument_params (JSON), e.g. {"@state": "<file>"} for a plugin, {"cc": {"1": 64}} for SFZ.
        #[arg(long)]
        params: Option<String>,
        /// Probe as a drum kit (default: detected automatically).
        #[arg(long)]
        drums: bool,
        /// Ignore the cache and listen again.
        #[arg(long)]
        refresh: bool,
        /// Key map: hold each key for some bars and measure whether it sounds, whether it is a loop that follows the tempo, how many bars per cycle, how dense and how loud (loop kits, drum kits, split sounds).
        #[arg(long)]
        keys: bool,
        /// Range of the key map (MIDI pitch, C4 = 60).
        #[arg(long, default_value_t = 36)]
        from: u8,
        #[arg(long, default_value_t = 96)]
        to: u8,
        /// Tempo for the key map (loops are stretched to this tempo).
        #[arg(long, default_value_t = 120.0)]
        tempo: f64,
        /// Bars to hold each key.
        #[arg(long, default_value_t = 4.0)]
        hold: f64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum PluginCommand {
    /// Scan the standard plugin directories on this machine (each plugin is read in a separate process; results are cached).
    Scan {
        /// Only one kind: instrument / effect.
        #[arg(long)]
        kind: Option<String>,
        /// Ignore the cache and rescan.
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
    /// Plugin info: name, vendor, kind, inputs and outputs, parameter count and groups.
    Info {
        /// Plugin path, optionally with #plugin-id.
        plugin: String,
        #[arg(long)]
        json: bool,
    },
    /// List plugin parameters (name, range, default, current value and text).
    Params {
        /// Plugin path, optionally with #plugin-id.
        plugin: String,
        /// Keyword filter (space-separated, all must match; case-insensitive), e.g. "filter cutoff".
        #[arg(long)]
        filter: Option<String>,
        /// Include parameters the plugin marks as hidden.
        #[arg(long)]
        all: bool,
        /// Apply these parameters first (a JSON object), e.g. '{"FX Type": "Reverb 2"}', then list (useful when the meaning of the parameters depends on them).
        #[arg(long)]
        params: Option<String>,
        /// Maximum number to show (default 50; 0 = unlimited).
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Plugin profile: a data file of common parameter aliases, presets and know-how (matched by plugin id, shareable).
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Save the plugin's current state (sound) to a file: applies --params first (including the profile setup / @preset); load it in a project with "@state": "<file>".
    SaveState {
        /// Plugin path, optionally with #plugin-id.
        plugin: String,
        /// Parameters to apply (a JSON object).
        #[arg(long)]
        params: Option<String>,
        /// Output file (suggested extension .muserstate).
        #[arg(short, long)]
        output: String,
    },
    /// Open the plugin's own UI (macOS, Windows; VST3, CLAP), pick a sound and adjust parameters in it; the state is saved to a file when the window is closed.
    Edit {
        /// Plugin path, optionally with #plugin-id.
        plugin: String,
        /// Parameters to apply first (a JSON object).
        #[arg(long)]
        params: Option<String>,
        /// Output file (suggested extension .muserstate).
        #[arg(short, long)]
        output: String,
        /// Window title.
        #[arg(long)]
        title: Option<String>,
        /// Driven by muser view (reads JSON commands on stdin, reports on stdout).
        #[arg(long, hide = true)]
        serve: bool,
    },
    /// List the text values a parameter accepts (for choice parameters, all the options, e.g. filter type, waveform).
    Values {
        /// Plugin path, optionally with #plugin-id.
        plugin: String,
        /// Parameter name or id.
        param: String,
        /// Number of points sampled along the range.
        #[arg(long, default_value_t = 400)]
        samples: usize,
        /// Apply these parameters first (a JSON object).
        #[arg(long)]
        params: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// List all available profiles (user directory, MUSER_PROFILE_PATH, built-in).
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show a plugin's profile (a plugin path, or a profile .json file).
    Show {
        target: String,
        /// Output as Markdown (skill document).
        #[arg(long)]
        markdown: bool,
        #[arg(long)]
        json: bool,
    },
    /// Auto-generate a draft profile from the plugin.
    Draft {
        plugin: String,
        /// Audition the common numeric parameters and write the observations into the draft (slower).
        #[arg(long)]
        audition: bool,
        /// Save to the user profile directory (an existing file of the same name is overwritten).
        #[arg(long)]
        save: bool,
        /// Write to this file; if neither is given, print.
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Validate a profile file; when a plugin is given, also check that the parameter names and presets can be applied to it.
    Check {
        file: String,
        #[arg(long)]
        plugin: Option<String>,
    },
    /// Show the profile search paths.
    Path,
}

fn main() {
    // 本进程被插件扫描器以子进程方式启动时，读完插件即退出。
    muser_engine::plugin::serve_scanner_if_asked();
    let code = match run_with_stack() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Error: {e:?}");
            1
        }
    };
    muser_engine::plugin::exit(code)
}

/// Windows 主线程只有 1 MB 栈，调试构建解析这么多子命令就会栈溢出：在一个 16 MB 栈的线程里跑。
/// 其它系统留在主线程（macOS 的插件窗口必须在主线程上）。
#[cfg(windows)]
fn run_with_stack() -> Result<()> {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(run)
        .context("cannot start the main thread")?
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("main thread crashed")))
}

#[cfg(not(windows))]
fn run_with_stack() -> Result<()> {
    run()
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Render { project, output, sample_rate, tail, seed, stems } => cmd_render(&project, &output, sample_rate, tail, seed, stems.as_deref()),
        Command::Validate { project } => cmd_validate(&project),
        Command::Instruments { name, family, json } => cmd_instruments(name.as_deref(), family.as_deref(), json),
        Command::Effects { name, json } => cmd_effects(name.as_deref(), json),
        Command::Luogu { text, unit } => cmd_luogu(text.as_deref(), unit).map_err(anyhow::Error::msg),
        Command::Desk { args, tempo, arp, project, port, off, quit, open, json } => {
            desk::run(&args, tempo, arp.as_deref(), project.as_deref(), port, off, quit, open, json)
        }
        Command::Rap { text, unit, json } => cmd_rap(&text, unit, json).map_err(anyhow::Error::msg),
        Command::New { output } => cmd_new(output.as_deref()),
        Command::SelfUpdate { check, version } => self_update::run(check, version),
        Command::Migrate { projects, from, write } => cmd_migrate(&projects, &from, write),
        Command::Takes { project, clean, timing } => takes::run(&project, clean, timing),
        Command::Clip { command } => match command {
            ClipCommand::Split { project, track, at } => clipedit::run(&project, &track, Some(at), None, None, None),
            ClipCommand::Move { project, track, clip, to, by_ms } => clipedit::run(&project, &track, None, Some(clip), to, by_ms),
        },
        Command::ExportProject { project, output, force } => export_project::run(&project, output, force),
        Command::ExportDaw { project, output, sample_rate, tail } => {
            let p = load_project(&project)?;
            let settings = RenderSettings { sample_rate, tail_seconds: tail, ..RenderSettings::default() };
            let tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
            let mut progress = |name: &str, done: usize, total: usize| {
                if tty {
                    eprint!("\rstems {:3.0}% ({name}){:24}", done as f64 * 100.0 / total.max(1) as f64, "");
                }
            };
            let r = muser_engine::daw::export_daw(&p, std::path::Path::new(&output), settings, &mut progress);
            if tty {
                eprint!("\r{:80}\r", "");
            }
            let r = r.with_context(|| format!("export failed: {project}"))?;
            println!("exported for DAW -> {output}/");
            println!("  MIDI: {}", r.midi.display());
            println!("  stems: {} in {}/stems/ (24-bit, aligned from bar 1)", r.stems.len(), output);
            println!("  mix: {}", r.mix.display());
            println!("  import notes: {}", r.guide.display());
            if !r.midi_skipped.is_empty() {
                println!("  ({} are audio tracks: no MIDI, stems only)", r.midi_skipped.join(", "));
            }
            print_warnings(&p);
            Ok(())
        }
        Command::ExportData { project, output, fps } => {
            let p = load_project(&project)?;
            let data = muser_engine::export_data::export(&p, fps, RenderSettings::default()).with_context(|| format!("export failed: {project}"))?;
            let text = serde_json::to_string(&data)? + "\n";
            match output {
                Some(path) => {
                    fs::write(&path, text)?;
                    println!("exported visualization data -> {path}");
                }
                None => print!("{text}"),
            }
            Ok(())
        }
        Command::Routing { project } => cmd_routing(&project),
        Command::Analyze { project, audio, json } => cmd_analyze(&project, audio, json),
        Command::Abc { project, output, yue2, chords, no_chords, tracks, vocal, ins, sections, key, vocal_octave } => {
            use muser_engine::abc_export::{AbcOptions, Dialect};
            let mut opts = AbcOptions::new(if yue2 { Dialect::Yue2 } else { Dialect::Standard });
            opts.chords = (opts.chords || chords) && !no_chords;
            (opts.tracks, opts.vocal, opts.ins, opts.key, opts.vocal_octave) = (tracks, vocal, ins, key, vocal_octave);
            if let Some(s) = sections {
                opts.sections = s
                    .split(',')
                    .map(|part| {
                        let (name, bars) = part
                            .trim()
                            .rsplit_once(':')
                            .ok_or_else(|| anyhow::anyhow!("--sections takes name:bars, comma-separated, e.g. verse:8,chorus:8"))?;
                        Ok((name.trim().to_string(), bars.trim().parse::<u32>().with_context(|| format!("the bar count in '{part}' is not an integer"))?))
                    })
                    .collect::<Result<_>>()?;
            }
            cmd_abc(&project, output.as_deref(), &opts)
        }
        Command::Midi { project, output, seed } => cmd_midi(&project, output, seed),
        Command::Audio { file, tempo, json } => cmd_audio(&file, tempo, json),
        Command::MixReport { project, sample_rate, tail, json } => cmd_mix_report(&project, sample_rate, tail, json),
        Command::Live { command } => cmd_live(command),
        Command::View { project, port, open, sample_rate, tail, device } => {
            let settings = RenderSettings { sample_rate, tail_seconds: tail, ..RenderSettings::default() };
            // 网页服务在后台线程，主线程留给插件（见 run_with_main_loop）。
            muser_engine::plugin::run_with_main_loop(move || match view::serve(&project, settings, port, open, device) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Error: {e:?}");
                    1
                }
            })
        }
        Command::Plugin { command } => cmd_plugin(command),
        Command::Sounds { command } => cmd_sounds(command),
        Command::Yinse { command } => cmd_yinse(command),
        Command::Poly { command } => poly::run(command),
        Command::Voice { command } => voice::run(command),
        Command::Singer { command } => singer::run(command),
        Command::Lyrics { command } => lyrics::run(command),
        Command::Studio { project, port, open } => studio::serve(project.as_deref(), port, open),
        Command::Loop { command } => play::run_loop(command),
        Command::Play { project, seed, from } => {
            let mut p = load_project(&project)?;
            if let Some(s) = seed {
                p.seed = s;
            }
            play::play(p, from)
        }
        Command::Audition { instrument, effect, source, params, param, values, pitch, velocity, hold, tail, out, record, json } => {
            cmd_audition(instrument, effect, source, params, param, values, pitch, velocity, hold, tail, out, record, json)
        }
    }
}

fn cmd_analyze(project_path: &str, audio: bool, json: bool) -> Result<()> {
    let project = load_project(project_path)?;
    let r = muser_engine::analyze::analyze(&project, audio, RenderSettings::default())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&r)?);
        return Ok(());
    }
    println!("{} bpm, {} bars, key {}", r.tempo, r.bars, r.key);
    // 能量曲线：每段一格。
    const BLOCKS: [char; 11] = [' ', '▁', '▂', '▃', '▃', '▄', '▅', '▆', '▆', '▇', '█'];
    let curve: String = r.sections.iter().map(|s| BLOCKS[usize::from(s.energy.min(10))]).collect();
    let labels: Vec<String> =
        r.sections.iter().map(|s| format!("{}{} {}", s.name, if s.occurrence > 1 { format!("#{}", s.occurrence) } else { String::new() }, s.energy)).collect();
    println!("energy |{curve}|  {}", labels.join(" · "));
    for s in &r.sections {
        let label = if s.occurrence > 1 { format!("{} #{}", s.name, s.occurrence) } else { s.name.clone() };
        println!();
        print!(
            "[{label}] bars {}-{}  energy {}  density {} notes/bar  repetition {:.0}%  chords {}/bar",
            s.bar,
            s.bar + s.bars - 1,
            s.energy,
            s.density,
            s.repeated * 100.0,
            s.chord_changes_per_bar
        );
        match &s.audio {
            Some(a) => {
                println!("  {:.1} LUFS  centroid {} Hz  low/mid/high {}/{}/{}%", a.lufs, a.centroid_hz, a.low_pct, a.mid_pct, a.high_pct);
                if a.rms_db < a.lufs - 6.0 {
                    println!(
                        "  average level {:.1} dB: most of this section is very quiet (LUFS only counts the loud parts, which a few hits pulled up)",
                        a.rms_db
                    );
                }
            }
            None => println!(),
        }
        let mut chords = s.chords.clone();
        chords.dedup();
        if !chords.is_empty() {
            println!("  chords: {}", chords.join(" "));
        }
        for t in &s.tracks {
            println!("  {:<14} {:>5} notes/bar  sounding {:>3.0}%  {}", t.name, t.onsets_per_bar, t.sounding * 100.0, t.range.as_deref().unwrap_or(""));
        }
        for c in &s.clashes {
            println!("  ! bar {} beat {}: {}", c.bar, c.beat, c.what);
        }
    }
    if !r.tells.is_empty() {
        println!();
        let hits = r.tells.iter().filter(|t| t.hit).count();
        println!("AI-sounding check ({hits} / {} hit):", r.tells.len());
        for t in &r.tells {
            println!("  {} #{:<2} {}{}", if t.hit { "x" } else { "ok" }, t.id, t.name, if t.hit { String::new() } else { format!(": {}", t.detail) });
        }
    }
    println!();
    println!("suggestions:");
    for f in &r.findings {
        println!("  - {f}");
    }
    Ok(())
}

fn cmd_abc(project_path: &str, output: Option<&str>, opts: &muser_engine::abc_export::AbcOptions) -> Result<()> {
    let project = load_project(project_path)?;
    let out = muser_engine::abc_export::export(&project, opts)?;
    match output {
        Some(path) => {
            fs::write(path, &out.text).with_context(|| format!("failed to write ABC: {path}"))?;
            println!("exported '{}' -> {path}", project.name);
            for n in &out.notes {
                println!("  {n}");
            }
        }
        None => {
            print!("{}", out.text);
            for n in &out.notes {
                eprintln!("{n}");
            }
        }
    }
    Ok(())
}

fn cmd_midi(project_path: &str, output: Option<String>, seed: Option<u64>) -> Result<()> {
    let mut project = load_project(project_path)?;
    if let Some(s) = seed {
        project.seed = s;
    }
    let out = output.unwrap_or_else(|| {
        let stem = project_path.strip_suffix(".json").unwrap_or(project_path);
        format!("{}.mid", stem.strip_suffix(".muser").unwrap_or(stem))
    });
    let m = muser_engine::midi::export(&project)?;
    fs::write(&out, &m.bytes).with_context(|| format!("failed to write MIDI: {out}"))?;
    let n = project.tracks.len() - m.skipped.len();
    println!("exported '{}' -> {out}: {n} MIDI track(s), {} bytes", project.name, m.bytes.len());
    if !m.skipped.is_empty() {
        println!("audio tracks not exported (audio cannot go into MIDI): {}", m.skipped.join(", "));
    }
    Ok(())
}

fn cmd_audio(file: &str, tempo: Option<f64>, json: bool) -> Result<()> {
    let path = std::path::PathBuf::from(&*muser_engine::plugin::expand_home(file));
    let (format, seconds, sample_rate, channels) = muser_engine::audio::info(&path).map_err(|e| anyhow::anyhow!(e))?;
    let beats = tempo.map(|t| seconds * t / 60.0);
    if json {
        let v = serde_json::json!({ "file": file, "format": format, "seconds": seconds, "sample_rate": sample_rate, "channels": channels, "beats": beats });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        print!("{file}: {format}, {seconds:.3} s, {sample_rate} Hz, {channels} channel(s)");
        match (beats, tempo) {
            (Some(b), Some(t)) => println!(", {b:.3} beats at {t} bpm"),
            _ => println!(),
        }
    }
    Ok(())
}

fn load_project(path: &str) -> Result<Project> {
    let text = fs::read_to_string(path).with_context(|| format!("failed to read the project file: {path}"))?;
    let project = Project::from_json(&text).with_context(|| format!("failed to parse the project JSON: {path}"))?;
    Ok(project.at_file(path))
}

fn cmd_render(project_path: &str, output: &str, sample_rate: u32, tail: f64, seed: Option<u64>, stems: Option<&str>) -> Result<()> {
    let mut project = load_project(project_path)?;
    if let Some(s) = seed {
        project.seed = s;
    }
    let settings = RenderSettings { sample_rate, tail_seconds: tail, ..RenderSettings::default() };
    // 在终端里原地显示进度（大工程、调试构建可能要渲染很久）；输出被管道/AI 捕获时不打印。
    let tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let (sr, t0) = (f64::from(sample_rate), std::time::Instant::now());
    let mut last = std::time::Instant::now();
    let mut progress = |done: usize, total: usize| {
        if tty && (last.elapsed().as_millis() >= 200 || done == total) {
            last = std::time::Instant::now();
            eprint!(
                "\rrendering {:3.0}% ({:.1}s / {:.1}s, elapsed {:.1}s)",
                done as f64 * 100.0 / total.max(1) as f64,
                done as f64 / sr,
                total as f64 / sr,
                t0.elapsed().as_secs_f64()
            );
        }
    };
    if let Some(dir) = stems {
        let mut stem_progress = |name: &str, done: usize, total: usize| {
            if tty && (last.elapsed().as_millis() >= 200 || done == total) {
                last = std::time::Instant::now();
                eprint!("\rstems {:3.0}% ({name}, elapsed {:.1}s){:20}", done as f64 * 100.0 / total.max(1) as f64, t0.elapsed().as_secs_f64(), "");
            }
        };
        let result = muser_engine::render::render_stems(&project, std::path::Path::new(dir), settings, &mut stem_progress);
        if tty {
            eprint!("\r{:80}\r", "");
        }
        let list = result.with_context(|| format!("stem export failed: {project_path}"))?;
        println!("exported stems of '{}' -> {dir}/ ({} file(s), without master effects, all the same length, aligned from 0):", project.name, list.len());
        for s in &list {
            println!("  {}  {}  peak {:.1} dBFS{}", s.path.display(), s.track, s.peak_db, if s.peak_db > 0.0 { "  WARNING clipping" } else { "" });
        }
        print_warnings(&project);
        return Ok(());
    }
    let result = render_to_wav_with_progress(&project, output, settings, &mut progress);
    if tty {
        // 用空格覆盖进度行（老式 Windows 控制台不认 ANSI 清行）。
        eprint!("\r{:80}\r", "");
    }
    let (seconds, peak_db) = result.with_context(|| format!("render failed: {project_path}"))?;
    println!("rendered '{}' -> {output}: {:.2}s, peak {:.1} dBFS", project.name, seconds, peak_db);
    if peak_db > 0.0 {
        println!("WARNING master clipping (peak {peak_db:+.1} dBFS): lower master_gain_db or the tracks' gain_db, or put a limiter last on the master (ceiling_db -1). Details: muser mix-report {project_path}");
    }
    print_warnings(&project);
    Ok(())
}

fn cmd_validate(project_path: &str) -> Result<()> {
    let project = load_project(project_path)?;
    muser_engine::validate(&project).with_context(|| "project validation failed")?;
    println!("OK: '{}' is valid - tempo {}, {} track(s), length {:.2} beats", project.name, project.tempo, project.tracks.len(), project.duration_beats().0);
    print_warnings(&project);
    Ok(())
}

/// 不妨碍渲染、但多半不是本意的地方（不改退出码）。
fn print_warnings(project: &Project) {
    for w in muser_engine::warnings(project) {
        println!("WARNING {w}");
    }
}

fn note_label(n: muser_engine::NoteConvention) -> &'static str {
    match n {
        muser_engine::NoteConvention::GmDrums => "GM drum keys",
        muser_engine::NoteConvention::Pitched => "scale pitches",
    }
}

fn cmd_instruments(name: Option<&str>, family: Option<&str>, json: bool) -> Result<()> {
    if let Some(name) = name {
        let info = muser_engine::describe_instrument(name).with_context(|| format!("unknown instrument '{name}'; see `muser instruments` for all"))?;
        if json {
            println!("{}", serde_json::to_string_pretty(&info)?);
        } else {
            println!("{}", info.name);
            println!("  family:      {}", info.family);
            println!("  pitches:     {}", note_label(info.notes));
            println!("  range:       {} - {}", info.range.0, info.range.1);
            println!("  polyphony:   {}", info.polyphony);
            println!("  description: {}", info.description);
            if !info.params.is_empty() {
                println!("  adjustable parameters (instrument_params):");
                for p in &info.params {
                    let spec = serde_json::to_value(p.spec)?;
                    let range = match spec["type"].as_str() {
                        Some("number") => {
                            let unit = spec["unit"].as_str().unwrap_or("");
                            let mut r = format!("{} – {}{}", spec["min"], spec["max"], if unit.is_empty() { String::new() } else { format!(" {unit}") });
                            if spec["integer"] == true {
                                r.push_str(" (integer)");
                            }
                            if let Some(n) = spec["names"].as_array() {
                                r.push_str(&format!(", or {}", n.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("/")));
                            }
                            r
                        }
                        Some("choice") => {
                            spec["choices"].as_array().map(|c| c.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" / ")).unwrap_or_default()
                        }
                        Some("bool") => "true / false".into(),
                        Some("drawbars") => "a 9-digit string, each digit 0-8".into(),
                        _ => String::new(),
                    };
                    let current = if p.current.is_null() { String::new() } else { format!("  current {}", p.current) };
                    let auto = match p.automation {
                        muser_engine::Automatable::Live => "  [automatable]",
                        muser_engine::Automatable::NextNote => "  [automatable; takes effect on the next note]",
                        muser_engine::Automatable::No => "",
                    };
                    println!("    {:<16} {range}{current}{auto}", p.spec.name);
                    println!("    {:<16} {}", "", p.spec.description);
                }
            }
            if !info.params_note.is_empty() {
                println!("  description: {}", info.params_note);
            }
        }
        return Ok(());
    }
    let list: Vec<_> = muser_engine::instrument_catalog()
        .into_iter()
        .filter(|i| match family {
            Some(f) => i.family == f || i.family.starts_with(&format!("{f}/")),
            None => true,
        })
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    let mut current = String::new();
    for info in &list {
        let group = info.family.split('/').next().unwrap_or("").to_string();
        if group != current {
            println!("\n[{group}]");
            current = group;
        }
        println!("  {:<28} {}", info.name, info.description);
    }
    println!(
        "\n{} in total, level-calibrated: at gain_db 0 they are roughly equally loud (reference phrase about -20 LUFS). You can also load an SFZ sound library with sfz:/path/to.sfz, or a third-party VSTi with plugin:/path/to.vst3 (not calibrated; `muser sounds describe` tells how much louder/quieter than the built-in instruments it is).\n`muser instruments <name>` shows details and adjustable parameters.",
        list.len()
    );
    Ok(())
}

/// `muser rap`：一段说唱的词展开成什么——每个字的读音、声调、落在哪儿，多音字标出来。
fn cmd_rap(text: &str, unit: f64, json: bool) -> Result<(), String> {
    use muser_core::rap::Rap;
    let text = std::fs::read_to_string(text).unwrap_or_else(|_| text.to_string());
    let rap = Rap::Full { text, unit: Some(unit), pitch: None, range: None, fall: None, velocity: None, tones: None, style: None };
    let syl = rap.syllables()?;
    let beats = rap.beats()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "beats": beats, "syllables": syl })).map_err(|e| e.to_string())?);
        return Ok(());
    }
    println!(
        "{} syllables in {beats} beats ({} bars of 4/4), {} phrase(s)",
        syl.len(),
        (beats / 4.0 * 100.0).round() / 100.0,
        syl.last().map_or(0, |s| s.line + 1)
    );
    let mut line = usize::MAX;
    let mut check = Vec::new();
    for s in &syl {
        if s.line != line {
            line = s.line;
            print!("\n  ");
        }
        // 字 读音+声调 @第几拍（拖长的写出几拍）
        let tone = if s.tone == 0 { String::new() } else { s.tone.to_string() };
        let held = if s.length > unit + 1e-9 { format!("~{}", (s.length * 1000.0).round() / 1000.0) } else { String::new() };
        print!("{}{}[{}{tone}@{}{held}] ", s.text, if s.accent { "^" } else { "" }, s.lyric, (s.start * 1000.0).round() / 1000.0);
        // "一""不"的几个调是变调，已经照后面的字换好了，不用人核对
        if s.others.len() > 1 && !matches!(s.text.as_str(), "一" | "不") {
            check.push(format!(
                "{} is read {}{} here (also: {})",
                s.text,
                s.lyric,
                s.tone,
                s.others.iter().filter(|o| **o != format!("{}{}", s.lyric, s.tone)).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    println!();
    if !check.is_empty() {
        check.dedup();
        println!("\ncharacters with more than one reading - if the other is meant write it after the character, e.g. 重(chong2):");
        for c in check {
            println!("  {c}");
        }
    }
    Ok(())
}

/// `muser luogu`：锣鼓经的字、叫得出名字的锣鼓点；给了文字就展开它、报它占几拍。
fn cmd_luogu(text: Option<&str>, unit: f64) -> Result<(), String> {
    use muser_core::luogu::{Luogu, PATTERNS, SYLLABLES};
    let piece = |k: u8| muser_core::grid::DRUM_PIECES.iter().rev().find(|(_, key)| *key == k).map_or_else(|| k.to_string(), |(n, _)| n.to_string());
    let Some(text) = text else {
        println!("Syllables (a clip's \"luogu\"; on the kit yinse:kit/cloudbeer/jingju-luogu):");
        for (names, hits, what) in SYLLABLES {
            let names: Vec<String> = names.chars().map(String::from).collect();
            println!("  {:<8} {what}: {}", names.join(" "), hits.iter().map(|h| piece(h.0)).collect::<Vec<_>>().join(" + "));
        }
        println!("  {:<8} a bangu roll up to the next stroke", "嘟");
        println!("  {:<8} nothing (the gong rings on)", "- 0 乙 个");
        println!("\nEach word (between spaces) takes one unit (1 beat unless \"unit\" says otherwise); the syllables of a word share it. | is only for the eye. ( … )*4 repeats.");
        println!("  {:<8} after it the cymbal syllables (才 切 七) are the small cymbals; 铙钹: switches back", "小钹:");
        println!("  {:<8} in a word: this beat is held (a fermata)", "^");
        println!(
            "\nNamed patterns (write @name or @name*N, N = how often the repeated parts are played, 2 if not given; 大锣 in front of a name may be left out):"
        );
        for p in PATTERNS {
            println!("  {} ({}): {}\n      {}", p.0, p.1, p.2, p.3);
        }
        return Ok(());
    };
    let l = Luogu::Full { text: text.to_string(), unit: Some(unit), velocity: None, repeat: false };
    let beats = l.beats()?;
    let notes = l.expand(beats, 0.5)?;
    let mut at: Vec<f64> = notes.iter().map(|n| n.start.0).collect();
    at.sort_by(f64::total_cmp);
    at.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    println!("{beats} beats, {} strokes on {} notes", at.len(), notes.len());
    for t in at {
        let here: Vec<String> = notes.iter().filter(|n| (n.start.0 - t).abs() < 1e-9).map(|n| piece(n.pitch)).collect();
        println!("  {t:>7.3}  {}", here.join(" + "));
    }
    Ok(())
}

fn cmd_effects(name: Option<&str>, json: bool) -> Result<()> {
    if let Some(name) = name {
        let spec = muser_core::effect_spec(name).with_context(|| format!("unknown effect '{name}'; see `muser effects` for all"))?;
        if json {
            println!("{}", serde_json::to_string_pretty(spec)?);
            return Ok(());
        }
        println!("{} — {}", spec.name, spec.summary);
        println!("placement: {}", spec.placement);
        if !spec.params.is_empty() || !spec.choices.is_empty() {
            println!("parameters:");
        }
        for c in spec.choices {
            println!("  {:<14} default {:<10} choices {}", c.name, c.default, c.choices.join(" / "));
            println!("  {:<14} {}", "", c.description);
        }
        for p in spec.params {
            let unit = if p.unit.is_empty() { String::new() } else { format!(" {}", p.unit) };
            println!("  {:<14} default {:<10} range [{}, {}]{}", p.name, p.default, p.min, p.max, unit);
            println!("  {:<14} {}", "", p.description);
        }
        println!("example: {}", spec.example);
        return Ok(());
    }
    if json {
        println!("{}", serde_json::to_string_pretty(muser_core::EFFECT_SPECS)?);
        return Ok(());
    }
    println!("Available effects (for track.effects or master_effects):");
    for spec in muser_core::EFFECT_SPECS {
        println!("  {:<12} {}", spec.name, spec.summary);
    }
    println!("\n`muser effects <name>` shows parameters, ranges and examples.");
    Ok(())
}

fn cmd_profile(command: ProfileCommand) -> Result<()> {
    use muser_engine::{plugin, profile};
    let fail = |e: String| anyhow::anyhow!(e);
    let load_target = |target: &str| -> Result<profile::Loaded> {
        if target.ends_with(".json") && std::path::Path::new(target).is_file() {
            return Ok(profile::Loaded {
                origin: profile::Origin::File,
                path: Some(target.into()),
                profile: profile::load_file(std::path::Path::new(target)).map_err(fail)?,
            });
        }
        let (id, name, _) = plugin::plugin_identity(target).map_err(fail)?;
        profile::find(&id)
            .map(|l| (*l).clone())
            .ok_or_else(|| anyhow::anyhow!("{name} ({id}) has no profile yet; generate one with `muser plugin profile draft '{target}' --save`"))
    };
    match command {
        ProfileCommand::Path => {
            if let Ok(v) = std::env::var("MUSER_PROFILE_PATH") {
                println!("MUSER_PROFILE_PATH: {v}");
            }
            println!("user profile directory: {}", profile::user_dir().display());
            println!("muser also ships built-in profiles (lowest priority).");
        }
        ProfileCommand::List { json } => {
            let all = profile::all();
            if json {
                let list: Vec<_> = all
                    .iter()
                    .map(|l| {
                        serde_json::json!({
                            "name": l.profile.plugin.name, "ids": l.profile.plugin.ids, "origin": l.origin, "path": l.path,
                            "tested_version": l.profile.source.tested_version, "params": l.profile.params.len(), "presets": l.profile.presets.len()
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for l in &all {
                println!(
                    "{:<24} {:>3} params {:>2} presets  {:?}  {}",
                    l.profile.plugin.name,
                    l.profile.params.len(),
                    l.profile.presets.len(),
                    l.origin,
                    l.path.as_deref().unwrap_or("")
                );
            }
        }
        ProfileCommand::Show { target, markdown, json } => {
            let l = load_target(&target)?;
            if json {
                println!("{}", l.profile.to_json());
            } else if markdown {
                print!("{}", profile::render_markdown(&l));
            } else {
                let p = &l.profile;
                println!("{} - {} ({:?}, {})", p.plugin.name, p.plugin.vendor, l.origin, l.path.as_deref().unwrap_or(""));
                if !p.setup.is_empty() {
                    println!("  setup: {}", serde_json::Value::Object(p.setup.clone()));
                }
                for q in &p.params {
                    println!("  {:<14} {}", q.alias.as_deref().unwrap_or("-"), q.name);
                }
                if !p.presets.is_empty() {
                    println!("  presets: {}", p.presets.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", "));
                }
                println!("\n`--markdown` prints the skill document.");
            }
        }
        ProfileCommand::Draft { plugin: spec, audition, save, output } => {
            let p = plugin::draft_profile(&spec, audition).map_err(fail)?;
            if save {
                let path = profile::save_user(&p).map_err(fail)?;
                println!("saved draft -> {} ({} parameter(s))", path.display(), p.params.len());
            } else if let Some(out) = output {
                std::fs::write(&out, p.to_json()).with_context(|| format!("failed to write {out}"))?;
                println!("wrote draft -> {out} ({} parameter(s))", p.params.len());
            } else {
                print!("{}", p.to_json());
            }
        }
        ProfileCommand::Check { file, plugin: spec } => {
            let p = profile::load_file(std::path::Path::new(&file)).map_err(fail)?;
            println!("structure OK: {}, {} params, {} presets", p.plugin.name, p.params.len(), p.presets.len());
            if let Some(spec) = spec {
                let (id, _, version) = plugin::plugin_identity(&spec).map_err(fail)?;
                if !p.matches(&id) {
                    anyhow::bail!("the profile's plugin.ids does not include this plugin's id '{id}'");
                }
                let mut problems = Vec::new();
                let have: std::collections::HashSet<String> =
                    plugin::params(&spec, None, true, &Default::default()).map_err(fail)?.into_iter().map(|x| x.name).collect();
                for q in &p.params {
                    if !have.contains(&q.name) {
                        problems.push(format!("parameter '{}' does not exist in the plugin", q.name));
                    }
                }
                let base = |m: serde_json::Map<String, serde_json::Value>| plugin::check_params_in(&spec, &p, &m);
                if let Err(e) = base(p.setup.clone()) {
                    problems.push(format!("setup: {e}"));
                }
                for pr in &p.presets {
                    if let Err(e) = base(pr.params.clone()) {
                        problems.push(format!("preset '{}': {e}", pr.name));
                    }
                }
                if !p.source.tested_version.is_empty() && p.source.tested_version != version {
                    println!("note: the profile was verified on {}, installed is {version}", p.source.tested_version);
                }
                if problems.is_empty() {
                    println!("plugin check OK: parameter names, setup and {} preset(s) all apply", p.presets.len());
                } else {
                    for e in &problems {
                        println!("  ✗ {e}");
                    }
                    anyhow::bail!("{} problem(s)", problems.len());
                }
            }
        }
    }
    Ok(())
}

fn audio_files(inputs: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for p in inputs {
        if p.is_dir() {
            let mut list: Vec<std::path::PathBuf> =
                std::fs::read_dir(p).into_iter().flatten().filter_map(|e| e.ok().map(|e| e.path())).filter(|f| f.is_file()).collect();
            list.sort();
            files.extend(list.into_iter().filter(|f| {
                f.extension().and_then(|e| e.to_str()).is_some_and(|e| ["wav", "flac", "aif", "aiff", "ogg", "mp3"].contains(&e.to_ascii_lowercase().as_str()))
            }));
        } else {
            files.push(p.clone());
        }
    }
    files
}

/// 长音的录音 → 音高和力度（从文件名：`A2_p`、`C4_v100`、`57_mf`）。一个音高只有一个录音又没写力度的算 0.8。
fn held_inputs(files: &[std::path::PathBuf]) -> Result<Vec<muser_engine::held_extract::HeldInput>> {
    let mut out = Vec::new();
    for file in files {
        let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let info = muser_engine::modal::parse_name(&stem);
        let pitch = info.pitch.ok_or_else(|| anyhow::anyhow!("'{}': no pitch in the file name (A2, Eb3, C#5 or a MIDI number)", file.display()))?;
        out.push((pitch, info.velocity, file.clone()));
    }
    out.iter()
        .map(|(pitch, velocity, file)| {
            let same = out.iter().filter(|o| (o.0 - pitch).abs() < 0.01).count();
            let at = match velocity {
                Some(v) => *v,
                None if same == 1 => 0.8,
                None => anyhow::bail!("'{}': several recordings of pitch {pitch}: write the dynamic in each name (pp ... ff, or v40 / v100)", file.display()),
            };
            Ok(muser_engine::held_extract::HeldInput { pitch: *pitch, at, file: file.clone() })
        })
        .collect()
}

/// 提取完再对着录音核一遍：把每个录音在提取出的乐器上弹一下，响度差得多的把这个音的振幅调过去，
/// 余音比录音长得多的（很短的声音——闷音、断奏——只有几帧，衰减量不准）把它的衰减缩短。两轮。
fn trim_to_recordings(table: &mut muser_engine::modal::ModalTable, files: &[std::path::PathBuf], output: &std::path::Path) -> Result<()> {
    use muser_engine::modal;
    let mut fixed = std::collections::BTreeSet::new();
    for round in 0..3 {
        // 每轮写到另一个文件名上（读进来的音色表是按路径记住的）。
        let temp = output.with_file_name(format!(".trim{round}-{}", output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        std::fs::write(&temp, serde_json::to_string(&table)?)?;
        let list = modal::compare(&temp.to_string_lossy(), files, false);
        let _ = std::fs::remove_file(&temp);
        let Ok(list) = list else { break };
        let mut changed = false;
        for c in &list {
            let Some(note) = table.notes.iter_mut().find(|n| n.source == c.source) else { continue };
            // 录音掉了 10 dB 以上的头一个时刻上，提取的还高出 8 dB 以上：衰减按两边的 dB 数之比缩短。
            if let Some(k) = (0..4).find(|&k| c.decay_ref[k] < -10.0 && c.decay_ref[k].is_finite()) {
                if c.decay_ours[k] - c.decay_ref[k] > 8.0 {
                    let f = (c.decay_ours[k].min(-1.0) / c.decay_ref[k]).clamp(0.05, 1.0);
                    note.partials.iter_mut().for_each(|p| {
                        p.t60 *= f;
                        p.fast_t60 *= f;
                    });
                    note.bands.iter_mut().for_each(|b| {
                        b.t60 *= f;
                        b.tail_t60 *= f;
                    });
                    changed = true;
                    fixed.insert(c.source.clone());
                }
            }
            if c.level_db.abs() > 1.5 && c.level_db.is_finite() {
                let g = 10f64.powf(-c.level_db.clamp(-24.0, 24.0) / 20.0);
                note.partials.iter_mut().for_each(|p| {
                    p.amp *= g;
                    p.fast_amp *= g;
                });
                note.bands.iter_mut().for_each(|b| {
                    b.amp *= g;
                    b.tail *= g;
                });
                note.noise.amp *= g;
                changed = true;
                fixed.insert(c.source.clone());
            }
        }
        if !changed {
            break;
        }
    }
    if !fixed.is_empty() {
        eprintln!("  checked against the recordings: adjusted the level or decay of {} notes", fixed.len());
    }
    Ok(())
}

/// `muser yinse extract --held`：从长音的录音（或让 muser 演奏一个音色库）量出一件拖长音的乐器。
#[allow(clippy::too_many_arguments)]
fn extract_held(
    inputs: &[std::path::PathBuf],
    output: &std::path::Path,
    name: &str,
    from: Option<&str>,
    params: Option<&str>,
    pitches: &str,
    velocities: &str,
    layers: Option<&str>,
    hold: f64,
    notes_dir: Option<std::path::PathBuf>,
    poly: bool,
    glide: Option<f64>,
    vibrato: Option<&str>,
    ensemble: Option<usize>,
    strokes: Option<std::path::PathBuf>,
    tremolo: bool,
) -> Result<()> {
    use muser_engine::held_extract;
    let vibrato = match vibrato {
        Some(text) => {
            let v: Vec<f64> = text.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().map_err(|e| anyhow::anyhow!("--vibrato: {e}"))?;
            anyhow::ensure!(
                v.len() == 3 && v[0] >= 0.0 && v[1] > 0.0 && v[2] >= 0.0,
                "--vibrato: write depth,rate,delay (cents, Hz, seconds), e.g. 12,5.5,0.2"
            );
            Some((v[0], v[1], v[2]))
        }
        None => None,
    };
    let mut temp = None;
    let list = match from {
        Some(spec) => {
            let pitches = parse_pitches(pitches)?;
            let params: muser_core::InstrumentParams = match params {
                Some(p) => serde_json::from_str(p).map_err(|e| anyhow::anyhow!("--params: {e}"))?,
                None => Default::default(),
            };
            let layers: Vec<(f64, muser_core::InstrumentParams)> = match layers {
                Some(text) => {
                    let v: Vec<serde_json::Value> = serde_json::from_str(text).map_err(|e| anyhow::anyhow!("--layers: {e}"))?;
                    v.iter()
                        .map(|l| {
                            let at = l["at"]
                                .as_f64()
                                .filter(|a| *a > 0.0 && *a <= 1.0)
                                .ok_or_else(|| anyhow::anyhow!("--layers: every layer needs \"at\" in 0-1"))?;
                            Ok((at, l["params"].as_object().cloned().unwrap_or_default()))
                        })
                        .collect::<Result<_>>()?
                }
                None => velocities
                    .split(',')
                    .map(|v| v.trim().parse::<f64>().map(|v| (v.clamp(0.01, 1.0), Default::default())))
                    .collect::<Result<_, _>>()
                    .map_err(|e| anyhow::anyhow!("--velocities: {e}"))?,
            };
            let dir = notes_dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("muser-yinse-{}", std::process::id())));
            if notes_dir.is_none() {
                temp = Some(dir.clone());
            }
            eprintln!("playing {} pitches x {} dynamics on {spec} ...", pitches.len(), layers.len());
            held_extract::render_notes(spec, &params, &pitches, &layers, hold.max(2.0), &dir).map_err(|e| anyhow::anyhow!(e))?
        }
        None => held_inputs(&audio_files(inputs))?,
    };
    eprintln!("{:<26} {:>5} {:>7} {:>9} {:>8} {:>8} {:>6} {:>7}", "recording", "pitch", "dynamic", "Hz", "partials", "noise", "cents", "seconds");
    let result = held_extract::extract(
        name,
        &list,
        held_extract::Options { poly, glide_s: glide, vibrato, ensemble, strokes: strokes.map(|dir| audio_files(&[dir])).unwrap_or_default(), tremolo },
        |r| {
            eprintln!(
                "{:<26} {:>5.0} {:>7.2} {:>9.2} {:>8} {:>6.1}dB {:>6.1} {:>7.2}",
                r.source, r.pitch, r.at, r.hz, r.partials, r.noise_db, r.cents, r.seconds
            );
        },
    );
    if let Some(dir) = &temp {
        let _ = std::fs::remove_dir_all(dir);
    }
    let mut table = result.map_err(|e| anyhow::anyhow!(e))?;
    std::fs::write(output, serde_json::to_string(&table)?)?;
    // 音量校准：参考乐句补到 -20 LUFS。
    if let Some(lufs) = held_extract::reference_lufs(&std::fs::canonicalize(output)?) {
        table.level_db = (((muser_engine::levels::TARGET_LUFS - lufs) * 10.0).round() / 10.0).clamp(-30.0, 30.0);
        std::fs::write(output, serde_json::to_string(&table)?)?;
    }
    let (lo, hi) = table.range();
    let size = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    println!(
        "extracted '{}': {} pitches ({lo:.0}-{hi:.0}), {} dynamic layers, attack {:.0} ms ({:+.1} dB), release {:.0} ms, level {:+.1} dB -> {} ({} KB)\nPlay it with \"instrument\": \"yinse:{}\"; check it with `muser yinse compare {} <recordings>`.",
        table.name,
        table.notes.len(),
        table.notes.iter().map(|n| n.layers.len()).max().unwrap_or(0),
        table.attack_s * 1000.0,
        table.attack_db,
        table.release_s * 1000.0,
        table.level_db,
        output.display(),
        size.div_ceil(1024),
        output.display(),
        output.display()
    );
    Ok(())
}

/// 录音的文件夹里的 `kit.json`（每件占哪个键、中文名、掐断谁）；没有就是空的。
fn kit_meta(inputs: &[std::path::PathBuf]) -> serde_json::Value {
    inputs
        .iter()
        .filter(|p| p.is_dir())
        .find_map(|d| std::fs::read_to_string(d.join("kit.json")).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// `muser yinse extract --kit`：从单击的录音（或让 muser 演奏一个鼓组）量出一套打击乐。
#[allow(clippy::too_many_arguments)]
fn extract_kit(
    inputs: &[std::path::PathBuf],
    output: &std::path::Path,
    name: &str,
    from: Option<&str>,
    params: Option<&str>,
    keys: &str,
    velocities: &str,
    hold: f64,
    notes_dir: Option<std::path::PathBuf>,
    fallback: Option<&str>,
) -> Result<()> {
    use muser_engine::kit_extract;
    let mut temp = None;
    let meta = kit_meta(inputs);
    let pieces = match from {
        Some(spec) => {
            let keys = parse_pitches(keys)?;
            let velocities: Vec<f64> = velocities
                .split(',')
                .map(|v| v.trim().parse::<f64>().map(|v| v.clamp(0.01, 1.0)))
                .collect::<Result<_, _>>()
                .map_err(|e| anyhow::anyhow!("--velocities: {e}"))?;
            let params: muser_core::InstrumentParams = match params {
                Some(p) => serde_json::from_str(p).map_err(|e| anyhow::anyhow!("--params: {e}"))?,
                None => Default::default(),
            };
            let dir = notes_dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("muser-yinse-{}", std::process::id())));
            if notes_dir.is_none() {
                temp = Some(dir.clone());
            }
            eprintln!("playing {} keys x {} velocities on {spec} ...", keys.len(), velocities.len());
            let hits = kit_extract::render_hits(spec, &params, &keys, &velocities, hold, &dir).map_err(|e| anyhow::anyhow!(e))?;
            kit_extract::group(&hits.into_iter().map(|h| h.2).collect::<Vec<_>>(), &meta)
        }
        None => kit_extract::group(&audio_files(inputs), &meta),
    }
    .map_err(|e| anyhow::anyhow!(e))?;
    if let Some(f) = fallback.filter(|f| !f.starts_with("drums.") || muser_engine::instrument::describe(f).is_none()) {
        anyhow::bail!("--fallback {f}: not a built-in drum kit (drums.acoustic, drums.808 ...)");
    }
    eprintln!("{:<18} {:>3} {:>4} {:>10} {:>5} {:>6} {:>5} {:>7}  glide", "piece", "key", "hits", "velocities", "modes", "layers", "parts", "seconds");
    let result = kit_extract::extract(name, &pieces, fallback, |r| {
        eprintln!(
            "{:<18} {:>3} {:>4} {:>10} {:>5} {:>6} {:>5} {:>7.2}  {}",
            r.name,
            r.key,
            r.hits,
            r.velocities,
            r.modes,
            r.layers,
            r.parts,
            r.seconds,
            r.glide.map_or("-".to_string(), |g| format!("{g:+.1} st"))
        );
    });
    if let Some(dir) = &temp {
        let _ = std::fs::remove_dir_all(dir);
    }
    let mut file = result.map_err(|e| anyhow::anyhow!(e))?;
    file.name = meta["name"].as_str().map_or_else(|| name.to_string(), str::to_string);
    std::fs::write(output, serde_json::to_string(&file)?)?;
    // 音量校准：参考乐句（底鼓 / 军鼓 / 闭镲）补到 -20 LUFS。
    let path = std::fs::canonicalize(output)?;
    match kit_extract::reference_lufs(&path) {
        Some(lufs) => {
            file.level_db = (((muser_engine::levels::TARGET_LUFS - lufs) * 10.0).round() / 10.0).clamp(-30.0, 30.0);
            std::fs::write(output, serde_json::to_string(&file)?)?;
        }
        None => eprintln!("note: no kick (36) / snare (38) / closed hat (42) in this kit, its level is not calibrated (level_db 0)"),
    }
    let size = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    println!(
        "extracted kit '{}': {} pieces, level {:+.1} dB -> {} ({} KB)\nInstall it with `muser yinse install {}` and play it as \"instrument\": \"yinse:kit/{}\"; check it with `muser yinse compare {} <recordings>`.",
        file.name,
        file.pieces.len(),
        file.level_db,
        output.display(),
        size.div_ceil(1024),
        output.display(),
        output.file_name().map(|n| n.to_string_lossy().trim_end_matches(".json").trim_end_matches(".yinse").to_string()).unwrap_or_default(),
        output.display()
    );
    Ok(())
}

const DEFAULT_YINSE_REPO: &str = "claw-works/muser-yinse";

/// 音色库里的一个文件：本机文件夹直接读；网址或 GitHub 仓库（owner/name[@分支]）用系统自带的 curl 下载。
fn library_file(repo: &str, rel: &str) -> Result<Vec<u8>> {
    let local = std::path::Path::new(repo);
    if local.is_dir() {
        return std::fs::read(local.join(rel)).map_err(|e| anyhow::anyhow!("{}: {e}", local.join(rel).display()));
    }
    let url = if repo.starts_with("http://") || repo.starts_with("https://") {
        format!("{}/{rel}", repo.trim_end_matches('/'))
    } else {
        let (name, branch) = repo.split_once('@').unwrap_or((repo, "main"));
        format!("https://raw.githubusercontent.com/{name}/{branch}/{rel}")
    };
    fetch_url(&url)
}

fn fetch_url(url: &str) -> Result<Vec<u8>> {
    let out = std::process::Command::new("curl").args(["-fsSL", "--max-time", "60", url]).output().context("curl is needed to download instruments")?;
    if !out.status.success() {
        anyhow::bail!("could not download {url}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

fn library_index(repo: &str) -> Result<Vec<serde_json::Value>> {
    let text = library_file(repo, "index.json")?;
    let v: serde_json::Value = serde_json::from_slice(&text).context("index.json of the library is not valid JSON")?;
    Ok(v["instruments"].as_array().cloned().unwrap_or_default())
}

fn library_effects(repo: &str) -> Result<Vec<serde_json::Value>> {
    let text = library_file(repo, "index.json")?;
    let v: serde_json::Value = serde_json::from_slice(&text).context("index.json of the library is not valid JSON")?;
    Ok(v["effects"].as_array().cloned().unwrap_or_default())
}

/// 效果器的数据写成 `<类>/<作者>/<名>`（类是 amp / cabinet / pedal）：是的话返回 `<类>/<作者>/<名>` 和名字。
fn effect_name(name: &str) -> Option<(String, String)> {
    let name = name.trim().trim_start_matches("yinse:");
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    match name.split('/').collect::<Vec<_>>().as_slice() {
        [kind, owner, n] if muser_engine::fx_library::KINDS.contains(kind) && ok(owner) && ok(n) => Some((format!("{kind}/{owner}/{n}"), (*n).to_string())),
        _ => None,
    }
}

/// 效果器数据是不是这一类的、数对不对；返回一句说明。
fn check_effect(kind: &str, data: &[u8]) -> Result<String> {
    use muser_engine::{amp, pedals};
    let v: serde_json::Value = serde_json::from_slice(data).context("not valid JSON")?;
    let format = v["format"].as_str().unwrap_or_default().to_string();
    let bad = |want: &str| anyhow::anyhow!("this is not a {kind} of the yinse library (format {format}, expected {want})");
    match kind {
        "amp" if format == amp::FORMAT => {
            let m: amp::AmpModel = serde_json::from_value(v)?;
            m.check().map_err(|e| anyhow::anyhow!(e))?;
            Ok(format!("{}, amp, {} stage(s)", m.name, m.stages.len()))
        }
        "amp" => Err(bad(amp::FORMAT)),
        "cabinet" if format == amp::CABINET_FORMAT => {
            let c: amp::CabinetModel = serde_json::from_value(v)?;
            c.check().map_err(|e| anyhow::anyhow!(e))?;
            Ok(format!("{}, cabinet", c.name))
        }
        "cabinet" => Err(bad(amp::CABINET_FORMAT)),
        _ if format == pedals::WAH_FORMAT => {
            let w: pedals::WahModel = serde_json::from_value(v)?;
            w.check().map_err(|e| anyhow::anyhow!(e))?;
            Ok(format!("{}, wah pedal, {:.0} Hz - {:.0} Hz", w.name, w.low_hz, w.high_hz))
        }
        _ => Err(bad(pedals::WAH_FORMAT)),
    }
}

/// 装一件效果器数据到本机的音色库（`effects/<类>/<作者>/<名>/`）。音箱指着的箱体本机没有的话一起装。
fn install_effect(rel: &str, name: &str, local: Option<Vec<u8>>, repo: &str, force: bool) -> Result<()> {
    let kind = rel.split('/').next().unwrap_or_default();
    let dir = muser_engine::modal::user_library().join("effects").join(rel);
    if dir.join(format!("{name}.yinse.json")).is_file() && !force {
        anyhow::bail!("yinse:{rel} is already installed in {} (--force to replace it)", dir.display());
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    match local {
        Some(data) => files.push((format!("{name}.yinse.json"), data)),
        None => {
            let spec = format!("yinse:{rel}");
            if !library_effects(repo)?.iter().any(|e| e["spec"].as_str() == Some(spec.as_str())) {
                anyhow::bail!("{spec} is not in {repo} (see `muser yinse search {kind}`)");
            }
            files.push((format!("{name}.yinse.json"), library_file(repo, &format!("effects/{rel}/{name}.yinse.json"))?));
            files.push(("meta.json".into(), library_file(repo, &format!("effects/{rel}/meta.json"))?));
        }
    }
    let summary = check_effect(kind, &files[0].1)?;
    std::fs::create_dir_all(&dir)?;
    for (file, data) in &files {
        std::fs::write(dir.join(file), data)?;
    }
    println!("installed yinse:{rel} ({summary}) -> {}", dir.display());
    if let Some(meta) = files.iter().find(|f| f.0 == "meta.json").and_then(|f| serde_json::from_slice::<serde_json::Value>(&f.1).ok()) {
        println!(
            "{}: {}",
            if meta["measured"].as_bool().unwrap_or(false) { "measured" } else { "not measured (the usual figures)" },
            meta["basis"].as_str().unwrap_or("?")
        );
    }
    // 音箱自己的箱体
    let cabinet = serde_json::from_slice::<serde_json::Value>(&files[0].1).ok().and_then(|v| v["cabinet"].as_str().map(str::to_string)).unwrap_or_default();
    if kind == "amp" && !cabinet.is_empty() && muser_engine::fx_library::resolve(&cabinet).is_none() {
        match effect_name(&cabinet) {
            Some((crel, cname)) => install_effect(&crel, &cname, None, repo, false)?,
            None => println!("its cabinet '{cabinet}' is not on this machine: the plain built-in cabinet is used until it is"),
        }
    }
    let field = match kind {
        "amp" => "\"type\": \"amp\", \"model\"",
        "cabinet" => "\"type\": \"cabinet\", \"ir\" (or \"cabinet\" on an amp)",
        _ => "\"type\": \"wah\", \"model\"",
    };
    println!("Use it with {field}: \"yinse:{rel}\".");
    Ok(())
}

/// `<类>/<名>` 或 `<类>/<作者>/<名>`：每一段只能是字母、数字、`-`、`_`（装进本机音色库的目录名）。
/// 返回 (名字前面的那一截：`strike`、`kit/virtuosity`, 名字)。
fn library_name(name: &str) -> Result<(String, String)> {
    let name = name.trim().trim_start_matches("yinse:");
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let parts: Vec<&str> = name.split('/').collect();
    match parts.as_slice() {
        [f, n] if ok(f) && ok(n) => Ok(((*f).to_string(), (*n).to_string())),
        [f, owner, n] if ok(f) && ok(owner) && ok(n) => Ok((format!("{f}/{owner}"), (*n).to_string())),
        _ => anyhow::bail!(
            "write the instrument as <family>/<name> or <family>/<owner>/<name>, e.g. strike/grand-piano, kit/virtuosity/drums (letters, digits, - and _)"
        ),
    }
}

/// "21-108/3" 或 "45,57,69"。
fn parse_pitches(text: &str) -> Result<Vec<u8>> {
    let bad = || anyhow::anyhow!("--pitches: write \"21-108/3\" (from-to every 3 semitones) or \"45,57,69\"");
    if let Some((range, step)) = text.split_once('/').map(|(a, b)| (a, Some(b))).or(Some((text, None))).filter(|(a, _)| a.contains('-')) {
        let (a, b) = range.split_once('-').ok_or_else(bad)?;
        let (a, b): (u8, u8) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
        let step: usize = step.map_or(Ok(1), |s| s.trim().parse()).map_err(|_| bad())?;
        return Ok((a..=b.min(127)).step_by(step.max(1)).collect());
    }
    text.split(',').map(|p| p.trim().parse::<u8>().map_err(|_| bad())).collect()
}

fn cmd_yinse(command: YinseCommand) -> Result<()> {
    use muser_engine::modal;
    match command {
        YinseCommand::Wavetable { command } => return wavetable::run(command),
        YinseCommand::Edit { project, port, open } => return synth_edit::run(project, port, open),
        YinseCommand::Slice { audio, name, slices, beats, bpm, sensitivity, project, library, description, source, force, json } => {
            return slice_cmd::run(&audio, name, slices, beats, bpm, sensitivity, project, library, description, source, force, json)
        }
        YinseCommand::New { name, kind, from, corners, project, zh, description, force, no_check, sets } => {
            return synth_cmd::new(
                &name,
                kind.as_deref(),
                from.as_deref(),
                &corners,
                project.as_deref(),
                zh.as_deref(),
                description.as_deref(),
                force,
                &sets,
                no_check,
            );
        }
        YinseCommand::Explore { kind, count, tries, seed, from, want, like, output, project, json } => {
            return synth_explore::run(&kind, count, tries, seed, &from, &want, like.as_deref(), output, project.as_deref(), json)
        }
        YinseCommand::Show { instrument, project, json } => return synth_cmd::show(&instrument, project.as_deref(), json),
        YinseCommand::Set { instrument, sets, project, no_check, pitch, attempt } => {
            return synth_cmd::set(&instrument, &sets, project.as_deref(), no_check, pitch, attempt.as_deref())
        }
        YinseCommand::Check { instrument, params, pitch, tempo, beats, project, json } => {
            if let Some(p) = &project {
                let p = std::path::absolute(p).unwrap_or_else(|_| std::path::PathBuf::from(p));
                if let Some(d) = p.parent() {
                    muser_core::note_local_yinse(&d.join("yinse"));
                }
            }
            let params: muser_core::InstrumentParams = match params {
                Some(text) => serde_json::from_str(&text).context("--params: a JSON object")?,
                None => Default::default(),
            };
            let report = muser_engine::synth_check::check(&instrument, &params, pitch, tempo, beats.clamp(1.0, 64.0)).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&muser_engine::synth_check::to_json(&report))?);
            } else {
                print!("{}", muser_engine::synth_check::text(&report));
            }
            return Ok(());
        }
        YinseCommand::Extract {
            inputs,
            output,
            name,
            from,
            params,
            pitches,
            velocities,
            hold,
            split,
            notes_dir,
            kit,
            keys,
            fallback,
            held,
            layers,
            poly,
            glide,
            vibrato,
            release: stop,
            fixed_velocity,
            ensemble,
            strokes,
            tremolo,
        } => {
            let name = name.unwrap_or_else(|| {
                output.file_name().map(|n| n.to_string_lossy().trim_end_matches(".json").trim_end_matches(".yinse").to_string()).unwrap_or_default()
            });
            if held {
                return extract_held(
                    &inputs,
                    &output,
                    &name,
                    from.as_deref(),
                    params.as_deref(),
                    &pitches,
                    &velocities,
                    layers.as_deref(),
                    hold,
                    notes_dir,
                    poly,
                    glide,
                    vibrato.as_deref(),
                    ensemble,
                    strokes,
                    tremolo,
                );
            }
            if kit {
                return extract_kit(&inputs, &output, &name, from.as_deref(), params.as_deref(), &keys, &velocities, hold, notes_dir, fallback.as_deref());
            }
            let (mut files, mut release, mut temp) = (audio_files(&inputs), stop, None);
            if let Some(spec) = &from {
                let pitches = parse_pitches(&pitches)?;
                let velocities: Vec<f64> = velocities
                    .split(',')
                    .map(|v| v.trim().parse::<f64>().map(|v| v.clamp(0.01, 1.0)))
                    .collect::<Result<_, _>>()
                    .map_err(|e| anyhow::anyhow!("--velocities: {e}"))?;
                let params: muser_core::InstrumentParams = match &params {
                    Some(p) => serde_json::from_str(p).map_err(|e| anyhow::anyhow!("--params: {e}"))?,
                    None => Default::default(),
                };
                let dir = notes_dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("muser-yinse-{}", std::process::id())));
                if notes_dir.is_none() {
                    temp = Some(dir.clone());
                }
                eprintln!("playing {} pitches x {} velocities on {spec} ...", pitches.len(), velocities.len());
                let (rendered, damper) = modal::render_notes(spec, &params, &pitches, &velocities, hold, &dir).map_err(|e| anyhow::anyhow!(e))?;
                files = rendered;
                release = stop.or(damper);
            }
            if split {
                let dir = notes_dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("muser-yinse-{}", std::process::id())));
                if notes_dir.is_none() {
                    temp = Some(dir.clone());
                }
                let (mut used, mut skipped) = (0, 0);
                let found = modal::split_notes(&files, &dir, |s| {
                    let pitch = s.pitch.map_or("   -".to_string(), |p| format!("{p:>6.2}"));
                    match s.skipped {
                        None => used += 1,
                        Some(_) => skipped += 1,
                    }
                    eprintln!(
                        "  {} {:>8.2} s  {:>5.1} s  pitch {pitch}  {:>6.1} dB  {}",
                        s.source,
                        s.start,
                        s.seconds,
                        s.level_db,
                        s.skipped.map_or("used".to_string(), |why| format!("skipped: {why}"))
                    );
                });
                if let (Err(_), Some(dir)) = (&found, &temp) {
                    let _ = std::fs::remove_dir_all(dir);
                }
                files = found.map_err(|e| anyhow::anyhow!(e))?;
                eprintln!("found {} notes, using {used} ({skipped} skipped)", used + skipped);
            }
            let result = modal::extract(&files, &name, |n| {
                eprintln!(
                    "  {}: pitch {:.2}, {} partials, slowest {:.1} s",
                    n.source,
                    n.pitch,
                    n.partials.len(),
                    n.partials.iter().map(|p| p.t60).fold(0.0, f64::max)
                );
            });
            if let Some(dir) = temp {
                let _ = std::fs::remove_dir_all(dir);
            }
            let mut table = result.map_err(|e| anyhow::anyhow!(e))?;
            if let Some(r) = release {
                eprintln!("  dampers: released notes die in {r:.2} s");
                table.release = Some((r * 1000.0).round() / 1000.0);
            }
            if fixed_velocity {
                eprintln!("  no dynamics: every note plays as recorded, whatever its velocity");
                table.fixed_velocity = true;
            }
            trim_to_recordings(&mut table, &files, &output)?;
            std::fs::write(&output, serde_json::to_string(&table)?)?;
            // 音量校准：参考乐句补到 -20 LUFS（和内置乐器、长音乐器、鼓组一样）。
            if let Some(lufs) = modal::reference_lufs(&std::fs::canonicalize(&output)?) {
                table.level_db = (((muser_engine::levels::TARGET_LUFS - lufs) * 10.0).round() / 10.0).clamp(-30.0, 30.0);
                eprintln!("  level: the reference phrase is {lufs:.1} LUFS as recorded, calibrated by {:+.1} dB", table.level_db);
                std::fs::write(&output, serde_json::to_string(&table)?)?;
            }
            let (lo, hi) = table.range();
            let size = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
            println!(
                "extracted '{}' from {} recordings (pitch {:.0}-{:.0}, string resonance {:.3}) -> {} ({} KB)\nPlay it with \"instrument\": \"yinse:{}\"; check it with `muser yinse compare {} <recordings>`.",
                table.name,
                table.notes.len(),
                lo,
                hi,
                table.resonance,
                output.display(),
                size.div_ceil(1024),
                output.display(),
                output.display()
            );
        }
        YinseCommand::Search { query, repo, json } => {
            let terms: Vec<String> = query.iter().map(|q| q.to_lowercase()).collect();
            let list: Vec<serde_json::Value> = library_index(&repo)?
                .into_iter()
                .filter(|e| {
                    let hay = format!("{} {} {} {} {}", e["spec"], e["name"], e["zh"], e["description"], e["license"]).to_lowercase();
                    terms.iter().all(|t| hay.contains(t))
                })
                .collect();
            // 效果器的数据（音箱、箱体、踏板）：同一个库里的另一张清单
            let effects: Vec<serde_json::Value> = library_effects(&repo)?
                .into_iter()
                .filter(|e| {
                    let hay = format!("{} {} {} {} {} {}", e["spec"], e["kind"], e["name"], e["zh"], e["description"], e["license"]).to_lowercase();
                    terms.iter().all(|t| hay.contains(t))
                })
                .collect();
            // 波表、登记在这个库里的别人仓库的乐器
            let whole: serde_json::Value = serde_json::from_slice(&library_file(&repo, "index.json")?).unwrap_or_default();
            let pick = |v: &serde_json::Value| -> Vec<serde_json::Value> {
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter(|e| {
                        let hay = format!("{} {} {} {} {} {}", e["spec"], e["name"], e["zh"], e["description"], e["license"], e["repo"]).to_lowercase();
                        terms.iter().all(|t| hay.contains(t))
                    })
                    .cloned()
                    .collect()
            };
            let (wavetables, ext_i, ext_w) = (pick(&whole["wavetables"]), pick(&whole["external"]["instruments"]), pick(&whole["external"]["wavetables"]));
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "instruments": list, "effects": effects, "wavetables": wavetables, "external": { "instruments": ext_i, "wavetables": ext_w } })
                    )?
                );
                return Ok(());
            }
            let s = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
            for e in &effects {
                println!(
                    "{:<36} {:<16} {:<13} {:<12} {}",
                    s(&e["spec"]),
                    s(&e["zh"]),
                    if e["measured"].as_bool().unwrap_or(false) { "measured" } else { "not measured" },
                    s(&e["license"]),
                    s(&e["description"])
                );
            }
            if !effects.is_empty() {
                println!(
                    "{} effect model(s) in {repo}. Install one with `muser yinse install <kind>/<owner>/<name>` (an amp brings its cabinet).\n",
                    effects.len()
                );
            }
            for e in &list {
                let range = e["range"].as_array().map(|r| format!("{}-{}", r[0], r.get(1).unwrap_or(&r[0]))).unwrap_or_default();
                let arts = e["articulations"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(",")).unwrap_or_default();
                println!(
                    "{:<28} {:<12} {:<8} {:<12} {} KB  {}{}",
                    s(&e["spec"]),
                    s(&e["zh"]),
                    range,
                    s(&e["license"]),
                    e["kb"],
                    s(&e["description"]),
                    if arts.is_empty() { String::new() } else { format!("  [{arts}]") }
                );
            }
            println!("{} in {repo}. Install one with `muser yinse install <family>/<name>`.", list.len());
            if !wavetables.is_empty() {
                println!();
                for e in &wavetables {
                    println!(
                        "{:<40} {:<14} {} frame(s)  {:<10} {} KB  {}",
                        s(&e["spec"]),
                        s(&e["zh"]),
                        e["frames"],
                        s(&e["license"]),
                        e["kb"],
                        s(&e["description"])
                    );
                }
                println!("{} wavetable(s) in {repo}: for the yinse:synth/… instruments (`\"table1\": \"yinse:wavetable/…\"`). A synth instrument brings the ones it uses.", wavetables.len());
            }
            if !ext_i.is_empty() || !ext_w.is_empty() {
                println!();
                for e in ext_i.iter().chain(&ext_w) {
                    println!("{:<40} {:<14} {:<10} from {}  {}", s(&e["spec"]), s(&e["zh"]), s(&e["license"]), s(&e["repo"]), s(&e["description"]));
                }
                println!(
                    "{} in other people's libraries registered in {repo}: `muser yinse install <name>` fetches them from there.",
                    ext_i.len() + ext_w.len()
                );
            }
        }
        YinseCommand::Install { what, repo, as_name, force } => {
            // 波表合成器的模式和波表：连它要的东西一起装
            if as_name.is_none() && synth_install::is_ours(&what) {
                return synth_install::install(&what, &repo, force);
            }
            let is_file = what.ends_with(".json") || what.starts_with("http://") || what.starts_with("https://");
            // 文件、网址先读进来：一套鼓（kit）默认装成 kit/<名>（写成 yinse:kit/… muser 才把它当鼓组）。
            let local = match is_file {
                true => Some(if what.starts_with("http") { fetch_url(&what)? } else { std::fs::read(&what).with_context(|| format!("cannot read {what}"))? }),
                false => None,
            };
            // 效果器的数据（amp / cabinet / pedal）：装到 effects/ 下面
            if let Some((rel, name)) = effect_name(as_name.as_deref().unwrap_or(if is_file { "" } else { &what })) {
                return install_effect(&rel, &name, local, &repo, force);
            }
            let is_kit = |data: &[u8]| serde_json::from_slice::<serde_json::Value>(data).is_ok_and(|v| v["format"] == muser_engine::kit::FORMAT);
            let (family, name) = match (&as_name, &local) {
                (Some(a), _) => library_name(a)?,
                (None, Some(data)) => {
                    let stem = what.rsplit('/').next().unwrap_or(&what).trim_end_matches(".json").trim_end_matches(".yinse").to_string();
                    library_name(&format!("{}/{stem}", if is_kit(data) { "kit" } else { "local" }))?
                }
                (None, None) => library_name(&what)?,
            };
            let dir = modal::user_library().join("instruments").join(&family).join(&name);
            if dir.join(format!("{name}.yinse.json")).is_file() && !force {
                anyhow::bail!("yinse:{family}/{name} is already installed in {} (--force to replace it)", dir.display());
            }
            // 先全下载、检查，再写进去：下载到一半失败不会留下坏的乐器。
            let mut files: Vec<(String, Vec<u8>)> = Vec::new();
            if let Some(data) = local {
                files.push((format!("{name}.yinse.json"), data));
            } else {
                let (f, n) = library_name(&what)?;
                let spec = format!("yinse:{f}/{n}");
                let index = library_index(&repo)?;
                if !index.iter().any(|e| e["spec"].as_str() == Some(spec.as_str())) {
                    anyhow::bail!("{spec} is not in {repo} (see `muser yinse search`)");
                }
                let base = format!("instruments/{f}/{n}");
                files.push((format!("{name}.yinse.json"), library_file(&repo, &format!("{base}/{n}.yinse.json"))?));
                files.push(("meta.json".into(), library_file(&repo, &format!("{base}/meta.json"))?));
                if let Ok(readme) = library_file(&repo, &format!("{base}/README.md")) {
                    files.push(("README.md".into(), readme));
                }
            }
            let summary = if is_kit(&files[0].1) {
                if family.split('/').next() != Some("kit") {
                    anyhow::bail!("this is a percussion kit: install it as kit/<name> or kit/<owner>/<name> (--as kit/{name}), so that \"yinse:kit/{name}\" is played as a drum kit");
                }
                let file: muser_engine::kit::KitFile = serde_json::from_slice(&files[0].1).context("the downloaded file is not a yinse kit")?;
                let kit = muser_engine::kit::build(file, dir.join(format!("{name}.yinse.json"))).map_err(|e| anyhow::anyhow!(e))?;
                format!("{}, {} pieces: {}", kit.file.name, kit.file.pieces.len(), kit.pieces_text())
            } else if serde_json::from_slice::<serde_json::Value>(&files[0].1).is_ok_and(|v| v["format"] == muser_engine::held::FORMAT) {
                let table: muser_engine::held::HeldTable = serde_json::from_slice(&files[0].1).context("the downloaded file is not a yinse held instrument")?;
                muser_engine::held::check(&table, &name).map_err(|e| anyhow::anyhow!(e))?;
                let (lo, hi) = table.range();
                format!("{}, held, pitch {lo:.0}-{hi:.0}", table.name)
            } else {
                let table: modal::ModalTable = serde_json::from_slice(&files[0].1).context("the downloaded file is not a yinse instrument")?;
                if table.format != modal::FORMAT || table.notes.is_empty() {
                    anyhow::bail!("the downloaded file is not a yinse instrument (format {})", modal::FORMAT);
                }
                let (lo, hi) = table.range();
                format!("{}, pitch {lo:.0}-{hi:.0}", table.name)
            };
            std::fs::create_dir_all(&dir)?;
            for (file, data) in &files {
                std::fs::write(dir.join(file), data)?;
            }
            println!("installed yinse:{family}/{name} ({summary}) -> {}", dir.display());
            if let Some(meta) = files.iter().find(|f| f.0 == "meta.json").and_then(|f| serde_json::from_slice::<serde_json::Value>(&f.1).ok()) {
                let src = &meta["source"];
                println!(
                    "recordings: {} by {} · license {}",
                    src["title"].as_str().unwrap_or("?"),
                    src["author"].as_str().unwrap_or("?"),
                    src["license"].as_str().unwrap_or("?")
                );
                if src["license"].as_str().is_some_and(|l| l.starts_with("CC-BY")) {
                    println!("This license asks for credit: name the recordings' author when you publish music made with it (see README.md in the folder).");
                }
            }
            println!("Use it with \"instrument\": \"yinse:{family}/{name}\".");
        }
        YinseCommand::List { json } => {
            let list = modal::library();
            let effects = muser_engine::fx_library::library();
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "instruments": list, "effects": effects }))?);
                return Ok(());
            }
            for e in &list {
                println!("{:<30} {:<22} {:<12} {}", e.spec, e.name, e.license, e.path.display());
            }
            for e in &effects {
                println!("{:<36} {:<22} {:<12} {}", e.spec, e.name, if e.measured { "measured" } else { "not measured" }, e.path.display());
            }
            if !effects.is_empty() {
                println!("{} effect model(s) (amps, cabinets, pedals).", effects.len());
            }
            println!("{} on this machine (this machine's library: {}; more with MUSER_YINSE_PATH).", list.len(), modal::user_library().display());
        }
        YinseCommand::Remove { name } => {
            if let Some((rel, n)) = effect_name(&name) {
                let dir = [modal::user_library(), modal::old_library()]
                    .into_iter()
                    .map(|l| l.join("effects").join(&rel))
                    .find(|d| d.join(format!("{n}.yinse.json")).is_file())
                    .unwrap_or_else(|| modal::user_library().join("effects").join(&rel));
                if !dir.join(format!("{n}.yinse.json")).is_file() {
                    anyhow::bail!(
                        "yinse:{rel} is not installed in this machine's library ({}); libraries on MUSER_YINSE_PATH are not changed here",
                        modal::user_library().display()
                    );
                }
                std::fs::remove_dir_all(&dir)?;
                let _ = std::fs::remove_dir(dir.parent().unwrap_or(&dir));
                println!("removed yinse:{rel} ({})", dir.display());
                return Ok(());
            }
            let (family, n) = library_name(&name)?;
            let dir = [modal::user_library(), modal::old_library()]
                .into_iter()
                .map(|l| l.join("instruments").join(&family).join(&n))
                .find(|d| d.join(format!("{n}.yinse.json")).is_file())
                .unwrap_or_else(|| modal::user_library().join("instruments").join(&family).join(&n));
            if !dir.join(format!("{n}.yinse.json")).is_file() {
                anyhow::bail!(
                    "yinse:{family}/{n} is not installed in this machine's library ({}); instruments on MUSER_YINSE_PATH are not removed here",
                    modal::user_library().display()
                );
            }
            std::fs::remove_dir_all(&dir)?;
            // 这一类空了就把类的目录也去掉（不是空的就删不掉，正好）。
            let _ = std::fs::remove_dir(dir.parent().unwrap_or(&dir));
            println!("removed yinse:{family}/{n} ({})", dir.display());
        }
        YinseCommand::Compare { instrument, inputs, json, .. } if muser_engine::kit::is_kit(&instrument) => {
            let meta = kit_meta(&inputs);
            let hits: Vec<(u8, f64, std::path::PathBuf)> = muser_engine::kit_extract::group(&audio_files(&inputs), &meta)
                .map_err(|e| anyhow::anyhow!(e))?
                .into_iter()
                .flat_map(|p| p.hits.into_iter().map(move |(file, v)| (p.keys[0], v, file)))
                .collect();
            let list = muser_engine::kit_extract::compare(&instrument, &hits).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            println!(
                "{:<26} {:<16} {:>3} {:>4} {:>9} {:>8}  {:<26} {:<26} {:>11}",
                "recording", "piece", "key", "vel", "spectral", "level", "decay @0.1/0.5/1/2 s (rec)", "(extracted)", "stereo r/e"
            );
            let f = |d: [f64; 4]| d.iter().map(|v| if v.is_nan() { "  -".into() } else { format!("{v:>4.0}") }).collect::<Vec<_>>().join(" ");
            for c in &list {
                println!(
                    "{:<26} {:<16} {:>3} {:>4.2} {:>7.1}dB {:>+6.1}dB  {:<26} {:<26} {:>5.2}/{:<5.2}",
                    c.source,
                    c.piece,
                    c.key,
                    c.velocity,
                    c.spectral_db,
                    c.level_db,
                    f(c.decay_ref),
                    f(c.decay_ours),
                    c.stereo_ref,
                    c.stereo_ours
                );
            }
            let n = list.len().max(1) as f64;
            println!(
                "mean level difference {:.2} dB, largest {:+.1} dB (extracted minus recording, first 2 s, not matched)",
                list.iter().map(|c| c.level_db.abs()).sum::<f64>() / n,
                list.iter().map(|c| c.level_db).fold(0.0, |m: f64, v| if v.abs() > m.abs() { v } else { m })
            );
            println!(
                "mean spectral difference {:.2} dB (third-octave bands, 20 ms frames, first 2 s, loudness matched; lower is closer)",
                list.iter().map(|c| c.spectral_db).sum::<f64>() / n
            );
        }
        YinseCommand::Compare { instrument, inputs, json, .. } if muser_engine::held::is_held(&instrument) => {
            let list = muser_engine::held_extract::compare(&instrument, &held_inputs(&audio_files(&inputs))?).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            println!("{:<26} {:>5} {:>7} {:>9} {:>8}", "recording", "pitch", "dynamic", "spectral", "level");
            for c in &list {
                println!("{:<26} {:>5.0} {:>7.2} {:>7.1}dB {:>+6.1}dB", c.source, c.pitch, c.at, c.spectral_db, c.level_db);
            }
            let n = list.len().max(1) as f64;
            println!(
                "mean level difference {:.2} dB, largest {:+.1} dB (extracted minus recording, not matched)",
                list.iter().map(|c| c.level_db.abs()).sum::<f64>() / n,
                list.iter().map(|c| c.level_db).fold(0.0, |m: f64, v| if v.abs() > m.abs() { v } else { m })
            );
            println!(
                "mean spectral difference {:.2} dB (third-octave bands, 20 ms frames, 2 s of the held part, loudness matched; lower is closer)",
                list.iter().map(|c| c.spectral_db).sum::<f64>() / n
            );
        }
        YinseCommand::Compare { instrument, inputs, between, json } => {
            let list = modal::compare(&instrument, &audio_files(&inputs), between).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            println!(
                "{:<28} {:>5} {:>4} {:>9} {:>8} {:>8}  {:<26} {:<26} {:>11}",
                "recording", "pitch", "vel", "spectral", "level", "between", "decay @0.1/0.5/1/2 s (rec)", "(extracted)", "stereo r/e"
            );
            let f = |d: [f64; 4]| d.iter().map(|v| if v.is_nan() { "  -".into() } else { format!("{v:>4.0}") }).collect::<Vec<_>>().join(" ");
            for c in &list {
                let b = c.between_db.map_or("-".to_string(), |b| format!("{b:.1}dB"));
                println!(
                    "{:<28} {:>5.1} {:>4.2} {:>7.1}dB {:>+6.1}dB {:>8}  {:<26} {:<26} {:>5.2}/{:<5.2}",
                    c.source,
                    c.pitch,
                    c.velocity,
                    c.spectral_db,
                    c.level_db,
                    b,
                    f(c.decay_ref),
                    f(c.decay_ours),
                    c.stereo_ref,
                    c.stereo_ours
                );
            }
            let n = list.len().max(1) as f64;
            let mean = list.iter().map(|c| c.spectral_db).sum::<f64>() / n;
            println!(
                "mean level difference {:.2} dB, largest {:+.1} dB (extracted minus recording, first 2 s, not matched)",
                list.iter().map(|c| c.level_db.abs()).sum::<f64>() / n,
                list.iter().map(|c| c.level_db).fold(0.0, |m: f64, v| if v.abs() > m.abs() { v } else { m })
            );
            let b: Vec<f64> = list.iter().filter_map(|c| c.between_db).collect();
            if !b.is_empty() {
                println!(
                    "mean spectral difference of pitches blended from their neighbours {:.2} dB ({} notes; how far off pitches that were not recorded are)",
                    b.iter().sum::<f64>() / b.len() as f64,
                    b.len()
                );
            }
            println!("mean spectral difference {mean:.2} dB (third-octave bands, 20 ms frames, first 2 s, loudness matched; lower is closer)");
        }
    }
    Ok(())
}

fn cmd_sounds(command: SoundsCommand) -> Result<()> {
    use muser_engine::sounds;
    match command {
        SoundsCommand::Paths { json } => {
            let libs = muser_engine::profile::libraries();
            if json {
                let v: Vec<serde_json::Value> = libs
                    .iter()
                    .map(|(what, var, roots)| {
                        serde_json::json!({ "what": what, "variable": var, "set": std::env::var(var).ok(),
                        "folders": roots.iter().map(|r| serde_json::json!({ "path": r.display().to_string(), "exists": r.is_dir() })).collect::<Vec<_>>() })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "muser_home": muser_engine::profile::muser_home().display().to_string(), "libraries": v })
                    )?
                );
                return Ok(());
            }
            println!(
                "MUSER_HOME: {}{}\n",
                muser_engine::profile::muser_home().display(),
                if std::env::var_os("MUSER_HOME").is_some() { "" } else { "  (not set: the default)" }
            );
            for (what, var, roots) in libs {
                println!("{what}\n  ${var}{}", if std::env::var_os(var).is_some() { "" } else { "  (not set)" });
                for (i, r) in roots.iter().enumerate() {
                    println!("  {}. {}{}", i + 1, r.display(), if r.is_dir() { "" } else { "  (no such folder)" });
                }
                println!();
            }
            println!("Several folders in one variable are separated by `{}`; the first that has the sound wins.", if cfg!(windows) { ';' } else { ':' });
            println!("A project's own yinse/ folder (next to the project file) is searched before all of these.");
        }
        SoundsCommand::List { kind, filter, json } => {
            let list = sounds::search(kind.as_deref(), filter.as_deref());
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for s in &list {
                let extra = s.card.as_deref().map(|c| format!("  ♪ {c}")).unwrap_or_default();
                println!(
                    "{:<44} [{}{}] {}{extra}",
                    s.spec,
                    s.kind,
                    if s.group.is_empty() { String::new() } else { format!(" · {}", s.group) },
                    s.description.chars().take(60).collect::<String>()
                );
            }
            println!("\n{} in total. `muser sounds describe <sound>` listens to one (a note marker means already listened to).", list.len());
        }
        SoundsCommand::Presets { plugin, filter, json } => {
            use muser_engine::presets;
            let p = presets::plugin_ref(&plugin).map_err(|e| anyhow::anyhow!(e))?;
            let list = presets::search(&p, filter.as_deref());
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for x in &list {
                let mark = match x.load {
                    presets::Load::Auto => "auto",
                    presets::Load::Captured => "captured",
                    presets::Load::Manual => "manual",
                };
                println!(
                    "[{mark}] {:<32} {} · {}{}",
                    x.name,
                    x.library,
                    x.category,
                    if x.tags.is_empty() { String::new() } else { format!(" · {}", x.tags.join(", ")) }
                );
            }
            println!(
                "\n{} in total. `muser sounds state '{}' <sound>` gets the state; for [manual] ones run `muser sounds capture` first.",
                list.len(),
                p.spec()
            );
        }
        SoundsCommand::State { plugin, preset } => {
            use muser_engine::presets;
            let p = presets::plugin_ref(&plugin).map_err(|e| anyhow::anyhow!(e))?;
            let x = presets::find(&p, &preset).map_err(|e| anyhow::anyhow!(e))?;
            let state = presets::state_for(&p, &x).map_err(|e| anyhow::anyhow!(e))?;
            println!("{}", state.display());
            let usage = p.usage(&state, &x.name);
            match usage.get("effect") {
                Some(e) => println!("In the project add to a track's (or master_effects') effects: {e}"),
                None => println!("In the project write: \"instrument\": {}, \"instrument_params\": {}", usage["instrument"], usage["instrument_params"]),
            }
        }
        SoundsCommand::Save { plugin, name, state } => {
            use muser_engine::presets;
            let p = presets::plugin_ref(&plugin).map_err(|e| anyhow::anyhow!(e))?;
            muser_engine::plugin::read_state_file(std::path::Path::new(&state)).map_err(|e| anyhow::anyhow!(e))?;
            let out = presets::save_mine(&p, &name, std::path::Path::new(&state)).map_err(|e| anyhow::anyhow!(e))?;
            println!("saved to my sounds: {name} -> {}", out.display());
        }
        SoundsCommand::Identify { plugin, state } => {
            use muser_engine::presets;
            let p = presets::plugin_ref(&plugin).map_err(|e| anyhow::anyhow!(e))?;
            let all: Vec<_> = presets::presets(&p).into_iter().filter(|x| !x.file.ends_with(".muserstate")).collect();
            let ranked = presets::identify(std::path::Path::new(&state), &all);
            match ranked.first() {
                Some((score, x)) if *score >= 0.3 => println!("loaded: {} ({} · {}, match {score:.2})", x.name, x.library, x.category),
                _ => println!("not recognized: no sound file matches this state (all matches are below 0.3)"),
            }
            for (score, x) in ranked.iter().take(5) {
                println!("  {score:.2}  {}", x.name);
            }
        }
        SoundsCommand::Capture { plugin, preset } => {
            #[cfg(any(target_os = "macos", windows))]
            {
                use muser_engine::presets;
                let p = presets::plugin_ref(&plugin).map_err(|e| anyhow::anyhow!(e))?;
                let x = presets::find(&p, &preset).map_err(|e| anyhow::anyhow!(e))?;
                let out = presets::library_state_path(&p, &x.file);
                if let Some(d) = out.parent() {
                    std::fs::create_dir_all(d)?;
                }
                let title = format!("Load: {} ({}) - close the window after loading · muser", x.name, x.library);
                let (_tx, rx) = std::sync::mpsc::channel();
                match muser_engine::plugin_edit::run(&format!("{}#{}", p.path, p.id), &serde_json::Map::new(), &out, &title, rx, || {})
                    .map_err(|e| anyhow::anyhow!(e))?
                {
                    muser_engine::plugin_edit::Outcome::Saved(_) => {
                        let mut params = serde_json::Map::new();
                        params.insert("@state".into(), serde_json::json!(out.display().to_string()));
                        let card = muser_engine::sounds::describe(&p.spec(), &params, None, true).map_err(|e| anyhow::anyhow!(e))?;
                        if card.summary.starts_with("Silent:") {
                            // 没载入完就关了窗口：不记进音色库。
                            let _ = std::fs::remove_file(&out);
                            return Err(anyhow::anyhow!("'{}' did not load (the saved state is silent), nothing captured: run capture again and wait for it to finish loading in the plugin window before closing it", x.name));
                        }
                        // 窗口里实际载入的是哪个（可能载入了别的音色）。
                        let all: Vec<_> = presets::presets(&p).into_iter().filter(|y| !y.file.ends_with(".muserstate")).collect();
                        let ranked = presets::identify(&out, &all);
                        let target = ranked.iter().find(|(_, y)| y.file == x.file).map_or(0.0, |r| r.0);
                        let chosen = match ranked.first() {
                            Some((score, best)) if *score >= 0.3 && target < 0.3 => {
                                println!("the window loaded '{}', not '{}': saving as '{}'", best.name, x.name, best.name);
                                best.clone()
                            }
                            _ => x.clone(),
                        };
                        let fin = presets::library_state_path(&p, &chosen.file);
                        if fin != out {
                            std::fs::rename(&out, &fin)?;
                        }
                        presets::record_capture(&p, &chosen.file, &fin).map_err(|e| anyhow::anyhow!(e))?;
                        println!("captured {} -> {}", chosen.name, fin.display());
                        println!("sound: {}", card.summary);
                    }
                    muser_engine::plugin_edit::Outcome::Unchanged => println!("No changes in the window; nothing captured."),
                }
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            {
                let _ = (plugin, preset);
                return Err(anyhow::anyhow!("capture needs to open the plugin window, which is currently supported on macOS and Windows only"));
            }
        }
        SoundsCommand::Describe { sound, params, keys: true, from, to, tempo, hold, refresh, json, .. } => {
            let params = parse_map(params.as_deref())?;
            let map = muser_engine::plugin::with_stdout_to_stderr(|| sounds::describe_keys(&sound, &params, from, to, tempo, hold, refresh))
                .map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&map)?);
                return Ok(());
            }
            println!("{}\n  {} ({} BPM, each key held {} bars)", map.spec, map.summary, map.tempo, map.hold_bars);
            for k in map.keys.iter().filter(|k| k.audible) {
                let lp = k.loop_bars.map_or("no loop".to_string(), |b| format!("{b} bars per cycle"));
                println!(
                    "  {:<4} {:>3}  {lp:<10} onsets {:>4}/bar  level {:>6.1} dB  brightness {:>5.0} Hz",
                    k.name, k.pitch, k.onsets_per_bar, k.level_db, k.centroid_hz
                );
            }
        }
        SoundsCommand::Describe { sound, params, drums, refresh, json, .. } => {
            let params = parse_map(params.as_deref())?;
            let card = muser_engine::plugin::with_stdout_to_stderr(|| sounds::describe(&sound, &params, drums.then_some(true), refresh))
                .map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&card)?);
                return Ok(());
            }
            println!("{}\n  {}", card.spec, card.summary);
            for t in &card.traits {
                println!("  - {t}");
            }
        }
    }
    Ok(())
}

fn parse_map(s: Option<&str>) -> Result<serde_json::Map<String, serde_json::Value>> {
    match s {
        Some(s) => serde_json::from_str(s).context("--params must be a JSON object"),
        None => Ok(serde_json::Map::new()),
    }
}

fn cmd_plugin(command: PluginCommand) -> Result<()> {
    use muser_engine::plugin;
    let fail = |e: String| anyhow::anyhow!(e);
    match command {
        PluginCommand::Scan { kind, refresh, json } => {
            let (mut found, failures) = plugin::scan(refresh).map_err(fail)?;
            if let Some(k) = &kind {
                found.retain(|p| &p.kind == k);
            }
            if json {
                let failures: Vec<_> = failures.iter().map(|(p, e)| serde_json::json!({ "path": p, "error": e })).collect();
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "plugins": found, "failures": failures }))?);
                return Ok(());
            }
            for p in &found {
                println!("[{:<10}] {:<5} {} — {}", p.kind, p.format, p.name, p.vendor);
                println!("             {}#{}", p.path, p.id);
            }
            for (p, e) in &failures {
                println!("[failed] {p}: {e}");
            }
            println!("\n{} plugin(s){}. For an instrument write \"instrument\": \"plugin:<path>#<id>\"; for an effect write {{\"type\": \"plugin\", \"path\": ..., \"id\": ...}}.",
                found.len(), if failures.is_empty() { String::new() } else { format!(", {} failed to read", failures.len()) });
        }
        PluginCommand::Info { plugin: spec, json } => {
            let info = plugin::with_stdout_to_stderr(|| plugin::info(&spec)).map_err(fail)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
                return Ok(());
            }
            println!("{} — {} {}", info.name, info.vendor, info.version);
            println!("  kind:     {} ({})  categories: {}", info.kind, info.format, info.categories.join(", "));
            println!("  id:       {}", info.id);
            println!("  takes notes: {}", if info.takes_notes { "yes" } else { "no" });
            println!("  audio inputs: {}", if info.audio_inputs.is_empty() { "none".into() } else { info.audio_inputs.join("; ") });
            println!("  audio outputs: {}", info.audio_outputs.join("; "));
            if info.latency_samples > 0 {
                println!("  latency:  {} frames", info.latency_samples);
            }
            println!("  params:   {} ({} visible)", info.params_total, info.params_visible);
            let mut groups = info.param_groups.clone();
            groups.sort_by_key(|g| std::cmp::Reverse(g.1));
            let shown: Vec<String> = groups.iter().take(20).map(|(g, n)| format!("{g}({n})")).collect();
            println!("  param groups: {}", shown.join(" "));
            match &info.profile {
                Some(pr) => {
                    println!(
                        "  profile:  {:?} {}, {} alias(es), presets: {}",
                        pr.origin,
                        pr.path.as_deref().unwrap_or(""),
                        pr.aliases,
                        if pr.presets.is_empty() { "none".into() } else { pr.presets.join(", ") }
                    );
                    if !pr.setup.is_empty() {
                        println!(
                            "            setup applied automatically: {} (write \"@setup\": false to turn off)",
                            serde_json::Value::Object(pr.setup.clone())
                        );
                    }
                    println!("            `muser plugin profile show '{spec}' --markdown` shows the usage notes");
                }
                None => println!("  profile:  none (`muser plugin profile draft '{spec}' --save` generates a draft)"),
            }
            if !info.siblings.is_empty() {
                println!("  other plugins in the same file:");
                for (id, name) in &info.siblings {
                    println!("    {name}  →  {}#{id}", info.path);
                }
            }
            println!("\n`muser plugin params '{spec}' --filter <keyword>` shows parameters.");
        }
        PluginCommand::SaveState { plugin: spec, params, output } => {
            let base = parse_map(params.as_deref())?;
            let h = plugin::save_state(&spec, &base, std::path::Path::new(&output)).map_err(fail)?;
            println!("saved the state of {} {} -> {output}", h.plugin_name, h.version);
            println!("In the project write \"instrument_params\": {{ \"@state\": \"{output}\" }} (for an effect, put it in params).");
        }
        PluginCommand::Edit { plugin: spec, params, output, title, serve } => {
            #[cfg(any(target_os = "macos", windows))]
            {
                use muser_engine::plugin_edit::{run, Cmd, Outcome};
                let base = parse_map(params.as_deref())?;
                let (tx, rx) = std::sync::mpsc::channel::<Cmd>();
                if serve {
                    // 由 muser view 驱动：stdin 每行一条 JSON 命令，stdout 每行一条事件。
                    std::thread::spawn(move || {
                        for line in std::io::stdin().lines().map_while(Result::ok) {
                            match serde_json::from_str::<Cmd>(&line) {
                                Ok(c) => {
                                    let _ = tx.send(c);
                                }
                                Err(e) => eprintln!("[muser] unrecognized command {line}: {e}"),
                            }
                        }
                    });
                } else {
                    std::mem::forget(tx);
                }
                let title = title.unwrap_or_else(|| {
                    let path = plugin::split_spec(&spec).0;
                    let name =
                        path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).trim_end_matches(".vst3").trim_end_matches(".clap");
                    format!("{name} · muser")
                });
                let saved = || {
                    if serve {
                        use std::io::Write;
                        println!("{}", serde_json::json!({ "event": "saved" }));
                        let _ = std::io::stdout().flush();
                    }
                };
                match run(&spec, &base, std::path::Path::new(&output), &title, rx, saved).map_err(fail)? {
                    Outcome::Saved(h) if !serve => {
                        println!("saved the state of {} {} -> {output}", h.plugin_name, h.version);
                        println!("In the project write \"instrument_params\": {{ \"@state\": \"{output}\" }}.");
                    }
                    Outcome::Unchanged if !serve => println!("No changes; not saved."),
                    _ => {}
                }
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            {
                let _ = (spec, params, output, title, serve);
                return Err(anyhow::anyhow!("the plugin UI is currently supported on macOS and Windows only"));
            }
        }
        PluginCommand::Profile { command } => cmd_profile(command)?,
        PluginCommand::Values { plugin: spec, param, samples, params, json } => {
            let base = parse_map(params.as_deref())?;
            let (p, values) = plugin::with_stdout_to_stderr(|| plugin::values(&spec, &param, samples, &base)).map_err(fail)?;
            if json {
                let list: Vec<_> = values.iter().map(|(v, t)| serde_json::json!({ "value": v, "text": t })).collect();
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "param": p, "values": list }))?);
                return Ok(());
            }
            println!("{} (id {}, current \"{}\") accepts these values:", p.name, p.id, p.current_text);
            let many = values.len() > 40;
            for (i, (v, t)) in values.iter().enumerate() {
                if many && i >= 20 && i + 10 < values.len() {
                    if i == 20 {
                        println!("  ... ({} in total, a continuous parameter; the middle is omitted)", values.len());
                    }
                    continue;
                }
                println!("  {:<28} = {v:.6}", format!("\"{t}\""));
            }
            println!("\nWrite the text in params / instrument_params, e.g. {{ \"{}\": \"{}\" }}.", p.name, values.last().map_or("", |(_, t)| t.as_str()));
        }
        PluginCommand::Params { plugin: spec, filter, all, params, limit, json } => {
            let base = parse_map(params.as_deref())?;
            let list = plugin::with_stdout_to_stderr(|| plugin::params(&spec, filter.as_deref(), all, &base)).map_err(fail)?;
            let total = list.len();
            let shown: Vec<_> = if limit == 0 { list } else { list.into_iter().take(limit).collect() };
            if json {
                println!("{}", serde_json::to_string_pretty(&shown)?);
                return Ok(());
            }
            for p in &shown {
                let unit = if p.unit.is_empty() { String::new() } else { format!(" {}", p.unit) };
                let steps = p.steps.map_or(String::new(), |s| format!(" {s} steps"));
                let flags = format!("{}{}", if p.automatable { "" } else { " not automatable" }, if p.read_only { " read-only" } else { "" });
                let alias = p.alias.as_ref().map_or(String::new(), |a| format!("  alias {a}"));
                println!("  {:<40} {} – {}{unit}{steps}  current {} \"{}\"  id {}{flags}{alias}", p.name, p.min, p.max, p.current, p.current_text, p.id);
            }
            if total > shown.len() {
                println!("  ... {} more; narrow with --filter or show all with --limit 0", total - shown.len());
            }
            println!(
                "\n{total} in total. Use the parameter name as the key; the value can be the text the plugin displays (e.g. \"{}\") or a number.",
                shown.first().map_or("…".into(), |p| p.current_text.clone())
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_audition(
    instrument: Option<String>,
    effect: Option<String>,
    source: String,
    params: Option<String>,
    param: Option<String>,
    values: Vec<String>,
    pitch: u8,
    velocity: f32,
    hold: f64,
    tail: f64,
    out: Option<String>,
    record: bool,
    json: bool,
) -> Result<()> {
    use muser_engine::audition::{audition, parse_value, AuditionSettings, Subject};
    let subject = match (instrument, effect) {
        (Some(name), None) => {
            let params = match params {
                Some(p) => serde_json::from_str(&p).context("--params must be a JSON object")?,
                None => serde_json::Map::new(),
            };
            Subject::Instrument { name, params }
        }
        (None, Some(e)) => Subject::Effect { effect: serde_json::from_str(&e).context("--effect must be effect JSON")?, source },
        _ => anyhow::bail!("give either --instrument or --effect"),
    };
    let values: Vec<serde_json::Value> = values.iter().filter(|v| !v.trim().is_empty()).map(|v| parse_value(v)).collect();
    let settings = AuditionSettings { pitch, velocity, hold_seconds: hold, tail_seconds: tail, out_dir: out.map(Into::into) };
    let takes = audition(&subject, param.as_deref(), &values, &settings)?;
    if record {
        let spec = match &subject {
            Subject::Instrument { name, .. } => name.trim().strip_prefix("plugin:").map(String::from),
            Subject::Effect { effect: muser_core::Effect::Plugin { path, id, .. }, .. } => Some(id.as_ref().map_or(path.clone(), |i| format!("{path}#{i}"))),
            _ => None,
        };
        match (spec, &param) {
            (Some(spec), Some(param)) => {
                let path = muser_engine::plugin::record_observations(&spec, param, &takes).map_err(|e| anyhow::anyhow!(e))?;
                eprintln!("recorded into the profile: {}", path.display());
            }
            _ => anyhow::bail!("--record needs an external plugin (a plugin:... instrument or a plugin effect) and --param"),
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&takes)?);
        return Ok(());
    }
    println!(
        "{:<14} {:>7} {:>7} {:>7} {:>9} {:>6} {:>6} {:>6} {:>8} {:>9}",
        param.as_deref().unwrap_or("value"),
        "peak dB",
        "RMS dB",
        "LUFS",
        "centroid Hz",
        "low%",
        "mid%",
        "high%",
        "attack ms",
        "tail s"
    );
    for t in &takes {
        let a = &t.analysis;
        let v = match &t.value {
            serde_json::Value::Null => "unchanged".to_string(),
            serde_json::Value::String(s) => s.clone(),
            v => v.to_string(),
        };
        println!(
            "{:<14} {:>7.1} {:>7.1} {:>7.1} {:>9.0} {:>6.1} {:>6.1} {:>6.1} {:>8.0} {:>8.2}{}",
            v,
            a.peak_db,
            a.rms_db,
            a.lufs,
            a.centroid_hz,
            a.low_pct,
            a.mid_pct,
            a.high_pct,
            a.attack_ms,
            a.release_s,
            if a.release_truncated { "+" } else { " " }
        );
        if let Some(w) = &t.wav {
            println!("{:<14} → {w}", "");
        }
    }
    println!("\nA higher centroid is brighter; a + on the tail means it was cut off by the render length (lengthen it with --tail).");
    Ok(())
}

fn cmd_mix_report(path: &str, sample_rate: u32, tail: f64, json: bool) -> Result<()> {
    let project = load_project(path)?;
    let settings = RenderSettings { sample_rate, tail_seconds: tail, ..RenderSettings::default() };
    let r = muser_engine::mix_report(&project, settings, &mut muser_engine::RenderCache::new())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&r)?);
        return Ok(());
    }
    let f = |x: Option<f64>| x.map_or("-".to_string(), |v| format!("{v:.1}"));
    println!(
        "{:<12} {:<14} {:>7} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>7}",
        "node", "name", "gain_db", "in LUFS", "in peak", "out LUFS", "short max", "out peak", "to master", "rel LU"
    );
    for n in r.tracks.iter().chain(&r.buses).chain(std::iter::once(&r.master)) {
        let name = if n.muted { format!("{} (muted)", n.name) } else { n.name.clone() };
        println!(
            "{:<12} {:<14} {:>7.1} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>7}",
            n.node,
            name,
            n.gain_db,
            f(n.input.lufs),
            f(n.input.peak_db),
            f(n.output.lufs),
            f(n.output.max_short_lufs),
            f(n.output.peak_db),
            f(n.at_master_lufs),
            f(n.rel_lu)
        );
    }
    println!("in = before the effect chain (for a track, the dry instrument; for a bus / master, the sum of the signals sent in); out = after the fader.");
    println!("to master = out + the gain_db of the buses on the direct output path (an estimate, ignoring bus effects and sends); rel LU = to master minus the loudest track.");
    println!(
        "The estimate can be off by 2-5 LU through buses with compression / EQ: compare tracks' out LUFS within one bus, and buses' out LUFS between groups."
    );
    for w in &r.warnings {
        println!("WARNING {w}");
    }
    Ok(())
}

fn cmd_routing(path: &str) -> Result<()> {
    use muser_core::routing::{self, Node};
    let p = load_project(path)?;
    let plan = routing::plan(&p).map_err(|e| anyhow::anyhow!(e))?;
    let name = |n: Node| match n {
        Node::Track(i) => {
            let t = &p.tracks[i];
            format!("{}{}", if t.name.is_empty() { format!("tracks[{i}]") } else { t.name.clone() }, if t.muted { " (muted)" } else { "" })
        }
        Node::Bus(i) => format!("[{}]{}", p.buses[i].name, if p.buses[i].muted { " (muted)" } else { "" }),
    };
    let fx = |list: &[muser_core::EffectSlot]| {
        if list.is_empty() {
            String::new()
        } else {
            format!(
                " → {}",
                list.iter()
                    .map(|e| match e.effect.sidechain() {
                        Some(k) => format!("{}⟵{k}", e.type_name()),
                        None => e.type_name().to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(" → ")
            )
        }
    };
    println!("Processing order and destinations:");
    for n in &plan.order {
        let (src, effects) = match *n {
            Node::Track(i) => (format!("{} ({})", name(*n), p.tracks[i].instrument), &p.tracks[i].effects),
            Node::Bus(i) => (name(*n), &p.buses[i].effects),
        };
        let outs: Vec<String> = plan
            .edges
            .iter()
            .filter(|e| e.from == *n)
            .map(|e| {
                let to = e.to.map_or("master".to_string(), |b| format!("[{}]", p.buses[b].name));
                match &e.send {
                    Some(_) => format!("{to} send {:+.1} dB", e.level_db),
                    None => to,
                }
            })
            .collect();
        println!("  {src}{} ⇒ {}", fx(effects), outs.join(", "));
    }
    println!("  master{} -> master gain {:+.1} dB", fx(&p.master_effects), p.master_gain_db);
    if !plan.taps.is_empty() {
        println!("Plugin direct outputs (the bus of @outputs; they skip the track's effects and fader):");
        for t in &plan.taps {
            let to = t.to.map_or("master".to_string(), |b| format!("[{}]", p.buses[b].name));
            println!("  {} output {} => {to}", name(Node::Track(t.track)), t.index + 1);
        }
    }
    if !plan.sidechains.is_empty() {
        println!("Sidechains:");
        for s in &plan.sidechains {
            println!("  {} triggers effects[{}] of {}", name(s.key), s.effect, name(s.node));
        }
    }
    Ok(())
}

fn cmd_migrate(projects: &[String], from: &str, write: bool) -> Result<()> {
    use muser_engine::migrate;
    for path in projects {
        let text = fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?;
        let mut v: serde_json::Value = serde_json::from_str(&text).with_context(|| format!("{path} is not valid JSON"))?;
        let changes = migrate::migrate(&mut v, from).map_err(|e| anyhow::anyhow!(e))?;
        if changes.is_empty() {
            println!("{path}: no change needed from {from} to the current version");
            continue;
        }
        println!("{path}:");
        for c in &changes {
            println!("  {}: {}", c.track, c.detail);
        }
        if write {
            fs::write(path, serde_json::to_string_pretty(&v)? + "\n")?;
            println!("  written back");
        } else {
            println!("  (listing only; add --write to write back)");
        }
    }
    Ok(())
}

fn cmd_new(output: Option<&str>) -> Result<()> {
    // 一个带鼓+贝斯线的示例工程，展示完整格式。
    let mut p = Project::new("example", 90.0);

    let mut drums = Track::new("drums", "drums.lofi");
    let mut dclip = Clip::new(0.0, 4.0);
    // 4/4 lo-fi：kick 在 1、3；snare 在 2、4；闭镲走八分
    dclip.notes.push(Note::new(36, 0.0, 0.25));
    dclip.notes.push(Note::new(38, 1.0, 0.25));
    dclip.notes.push(Note::new(36, 2.0, 0.25));
    dclip.notes.push(Note::new(38, 3.0, 0.25));
    for i in 0..8 {
        dclip.notes.push(Note::new(42, i as f64 * 0.5, 0.1));
    }
    drums.clips.push(dclip);
    p.tracks.push(drums);

    let mut bass = Track::new("bass", "synth.fm");
    bass.gain_db = -3.0;
    let mut bclip = Clip::new(0.0, 4.0);
    // 简单根音走向：C2 - C2 - G1 - A1
    bclip.notes.push(Note::new(36, 0.0, 1.0));
    bclip.notes.push(Note::new(36, 1.0, 1.0));
    bclip.notes.push(Note::new(31, 2.0, 1.0));
    bclip.notes.push(Note::new(33, 3.0, 1.0));
    bass.clips.push(bclip);
    p.tracks.push(bass);

    let json = p.to_json()?;
    match output {
        Some(path) => {
            fs::write(path, &json).with_context(|| format!("write failed: {path}"))?;
            println!("generated an example project: {path}");
        }
        None => println!("{json}"),
    }
    Ok(())
}

#[derive(Subcommand)]
enum LiveCommand {
    /// Start a live session (stays in the foreground until muser live stop). The template is an ordinary project: tracks, effects, buses, tempo, optionally with an opening phrase.
    Start {
        /// Template project.
        template: String,
        /// How long to autoplay (e.g. 3m, 90s; 0 = unlimited). When time is up, wait tells the agent to submit one last section and stop; the music keeps looping.
        #[arg(long, default_value = "3m")]
        autoplay: String,
        /// Record the whole session into this project file (updated continuously; after the session it can be rendered offline and edited further).
        #[arg(long)]
        record: Option<String>,
        #[arg(long, default_value_t = 8747)]
        port: u16,
        /// Open the live page in the system browser (current position, queued sections, per-track levels).
        #[arg(long)]
        open: bool,
        /// Title of the whole session (at the top of the page); write what the person asked for, e.g. "From electronic to country". A later section can change it with "title".
        #[arg(long)]
        title: Option<String>,
        /// Start in the background: fully detached from the current terminal / calling program, returning once it starts playing (agents use this). Output goes to muser-live.log in the temp directory.
        #[arg(long)]
        detach: bool,
        /// Seconds of tail at the end (not used between loops and sections; only affects the very end of the session).
        #[arg(long, default_value_t = 2.0)]
        tail: f64,
    },
    /// Submit a section (a JSON file, - for stdin): { "bars": 8, "time_signature": {...}, "at": "after"|"now", "tracks": [...] }. Returns a receipt immediately.
    Send {
        file: String,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Current bar, how far ahead is queued, whether it is looping, each track, and what the last section wrote.
    Status {
        #[arg(long)]
        port: Option<u16>,
    },
    /// Wait until the queued music is shorter than --runway seconds (or the autoplay time is up), at most 30 seconds.
    Wait {
        #[arg(long, default_value_t = 8.0)]
        runway: f64,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Adjust volume during the session: a track name / bus name / master, and the fader target (dB). Starts after about 0.4 s and ramps into place within 0.3 s; no new section needed, and the form is not disturbed.
    Mix {
        track: String,
        #[arg(allow_hyphen_values = true)]
        gain_db: f64,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Reset the autoplay duration (from now, e.g. 5m; 0 = unlimited).
    Autoplay {
        duration: String,
        #[arg(long)]
        port: Option<u16>,
    },
    /// End the session: write the recorded project and exit the resident process.
    Stop {
        #[arg(long)]
        port: Option<u16>,
    },
}

fn cmd_live(command: LiveCommand) -> Result<()> {
    let print = |v: serde_json::Value| -> Result<()> {
        println!("{}", serde_json::to_string_pretty(&v)?);
        Ok(())
    };
    match command {
        LiveCommand::Start { template, autoplay, record, port, open, title, detach: true, tail } => {
            let mut args = vec![template, "--autoplay".into(), autoplay, "--port".into(), port.to_string(), "--tail".into(), tail.to_string()];
            if let Some(t) = title {
                args.extend(["--title".into(), t]);
            }
            if let Some(r) = record {
                args.extend(["--record".into(), r]);
            }
            if open {
                args.push("--open".into());
            }
            let exe = std::env::current_exe()?;
            let v = muser_engine::live_client::spawn_detached(&exe, &args).map_err(|e| anyhow::anyhow!(e))?;
            println!(
                "muser live started in the background (bar {}); page http://127.0.0.1:{port}/; log {}",
                v["bar"],
                std::env::temp_dir().join("muser-live.log").display()
            );
            Ok(())
        }
        LiveCommand::Start { template, autoplay, record, port, open, title, detach: false, tail } => {
            let autoplay = live::parse_duration(&autoplay)?;
            let settings = RenderSettings { tail_seconds: tail, ..RenderSettings::default() };
            muser_engine::plugin::run_with_main_loop(move || match live::serve(&template, settings, port, autoplay, record, open, title) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Error: {e:?}");
                    1
                }
            })
        }
        LiveCommand::Send { file, port } => {
            let text = if file == "-" {
                let mut s = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                s
            } else {
                std::fs::read_to_string(&file).with_context(|| format!("cannot read {file}"))?
            };
            print(live::request(port, "POST", "/api/change", Some(&text))?)
        }
        LiveCommand::Status { port } => print(live::request(port, "GET", "/api/status", None)?),
        LiveCommand::Wait { runway, port } => print(live::request(port, "GET", &format!("/api/wait?runway={runway}"), None)?),
        LiveCommand::Mix { track, gain_db, port } => {
            print(live::request(port, "POST", "/api/mix", Some(&serde_json::json!({ "track": track, "gain_db": gain_db }).to_string()))?)
        }
        LiveCommand::Autoplay { duration, port } => {
            print(live::request(port, "POST", "/api/autoplay", Some(&serde_json::json!({ "duration": duration }).to_string()))?)
        }
        LiveCommand::Stop { port } => print(live::request(port, "POST", "/api/stop", None)?),
    }
}
