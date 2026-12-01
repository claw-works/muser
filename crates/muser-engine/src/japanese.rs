//! 内置歌声唱日语：假名 / 罗马字 → 一拍一拍的音（mora）→ 声母 + 元音。
//!
//! 日语一个假名（或一个拗音：きゃ、しゅ）唱一拍，五个元音，辅音不多，比普通话、英语都简单。
//! 歌词可以直接写假名（平假名、片假名都行，不用设语言），也可以写罗马字（平文式：shi chi tsu fu ji，训令式 si ti tu hu zi 也认；
//! 要在声部上写 `"language": "japanese"`，不然 ha、ni、shi 这些会被当成拼音）。
//! 一个音符上写几拍（`ワン`、`きょう`）就把这个音符等分；`ー`（长音）接着唱前一个元音；`っ`（促音）是一拍的停顿；`ん` 是哼着的鼻音。
//!
//! 交给歌声引擎的写法是 `ja:<罗马字的一拍>`（[`MARK`]），[`crate::singer::syllable`] 认这个前缀。

use crate::singer::{Coda, Manner, Onset, Place, Syllable, Vowel};

/// 已经拆好的一拍前面的记号。
pub const MARK: &str = "ja:";
/// 促音（っ）：这一拍不出声。
pub const STOP: &str = "cl";
/// 长音（ー）：接着唱前一拍的元音。
pub const LONG: &str = "-";

/// 平假名 → 罗马字（一拍）。
const KANA: &[(&str, &str)] = &[
    ("きゃ", "kya"),
    ("きゅ", "kyu"),
    ("きょ", "kyo"),
    ("ぎゃ", "gya"),
    ("ぎゅ", "gyu"),
    ("ぎょ", "gyo"),
    ("しゃ", "sha"),
    ("しゅ", "shu"),
    ("しょ", "sho"),
    ("しぇ", "she"),
    ("じゃ", "ja"),
    ("じゅ", "ju"),
    ("じょ", "jo"),
    ("じぇ", "je"),
    ("ちゃ", "cha"),
    ("ちゅ", "chu"),
    ("ちょ", "cho"),
    ("ちぇ", "che"),
    ("ぢゃ", "ja"),
    ("ぢゅ", "ju"),
    ("ぢょ", "jo"),
    ("にゃ", "nya"),
    ("にゅ", "nyu"),
    ("にょ", "nyo"),
    ("ひゃ", "hya"),
    ("ひゅ", "hyu"),
    ("ひょ", "hyo"),
    ("びゃ", "bya"),
    ("びゅ", "byu"),
    ("びょ", "byo"),
    ("ぴゃ", "pya"),
    ("ぴゅ", "pyu"),
    ("ぴょ", "pyo"),
    ("みゃ", "mya"),
    ("みゅ", "myu"),
    ("みょ", "myo"),
    ("りゃ", "rya"),
    ("りゅ", "ryu"),
    ("りょ", "ryo"),
    ("ふぁ", "fa"),
    ("ふぃ", "fi"),
    ("ふぇ", "fe"),
    ("ふぉ", "fo"),
    ("てぃ", "ti"),
    ("でぃ", "di"),
    ("とぅ", "tu"),
    ("どぅ", "du"),
    ("うぃ", "wi"),
    ("うぇ", "we"),
    ("うぉ", "wo"),
    ("ゔぁ", "va"),
    ("ゔぃ", "vi"),
    ("ゔぇ", "ve"),
    ("ゔぉ", "vo"),
    ("つぁ", "tsa"),
    ("つぉ", "tso"),
    ("あ", "a"),
    ("い", "i"),
    ("う", "u"),
    ("え", "e"),
    ("お", "o"),
    ("か", "ka"),
    ("き", "ki"),
    ("く", "ku"),
    ("け", "ke"),
    ("こ", "ko"),
    ("が", "ga"),
    ("ぎ", "gi"),
    ("ぐ", "gu"),
    ("げ", "ge"),
    ("ご", "go"),
    ("さ", "sa"),
    ("し", "shi"),
    ("す", "su"),
    ("せ", "se"),
    ("そ", "so"),
    ("ざ", "za"),
    ("じ", "ji"),
    ("ず", "zu"),
    ("ぜ", "ze"),
    ("ぞ", "zo"),
    ("た", "ta"),
    ("ち", "chi"),
    ("つ", "tsu"),
    ("て", "te"),
    ("と", "to"),
    ("だ", "da"),
    ("ぢ", "ji"),
    ("づ", "zu"),
    ("で", "de"),
    ("ど", "do"),
    ("な", "na"),
    ("に", "ni"),
    ("ぬ", "nu"),
    ("ね", "ne"),
    ("の", "no"),
    ("は", "ha"),
    ("ひ", "hi"),
    ("ふ", "fu"),
    ("へ", "he"),
    ("ほ", "ho"),
    ("ば", "ba"),
    ("び", "bi"),
    ("ぶ", "bu"),
    ("べ", "be"),
    ("ぼ", "bo"),
    ("ぱ", "pa"),
    ("ぴ", "pi"),
    ("ぷ", "pu"),
    ("ぺ", "pe"),
    ("ぽ", "po"),
    ("ま", "ma"),
    ("み", "mi"),
    ("む", "mu"),
    ("め", "me"),
    ("も", "mo"),
    ("や", "ya"),
    ("ゆ", "yu"),
    ("よ", "yo"),
    ("ら", "ra"),
    ("り", "ri"),
    ("る", "ru"),
    ("れ", "re"),
    ("ろ", "ro"),
    ("わ", "wa"),
    ("を", "o"),
    ("ん", "n"),
    ("ゔ", "vu"),
    ("っ", STOP),
    ("ー", LONG),
    ("ぁ", "a"),
    ("ぃ", "i"),
    ("ぅ", "u"),
    ("ぇ", "e"),
    ("ぉ", "o"),
    ("ゃ", "ya"),
    ("ゅ", "yu"),
    ("ょ", "yo"),
];

