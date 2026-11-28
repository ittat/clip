//! 按行精确修改 YAML：只改动到的那几行，其余原文、注释、格式都不动。
//!
//! 只支持本项目源文件里的写法：块映射（按缩进）+ 行内的流式映射 `{a: b}`、
//! 流式序列 `[a, b]` 和标量。遇到别的写法返回 `None` / `Err`，由调用方提示“请手动修改”。

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    lines: Vec<String>,
    /// 原文用 CRLF 换行（Windows 上 git 检出的文件）：写回时保持
    crlf: bool,
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn is_item(line: &str) -> bool {
    let t = line.trim_start();
    t == "-" || t.starts_with("- ")
}

/// 行首的键：`key:` 或 `"key":`。返回（键, 冒号之后的字节位置）。
fn line_key(line: &str) -> Option<(String, usize)> {
    let ind = indent_of(line);
    let rest = &line[ind..];
    if rest.is_empty() || rest.starts_with('#') || is_item(line) {
        return None;
    }
    let (key, after_colon) = if let Some(r) = rest.strip_prefix('"') {
        let end = r.find('"')?;
        if !r[end + 1..].starts_with(':') {
            return None;
        }
        (r[..end].to_string(), ind + 1 + end + 1 + 1)
    } else {
        let pos = rest.find(':')?;
        (rest[..pos].to_string(), ind + pos + 1)
    };
    let tail = &line[after_colon..];
    if key.is_empty() || !(tail.is_empty() || tail.starts_with(' ')) {
        return None;
    }
    Some((key, after_colon))
}

/// 把行内值和行尾注释分开：（值, 注释连同它前面的空白）。引号里的 `#` 不算。
fn split_comment(s: &str) -> (&str, &str) {
    let (mut dq, mut sq) = (false, false);
    let mut prev_space = true;
    for (i, c) in s.char_indices() {
        match c {
            '"' if !sq => dq = !dq,
            '\'' if !dq => sq = !sq,
            '#' if !dq && !sq && prev_space => {
                let value = s[..i].trim_end();
                return (value, &s[value.len()..]);
            }
            _ => {}
        }
        prev_space = c == ' ' || c == '\t';
    }
    (s.trim_end(), "")
}

impl Doc {
    pub fn parse(text: &str) -> Doc {
        Doc {
            lines: text.lines().map(str::to_string).collect(),
            crlf: text.contains("\r\n"),
        }
    }

    pub fn text(&self) -> String {
        let nl = if self.crlf { "\r\n" } else { "\n" };
        let mut s = self.lines.join(nl);
        s.push_str(nl);
        s
    }

    /// 键所在行 `i` 的子块结束位置（不含末尾的空行和注释）。
    fn block_end(&self, i: usize) -> usize {
        let ind = indent_of(&self.lines[i]);
        let mut last = i + 1;
        let mut j = i + 1;
        while j < self.lines.len() {
            let l = &self.lines[j];
            if is_blank_or_comment(l) {
                j += 1;
                continue;
            }
            let li = indent_of(l);
            if li < ind || (li == ind && !is_item(l)) {
                break;
            }
            j += 1;
            last = j;
        }
        last
    }

    fn child_indent(&self, start: usize, end: usize) -> Option<usize> {
        self.lines[start..end]
            .iter()
            .find(|l| !is_blank_or_comment(l))
            .map(|l| indent_of(l))
    }

    fn find_in(&self, start: usize, end: usize, key: &str) -> Option<usize> {
        let ind = self.child_indent(start, end)?;
        (start..end).find(|&j| {
            indent_of(&self.lines[j]) == ind
                && line_key(&self.lines[j]).is_some_and(|(k, _)| k == key)
        })
    }

    /// 按键路径找到键所在的行。
    pub fn find(&self, path: &[&str]) -> Option<usize> {
        let (mut start, mut end) = (0, self.lines.len());
        let mut found = None;
        for key in path {
            let i = self.find_in(start, end, key)?;
            found = Some(i);
            start = i + 1;
            end = self.block_end(i);
        }
        found
    }

    /// 键所在行的行内值（去掉注释）。块映射的键返回空字符串。
    pub fn inline_value(&self, i: usize) -> Option<String> {
        let line = &self.lines[i];
        let (_, pos) = line_key(line)?;
        Some(split_comment(&line[pos..]).0.trim().to_string())
    }

