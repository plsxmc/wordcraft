//! The two heading clean-up tools ported from the user's Word VBA template:
//! `tools.applyHeadingStyles` reads a manual numbering prefix at the start of each paragraph and
//! puts the document's own heading style on it; `tools.cleanManualNumbering` removes such a prefix
//! only from paragraphs that are headings or carry automatic numbering. Both are document-wide and
//! deliberately conservative: tables, fields, TOC paragraphs and ordinary body numbering are left
//! alone.

use serde_json::{Value, json};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::ParaProps;
use wordcraft_doc::{Path, Pos, StoryRef};

use crate::{CmdResult, CommandSpec, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Prefix {
    /// UTF-8 byte length of the prefix, including trailing spaces.
    bytes: usize,
    /// `None` means a recognised single-number prefix such as `1、` that is not a heading.
    level: Option<u8>,
    /// Index into `FORM_NAMES` for the report.
    form: u8,
}

const FORM_NAMES: [&str; 15] = [
    "",
    "第X章/第X篇/第X部分",
    "第X节",
    "（一）括号中文编号",
    "（1）括号数字编号",
    "一、中文数字+顿号",
    "X.Y（两段数字）",
    "X.Y.Z（三段数字）",
    "X.Y.Z.W（四段数字）",
    "五段数字编号",
    "六段数字编号",
    "七段数字编号",
    "八段数字编号",
    "九段数字编号",
    "1、/1.（单段数字）",
];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("tools.applyHeadingStyles", "Apply Heading Styles", "View › Macros", apply_heading_styles)
            .params("{} → {newHeadings, releveled, unchanged, setBody, skipped, forms}"),
        CommandSpec::new("tools.cleanManualNumbering", "Clean Manual Numbering", "View › Macros", clean_manual_numbering)
            .params("{} → {cleaned, checked, skipped, forms}"),
    ]
}

fn form_counts() -> Value {
    json!(FORM_NAMES.iter().skip(1).map(|name| (name.to_string(), json!(0))).collect::<serde_json::Map<_, _>>())
}