/// 罗马字里的辅音写法（长的在前）→ 平文式。
const SPELL: &[(&str, &str)] = &[
    ("sy", "sh"),
    ("ty", "ch"),
    ("zy", "j"),
    ("jy", "j"),
    ("dy", "j"),
    ("cy", "ch"),
    ("ky", "ky"),
    ("gy", "gy"),
    ("ny", "ny"),
    ("hy", "hy"),
    ("by", "by"),
    ("py", "py"),
    ("my", "my"),
    ("ry", "ry"),
    ("sh", "sh"),
    ("ch", "ch"),
    ("ts", "ts"),
    ("k", "k"),
    ("g", "g"),
    ("s", "s"),
    ("z", "z"),
    ("j", "j"),
    ("t", "t"),
    ("d", "d"),
    ("n", "n"),
    ("h", "h"),
    ("f", "f"),
    ("b", "b"),
    ("p", "p"),
    ("m", "m"),
    ("y", "y"),
    ("r", "r"),
    ("l", "r"),
    ("w", "w"),
    ("v", "v"),
];

fn is_kana(c: char) -> bool {
    ('\u{3041}'..='\u{3096}').contains(&c) || ('\u{30a1}'..='\u{30fa}').contains(&c) || c == 'ー'
}

/// 片假名 → 平假名（码位差 0x60）。
fn hira(c: char) -> char {
    if ('\u{30a1}'..='\u{30f6}').contains(&c) {
        char::from_u32(c as u32 - 0x60).unwrap_or(c)
    } else {
        c
    }
}

/// 全是假名（和长音符号）？
pub fn is_kana_text(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty() && t.chars().all(is_kana)
}

