//! 跟腔：一条轨跟着另一条轨（多半是唱的）走。clip 上写 `"follow": { "track": "唱", "mode": "tight" }`，
//! 这个 clip 的音符由被跟的那条轨此刻唱的音生成。
//!
//! - `tight`（紧拉）：照 `step`（默认半拍）一弓一弓匀着拉，拉的是唱的人这一刻的音，每四弓里第三弓换成上邻音；
//!   唱的人歇着的时候接着拉他上一个音。唱的人可以自己自由（轨上的 `rubato`）——换音的时刻照他实际落在哪儿算，
//!   所以这就是摇板的"紧拉慢唱"。
//! - `unison`（齐奏）：他唱一个音就拉一个音，同起同收。
//!
//! 上邻音取自被跟的那条轨自己用到的音（它的音阶），不是固定的大二度。
//! shortcut: 真的胡琴跟腔要"加花"（经过音、垫字、过门），那些要量录音才知道怎么加；现在只有这两种说得清的。

use muser_core::{Beats, Follow, FollowMode, Note, Project};

/// 第 `ti` 条轨第 `ci` 个 clip 的 `follow` 生成的音符（相对 clip 起点）。
pub(crate) fn expand(project: &Project, ti: usize, ci: usize, f: &Follow) -> Result<Vec<Note>, String> {
    let clip = &project.tracks[ti].clips[ci];
    let tj = project
        .tracks
        .iter()
        .position(|t| t.name == f.track)
        .filter(|&tj| tj != ti)
        .ok_or_else(|| format!("follow: there is no other track named '{}'", f.track))?;
    let lead = &project.tracks[tj];
    // 被跟的那条轨的全部音：(工程的拍上的起点, 终点, 音高)。它自己自由时，把它的时间换回工程的拍。
    let (g, own) = (project.tempo_map(), (!lead.rubato.is_empty()).then(|| project.track_tempo_map(tj)));
    let at = |beat: f64| own.as_ref().map_or(beat, |m| g.beat_at(m.secs_at(beat)));
    let undo = if crate::is_kit(&lead.instrument) { 0 } else { project.transpose };
    let mut sung: Vec<(f64, f64, u8)> = Vec::new();
    for (cj, c) in lead.clips.iter().enumerate() {
        if c.follow.is_some() {
            return Err(format!("follow: track '{}' follows another track itself", f.track));
        }
        for n in crate::clip_notes(project, tj, cj)? {
            let s = c.start.0 + n.start.0;
            let p = i32::from(n.pitch) - undo + f.transpose;
            if (0..=127).contains(&p) && n.length.0 > 0.0 {
                sung.push((at(s), at(s + n.length.0.min(c.length.0 - n.start.0)), p as u8));
            }
        }
    }
    sung.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.2.cmp(&a.2)));
    // 同一刻几个音（和弦）只跟最高的
    sung.dedup_by(|b, a| (a.0 - b.0).abs() < 1e-9);
    let (c0, len) = (clip.start.0, clip.length.0);
    let mut out = Vec::new();
    let mut put = |pitch: u8, start: f64, length: f64| {
        if start >= -1e-9 && start < len - 1e-9 && length > 1e-6 {
            let mut n = Note::new(pitch, Beats(start.max(0.0)), Beats(length.min(len - start)));
            n.velocity = f.velocity;
            out.push(n);
        }
    };
    match f.mode {
        FollowMode::Unison => sung.iter().for_each(|&(s, e, p)| put(p, s - c0, e - s)),
        FollowMode::Tight => {
            // 他用到的音：上邻音从这里取
            let mut scale: Vec<u8> = sung.iter().map(|n| n.2 % 12).collect();
            scale.sort_unstable();
            scale.dedup();
            let upper = |p: u8| (1..=4u8).map(|d| p.saturating_add(d)).find(|q| scale.contains(&(q % 12))).unwrap_or(p.saturating_add(2)).min(127);
            let step = f.step;
            let (mut last, mut k_in_note, mut cur_start) = (None::<u8>, 0usize, f64::NEG_INFINITY);
            let mut k = 0usize;
            while (k as f64) * step < len - 1e-9 {
                let beat = c0 + k as f64 * step;
                // 这一弓落下时他在唱哪个音（稍微提前一点也算：他刚好踩在这一弓上）
                let now = sung.iter().rev().find(|n| n.0 <= beat + 1e-6 && beat < n.1 - 1e-6);
                if let Some(n) = now {
                    if (n.0 - cur_start).abs() > 1e-9 {
                        (cur_start, k_in_note) = (n.0, 0);
                    }
                    last = Some(n.2);
                }
                if let Some(p) = last {
                    put(if k_in_note % 4 == 2 { upper(p) } else { p }, k as f64 * step, step);
                    k_in_note += 1;
                }
                k += 1;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use muser_core::{Clip, Follow, FollowMode, Note, Project, Track};

    fn project(mode: FollowMode) -> Project {
        let mut p = Project::new("t", 120.0);
        let mut voice = Track::new("唱", "wind.flute");
        let mut c = Clip::new(0.0, 8.0);
        c.notes = vec![Note::new(64, 0.0, 2.0), Note::new(67, 2.0, 2.0), Note::new(69, 6.0, 2.0)];
        voice.clips.push(c);
        let mut hu = Track::new("胡琴", "yinse.bow.erhu");
        let mut c = Clip::new(0.0, 8.0);
        c.follow = Some(Follow { track: "唱".into(), mode, step: 0.5, transpose: 0, velocity: 0.6 });
        hu.clips.push(c);
        p.tracks = vec![voice, hu];
        p
    }

    /// 紧拉：每半拍一弓，拉他这一刻的音；他歇着（4-6 拍）接着拉上一个音；每个音的第三弓是他音阶里的上邻音。
    #[test]
    fn tight_bows_the_note_being_sung() {
        let p = project(FollowMode::Tight);
        let n = crate::clip_notes(&p, 1, 0).unwrap();
        assert_eq!(n.len(), 16);
        let at = |beat: f64| n.iter().find(|x| (x.start.0 - beat).abs() < 1e-9).unwrap().pitch;
        assert_eq!((at(0.0), at(0.5), at(1.0), at(1.5)), (64, 64, 67, 64));
        assert_eq!((at(2.0), at(3.0)), (67, 69));
        assert_eq!(at(4.5), 67, "他歇着的时候接着拉上一个音");
        assert_eq!(at(6.0), 69);
    }

    /// 唱的人自己自由：胡琴换音的时刻跟着他实际落在哪儿。
    #[test]
    fn tight_follows_a_singer_who_is_free() {
        let mut p = project(FollowMode::Tight);
        p.tracks[0].rubato = vec![(0.0, 0.5), (4.0, 2.0), (8.0, 1.0)];
        let n = crate::clip_notes(&p, 1, 0).unwrap();
        // 开头慢：第 2 拍的音落在工程的第 2 拍之后，胡琴在第 2 拍上还拉着第一个音
        assert!(matches!(n.iter().find(|x| (x.start.0 - 2.0).abs() < 1e-9).unwrap().pitch, 64 | 67));
        let first67 = n.iter().find(|x| x.pitch == 67 && x.start.0 > 1.5).unwrap().start.0;
        assert!(first67 > 2.0, "{first67}");
    }

    #[test]
    fn unison_doubles_and_a_missing_track_is_an_error() {
        let mut p = project(FollowMode::Unison);
        p.tracks[1].clips[0].follow.as_mut().unwrap().transpose = -12;
        let n = crate::clip_notes(&p, 1, 0).unwrap();
        assert_eq!(n.iter().map(|x| (x.pitch, x.start.0, x.length.0)).collect::<Vec<_>>(), vec![(52, 0.0, 2.0), (55, 2.0, 2.0), (57, 6.0, 2.0)]);
        p.tracks[1].clips[0].follow.as_mut().unwrap().track = "没有".into();
        assert!(crate::validate_score(&p).is_err());
    }
}
