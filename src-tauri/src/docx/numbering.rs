//! Visible labels for numbered paragraphs. Original OOXML offsets are kept until
//! the import has finished resolving images, equations and script runs.
use super::{DocxError, DocxLimits, DocxResult, Paragraph, ValidatedPackage};
use quick_xml::{events::Event, reader::NsReader};
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::HashMap;

const MAX_NUMBERING_XML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STYLES_XML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NUMBERING_LEVEL_ENTRIES: usize = 65_536;

#[derive(Deserialize)]
struct Val {
    #[serde(rename = "@val")]
    value: String,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct NumPr {
    num_id: Option<Val>,
    ilvl: Option<Val>,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Props {
    num_pr: NumPr,
    p_style: Option<Val>,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Properties {
    p_pr: Props,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Style {
    #[serde(rename = "@styleId")]
    id: String,
    #[serde(rename = "@type", default)]
    kind: Option<String>,
    #[serde(rename = "@default")]
    default_style: Option<String>,
    based_on: Option<Val>,
    #[serde(default)]
    r_pr: RunProperties,
    #[serde(default)]
    p_pr: Props,
}
#[derive(Default, Deserialize)]
struct RunProperties {
    u: Option<Underline>,
    b: Option<OnOff>,
    strike: Option<OnOff>,
    i: Option<OnOff>,
    vanish: Option<OnOff>,
    #[serde(rename = "vertAlign")]
    script: Option<Val>,
}
#[derive(Deserialize)]
struct Underline {
    #[serde(rename = "@val", default)]
    value: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RPrDefault {
    r_pr: RunProperties,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DocDefaults {
    r_pr_default: RPrDefault,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Styles {
    doc_defaults: DocDefaults,
    #[serde(rename = "style", default)]
    styles: Vec<Style>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Level {
    #[serde(rename = "@ilvl")]
    index: usize,
    start: Option<Val>,
    num_fmt: Option<Val>,
    lvl_text: Option<Val>,
    lvl_restart: Option<Val>,
    suff: Option<Val>,
    is_lgl: Option<OnOff>,
}
#[derive(Deserialize)]
struct OnOff {
    #[serde(rename = "@val")]
    value: Option<String>,
}
#[derive(Deserialize)]
struct Abstract {
    #[serde(rename = "@abstractNumId")]
    id: String,
    #[serde(rename = "lvl", default)]
    levels: Vec<Level>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Override {
    #[serde(rename = "@ilvl")]
    index: usize,
    start_override: Option<Val>,
    lvl: Option<Level>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Instance {
    #[serde(rename = "@numId")]
    id: String,
    abstract_num_id: Val,
    #[serde(rename = "lvlOverride", default)]
    overrides: Vec<Override>,
}
#[derive(Deserialize, Default)]
struct Definitions {
    #[serde(rename = "abstractNum", default)]
    abstracts: Vec<Abstract>,
    #[serde(rename = "num", default)]
    nums: Vec<Instance>,
}
#[derive(Deserialize)]
struct Rel {
    #[serde(rename = "@Type")]
    kind: String,
    #[serde(rename = "@Target")]
    target: String,
    #[serde(rename = "@TargetMode")]
    mode: Option<String>,
}
#[derive(Deserialize, Default)]
struct Rels {
    #[serde(rename = "Relationship", default)]
    items: Vec<Rel>,
}

fn invalid(message: impl std::fmt::Display) -> DocxError {
    DocxError::xml("word/numbering.xml", 0, message.to_string())
}
fn decode<T: DeserializeOwned>(xml: &[u8]) -> DocxResult<T> {
    super::xml::validate_safe_xml(xml, "word/numbering.xml", &DocxLimits::default())?;
    quick_xml::de::from_reader(xml).map_err(invalid)
}

/// 预检 `word/styles.xml` 的独立体积上限与 XML 安全性后再反序列化，防止超大样式表导致内存膨胀。
fn decode_styles(xml: &[u8], part_name: &str, limits: &DocxLimits) -> DocxResult<Styles> {
    let effective_limit = limits.max_xml_part_bytes.min(MAX_STYLES_XML_BYTES);
    let styles_limits = DocxLimits {
        max_xml_part_bytes: effective_limit,
        ..limits.clone()
    };
    super::xml::validate_safe_xml(xml, part_name, &styles_limits)?;
    quick_xml::de::from_reader(xml).map_err(invalid)
}

/// 流式预检 `word/numbering.xml` 的体积、嵌套深度、DOCTYPE 与 `<lvl>`/`<lvlOverride>` 总条目上限，
/// 防止海量无效或冗余编号层级节点引发反序列化膨胀与解析卡顿。
fn decode_numbering_definitions(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<Definitions> {
    let effective_limit = limits.max_xml_part_bytes.min(MAX_NUMBERING_XML_BYTES);
    if xml.len() as u64 > effective_limit {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit: effective_limit,
            actual: xml.len() as u64,
        });
    }

    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut level_entries = 0usize;
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {part_name}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                if matches!(start.local_name().as_ref(), b"lvl" | b"lvlOverride") {
                    level_entries = level_entries.saturating_add(1);
                    if level_entries > MAX_NUMBERING_LEVEL_ENTRIES {
                        return Err(DocxError::LimitExceeded {
                            resource: format!("numbering level entries in {part_name}"),
                            limit: MAX_NUMBERING_LEVEL_ENTRIES as u64,
                            actual: level_entries as u64,
                        });
                    }
                }
            }
            Event::Empty(ref start) => {
                if matches!(start.local_name().as_ref(), b"lvl" | b"lvlOverride") {
                    level_entries = level_entries.saturating_add(1);
                    if level_entries > MAX_NUMBERING_LEVEL_ENTRIES {
                        return Err(DocxError::LimitExceeded {
                            resource: format!("numbering level entries in {part_name}"),
                            limit: MAX_NUMBERING_LEVEL_ENTRIES as u64,
                            actual: level_entries as u64,
                        });
                    }
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    part_name,
                    reader.buffer_position(),
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    quick_xml::de::from_reader(xml).map_err(invalid)
}

fn related(rels: &Rels, role: &str) -> DocxResult<Option<String>> {
    let mut names = rels.items.iter().filter(|r| {
        [
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/",
            "http://purl.oclc.org/ooxml/officeDocument/relationships/",
        ]
        .iter()
        .any(|base| r.kind.strip_prefix(base) == Some(role))
    });
    let Some(rel) = names.next() else {
        return Ok(None);
    };
    if names.next().is_some()
        || rel
            .mode
            .as_deref()
            .is_some_and(|m| !m.eq_ignore_ascii_case("Internal"))
    {
        return Err(invalid("编号或样式关系重复或不可用"));
    }
    let path = if let Some(rooted) = rel.target.strip_prefix('/') {
        rooted.to_owned()
    } else {
        format!("word/{}", rel.target)
    };
    if path.contains(['\\', ':', '?', '#', '%'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(invalid("编号或样式关系路径无效"));
    }
    Ok(Some(path))
}

pub(super) fn number(n: i32, fmt: &str) -> DocxResult<String> {
    match fmt {
        "decimal" | "arabic" => Ok(n.to_string()),
        "chineseCounting" if (0..10_000).contains(&n) => {
            let digits = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
            if n == 0 {
                return Ok(digits[0].to_string());
            }
            let mut label = String::new();
            let mut zero = false;
            for (place, unit) in [(1000, "千"), (100, "百"), (10, "十"), (1, "")] {
                let digit = (n / place % 10) as usize;
                if digit == 0 {
                    zero = !label.is_empty();
                    continue;
                }
                if zero {
                    label.push(digits[0]);
                    zero = false;
                }
                if !(place == 10 && digit == 1 && label.is_empty()) {
                    label.push(digits[digit]);
                }
                label.push_str(unit);
            }
            Ok(label)
        }
        "decimalZero" => Ok(format!("{n:02}")),
        "none" | "bullet" => Ok(String::new()),
        "upperLetter" | "lowerLetter" if n > 0 => {
            let mut value = n;
            let mut s = String::new();
            while value > 0 {
                value -= 1;
                s.insert(0, (b'A' + (value % 26) as u8) as char);
                value /= 26;
            }
            Ok(if fmt == "lowerLetter" {
                s.to_lowercase()
            } else {
                s
            })
        }
        "upperRoman" | "lowerRoman" if (1..4000).contains(&n) => {
            let mut value = n;
            let mut s = String::new();
            for (amount, digit) in [
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ] {
                while value >= amount {
                    s.push_str(digit);
                    value -= amount;
                }
            }
            Ok(if fmt == "lowerRoman" {
                s.to_lowercase()
            } else {
                s
            })
        }
        _ => Err(invalid(format!(
            "自动编号格式 {fmt} 无法可靠还原，请将该列表转换为可见文字后导入。"
        ))),
    }
}

fn document_relationships(package: &mut ValidatedPackage<'_>) -> DocxResult<Rels> {
    let rels_part = "word/_rels/document.xml.rels";
    Ok(
        if package
            .inspection()
            .parts
            .iter()
            .any(|p| p.name == rels_part)
        {
            decode(package.xml_part(rels_part)?)?
        } else {
            Rels::default()
        },
    )
}

/// OOXML 字符样式相对段落样式的 toggle 属性增量语义。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum ToggleEffect {
    #[default]
    Unset,
    Toggle,
    ExplicitOn,
    ExplicitOff,
}

impl ToggleEffect {
    fn compose(self, enabled: bool) -> Self {
        if !enabled {
            Self::ExplicitOff
        } else {
            match self {
                Self::Unset => Self::Toggle,
                Self::Toggle => Self::Unset,
                Self::ExplicitOff => Self::ExplicitOn,
                Self::ExplicitOn => Self::ExplicitOff,
            }
        }
    }

    pub(super) fn apply_to(self, paragraph_value: bool) -> bool {
        match self {
            Self::Unset => paragraph_value,
            Self::Toggle => !paragraph_value,
            Self::ExplicitOn => true,
            Self::ExplicitOff => false,
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(super) struct RunStyle {
    pub underline: Option<String>,
    pub bold: Option<bool>,
    pub strike: Option<bool>,
    pub italic: Option<bool>,
    pub hidden: Option<bool>,
    pub script: Option<String>,
    pub italic_effect: ToggleEffect,
    pub hidden_effect: ToggleEffect,
    pub bold_effect: ToggleEffect,
    pub strike_effect: ToggleEffect,
}

pub(super) const DEFAULT_CHARACTER: &str = "\0default-character";

#[derive(Debug, Default)]
pub(super) struct RunVisibility {
    pub direct: Option<bool>,
    pub inherited: Option<bool>,
    pub style: Option<String>,
}

impl RunVisibility {
    pub fn hidden(&self, styles: &HashMap<String, RunStyle>, paragraph: Option<&str>) -> bool {
        if self.style.is_none()
            && let Some(inherited) = self.inherited
        {
            return self.direct.unwrap_or(inherited);
        }
        let base = self.inherited.unwrap_or_else(|| {
            styles
                .get(paragraph.unwrap_or(""))
                .or_else(|| styles.get(""))
                .and_then(|p| p.hidden)
                .unwrap_or(false)
        });
        self.direct.unwrap_or_else(|| {
            styles
                .get(self.style.as_deref().unwrap_or(DEFAULT_CHARACTER))
                .map_or(base, |s| s.hidden_effect.apply_to(base))
        })
    }
}

pub(super) fn on_off(value: Option<&str>) -> bool {
    !matches!(value, Some("0" | "false" | "off"))
}

pub(super) fn run_styles(
    package: &mut ValidatedPackage<'_>,
) -> DocxResult<HashMap<String, RunStyle>> {
    let Some(path) = related(&document_relationships(package)?, "styles")? else {
        return Ok(HashMap::new());
    };
    let limits = package.limits().clone();
    let definitions = decode_styles(
        package.xml_part_limited(&path, MAX_STYLES_XML_BYTES)?,
        &path,
        &limits,
    )?;
    let default_r_pr = &definitions.doc_defaults.r_pr_default.r_pr;
    let default_run = RunStyle {
        underline: default_r_pr
            .u
            .as_ref()
            .map(|u| u.value.clone().unwrap_or_else(|| "single".into())),
        bold: default_r_pr.b.as_ref().map(|v| on_off(v.value.as_deref())),
        strike: default_r_pr
            .strike
            .as_ref()
            .map(|v| on_off(v.value.as_deref())),
        italic: default_r_pr.i.as_ref().map(|v| on_off(v.value.as_deref())),
        hidden: default_r_pr
            .vanish
            .as_ref()
            .map(|v| on_off(v.value.as_deref())),
        script: default_r_pr.script.as_ref().map(|v| v.value.clone()),
        ..Default::default()
    };
    let styles: HashMap<_, _> = definitions
        .styles
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();
    let mut resolved = HashMap::new();
    resolved.insert(String::new(), default_run.clone());
    for def in &definitions.styles {
        let mut chain = Vec::new();
        let mut current = Some(def);
        while let Some(style) = current {
            if chain.len() >= 32 || chain.iter().any(|s: &&Style| s.id == style.id) {
                break;
            }
            chain.push(style);
            current = style
                .based_on
                .as_ref()
                .and_then(|v| styles.get(v.value.as_str()).copied());
        }
        let is_character_style = def.kind.as_deref() == Some("character");
        let mut run = if is_character_style {
            // 字符样式叠加在段落样式之上，不重复继承 docDefaults，仅保留相对增量语义。
            RunStyle::default()
        } else {
            default_run.clone()
        };
        for style in chain.into_iter().rev() {
            if let Some(u) = &style.r_pr.u {
                run.underline = Some(u.value.clone().unwrap_or_else(|| "single".into()));
            }
            if let Some(script) = &style.r_pr.script {
                run.script = Some(script.value.clone());
            }
            if is_character_style {
                for (property, effect) in [
                    (&style.r_pr.i, &mut run.italic_effect),
                    (&style.r_pr.vanish, &mut run.hidden_effect),
                ] {
                    if let Some(v) = property {
                        *effect = effect.compose(on_off(v.value.as_deref()));
                    }
                }
                if let Some(v) = style.r_pr.b.as_ref() {
                    run.bold_effect = run.bold_effect.compose(on_off(v.value.as_deref()));
                }
                if let Some(v) = style.r_pr.strike.as_ref() {
                    run.strike_effect = run.strike_effect.compose(on_off(v.value.as_deref()));
                }
            } else {
                // OOXML 段落样式中 toggle 属性为真时翻转继承值，为假（0/false/off）时显式关闭继承值。
                for (property, target) in [
                    (&style.r_pr.b, &mut run.bold),
                    (&style.r_pr.i, &mut run.italic),
                    (&style.r_pr.vanish, &mut run.hidden),
                    (&style.r_pr.strike, &mut run.strike),
                ] {
                    if let Some(v) = property.as_ref() {
                        if on_off(v.value.as_deref()) {
                            *target = Some(!target.unwrap_or(false));
                        } else {
                            *target = Some(false);
                        }
                    }
                }
            }
        }
        if def
            .default_style
            .as_deref()
            .is_some_and(|v| on_off(Some(v)))
        {
            // 按 ECMA-376 §17.7.4.17 规范，w:style 省略 w:type 时默认为 paragraph 样式。
            match def.kind.as_deref().unwrap_or("paragraph") {
                "paragraph" => {
                    resolved.insert(String::new(), run.clone());
                }
                "character" => {
                    resolved.insert(DEFAULT_CHARACTER.to_owned(), run.clone());
                }
                _ => {}
            }
        }
        resolved.insert(def.id.clone(), run);
    }
    Ok(resolved)
}

pub(crate) fn paragraph_labels(
    package: &mut ValidatedPackage<'_>,
    paragraphs: &[Paragraph],
    warnings: &mut Vec<super::Diagnostic>,
) -> DocxResult<Vec<String>> {
    let mut labels = vec![String::new(); paragraphs.len()];
    let rels = document_relationships(package)?;
    let numbering = related(&rels, "numbering")?;
    let xml = package.xml_part("word/document.xml")?;
    if numbering.is_none() && !xml.windows(5).any(|s| s == b"numPr") {
        return Ok(labels);
    }
    let props: Vec<Properties> = paragraphs
        .iter()
        .map(|p| {
            let bytes = &xml[p.source_span.as_range()];
            if bytes.windows(3).any(|s| s == b"pPr") {
                decode(bytes)
            } else {
                Ok(Properties::default())
            }
        })
        .collect::<DocxResult<_>>()?;
    let limits = package.limits().clone();
    let styles: Styles = match related(&rels, "styles")? {
        Some(path) => decode_styles(
            package.xml_part_limited(&path, MAX_STYLES_XML_BYTES)?,
            &path,
            &limits,
        )?,
        None => Styles::default(),
    };
    let styles: HashMap<_, _> = styles.styles.iter().map(|s| (s.id.as_str(), s)).collect();
    let definitions: Definitions = match numbering {
        Some(path) => decode_numbering_definitions(
            package.xml_part_limited(&path, MAX_NUMBERING_XML_BYTES)?,
            &path,
            &limits,
        )?,
        None => Definitions::default(),
    };

    // 在段落循环前将各抽象编号的层级定义与各实例的覆写项索引为 9 槽定长数组，
    // 严格保留首次出现的有效槽位（与原 `.iter().find(|l| l.index == i)` 语义完全一致），将单次查询降至 O(1)。
    struct IndexedAbstract<'a> {
        levels: [Option<&'a Level>; 9],
    }
    struct IndexedInstance<'a> {
        abstract_num_id: &'a str,
        overrides: [Option<&'a Override>; 9],
    }

    let abstracts: HashMap<_, _> = definitions
        .abstracts
        .iter()
        .map(|a| {
            let mut levels = [None; 9];
            for lvl in &a.levels {
                if lvl.index < 9 && levels[lvl.index].is_none() {
                    levels[lvl.index] = Some(lvl);
                }
            }
            (a.id.as_str(), IndexedAbstract { levels })
        })
        .collect();
    let instances: HashMap<_, _> = definitions
        .nums
        .iter()
        .map(|n| {
            let mut overrides = [None; 9];
            for over in &n.overrides {
                if over.index < 9 && overrides[over.index].is_none() {
                    overrides[over.index] = Some(over);
                }
            }
            (
                n.id.as_str(),
                IndexedInstance {
                    abstract_num_id: n.abstract_num_id.value.as_str(),
                    overrides,
                },
            )
        })
        .collect();
    let mut counters = HashMap::<&str, [Option<i32>; 9]>::new();
    let mut letter_instances = HashMap::new();
    for (paragraph_index, (label, p)) in labels.iter_mut().zip(&props).enumerate() {
        let mut num = p.p_pr.num_pr.num_id.as_ref();
        let mut level = p.p_pr.num_pr.ilvl.as_ref();
        let mut style = p.p_pr.p_style.as_ref();
        for _ in 0..32 {
            let Some(s) = style.and_then(|v| styles.get(v.value.as_str())) else {
                break;
            };
            num = num.or(s.p_pr.num_pr.num_id.as_ref());
            level = level.or(s.p_pr.num_pr.ilvl.as_ref());
            style = s.based_on.as_ref();
            if num.is_some() && level.is_some() {
                break;
            }
        }
        let Some(id) = num.map(|v| v.value.as_str()).filter(|id| *id != "0") else {
            continue;
        };
        let index = level
            .map_or(Ok(0), |v| v.value.parse::<usize>())
            .map_err(invalid)?;
        if index >= 9 {
            return Err(invalid("自动编号层级超过九层"));
        }
        let instance = instances.get(id).ok_or_else(|| invalid("编号实例缺失"))?;
        let base = abstracts
            .get(instance.abstract_num_id)
            .ok_or_else(|| invalid("编号定义缺失"))?;
        let over = |i: usize| instance.overrides.get(i).copied().flatten();
        let spec = |i: usize| {
            over(i)
                .and_then(|o| o.lvl.as_ref())
                .or_else(|| base.levels.get(i).copied().flatten())
        };
        let start = |i: usize| {
            over(i)
                .and_then(|o| o.start_override.as_ref())
                .or_else(|| spec(i).and_then(|l| l.start.as_ref()))
                .map_or(Ok(0), |v| v.value.parse::<i32>())
                .map_err(invalid)
        };
        let current = spec(index).ok_or_else(|| invalid("段落编号层级缺失"))?;
        if current
            .num_fmt
            .as_ref()
            .is_some_and(|fmt| matches!(fmt.value.as_str(), "upperLetter" | "lowerLetter"))
            && !counters.contains_key(id)
            && letter_instances
                .insert((instance.abstract_num_id, index), id)
                .is_some()
            && over(index).is_none_or(|o| {
                o.start_override.is_none() && o.lvl.as_ref().is_none_or(|l| l.start.is_none())
            })
        {
            warnings.push(super::Diagnostic::warning("DOCX_NUMBERING_RESTART_AMBIGUOUS",Some("word/numbering.xml"),
                format!("第 {} 段复用了字母列表定义，但没有明确重新起始值。请对照打印原卷核对选项编号及答案。",paragraph_index+1)));
        }
        let counts = counters.entry(id).or_default();
        counts[index] = Some(match counts[index] {
            Some(n) => n.checked_add(1).ok_or_else(|| invalid("编号溢出"))?,
            None => start(index)?,
        });
        for (i, count) in counts.iter_mut().enumerate().skip(index + 1) {
            let restart = spec(i)
                .and_then(|l| l.lvl_restart.as_ref())
                .and_then(|v| v.value.parse::<usize>().ok())
                .unwrap_or(i);
            // OOXML lvlRestart 为 1 基层级号，0 表示永不重置；index 为 0 基，故 index < restart 等价于 restart > 0 && index + 1 <= restart
            if index < restart {
                *count = None;
            }
        }
        let pattern = current.lvl_text.as_ref().map_or("", |v| v.value.as_str());
        if pattern.len() > 256 {
            return Err(invalid("编号标记过长"));
        }
        *label = pattern.to_owned();
        for (i, count) in counts.iter().enumerate().take(index + 1) {
            let token = format!("%{}", i + 1);
            if label.contains(&token) {
                let fmt = spec(i)
                    .and_then(|l| l.num_fmt.as_ref())
                    .map_or("decimal", |v| v.value.as_str());
                let legal = current.is_lgl.as_ref().is_some_and(|flag| {
                    !matches!(flag.value.as_deref(), Some("0" | "false" | "off"))
                });
                match number(
                    count.unwrap_or(start(i)?),
                    if legal { "decimal" } else { fmt },
                ) {
                    Ok(number) => *label = label.replace(&token, &number),
                    Err(_) => {
                        warnings.push(super::Diagnostic::warning(
                            "DOCX_NUMBERING_REVIEW",
                            Some("word/numbering.xml"),
                            format!(
                                "第 {} 段的自动编号格式 {} 无法还原，请对照原卷核对此段。",
                                paragraph_index + 1,
                                fmt
                            ),
                        ));
                        label.clear();
                        break;
                    }
                }
            }
        }
        if !label.is_empty() && current.suff.as_ref().is_none_or(|v| v.value != "nothing") {
            label.push(' ');
        }
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docx::{
        DocxLimits,
        package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries},
    };

    #[test]
    fn style_without_type_defaults_to_paragraph_and_target_mode_is_case_insensitive() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>隐藏默认段落</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:default="1" w:styleId="ImplicitNormal">
    <w:rPr><w:b/><w:vanish/></w:rPr>
  </w:style>
</w:styles>"#;
        // TargetMode="internal"（全小写）在 ECMA-376 中有效，应大小写不敏感放行
        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml" TargetMode="internal"/>
</Relationships>"#;
        let bytes = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", document_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml.as_bytes()),
            ("word/styles.xml", styles_xml.as_bytes()),
        ]);
        let mut package = ValidatedPackage::open(&bytes, &DocxLimits::default()).unwrap();
        let resolved = run_styles(&mut package).unwrap();
        let default_para = resolved
            .get("")
            .expect("省略 w:type 的默认样式应写入默认段落键");
        assert_eq!(default_para.bold, Some(true));
        assert_eq!(default_para.hidden, Some(true));

        // External 依然被拒绝
        let external_rels: Rels = decode(
            br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml" TargetMode="external"/>
            </Relationships>"#,
        )
        .unwrap();
        assert!(related(&external_rels, "styles").is_err());
    }

    #[test]
    fn paragraph_labels_indexes_levels_in_o1_and_blocks_flooded_or_oversized_numbering_and_styles()
    {
        use std::time::Instant;

        let rels_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdNum" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

        // 1. 含 30,000 个无效 ilvl="99" 覆写 + 重复 ilvl="0"（保留首次出现 startOverride=5）+ 400 段编号：
        //    索引化后单次查询 O(1)，必须毫秒级完成且编号结果与原 find 语义 100% 等价。
        let mut numbering_xml = String::with_capacity(1_200_000);
        numbering_xml.push_str(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride><w:lvlOverride w:ilvl="0"><w:startOverride w:val="99"/></w:lvlOverride>"#,
        );
        for _ in 0..30_000 {
            numbering_xml.push_str(r#"<w:lvlOverride w:ilvl="99"/>"#);
        }
        numbering_xml.push_str("</w:num></w:numbering>");

        let mut doc_xml = String::with_capacity(60_000);
        doc_xml.push_str(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
        );
        for i in 0..400 {
            doc_xml.push_str(&format!(
                r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>P{i}</w:t></w:r></w:p>"#
            ));
        }
        doc_xml.push_str("</w:body></w:document>");

        let bytes = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml),
            ("word/numbering.xml", numbering_xml.as_bytes()),
            (
                "word/styles.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
            ),
        ]);
        let mut package = ValidatedPackage::open(&bytes, &DocxLimits::default()).unwrap();
        let parsed = package.read_document().unwrap();
        let started = Instant::now();
        let mut warnings = Vec::new();
        let labels = paragraph_labels(&mut package, &parsed.paragraphs, &mut warnings).unwrap();
        assert!(
            started.elapsed().as_secs() < 3,
            "预建数组索引后 paragraph_labels 必须快速完成，实际：{:?}",
            started.elapsed()
        );
        assert_eq!(labels.len(), 400);
        assert_eq!(labels[0], "5. ");
        assert_eq!(labels[1], "6. ");
        assert_eq!(labels[399], "404. ");

        // 2. 超过 65,536 个 <w:lvlOverride> 必须在反序列化前即被流式预检拦截
        let mut flooded_num = String::with_capacity(2_200_000);
        flooded_num.push_str(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:num w:numId="1"><w:abstractNumId w:val="1"/>"#,
        );
        for _ in 0..66_000 {
            flooded_num.push_str(r#"<w:lvlOverride w:ilvl="99"/>"#);
        }
        flooded_num.push_str("</w:num></w:numbering>");
        let err = decode_numbering_definitions(
            flooded_num.as_bytes(),
            "word/numbering.xml",
            &DocxLimits::default(),
        )
        .err()
        .expect("超 65,536 个 lvlOverride 必须被 LimitExceeded 拦截");
        assert!(matches!(err, DocxError::LimitExceeded { .. }), "{err:?}");

        // 3. 超过 8 MiB 的 numbering.xml 与 styles.xml 均必须触发 LimitExceeded
        let mut oversized_num = String::with_capacity(9 * 1024 * 1024);
        oversized_num.push_str(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><!--"#,
        );
        oversized_num.extend(std::iter::repeat_n('A', 8 * 1024 * 1024 + 1024));
        oversized_num.push_str("--></w:numbering>");
        let err = decode_numbering_definitions(
            oversized_num.as_bytes(),
            "word/numbering.xml",
            &DocxLimits::default(),
        )
        .err()
        .expect("超 8 MiB 的 numbering.xml 必须被拦截");
        assert!(matches!(err, DocxError::LimitExceeded { .. }), "{err:?}");

        let mut oversized_styles = String::with_capacity(9 * 1024 * 1024);
        oversized_styles.push_str(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><!--"#,
        );
        oversized_styles.extend(std::iter::repeat_n('B', 8 * 1024 * 1024 + 1024));
        oversized_styles.push_str("--></w:styles>");
        let err = decode_styles(
            oversized_styles.as_bytes(),
            "word/styles.xml",
            &DocxLimits::default(),
        )
        .err()
        .expect("超 8 MiB 的 styles.xml 必须被拦截");
        assert!(matches!(err, DocxError::LimitExceeded { .. }), "{err:?}");
    }
}