/// 一段假名或罗马字 → 一拍一拍的罗马字（促音 [`STOP`]、长音 [`LONG`]）。认不出来的返回 None。
pub fn morae(text: &str) -> Option<Vec<String>> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    if is_kana_text(t) {
        let chars: Vec<char> = t.chars().map(hira).collect();
        let mut i = 0;
        while i < chars.len() {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let one: String = chars[i..=i].iter().collect();
            if let Some((_, r)) = KANA.iter().find(|(k, _)| *k == two) {
                out.push((*r).to_string());
                i += 2;
            } else if let Some((_, r)) = KANA.iter().find(|(k, _)| *k == one) {
                out.push((*r).to_string());
                i += 1;
            } else {
                return None;
            }
        }
        return Some(out);
    }
    // 罗马字：一拍一拍地读——（辅音）+ 元音；后面不是元音、y 的 n 是 ん；两个一样的辅音（kk、tt、ss、pp）前一个是促音。
    let s: Vec<char> = t.to_lowercase().chars().filter(|c| c.is_ascii_alphabetic() || *c == '-' || *c == '\'').collect();
    let vowel = |c: char| "aiueo".contains(c);
    let mut i = 0;
    while i < s.len() {
        let rest: String = s[i..].iter().collect();
        if s[i] == '-' {
            out.push(LONG.into());
            i += 1;
        } else if s[i] == '\'' {
            i += 1;
        } else if vowel(s[i]) {
            out.push(s[i].to_string());
            i += 1;
        } else if rest == STOP || rest.starts_with("xtsu") || rest.starts_with("xtu") || s[i] == 'q' {
            out.push(STOP.into());
            i += if s[i] == 'q' {
                1
            } else if rest.starts_with("xtsu") {
                4
            } else if rest.starts_with("xtu") {
                3
            } else {
                2
            };
        } else if s[i] == 'n' && (i + 1 == s.len() || !(vowel(s[i + 1]) || s[i + 1] == 'y')) {
            out.push("n".into());
            i += if s.get(i + 1) == Some(&'n') && s.get(i + 2).is_none_or(|c| !vowel(*c) && *c != 'y') { 2 } else { 1 };
        } else if i + 1 < s.len() && s[i] == s[i + 1] && !vowel(s[i]) {
            out.push(STOP.into());
            i += 1;
        } else {
            let (from, to) = SPELL.iter().find(|(k, _)| rest.starts_with(k))?;
            let v = *s.get(i + from.len())?;
            if !vowel(v) {
                return None;
            }
            // 训令式：si ti tu hu zi di du → shi chi tsu fu ji ji zu
            let mora = match (*to, v) {
                ("s", 'i') => "shi".into(),
                ("t", 'i') => "chi".into(),
                ("t", 'u') => "tsu".into(),
                ("h", 'u') => "fu".into(),
                ("z", 'i') | ("d", 'i') => "ji".into(),
                ("d", 'u') => "zu".into(),
                (c, v) => format!("{c}{v}"),
            };
            out.push(mora);
            i += from.len() + 1;
        }
    }
    Some(out)
}

/// 罗马字的一拍 → 平假名（音源里一条录音的名字、录字页上显示的字）。促音是 っ，长音是 ー。
pub fn hiragana(mora: &str) -> Option<&'static str> {
    KANA.iter().find(|(k, r)| *r == mora && !"ぁぃぅぇぉゃゅょをぢづ".contains(k)).map(|(k, _)| *k)
}

/// 一段假名 → 一拍一拍的平假名（促音、长音也在里面）。不是假名返回 None。
pub fn kana_morae(text: &str) -> Option<Vec<&'static str>> {
    if !is_kana_text(text) {
        return None;
    }
    morae(text)?.iter().map(|m| hiragana(m)).collect()
}

/// 一拍（平假名）的声母是哪一类（给录字页量"元音从哪儿算起"用）：清辅音、带声的（嗓子一直在振动）、没有声母。
/// 返回 (清, 浊)：都不是就是元音开头 / ん。
pub fn onset_kind(kana: &str) -> (bool, bool) {
    let Some(m) = morae(kana).filter(|m| m.len() == 1).and_then(|m| m.into_iter().next()) else { return (false, false) };
    if m == "n" {
        return (false, false);
    }
    let c = m.trim_end_matches(|c: char| "aiueo".contains(c));
    let unvoiced = ["k", "s", "sh", "t", "ch", "ts", "h", "f", "p", "ky", "hy", "py"].contains(&c);
    let voiced = ["g", "z", "j", "d", "n", "b", "m", "r", "v", "w", "y", "gy", "ny", "by", "my", "ry"].contains(&c);
    (unvoiced, voiced)
}

