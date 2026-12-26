//! 乐器加载不了时的替身。
//!
//! 工程里写的音色不在这台机器上——录的歌声音源没带过来、`yinse:` 库里没装、SFZ 采样找不到、插件没装——
//! 不让整首歌因此出不了声：这条轨换成内置的替身接着唱 / 奏，并说清楚换了什么、为什么。
//! 唱歌的轨换内置歌声（按音域挑）；别的按名字里看得出的种类换最朴素的内置乐器，看不出来的用一架合成的钢琴。
//! 只在出声的时候换（渲染、播放、校验），工程文件里写的还是原来的音色。
//! 写错的内置乐器名、写错的参数不算"加载不了"，照旧报错。

use crate::instrument::{self, InstrumentError};
use muser_core::Project;
use std::borrow::Cow;

/// 一条轨换了替身。
#[derive(Clone, Debug)]
pub struct StandIn {
    pub track: usize,
    pub name: String,
    /// 工程里写的音色。
    pub instrument: String,
    /// 换成了什么。
    pub with: &'static str,
    /// 原来的为什么加载不了。
    pub reason: String,
}

impl std::fmt::Display for StandIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "tracks[{}] '{}': instrument '{}' could not be loaded, playing with the built-in '{}' instead ({})",
            self.track, self.name, self.instrument, self.with, self.reason
        )
    }
}

/// 名字里带这些词的，换成对应的内置乐器（从上往下，先中先得）。
const KINDS: &[(&[&str], &str)] = &[
    (&["kit", "drum", "perc", "luogu", "鼓"], "drums.acoustic"),
    (&["contrabass", "double bass", "低音提琴"], "strings.contrabass"),
    (&["bass", "贝斯"], "bass.finger"),
    (&["guitar", "吉他"], "guitar.nylon"),
    (&["violin", "小提琴"], "strings.violin"),
    (&["viola", "中提琴"], "strings.viola"),
    (&["cello", "大提琴"], "strings.cello"),
    (&["string", "弦"], "strings.ensemble"),
    (&["flute", "piccolo", "xiao", "dizi", "bangdi", "qudi", "笛", "箫"], "wind.flute"),
    (&["clarinet", "oboe", "bassoon", "单簧管", "双簧管"], "wind.clarinet"),
    (&["sax", "萨克斯"], "wind.sax"),
    (&["trombone", "tuba", "长号"], "wind.trombone"),
    (&["trumpet", "horn", "brass", "小号", "圆号"], "wind.trumpet"),
    (&["organ", "风琴"], "organ.jazz"),
    (&["choir", "合唱"], "choir.aah"),
];
/// 看不出种类的。
const PLAIN: &str = "poly.polysynth_piano";

/// 是不是"外面的东西不在"这一类的错（不是写错了）。
fn missing(name: &str, e: &InstrumentError) -> bool {
    let n = name.trim();
    let outside = ["ysvocal:", "yinse:", "sfz:", "plugin:"].iter().any(|p| n.starts_with(p));
    match e {
        InstrumentError::Load { .. } => outside,
        InstrumentError::PluginLoad { .. } | InstrumentError::HostDisabled => true,
        // 插件装着、参数对不上是写错了；插件本身找不到、读不出来时 check 也走这一支（plugin.rs 里的那两句话）
        InstrumentError::Param { detail } => n.starts_with("plugin:") && (detail.contains("cannot find plugin") || detail.contains("failed to load plugin")),
        InstrumentError::Unknown { .. } => false,
    }
}

/// 内置歌声按这条轨唱的音域挑（中位音高，算上工程的整体移调）。
fn voice(project: &Project, ti: usize) -> &'static str {
    let mut keys: Vec<i32> = (0..project.tracks[ti].clips.len())
        .flat_map(|ci| crate::clip_notes(project, ti, ci).unwrap_or_default())
        .map(|n| i32::from(n.pitch) + project.transpose)
        .collect();
    keys.sort_unstable();
    match keys.get(keys.len() / 2).copied().unwrap_or(60) {
        ..=52 => "yinse.voice.bass",
        53..=62 => "yinse.voice.tenor",
        63..=69 => "yinse.voice.alto",
        _ => "yinse.voice.soprano",
    }
}