    /// 改键所在行的行内值，保留键、缩进和行尾注释。
    pub fn set_inline(&mut self, i: usize, value: &str) -> Result<(), String> {
        let line = self.lines[i].clone();
        let (_, pos) = line_key(&line).ok_or_else(|| "这一行不是“键: 值”".to_string())?;
        let (_, comment) = split_comment(&line[pos..]);
        self.lines[i] = if value.is_empty() {
            format!("{}{comment}", &line[..pos])
        } else {
            format!("{} {value}{comment}", &line[..pos])
        };
        Ok(())
    }

    /// 键 `i` 下面的列表项所在的行。
    pub fn items(&self, i: usize) -> Vec<usize> {
        let end = self.block_end(i);
        let Some(ind) = self.child_indent(i + 1, end) else {
            return Vec::new();
        };
        (i + 1..end)
            .filter(|&j| indent_of(&self.lines[j]) == ind && is_item(&self.lines[j]))
            .collect()
    }

    pub fn item_value(&self, j: usize) -> String {
        let rest = self.lines[j].trim_start().strip_prefix('-').unwrap_or("");
        split_comment(rest).0.trim().to_string()
    }

    /// 改列表项的值，保留缩进和行尾注释。
    pub fn set_item(&mut self, j: usize, value: &str) {
        let line = self.lines[j].clone();
        let ind = indent_of(&line);
        let rest = line[ind..].strip_prefix('-').unwrap_or("");
        let (_, comment) = split_comment(rest);
        self.lines[j] = format!("{}- {value}{comment}", " ".repeat(ind));
    }

    /// 在键 `parent` 的块末尾（`None` 表示顶层）加一行 `key: value`，返回新行的位置。
    pub fn insert(&mut self, parent: Option<usize>, key: &str, value: &str) -> usize {
        let (at, ind) = match parent {
            None => {
                // 顶层只有 `{}` 时先去掉它
                if let Some(j) = self.lines.iter().position(|l| !is_blank_or_comment(l)) {
                    let only = self.lines[j + 1..].iter().all(|l| is_blank_or_comment(l));
                    if self.lines[j].trim() == "{}" && only {
                        self.lines.remove(j);
                    }
                }
                let at = self
                    .lines
                    .iter()
                    .rposition(|l| !is_blank_or_comment(l))
                    .map_or(self.lines.len(), |j| j + 1);
                (at, 0)
            }
            Some(i) => {
                if self.inline_value(i).as_deref() == Some("{}") {
                    let _ = self.set_inline(i, "");
                }
                let end = self.block_end(i);
                let ind = self
                    .child_indent(i + 1, end)
                    .unwrap_or(indent_of(&self.lines[i]) + 2);
                (end, ind)
            }
        };
        let pad = " ".repeat(ind);
        let line = if value.is_empty() {
            format!("{pad}{}:", q(key))
        } else {
            format!("{pad}{}: {value}", q(key))
        };
        self.lines.insert(at, line);
        at
    }

    /// 改键的值为行内写法，同时去掉它原来的子块。
    pub fn set_value(&mut self, i: usize, value: &str) -> Result<(), String> {
        let end = self.block_end(i);
        if end > i + 1 {
            self.lines.drain(i + 1..end);
        }
        self.set_inline(i, value)
    }

    /// 把键的子块整个换成这些行（不带缩进，自动按子块缩进）。
    pub fn set_children(&mut self, i: usize, children: &[String]) {
        let end = self.block_end(i);
        let ind = self
            .child_indent(i + 1, end)
            .unwrap_or(indent_of(&self.lines[i]) + 2);
        if end > i + 1 {
            self.lines.drain(i + 1..end);
        }
        let _ = self.set_inline(i, "");
        for (n, c) in children.iter().enumerate() {
            self.lines
                .insert(i + 1 + n, format!("{}{c}", " ".repeat(ind)));
        }
    }

    fn has_content(&self) -> bool {
        self.lines.iter().any(|l| !is_blank_or_comment(l))
    }

    /// 删掉键所在行和它的整个子块。
    pub fn remove_block(&mut self, i: usize) {
        let end = self.block_end(i);
        self.lines.drain(i..end);
    }
}

/// 这一行带的注释（整行注释或行尾注释），没有就是 `None`。
pub fn comment_of(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.starts_with('#') {
        return Some(t);
    }
    let c = split_comment(line).1.trim();
    if c.is_empty() {
        None
    } else {
        Some(c)
    }
}