/// 整张日语的拍表（录字页的清单）：清音、浊音、半浊音、拗音，再加外来语常用的几个。按行排，同一行的连着录。
pub fn table() -> Vec<&'static str> {
    const ROWS: &[&str] = &[
        "あ い う え お",
        "か き く け こ",
        "さ し す せ そ",
        "た ち つ て と",
        "な に ぬ ね の",
        "は ひ ふ へ ほ",
        "ま み む め も",
        "や ゆ よ",
        "ら り る れ ろ",
        "わ ん",
        "が ぎ ぐ げ ご",
        "ざ じ ず ぜ ぞ",
        "だ で ど",
        "ば び ぶ べ ぼ",
        "ぱ ぴ ぷ ぺ ぽ",
        "きゃ きゅ きょ",
        "しゃ しゅ しょ",
        "ちゃ ちゅ ちょ",
        "にゃ にゅ にょ",
        "ひゃ ひゅ ひょ",
        "みゃ みゅ みょ",
        "りゃ りゅ りょ",
        "ぎゃ ぎゅ ぎょ",
        "じゃ じゅ じょ",
        "びゃ びゅ びょ",
        "ぴゃ ぴゅ ぴょ",
        "ふぁ ふぃ ふぇ ふぉ",
        "てぃ でぃ とぅ どぅ",
        "しぇ じぇ ちぇ",
        "うぃ うぇ うぉ",
        "ゔぁ ゔぃ ゔ ゔぇ ゔぉ",
        "つぁ つぉ",
    ];
    ROWS.iter().flat_map(|r| r.split(' ')).collect()
}

/// 录的歌声音源唱日语：假名的歌词拆成一拍一拍，每拍写成平假名（音源里录音的名字）；一个音符上写了几拍就把它等分，
/// 长音（ー）改成接着唱（`+`），促音（っ）那一拍去掉。别的歌词（拼音、音源自己的别名）原样不动。
pub fn spread_kana(notes: &[muser_core::Note]) -> Vec<muser_core::Note> {
    let mut out = Vec::with_capacity(notes.len());
    for n in notes {
        let Some(list) = n.lyric.as_deref().and_then(kana_morae).filter(|l| !l.is_empty()) else {
            out.push(n.clone());
            continue;
        };
        let each = n.length.0 / list.len() as f64;
        for (k, m) in list.iter().enumerate() {
            if *m == "っ" {
                continue;
            }
            let mut x = n.clone();
            x.start = muser_core::Beats(n.start.0 + k as f64 * each);
            x.length = muser_core::Beats(each);
            x.lyric = Some(if *m == "ー" { "+".to_string() } else { (*m).to_string() });
            if k > 0 {
                x.breath = false;
                x.slide = false;
            }
            if k + 1 < list.len() {
                x.slide_out = false;
                x.fall = 0.0;
            }
            out.push(x);
        }
    }
    out
}

