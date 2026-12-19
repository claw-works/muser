#!/usr/bin/env python3
"""汉字的声调表：crates/muser-core/src/hanzi_tone.txt（说唱照字的声调定音高用）。

字和读音照 crates/muser-cli/src/hanzi.txt（一个字的几个读音，头一个最常见），声调从 Unicode 的 Unihan 数据库查：
kMandarin（最常用的读音）、kXHC1983（《现代汉语词典》里的各个读音）、kHanyuPinyin（《汉语大字典》）。
一个读音有几个调的（发 fā / fà），kMandarin 和 kXHC1983 里有的都列出来，kMandarin 的在前。轻声写 5。

用法：下载 https://www.unicode.org/Public/UCD/latest/ucd/Unihan.zip ，解出 Unihan_Readings.txt，然后
    python3 scripts/hanzi_tones.py path/to/Unihan_Readings.txt
Unihan 的数据 © Unicode, Inc.，照 Unicode License v3 使用（https://www.unicode.org/license.txt）。"""
import re, sys, unicodedata, collections
MARKS = {"\u0304": 1, "\u0301": 2, "\u030c": 3, "\u0300": 4}
def split(p):
    """带调号的拼音 → (不带调的, 调)。ü 写成 v（和 hanzi.txt 一样）。"""
    tone, out = 5, []
    for ch in unicodedata.normalize("NFD", p.strip().lower()):
        if ch in MARKS: tone = MARKS[ch]
        elif ch == "\u0308": out[-1] = "v"
        else: out.append(ch)
    return "".join(out), tone
src = sys.argv[1] if len(sys.argv) > 1 else "Unihan_Readings.txt"
found = collections.defaultdict(list)   # 字 → [(读音, 调)]，先 kMandarin，再 kXHC1983，再 kHanyuPinyin
rows = {"kMandarin": {}, "kXHC1983": {}, "kHanyuPinyin": {}}
for line in open(src, encoding="utf-8"):
    if line.startswith("#") or not line.strip(): continue
    cp, field, value = line.rstrip("\n").split("\t")
    if field in rows: rows[field][chr(int(cp[2:], 16))] = value
for field in ("kMandarin", "kXHC1983", "kHanyuPinyin"):
    for ch, value in rows[field].items():
        for item in value.split():
            for p in item.split(":")[-1].split(","):
                if p and not p[0].isdigit(): found[ch].append(split(p))
modern = collections.defaultdict(list)
for field in ("kMandarin", "kXHC1983"):
    for ch, value in rows[field].items():
        for item in value.split():
            for p in item.split(":")[-1].split(","):
                if p and not p[0].isdigit(): modern[ch].append(split(p))
out, missing, n = [], [], 0
for line in open("crates/muser-cli/src/hanzi.txt", encoding="utf-8"):
    parts = line.split()
    if len(parts) < 2: continue
    ch, readings = parts[0], parts[1:]
    toned = []
    for r in readings:
        # 这个读音的各个调：现代的两处（kMandarin、《现代汉语词典》）里有的都列上，最常用的在前；那两处没有才去《汉语大字典》里找一个
        tones = []
        for (p, t) in modern.get(ch, []):
            if p == r and t not in tones: tones.append(t)
        if not tones:
            tone = next((t for (p, t) in found.get(ch, []) if p == r), None)
            if tone is None: missing.append((ch, r)); tone = found[ch][0][1] if found.get(ch) else 1
            tones = [tone]
        toned.extend(f"{r}{t}" for t in tones)
    out.append(f"{ch} {' '.join(toned)}"); n += 1
open("crates/muser-core/src/hanzi_tone.txt", "w", encoding="utf-8").write("\n".join(out) + "\n")
print(n, "characters;", len(missing), "readings not found in Unihan (given the character's first tone):", "".join(c + "(" + r + ")" for c, r in missing[:40]))