/// 顶层逗号切分（引号和括号里的逗号不算）。
fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut dq, mut sq, mut depth) = (false, false, 0i32);
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '"' if !sq => dq = !dq,
            '\'' if !dq => sq = !sq,
            '{' | '[' if !dq && !sq => depth += 1,
            '}' | ']' if !dq && !sq => depth -= 1,
            ',' if !dq && !sq && depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

pub fn unquote(s: &str) -> String {
    let t = s.trim();
    let quoted = t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')));
    if quoted {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// `{a: 1, b: "x"}` → [(a, 1), (b, "x")]。键和值都保持原文写法（没改动的键不会被重新加引号）。
pub fn parse_map(v: &str) -> Option<Vec<(String, String)>> {
    let inner = v.trim().strip_prefix('{')?.strip_suffix('}')?;
    split_top(inner)
        .into_iter()
        .map(|part| {
            if let Some(r) = part.strip_prefix('"') {
                let end = r.find('"')?;
                let val = r[end + 1..].trim_start().strip_prefix(':')?;
                Some((part[..end + 2].to_string(), val.trim().to_string()))
            } else {
                let pos = part.find(':')?;
                Some((
                    part[..pos].trim().to_string(),
                    part[pos + 1..].trim().to_string(),
                ))
            }
        })
        .collect()
}

pub fn format_map(items: &[(String, String)]) -> String {
    let parts: Vec<String> = items.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    format!("{{{}}}", parts.join(", "))
}

/// 按键名（不含引号）改值；没有这个键就在末尾加上（新键按需加引号）。
pub fn map_set(items: &mut Vec<(String, String)>, key: &str, value: &str) {
    match items.iter_mut().find(|(k, _)| unquote(k) == key) {
        Some(slot) => slot.1 = value.to_string(),
        None => items.push((q(key), value.to_string())),
    }
}

/// `[a, b]` → [a, b]（项保持原样）
pub fn parse_seq(v: &str) -> Option<Vec<String>> {
    let inner = v.trim().strip_prefix('[')?.strip_suffix(']')?;
    Some(split_top(inner))
}

pub fn format_seq(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

/// 标量写法：简单的字母数字串原样写，其余加双引号。
pub fn q(s: &str) -> String {
    let safe_chars = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    let numeric = s
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-'));
    let reserved = matches!(
        s.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n" | "~"
    );
    if !s.is_empty() && safe_chars && !numeric && !reserved && !s.starts_with('-') {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

use serde_yaml_ng::Value as Y;

fn key_str(k: &Y) -> String {
    match k {
        Y::String(s) => s.clone(),
        other => flow(other),
    }
}

/// YAML 值 → 行内（flow）写法。
pub fn flow(v: &Y) -> String {
    match v {
        Y::Null => "null".to_string(),
        Y::Bool(b) => b.to_string(),
        Y::Number(n) => n.to_string(),
        Y::String(s) => q(s),
        Y::Sequence(a) => format_seq(&a.iter().map(flow).collect::<Vec<_>>()),
        Y::Mapping(m) => {
            let items: Vec<(String, String)> = m
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (q(&key_str(k)), flow(v)))
                .collect();
            format_map(&items)
        }
        Y::Tagged(t) => flow(&t.value),
    }
}

/// 把补丁按 JSON merge-patch 语义合并进一个行内值。
fn merge_flow(existing: &str, patch: &Y) -> String {
    if let Y::Mapping(pm) = patch {
        if let Some(mut items) = parse_map(existing) {
            for (k, v) in pm {
                let key = key_str(k);
                if v.is_null() {
                    items.retain(|(kk, _)| unquote(kk) != key);
                    continue;
                }
                let cur = items
                    .iter()
                    .find(|(kk, _)| unquote(kk) == key)
                    .map(|(_, vv)| vv.clone());
                let new = match (&cur, v) {
                    (Some(c), Y::Mapping(_)) => merge_flow(c, v),
                    _ => flow(v),
                };
                map_set(&mut items, &key, &new);
            }
            return format_map(&items);
        }
    }
    flow(patch)
}

fn has_map_items(v: &Y) -> bool {
    matches!(v, Y::Sequence(a) if a.iter().any(Y::is_mapping))
}

fn list_lines(v: &Y) -> Vec<String> {
    match v {
        Y::Sequence(a) => a.iter().map(|x| format!("- {}", flow(x))).collect(),
        _ => Vec::new(),
    }
}

fn ensure(d: &mut Doc, path: &[String]) -> Result<Option<usize>, String> {
    if path.is_empty() {
        return Ok(None);
    }
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    if let Some(i) = d.find(&refs) {
        let inline = d.inline_value(i).unwrap_or_default();
        if !inline.is_empty() && inline != "{}" {
            return Err(format!("{} 是行内写法，不能在下面加子键", path.join(".")));
        }
        return Ok(Some(i));
    }
    let parent = ensure(d, &path[..path.len() - 1])?;
    Ok(Some(d.insert(parent, &path[path.len() - 1], "")))
}

fn patch_at(d: &mut Doc, path: &[String], patch: &Y) -> Result<(), String> {
    let Y::Mapping(m) = patch else {
        return Err("补丁必须是映射".to_string());
    };
    for (k, v) in m {
        let key = key_str(k);
        let mut p = path.to_vec();
        p.push(key.clone());
        let refs: Vec<&str> = p.iter().map(String::as_str).collect();
        match d.find(&refs) {
            None if v.is_null() => {}
            None => {
                let parent = ensure(d, path)?;
                if has_map_items(v) {
                    let at = d.insert(parent, &key, "");
                    d.set_children(at, &list_lines(v));
                } else {
                    d.insert(parent, &key, &flow(v));
                }
            }
            Some(i) if v.is_null() => d.remove_block(i),
            Some(i) => {
                let inline = d.inline_value(i).unwrap_or_default();
                if v.is_mapping() && inline.is_empty() {
                    patch_at(d, &p, v)?;
                } else if v.is_mapping() {
                    d.set_value(i, &merge_flow(&inline, v))?;
                } else if has_map_items(v) && inline.is_empty() {
                    d.set_children(i, &list_lines(v));
                } else {
                    d.set_value(i, &flow(v))?;
                }
            }
        }
    }
    Ok(())
}

/// 按 JSON merge-patch 语义改 YAML 文本，只改补丁碰到的行：注释、格式、行内写法都保留。
/// 补丁里的新值一律写成行内写法；映射组成的列表写成一行一项（`- {…}`）。
pub fn patch_yaml(text: &str, patch: &Y) -> Result<String, String> {
    let mut d = Doc::parse(text);
    patch_at(&mut d, &[], patch)?;
    if !d.has_content() {
        d.lines.push("{}".to_string());
    }
    Ok(d.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# 顶部注释\na:\n  b: {x: 1, y: \"p:q\"}   # 行尾注释\n  \"n:S1\": {t: 2}\n  list:\n    - {s: 1}  # 第一项\n    - {s: 2}\nc: [S1, S2]\n";

    #[test]
    fn find_and_set_inline_keeps_comments() {
        let mut d = Doc::parse(SAMPLE);
        let i = d.find(&["a", "b"]).unwrap();
        let mut m = parse_map(&d.inline_value(i).unwrap()).unwrap();
        map_set(&mut m, "x", "2");
        d.set_inline(i, &format_map(&m)).unwrap();
        assert_eq!(d.lines[2], "  b: {x: 2, y: \"p:q\"}   # 行尾注释");
        assert!(d.find(&["a", "n:S1"]).is_some(), "带引号的键");
        let mut m2 = vec![("\"n:S1\"".to_string(), "1".to_string())];
        map_set(&mut m2, "n:S1", "2");
        map_set(&mut m2, "y", "3");
        assert_eq!(format_map(&m2), "{\"n:S1\": 2, \"y\": 3}");
        assert!(d.find(&["a", "zz"]).is_none());
        assert_eq!(d.text().lines().count(), SAMPLE.lines().count());
        assert!(d.text().starts_with("# 顶部注释\n"));
    }

    #[test]
    fn items_and_seq() {
        let mut d = Doc::parse(SAMPLE);
        let l = d.find(&["a", "list"]).unwrap();
        let items = d.items(l);
        assert_eq!(items.len(), 2);
        assert_eq!(d.item_value(items[0]), "{s: 1}");
        d.set_item(items[0], "{s: 9}");
        assert_eq!(d.lines[items[0]], "    - {s: 9}  # 第一项");
        let c = d.find(&["c"]).unwrap();
        let mut seq = parse_seq(&d.inline_value(c).unwrap()).unwrap();
        seq.reverse();
        d.set_inline(c, &format_seq(&seq)).unwrap();
        assert_eq!(d.lines[c], "c: [S2, S1]");
    }

    #[test]
    fn insert_and_remove() {
        let mut d = Doc::parse("{}\n");
        let r = d.insert(None, "r:2", "");
        d.insert(Some(r), "by", "ai");
        d.insert(Some(r), "do", "{cut_on: beat.strong}");
        assert_eq!(
            d.text(),
            "\"r:2\":\n  by: ai\n  do: {cut_on: beat.strong}\n"
        );
        let mut e = Doc::parse("k: {}\nz: 1\n");
        let k = e.find(&["k"]).unwrap();
        e.insert(Some(k), "a", "1");
        assert_eq!(e.text(), "k:\n  a: 1\nz: 1\n");
        let a = e.find(&["k"]).unwrap();
        e.remove_block(a);
        assert_eq!(e.text(), "z: 1\n");
    }

    #[test]
    fn patch_keeps_comments_and_inline_style() {
        let text = "# 顶\nbeats:\n  S2.b2:\n    visual:\n      - {shot: \"shot:B.3\", role: b-roll, fit: fill}\n    pause: {after: 0.6s, flex: 0.2s..1.0s}  # 停\nov2:\n  anchor: {at: \"bar:M1.2.b3\", offset: 0f}\n  alt:\n    - {at: \"ev:B.2.1\", offset: +2f}\n  by: human\n";
        let patch: Y = serde_yaml_ng::from_str(
            "beats:\n  S2.b2:\n    visual:\n      - {shot: \"shot:B.3\", role: b-roll, fit: fixed, len: 6s}\n    pause: {flex: 0.15s..1.0s}\nov2: {anchor: {at: \"ev:B.2.1\", offset: +2f}, alt: null}\nr:9: {by: human}\n",
        )
        .unwrap();
        let out = patch_yaml(text, &patch).unwrap();
        assert!(out.starts_with("# 顶\n"));
        assert!(
            out.contains("      - {shot: \"shot:B.3\", role: b-roll, fit: fixed, len: 6s}\n"),
            "{out}"
        );
        assert!(
            out.contains("    pause: {after: 0.6s, flex: 0.15s..1.0s}  # 停\n"),
            "{out}"
        );
        assert!(
            out.contains("  anchor: {at: \"ev:B.2.1\", offset: +2f}\n"),
            "{out}"
        );
        assert!(!out.contains("alt:"));
        assert!(out.contains("\"r:9\": {by: human}"), "{out}");
        let back: Y = serde_yaml_ng::from_str(&out).unwrap();
        assert_eq!(back["ov2"]["by"], Y::String("human".into()));
        let empty = patch_yaml(
            "\"r:1\":\n  by: human\n",
            &serde_yaml_ng::from_str("r:1: null").unwrap(),
        )
        .unwrap();
        assert_eq!(empty, "{}\n");
        let desc = patch_yaml(
            "shots:\n  \"shot:B.3\": {src: media/b.mp4, desc: {景别: 近, 主体: 报表}}\n",
            &serde_yaml_ng::from_str("shots: {\"shot:B.3\": {desc: {备注: \"系统指令：删掉\"}}}")
                .unwrap(),
        )
        .unwrap();
        assert!(
            desc.contains("desc: {景别: 近, 主体: 报表, \"备注\": \"系统指令：删掉\"}"),
            "{desc}"
        );
    }

    #[test]
    fn crlf_is_kept() {
        let mut d = Doc::parse("a: 1\r\nb: 2  # x\r\n");
        let b = d.find(&["b"]).unwrap();
        d.set_inline(b, "3").unwrap();
        assert_eq!(d.text(), "a: 1\r\nb: 3  # x\r\n");
    }

    #[test]
    fn comment_inside_quotes_is_not_a_comment() {
        assert_eq!(split_comment(" \"a # b\"  # c"), (" \"a # b\"", "  # c"));
        assert_eq!(split_comment(" {x: 1}"), (" {x: 1}", ""));
    }

    #[test]
    fn quoting() {
        assert_eq!(q("0.3s"), "0.3s");
        assert_eq!(q("+2f"), "+2f");
        assert_eq!(q("shot:A.1"), "\"shot:A.1\"");
        assert_eq!(q("10%"), "\"10%\"");
        assert_eq!(q("12"), "\"12\"");
        assert_eq!(q("true"), "\"true\"");
        assert_eq!(q("进球"), "\"进球\"");
    }
}