/// 罗马字的一拍 → 音节。促音、长音不是音节（渲染器处理），返回 None。
pub fn syllable(mora: &str) -> Option<Syllable> {
    use Manner::{Affricate, Fricative, Glide, Lateral, Nasal, Stop};
    use Place::{Alveolar, Dental, Labial, Palatal, Velar};
    let m = mora.trim();
    if m == STOP || m == LONG || m.is_empty() {
        return None;
    }
    if m == "n" {
        // ん：闭着嘴（或舌头抵着）哼一拍
        return Some(Syllable::single(Vowel::Hum));
    }
    let v = match m.chars().last()? {
        'a' => Vowel::A,
        'i' => Vowel::I,
        'u' => Vowel::Ju,
        'e' => Vowel::Je,
        'o' => Vowel::Jo,
        _ => return None,
    };
    let c = &m[..m.len() - 1];
    let on = |place, manner, voice| Onset { place, manner, voice };
    // 清塞音 k t p：日语的送气比普通话的 k t p 轻、比 g d b 重——用送气的那一种；浊塞音 g d b：声带一直振动。
    let (onset, medial) = match c {
        "" => (Onset::NONE, false),
        "k" => (on(Velar, Stop { aspirated: true }, false), false),
        "g" => (on(Velar, Stop { aspirated: false }, true), false),
        "s" => (on(Dental, Fricative, false), false),
        "sh" => (on(Palatal, Fricative, false), false),
        "z" => (on(Dental, Fricative, true), false),
        "j" => (on(Palatal, Affricate { aspirated: false }, true), false),
        "t" => (on(Alveolar, Stop { aspirated: true }, false), false),
        "ch" => (on(Palatal, Affricate { aspirated: true }, false), false),
        "ts" => (on(Dental, Affricate { aspirated: true }, false), false),
        "d" => (on(Alveolar, Stop { aspirated: false }, true), false),
        "n" => (on(Alveolar, Nasal, false), false),
        "h" => (on(Velar, Fricative, false), false),
        "f" => (on(Labial, Fricative, false), false),
        "b" => (on(Labial, Stop { aspirated: false }, true), false),
        "p" => (on(Labial, Stop { aspirated: true }, false), false),
        "m" => (on(Labial, Nasal, false), false),
        // ら行：舌尖在上齿龈上弹一下，最接近的是很短的 l
        "r" => (on(Alveolar, Lateral, false), false),
        "v" => (on(Labial, Fricative, true), false),
        "y" => (Onset::NONE, true),
        "w" => return Some(Syllable::glide(Vowel::U, v)),
        "ky" => (on(Velar, Stop { aspirated: true }, false), true),
        "gy" => (on(Velar, Stop { aspirated: false }, true), true),
        "ny" => (on(Alveolar, Nasal, false), true),
        "hy" => (on(Palatal, Fricative, false), false),
        "by" => (on(Labial, Stop { aspirated: false }, true), true),
        "py" => (on(Labial, Stop { aspirated: true }, false), true),
        "my" => (on(Labial, Nasal, false), true),
        "ry" => (on(Alveolar, Lateral, false), true),
        _ => return None,
    };
    let _ = Glide;
    let mut syl = if medial && v != Vowel::I { Syllable::glide(Vowel::I, v) } else { Syllable::single(v) };
    syl.onset = onset;
    syl.coda = Coda::None;
    Some(syl)
}