/// 哪些轨的音色加载不了、各换成什么。
pub fn find(project: &Project) -> Vec<StandIn> {
    let arranged = crate::arrange::arranged(project).ok();
    let p = arranged.as_deref().unwrap_or(project);
    let mut out = Vec::new();
    for (ti, t) in p.tracks.iter().enumerate() {
        let Err(e) = instrument::check(&t.instrument, &t.instrument_params) else { continue };
        if !missing(&t.instrument, &e) {
            continue;
        }
        let sings = t.instrument.trim().starts_with("ysvocal:")
            || (0..t.clips.len()).any(|ci| crate::clip_notes(p, ti, ci).unwrap_or_default().iter().any(|n| n.lyric.is_some()));
        let with = if sings {
            voice(p, ti)
        } else {
            let hay = format!("{} {}", t.instrument, t.name).to_lowercase();
            KINDS.iter().find(|(words, _)| words.iter().any(|w| hay.contains(w))).map_or(PLAIN, |k| k.1)
        };
        out.push(StandIn { track: ti, name: t.name.clone(), instrument: t.instrument.clone(), with, reason: e.to_string() });
    }
    out
}

/// 把加载不了的音色换成替身（参数是原来那件乐器的，一并去掉）。都加载得了就原样返回。
pub fn applied(project: &Project) -> Cow<'_, Project> {
    let found = find(project);
    if found.is_empty() {
        return Cow::Borrowed(project);
    }
    let mut out = project.clone();
    for s in found {
        crate::trace(|| format!("stand-in: {s}"));
        out.tracks[s.track].instrument = s.with.to_string();
        out.tracks[s.track].instrument_params = Default::default();
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(instrument: &str, name: &str, lyric: bool) -> Project {
        let note = if lyric { r#"{"pitch":50,"start":0,"length":1,"lyric":"la"}"# } else { r#"{"pitch":50,"start":0,"length":1}"# };
        let text = format!(
            r#"{{"schema_version":1,"name":"t","tempo":120,"tracks":[{{"name":"{name}","instrument":"{instrument}","instrument_params":{{"glide":0.1}},"clips":[{{"start":0,"length":4,"notes":[{note}]}}]}}]}}"#
        );
        Project::from_json(&text).unwrap()
    }

    #[test]
    fn a_missing_voicebank_sings_with_the_built_in_voice() {
        let p = project("ysvocal:/nowhere/at/all", "歌声", true);
        let found = find(&p);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].with, "yinse.voice.bass");
        let q = applied(&p);
        assert_eq!(q.tracks[0].instrument, "yinse.voice.bass");
        assert!(q.tracks[0].instrument_params.is_empty());
        assert!(crate::validate(&p).is_ok());
        assert!(crate::warnings(&p).iter().any(|w| w.contains("could not be loaded")));
    }

    #[test]
    fn other_missing_sounds_get_a_plain_instrument_of_their_kind() {
        let kind = |i: &str, n: &str| find(&project(i, n, false)).first().map(|s| s.with);
        assert_eq!(kind("yinse:kit/nobody/nothing", "鼓"), Some("drums.acoustic"));
        assert_eq!(kind("sfz:/nowhere/Upright Bass.sfz", "x"), Some("bass.finger"));
        assert_eq!(kind("sfz:/nowhere/thing.sfz", "尼龙吉他"), Some("guitar.nylon"));
        assert_eq!(kind("sfz:/nowhere/thing.sfz", "x"), Some(PLAIN));
    }

    // 不带插件宿主时直接报 HostDisabled，不换替身
    #[cfg(feature = "host")]
    #[test]
    fn a_plugin_that_is_not_installed_gets_one_too() {
        let mut p = project("plugin:/nowhere/Nothing Piano.vst3", "keys", false);
        p.tracks[0].instrument_params = Default::default();
        assert_eq!(find(&p).first().map(|s| s.with), Some(PLAIN));
        assert!(crate::validate(&p).is_ok());
    }

    #[test]
    fn a_misspelt_built_in_is_still_an_error() {
        let p = project("guitar.nylonn", "x", false);
        assert!(find(&p).is_empty());
        assert!(crate::validate(&p).is_err());
    }
}
