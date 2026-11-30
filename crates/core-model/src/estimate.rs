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
    word_spans(spoken)
        .into_iter()
        .map(|(a, b)| spoken.chars().skip(a).take(b - a).collect())
        .collect()
}

/// 口语文本 → 词的字符偏移区间 [start, end)，与 `split_words` 同一切法。
/// 标点不占词，只作分隔。
pub fn word_spans(spoken: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut cur: Option<usize> = None;
    for (i, c) in spoken.chars().enumerate() {
        if is_cjk(c) {
            if let Some(a) = cur.take() {
                spans.push((a, i));
            }
            spans.push((i, i + 1));
        } else if c.is_alphanumeric() {
            if cur.is_none() {
                cur = Some(i);
            }
        } else if let Some(a) = cur.take() {
            spans.push((a, i));
        }
    }
    if let Some(a) = cur {
        spans.push((a, spoken.chars().count()));
    }
    spans
}

/// 口语文本里合法的断行偏移：0、文末、每个词的起止。落在词中间的偏移不合法。
pub fn word_boundaries(spoken: &str) -> Vec<usize> {
    let mut out = vec![0, spoken.chars().count()];
    for (a, b) in word_spans(spoken) {
        out.push(a);
        out.push(b);
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// 字幕单行上限（字数）。固定值，不是可调参数：同一部片里字幕行宽必须一致，
/// 否则观众每行都要重新适应（原则 7：可预测比最优重要）。
pub const MAX_SUBTITLE_CHARS: usize = 20;

/// 按断行点把口语文本切成字幕行。断行点是字符偏移；超出范围、重复、未排序的
/// 一律忽略（不报错——断行是呈现层的事，坏数据由字幕检查报，不由加载报）。
pub fn subtitle_lines(spoken: &str, breaks: &[usize]) -> Vec<String> {
    let chars: Vec<char> = spoken.chars().collect();
    let n = chars.len();
    let mut points: Vec<usize> = breaks
        .iter()
        .copied()
        .filter(|b| *b > 0 && *b < n)
        .collect();
    points.sort_unstable();
    points.dedup();
    let mut lines = Vec::new();
    let mut start = 0;
    for b in points {
        lines.push(chars[start..b].iter().collect());
        start = b;
    }
    lines.push(chars[start..].iter().collect());
    lines.retain(|l: &String| !l.is_empty());
    lines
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
    fn word_spans_and_boundaries() {
        // 词中间的偏移不合法：hello 是 0..5，断在 2 是词内
        assert_eq!(word_spans("hello world"), vec![(0, 5), (6, 11)]);
        let b = word_boundaries("hello world");
        assert!(b.contains(&0) && b.contains(&5) && b.contains(&6) && b.contains(&11));
        assert!(!b.contains(&2));
        // 中文每字都是词：任何字间偏移都合法
        assert_eq!(word_spans("数据"), vec![(0, 1), (1, 2)]);
        // 标点不占词：断在标点后合法（上一词已结束）
        assert!(word_boundaries("数据，出来了").contains(&3));
    }

    #[test]
    fn subtitle_lines_split() {
        assert_eq!(
            subtitle_lines("复工之后，订单回来了。", &[5]),
            vec!["复工之后，", "订单回来了。"]
        );
        // 超范围、重复、未排序的断点一律忽略
        assert_eq!(
            subtitle_lines("复工之后，订单回来了。", &[99, 5, 5, 0]),
            vec!["复工之后，", "订单回来了。"]
        );
        // 没有断点 = 一行
        assert_eq!(subtitle_lines("复工之后。", &[]), vec!["复工之后。"]);
        // 词内断点也切（检查层负责报，呈现层不替它藏）
        assert_eq!(subtitle_lines("hello world", &[2]), vec!["he", "llo world"]);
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