fn bump(forms: &mut Value, form: u8) {
    if let Some(name) = FORM_NAMES.get(form as usize) {
        if let Some(v) = forms.get_mut(*name) {
            *v = json!(v.as_u64().unwrap_or(0) + 1);
        }
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\u{3000}' | '\t' | '\u{000B}' | '\u{00A0}')
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

fn is_chinese_numeral(c: char) -> bool {
    matches!(c, '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十' | '百')
}

fn skip_spaces(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && is_space(chars[i]) {
        i += 1;
    }
    i
}

fn byte_at(chars: &[char], text: &str, at: usize) -> usize {
    if at >= chars.len() {
        text.len()
    } else {
        text.char_indices().nth(at).map_or(text.len(), |(b, _)| b)
    }
}

/// Recognise the same manual prefixes as the VBA template. A prefix may have leading spaces and
/// trailing spaces; both are part of what `cleanManualNumbering` removes.
fn parse_prefix(text: &str) -> Option<Prefix> {
    let chars: Vec<char> = text.chars().collect();
    let i = skip_spaces(&chars, 0);
    if i >= chars.len() {
        return None;
    }
    let make = |end: usize, level: Option<u8>, form: u8| Prefix { bytes: byte_at(&chars, text, end), level, form };

    // 第X章 / 第X篇 / 第X部分 → 1；第X节 → 2.
    if chars[i] == '第' {
        let mut j = i + 1;
        while j < chars.len() && (is_digit(chars[j]) || is_chinese_numeral(chars[j])) {
            j += 1;
        }
        if j > i + 1 {
            if j + 1 < chars.len() && chars[j] == '部' && chars[j + 1] == '分' {
                return Some(make(skip_spaces(&chars, j + 2), Some(1), 1));
            }
            if j < chars.len() && matches!(chars[j], '章' | '篇') {
                return Some(make(skip_spaces(&chars, j + 1), Some(1), 1));
            }
            if j < chars.len() && chars[j] == '节' {
                return Some(make(skip_spaces(&chars, j + 1), Some(2), 2));
            }
        }
    }

    // （一）→ 2；（1）→ 3. Both half-width and full-width parentheses are accepted.
    if matches!(chars[i], '（' | '(') && i + 2 < chars.len() {
        let (close, form) = if chars[i] == '（' { ('）', 3) } else { (')', 4) };
        if chars[i + 2] == close {
            if is_chinese_numeral(chars[i + 1]) {
                return Some(make(skip_spaces(&chars, i + 3), Some(2), form));
            }
            if is_digit(chars[i + 1]) {
                return Some(make(skip_spaces(&chars, i + 3), Some(3), form));
            }
        }
    }

    // 一、→ 1. The single Arabic-number form is handled below as "not a heading".
    if is_chinese_numeral(chars[i]) {
        let mut j = i;
        while j < chars.len() && is_chinese_numeral(chars[j]) {
            j += 1;
        }
        if j < chars.len() && chars[j] == '、' {
            return Some(make(skip_spaces(&chars, j + 1), Some(1), 5));
        }
    }

    // 1.1 → 2, 1.1.1 → 3, … up to nine dot-separated numbers. A single number followed by 、/. is
    // recognised only so the clean-up macro can remove it; it never becomes a heading.
    if is_digit(chars[i]) {
        let mut j = i;
        let mut segments = 0u8;
        let mut last_end = j;
        loop {
            let start = j;
            while j < chars.len() && is_digit(chars[j]) {
                j += 1;
            }
            if j == start || j - start > 3 {
                break;
            }
            segments += 1;
            last_end = j;
            if j < chars.len() && matches!(chars[j], '.' | '．') {
                j += 1;
            } else {
                break;
            }
            if segments >= 9 {
                break;
            }
        }
        j = last_end;
        if segments >= 2 {
            if j < chars.len()
                && matches!(chars[j], '.' | '．')
                && (j + 1 >= chars.len() || !is_digit(chars[j + 1]))
            {
                j += 1;
            }
            let level = segments.min(9);
            return Some(make(skip_spaces(&chars, j), Some(level), 4 + level));
        }
        if segments == 1 && j < chars.len() {
            let sep = chars[j];
            let single = sep == '、'
                || ((sep == '.' || sep == '．') && (j + 1 >= chars.len() || !is_digit(chars[j + 1])));
            if single {
                return Some(make(skip_spaces(&chars, j + 1), None, 14));
            }
        }
    }
    None
}

fn has_field(p: &wordcraft_doc::Paragraph) -> bool {
    p.objects.iter().any(|o| matches!(o, InlineObject::Field { .. } | InlineObject::FieldStart { .. } | InlineObject::FieldEnd))
}

fn style_name(s: &Session, id: &str) -> String {
    s.doc.styles.get(id).map_or_else(|| id.to_string(), |st| st.name.clone())
}

fn skip_para(s: &Session, path: &Path) -> bool {
    if path.cell().is_some() {
        return true;
    }
    let Some(p) = s.doc.para(StoryRef::Body, path) else { return true };
    if has_field(p) {
        return true;
    }
    let resolved = s.doc.styles.resolve_para(&p.props);
    let name = style_name(s, &resolved.style);
    resolved.style.to_ascii_lowercase().starts_with("toc")
        || name.to_ascii_lowercase().starts_with("toc")
        || name.contains("目录")
}

fn is_heading(s: &Session, p: &wordcraft_doc::Paragraph) -> bool {
    let resolved = s.doc.styles.resolve_para(&p.props);
    if resolved.outline_level.is_some_and(|l| l < 9) {
        return true;
    }
    let name = style_name(s, &resolved.style);
    resolved.style.starts_with("Heading")
        || resolved.style.starts_with("标题")
        || name.to_ascii_lowercase().starts_with("heading")
        || name.starts_with("标题")
}

fn set_style(s: &mut Session, path: &Path, id: &str) {
    let linked = s
        .doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .numbering
        .is_some_and(|n| n.num != 0);
    let Ok(p) = s.doc.para_mut(StoryRef::Body, path) else { return };
    p.props.style = Some(id.to_string());
    // As with the navigation-pane promote/demote commands, a style-linked list owns the number;
    // direct numbering would produce a second, contradictory number.
    if (linked || id == "Normal" || id.starts_with("Heading") || id.starts_with("标题"))
        && p.props.numbering.is_some_and(|n| n.num != 0)
    {
        p.props.numbering = None;
    }
    p.touch();
}

fn apply_heading_styles(s: &mut Session, _v: &Value) -> CmdResult {
    let mut forms = form_counts();
    let mut new_headings = 0u64;
    let mut releveled = 0u64;
    let mut unchanged = 0u64;
    let mut set_body = 0u64;
    let mut skipped = 0u64;

    let paths = s.doc.para_paths(StoryRef::Body);
    for path in paths {
        if skip_para(s, &path) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let heading = is_heading(s, p);
        let prefix = parse_prefix(&p.text);
        let target_level = prefix.and_then(|x| x.level).filter(|l| (1..=9).contains(l));
        if let Some(level) = target_level {
            let Some(id) = super::nav::heading_style_id(s, level) else {
                skipped += 1;
                continue;
            };
            let current = s.doc.styles.resolve_para(&p.props).style;
            if heading && current == id {
                unchanged += 1;
            } else {
                set_style(s, &path, &id);
                if heading {
                    releveled += 1;
                } else {
                    new_headings += 1;
                }
                bump(&mut forms, prefix.expect("level implies a prefix").form);
            }
        } else if heading {
            unchanged += 1;
        } else {
            set_style(s, &path, "Normal");
            set_body += 1;
            if let Some(prefix) = prefix {
                bump(&mut forms, prefix.form);
            }
        }
    }

    s.status = format!("Heading styles applied: {new_headings} new, {releveled} releveled, {set_body} body");
    Ok(json!({
        "newHeadings": new_headings,
        "releveled": releveled,
        "unchanged": unchanged,
        "setBody": set_body,
        "skipped": skipped,
        "forms": forms,
    }))
}

fn clean_manual_numbering(s: &mut Session, _v: &Value) -> CmdResult {
    let mut forms = form_counts();
    let mut cleaned = 0u64;
    let mut checked = 0u64;
    let mut skipped = 0u64;

    let paths = s.doc.para_paths(StoryRef::Body);
    for path in paths {
        if skip_para(s, &path) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let auto = s.doc.styles.resolve_para(&p.props).numbering.is_some_and(|n| n.num != 0);
        if !is_heading(s, p) && !auto {
            continue;
        }
        checked += 1;
        let Some(prefix) = parse_prefix(&p.text) else { continue };
        if prefix.bytes == 0 || prefix.bytes >= p.text.len() {
            continue;
        }
        let from = Pos { story: StoryRef::Body, path: path.clone(), off: 0 };
        let to = Pos { story: StoryRef::Body, path: path.clone(), off: prefix.bytes };
        s.doc.delete_range(&from, &to)?;
        cleaned += 1;
        bump(&mut forms, prefix.form);
    }

    s.status = format!("Manual numbering cleaned: {cleaned} paragraphs");
    Ok(json!({"cleaned": cleaned, "checked": checked, "skipped": skipped, "forms": forms}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{Document, Path};

    fn session(text: &str) -> Session {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": text})).unwrap();
        s
    }

    fn texts(s: &Session) -> Vec<String> {
        s.doc
            .para_paths(StoryRef::Body)
            .into_iter()
            .filter_map(|p| s.doc.para(StoryRef::Body, &p).map(|p| p.text.clone()))
            .collect()
    }

    fn style(s: &Session, i: usize) -> String {
        s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &Path::top(i)).unwrap().props).style
    }

    #[test]
    fn parses_all_document_number_forms() {
        let cases = [
            ("第一章 概述", Some(1), 1),
            ("第一部分 总则", Some(1), 1),
            ("第三节 范围", Some(2), 2),
            ("（一）总体要求", Some(2), 3),
            ("(1) 范围", Some(3), 4),
            ("十一、总体要求", Some(1), 5),
            ("1.1 范围", Some(2), 6),
            ("1.1.1 细节", Some(3), 7),
            ("1.1.1.1 细节", Some(4), 8),
            ("1、普通编号", None, 14),
            ("3. 普通编号", None, 14),
        ];
        for (text, level, form) in cases {
            let p = parse_prefix(text).unwrap_or_else(|| panic!("no prefix in {text:?}"));
            assert_eq!(p.level, level, "level for {text:?}");
            assert_eq!(p.form, form, "form for {text:?}");
            assert!(text.get(p.bytes..).is_some(), "prefix byte length must land on a char boundary: {text:?}");
        }
        assert!(parse_prefix("正文内容").is_none());
        assert!(parse_prefix("2026 年计划").is_none());
    }

    #[test]
    fn applies_heading_styles_by_manual_number() {
        let mut s = session("第一章 概述\n1.1 范围\n1.1.1 细节\n正文内容\n1、普通编号");
        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["newHeadings"], json!(3), "{r}");
        assert_eq!(r["setBody"], json!(2), "{r}");
        assert_eq!([style(&s, 0), style(&s, 1), style(&s, 2)], ["Heading1", "Heading2", "Heading3"]);
        assert_eq!(style(&s, 3), "Normal");
        assert_eq!(style(&s, 4), "Normal");

        let again = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(again["unchanged"], json!(3), "{again}");
        assert_eq!(again["setBody"], json!(2), "{again}");
        assert_eq!(again["newHeadings"], json!(0), "{again}");
    }

    #[test]
    fn corrects_an_existing_heading_level_and_uses_existing_styles() {
        let mut s = session("第一章 概述\n1.1 范围\n正文内容");
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        let before: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();

        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["releveled"], json!(1), "{r}");
        assert_eq!(style(&s, 1), "Heading2");
        let after: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert_eq!(before, after, "no style was created");
    }

    #[test]
    fn cleans_manual_numbers_only_from_headings_and_numbered_paragraphs() {
        let mut s = session("第一章 概述\n第一章 已有标题\n普通 1、正文\n第三节 范围\n正文结尾");
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 3, "off": 0}, "focus": {"block": 3, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["checked"], json!(2), "{r}");
        assert_eq!(r["cleaned"], json!(2), "{r}");
        assert_eq!(
            texts(&s),
            ["第一章 概述", "已有标题", "普通 1、正文", "范围", "正文结尾"],
            "body numbering and non-heading text must be left alone"
        );
        assert_eq!(style(&s, 1), "Heading1");
        assert_eq!(style(&s, 3), "Heading2");
    }

    #[test]
    fn skips_tables_fields_and_toc_paragraphs() {
        let mut s = session("第一章 正文\n第一章 目录\n");
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("TOC1".into());
        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["skipped"], json!(1), "{r}");
        assert_eq!(style(&s, 0), "Heading1");
        assert_eq!(style(&s, 1), "TOC1");
        assert!(super::skip_para(&s, &Path::top(1)));
    }
}