/// 一条歌声音轨的音符：日语的歌词（假名；`japanese` 为 true 时罗马字也算）拆成一拍一拍——一个音符上写了几拍就把它等分，
/// 长音（ー）改成接着唱（`+`），促音（っ）那一拍去掉（留出停顿），其余的写成 `ja:<一拍>` 交给歌声引擎。别的歌词原样不动。
pub fn spread(notes: &[muser_core::Note], japanese: bool) -> Vec<muser_core::Note> {
    let mut out = Vec::with_capacity(notes.len());
    for n in notes {
        let text = n.lyric.as_deref().map(str::trim).unwrap_or("");
        let list = if text.is_empty() || text == "+" || text.starts_with(MARK) || !(japanese || is_kana_text(text)) { None } else { morae(text) };
        let Some(list) = list.filter(|l| !l.is_empty()) else {
            out.push(n.clone());
            continue;
        };
        let each = n.length.0 / list.len() as f64;
        for (k, m) in list.iter().enumerate() {
            if m == STOP {
                continue;
            }
            let mut x = n.clone();
            x.start = muser_core::Beats(n.start.0 + k as f64 * each);
            x.length = muser_core::Beats(each);
            x.lyric = Some(if m == LONG { "+".to_string() } else { format!("{MARK}{m}") });
            if k > 0 {
                x.breath = false;
                x.slide = false;
            }
            if k + 1 < list.len() {
                x.slide_out = false;
                x.fall = 0.0;
            }
            out.push(x);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(text: &str) -> Vec<String> {
        morae(text).unwrap()
    }

    #[test]
    fn kana_and_romaji_split_into_the_same_morae() {
        assert_eq!(m("ワンピース"), ["wa", "n", "pi", "-", "su"]);
        assert_eq!(m("どらごんぼーる"), ["do", "ra", "go", "n", "bo", "-", "ru"]);
        assert_eq!(m("きょう"), ["kyo", "u"]);
        assert_eq!(m("ポケット"), ["po", "ke", "cl", "to"]);
        assert_eq!(m("ジョジョ"), ["jo", "jo"]);
        assert_eq!(m("フェアリーテイル"), ["fe", "a", "ri", "-", "te", "i", "ru"]);
        assert_eq!(m("wanpiisu"), ["wa", "n", "pi", "i", "su"]);
        assert_eq!(m("poketto"), ["po", "ke", "cl", "to"]);
        assert_eq!(m("kyou"), ["kyo", "u"]);
        assert_eq!(m("konnichiwa"), ["ko", "n", "ni", "chi", "wa"]);
        assert_eq!(m("sinzyuku"), ["shi", "n", "ju", "ku"]);
        assert_eq!(m("tu"), ["tsu"]);
        assert!(morae("hello!").is_none() || morae("xq").is_none());
    }

    #[test]
    fn a_mora_is_a_consonant_and_one_of_five_vowels() {
        let ka = syllable("ka").unwrap();
        assert_eq!((ka.onset.place, ka.vowels[0], ka.n), (Place::Velar, Vowel::A, 1));
        assert!(syllable("ga").unwrap().onset.voice && !ka.onset.voice);
        assert_eq!(syllable("shi").unwrap().onset.place, Place::Palatal);
        assert_eq!(syllable("tsu").unwrap().vowels[0], Vowel::Ju);
        let kyo = syllable("kyo").unwrap();
        assert_eq!((kyo.n, kyo.vowels[0], kyo.vowels[1], kyo.medial), (2, Vowel::I, Vowel::Jo, true));
        assert_eq!(syllable("n").unwrap().vowels[0], Vowel::Hum);
        assert!(syllable("cl").is_none() && syllable("-").is_none());
        // 歌声引擎认 ja: 开头的
        assert_eq!(crate::singer::syllable("ja:shi").vowels[0], Vowel::I);
        assert_eq!(crate::singer::syllable("ja:he").vowels[0], Vowel::Je);
    }

    #[test]
    fn the_table_is_every_mora_once_and_each_reads_back() {
        let t = table();
        assert!((115..=140).contains(&t.len()), "{} morae", t.len());
        let mut seen = std::collections::HashSet::new();
        for k in &t {
            assert!(seen.insert(*k), "{k} twice");
            let m = morae(k).unwrap();
            assert_eq!(m.len(), 1, "{k} is one mora");
            assert_eq!(hiragana(&m[0]), Some(*k), "{k} → {} → back", m[0]);
            assert!(syllable(&m[0]).is_some(), "{k} ({}) can be sung", m[0]);
        }
        assert_eq!(kana_morae("ワンピース").unwrap(), ["わ", "ん", "ぴ", "ー", "す"]);
        assert_eq!(onset_kind("か"), (true, false));
        assert_eq!(onset_kind("が"), (false, true));
        assert_eq!(onset_kind("あ"), (false, false));
        assert_eq!(onset_kind("ん"), (false, false));
        let mut n = muser_core::Note::new(60, 0.0, 2.0);
        n.lyric = Some("ポケット".into());
        let got: Vec<String> = spread_kana(&[n]).iter().map(|x| x.lyric.clone().unwrap()).collect();
        assert_eq!(got, ["ぽ", "け", "と"]);
    }

    #[test]
    fn a_note_with_several_morae_is_divided() {
        let mut n = muser_core::Note::new(60, 0.0, 2.0);
        n.lyric = Some("ポケット".into());
        let out = spread(&[n], false);
        let got: Vec<(f64, &str)> = out.iter().map(|x| (x.start.0, x.lyric.as_deref().unwrap())).collect();
        // 四拍：ぽ け っ と，促音那一拍空着
        assert_eq!(got, [(0.0, "ja:po"), (0.5, "ja:ke"), (1.5, "ja:to")]);
        let mut n = muser_core::Note::new(60, 0.0, 1.0);
        n.lyric = Some("ha".into());
        assert_eq!(spread(std::slice::from_ref(&n), false)[0].lyric.as_deref(), Some("ha"), "没设日语：罗马字不动（它也是拼音）");
        assert_eq!(spread(&[n], true)[0].lyric.as_deref(), Some("ja:ha"));
    }
}
