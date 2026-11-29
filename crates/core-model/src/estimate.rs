//! 旁白时长估算：文本改过、锁文件还没重合成时，按旧语速估算新句长。
//!
//! 纯函数，无 IO、无浮点。锁文件只记录真实合成过的结果，估算值不写回锁文件，
//! 由编译时现算（见 core-compile 的 `voice_timing`）。

/// 旁白文本里的标记：`{注定|zhu4ding4}` 是注音，`[停0.3]` 是停顿。估算时长时只算真正要说的字。
pub fn spoken_text(text: &str) -> String {
    let mut out = String::new();
    let mut it = text.chars();
    while let Some(c) = it.next() {
        match c {
            '{' => {
                let mut saw_bar = false;
                for d in it.by_ref() {
                    if d == '|' {
                        saw_bar = true;
                        break;
                    }
                    if d == '}' {
                        break;
                    }
                    out.push(d);
                }
                if saw_bar {
                    for d in it.by_ref() {
                        if d == '}' {
                            break;
                        }
                    }
                }
            }
            '[' => {
                for d in it.by_ref() {
                    if d == ']' {
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// 是不是汉字/假名/韩文：这类字按字切词；其余按空白和标点切。
/// 注意：`。`、`、`这类 CJK 标点不是字母数字，不能算词。
fn is_cjk(c: char) -> bool {
    c.is_alphanumeric()
        && matches!(
            c as u32,
            0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F | 0xAC00..=0xD7A3
        )
}

/// 口语文本 → 词：中文按字，英文按空白切，标点不算词。
pub fn split_words(spoken: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for c in spoken.chars() {
        if is_cjk(c) {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            words.push(c.to_string());
        } else if c.is_alphanumeric() {
            cur.push(c);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// 按旧语速估算新句长：旧句总时长 / 旧句字数 → 新句字数。返回（新句长，逐词 [t0, t1)）。
/// 词边界按字数比例分，保证单调递增、落在句长内；每词至少 1 flick。
pub fn estimate_words(old_dur: i64, old_chars: i64, words: &[String]) -> (i64, Vec<(i64, i64)>) {
    if words.is_empty() {
        return (0, Vec::new());
    }
    let new_chars: i64 = words.iter().map(|w| w.chars().count() as i64).sum();
    let n = words.len() as i64;
    let mut dur = if old_chars > 0 {
        old_dur * new_chars / old_chars
    } else {
        old_dur
    };
    if dur < n {
        dur = n;
    }
    let mut bounds = Vec::new();
    let mut before = 0i64;
    for w in words {
        bounds.push(dur * before / new_chars);
        before += w.chars().count() as i64;
    }
    bounds.push(dur);
    for i in 1..bounds.len() {
        if bounds[i] <= bounds[i - 1] {
            bounds[i] = bounds[i - 1] + 1;
        }
    }
    let spans = bounds.windows(2).map(|b| (b[0], b[1])).collect::<Vec<_>>();
    (dur, spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_stripped() {
        assert_eq!(
            spoken_text("其实，这个计划从一开始就{注定|zhu4ding4}失败了。[停0.3]"),
            "其实，这个计划从一开始就注定失败了。"
        );
        assert_eq!(spoken_text("没有标记"), "没有标记");
    }

    #[test]
    fn words_split() {
        assert_eq!(
            split_words("数据显示，三年里没有一项指标达标。"),
            vec![
                "数", "据", "显", "示", "三", "年", "里", "没", "有", "一", "项", "指", "标", "达",
                "标"
            ]
        );
        assert_eq!(
            split_words("hello world 2026"),
            vec!["hello", "world", "2026"]
        );
    }

    #[test]
    fn estimate_scales_and_stays_monotonic() {
        // 旧句 15 字 3.2s，新句 13 字 → 约 2.77s
        let words: Vec<String> = "数据出来了没有一项指标达标"
            .chars()
            .map(|c| c.to_string())
            .collect();
        let (dur, spans) = estimate_words(2_257_920_000, 15, &words);
        assert_eq!(dur, 2_257_920_000 * 13 / 15);
        assert_eq!(spans.len(), 13);
        let mut prev = 0;
        for (t0, t1) in &spans {
            assert!(*t0 >= prev && *t1 > *t0 && *t1 <= dur);
            prev = *t1;
        }
        assert_eq!(prev, dur);
    }
}
