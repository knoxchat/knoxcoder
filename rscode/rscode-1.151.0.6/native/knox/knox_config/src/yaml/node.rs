// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The nodes of a YAML document, with the comments and the style they were written in.

use super::{Error, Options, stringify};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use knox_util::js;
use serde_json::{Map, Number, Value};
use std::collections::HashMap;

/// How a scalar is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Plain,
    SingleQuoted,
    DoubleQuoted,
    /// `|`
    Literal,
    /// `>`
    Folded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberFormat {
    Integer,
    Octal,
    Hexadecimal,
    Exponent,
    /// The digits after the point to keep, when the text ends with a zero.
    Float {
        digits: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScalarValue {
    Null,
    Bool(bool),
    Number { value: f64, format: NumberFormat },
    String(String),
}

impl ScalarValue {
    /// The value of a plain scalar in the core schema of YAML 1.2.
    pub fn of_plain(text: &str) -> Self {
        let number = |value, format| Self::Number { value, format };
        let digits = |text: &str| super::scalar::is_digits(text);
        let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
        match text {
            "" | "~" | "null" | "Null" | "NULL" => return Self::Null,
            "true" | "True" | "TRUE" => return Self::Bool(true),
            "false" | "False" | "FALSE" => return Self::Bool(false),
            ".nan" | ".NaN" | ".NAN" => return number(f64::NAN, NumberFormat::Float { digits: 0 }),
            _ => {}
        }
        if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
            let value = if text.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY };
            return number(value, NumberFormat::Float { digits: 0 });
        }
        for (prefix, radix, format) in [("0o", 8, NumberFormat::Octal), ("0x", 16, NumberFormat::Hexadecimal)] {
            if let Some(rest) = text.strip_prefix(prefix)
                && !rest.is_empty()
                && rest.chars().all(|char| char.is_digit(radix))
            {
                let value = match u64::from_str_radix(rest, radix) {
                    Ok(value) => value as f64,
                    Err(_) => rest.chars().filter_map(|char| char.to_digit(radix)).fold(0.0, |value, digit| value * f64::from(radix) + f64::from(digit)),
                };
                return number(value, format);
            }
        }
        let parsed = || text.parse::<f64>().ok();
        if digits(unsigned) {
            return parsed().map_or(Self::Null, |value| number(value, NumberFormat::Integer));
        }
        let (mantissa, exponent) = unsigned.split_once(['e', 'E']).map_or((unsigned, None), |(mantissa, exponent)| (mantissa, Some(exponent)));
        let is_exponent = exponent.is_none_or(|exponent| digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent)));
        let is_mantissa = match mantissa.split_once('.') {
            Some(("", fraction)) => digits(fraction),
            Some((whole, fraction)) => digits(whole) && (fraction.is_empty() || digits(fraction)),
            None => exponent.is_some() && digits(mantissa),
        };
        if is_exponent
            && is_mantissa
            && let Some(value) = parsed()
        {
            let format = match exponent {
                Some(_) => NumberFormat::Exponent,
                None if text.ends_with('0') => NumberFormat::Float { digits: text.len() - text.find('.').unwrap_or(0) - 1 },
                None => NumberFormat::Float { digits: 0 },
            };
            return number(value, format);
        }
        Self::String(text.to_string())
    }

    /// `===`
    pub fn equals(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number { value, .. }, Self::Number { value: other, .. }) => value == other,
            _ => self == other,
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(value) => (*value).into(),
            Self::Number { value, .. } => number(*value),
            Self::String(value) => value.as_str().into(),
        }
    }
}

/// A JavaScript number: whole numbers have no point. Numbers JSON does not have are null.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return (value as i64).into();
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

#[derive(Clone, Debug)]
pub struct Scalar {
    pub value: ScalarValue,
    /// The text the value was read from.
    pub source: Option<String>,
    pub style: Option<Style>,
}

#[derive(Clone, Debug)]
pub struct Pair {
    pub key: Node,
    pub value: Option<Node>,
}

#[derive(Clone, Debug)]
pub enum Content {
    Scalar(Scalar),
    Alias(String),
    Map { pairs: Vec<Pair>, flow: bool },
    Seq { items: Vec<Node>, flow: bool },
}

#[derive(Clone, Debug)]
pub struct Node {
    pub content: Content,
    pub tag: Option<String>,
    pub anchor: Option<String>,
    pub comment_before: Option<String>,
    pub comment: Option<String>,
    pub space_before: bool,
    /// Where the node starts, where its value ends, and where the comment after it ends.
    pub(super) range: [usize; 3],
}

impl From<&Value> for Node {
    fn from(value: &Value) -> Self {
        let scalar = |value| Content::Scalar(Scalar { value, source: None, style: None });
        Self::new(match value {
            Value::Null => scalar(ScalarValue::Null),
            Value::Bool(value) => scalar(ScalarValue::Bool(*value)),
            Value::Number(value) => {
                let value = value.as_f64().unwrap_or(f64::NAN);
                scalar(ScalarValue::Number { value, format: NumberFormat::Float { digits: 0 } })
            }
            Value::String(value) => scalar(ScalarValue::String(value.clone())),
            Value::Array(items) => Content::Seq { items: items.iter().map(Self::from).collect(), flow: false },
            Value::Object(map) => {
                let pairs = map.iter().map(|(key, value)| Pair { key: Self::from(&Value::from(key.as_str())), value: Some(Self::from(value)) });
                Content::Map { pairs: pairs.collect(), flow: false }
            }
        })
    }
}

impl Node {
    pub(super) fn new(content: Content) -> Self {
        Self { content, tag: None, anchor: None, comment_before: None, comment: None, space_before: false, range: [0; 3] }
    }

    fn position(&self, key: &str) -> Option<usize> {
        let Content::Map { pairs, .. } = &self.content else { return None };
        pairs.iter().position(|pair| matches!(&pair.key.content, Content::Scalar(Scalar { value: ScalarValue::String(name), .. }) if name == key))
    }

    /// The value of `key` in a map.
    pub fn get(&self, key: &str) -> Option<&Self> {
        let index = self.position(key)?;
        let Content::Map { pairs, .. } = &self.content else { return None };
        pairs[index].value.as_ref()
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Self> {
        let index = self.position(key)?;
        let Content::Map { pairs, .. } = &mut self.content else { return None };
        pairs[index].value.as_mut()
    }

    /// Sets `key` in a map. A scalar keeps the comments and the style of the scalar it replaces.
    pub fn set(&mut self, key: &str, value: Self) {
        let index = self.position(key);
        let Content::Map { pairs, .. } = &mut self.content else { return };
        match index.map(|index| &mut pairs[index].value) {
            Some(Some(Self { content: Content::Scalar(old), .. })) if matches!(value.content, Content::Scalar(_)) => {
                if let Content::Scalar(new) = value.content {
                    old.value = new.value;
                }
            }
            Some(old) => *old = Some(value),
            None => pairs.push(Pair { key: Self::from(&Value::from(key)), value: Some(value) }),
        }
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let index = self.position(key);
        let Content::Map { pairs, .. } = &mut self.content else { return false };
        index.map(|index| pairs.remove(index)).is_some()
    }

    /// The items of a sequence.
    pub fn items(&self) -> Option<&[Self]> {
        match &self.content {
            Content::Seq { items, .. } => Some(items),
            _ => None,
        }
    }

    pub fn items_mut(&mut self) -> Option<&mut Vec<Self>> {
        match &mut self.content {
            Content::Seq { items, .. } => Some(items),
            _ => None,
        }
    }

    pub fn is_map(&self) -> bool {
        matches!(self.content, Content::Map { .. })
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.content {
            Content::Scalar(Scalar { value: ScalarValue::String(value), .. }) => Some(value),
            _ => None,
        }
    }
}

/// A YAML document that can be changed and written back with its comments.
#[derive(Clone, Debug, Default)]
pub struct Document {
    pub contents: Option<Node>,
    pub comment_before: Option<String>,
    pub comment: Option<String>,
    pub errors: Vec<Error>,
    pub warnings: Vec<Error>,
    pub(super) doc_start: bool,
    pub(super) doc_end: bool,
    pub(super) tags: Vec<(String, String)>,
    /// The version in a %YAML line.
    pub(super) version: Option<String>,
    pub(super) range: [usize; 3],
}

impl Document {
    pub fn new(value: &Value) -> Self {
        Self { contents: Some(value.into()), tags: vec![("!!".into(), "tag:yaml.org,2002:".into())], ..Self::default() }
    }

    /// The document as text. Fails for one with errors.
    pub fn to_text(&self, options: &Options) -> Result<String> {
        if !self.errors.is_empty() {
            bail!("Document with errors cannot be stringified");
        }
        Ok(stringify::document(self, options))
    }

    /// The plain value of the document. An anchor may be used `max_alias_count` times, counting the aliases in aliases.
    pub fn to_value(&self, max_alias_count: usize) -> Result<Value> {
        let Some(contents) = &self.contents else { return Ok(Value::Null) };
        let mut aliases = Aliases { max: max_alias_count, ..Aliases::default() };
        aliases.find(contents, &mut HashMap::new());
        Converter { document: self, aliases }.value(contents)
    }
}

#[derive(Default)]
struct Anchor {
    count: usize,
    /// How many aliases one use of it resolves.
    alias_count: usize,
    value: Option<Value>,
}

#[derive(Default)]
struct Aliases {
    max: usize,
    /// The node each alias stands for: the last one before it with that anchor.
    targets: HashMap<*const Node, *const Node>,
    anchors: HashMap<*const Node, Anchor>,
}

impl Aliases {
    fn find<'a>(&mut self, node: &'a Node, names: &mut HashMap<&'a str, *const Node>) {
        if let Some(anchor) = &node.anchor {
            names.insert(anchor, node);
        }
        match &node.content {
            Content::Alias(name) => {
                if let Some(target) = names.get(name.as_str()) {
                    self.targets.insert(node, *target);
                }
            }
            Content::Map { pairs, .. } => {
                for pair in pairs {
                    self.find(&pair.key, names);
                    if let Some(value) = &pair.value {
                        self.find(value, names);
                    }
                }
            }
            Content::Seq { items, .. } => items.iter().for_each(|item| self.find(item, names)),
            Content::Scalar(_) => {}
        }
    }

    fn count(&self, node: &Node) -> usize {
        match &node.content {
            Content::Alias(_) => {
                self.targets.get(&std::ptr::from_ref(node)).and_then(|target| self.anchors.get(target)).map_or(0, |anchor| anchor.count * anchor.alias_count)
            }
            Content::Map { pairs, .. } => {
                pairs.iter().map(|pair| self.count(&pair.key).max(pair.value.as_ref().map_or(1, |value| self.count(value)))).max().unwrap_or(0)
            }
            Content::Seq { items, .. } => items.iter().map(|item| self.count(item)).max().unwrap_or(0),
            Content::Scalar(_) => 1,
        }
    }
}

struct Converter<'a> {
    document: &'a Document,
    aliases: Aliases,
}

impl Converter<'_> {
    fn value(&mut self, node: &Node) -> Result<Value> {
        let id = std::ptr::from_ref(node);
        if node.anchor.is_some() {
            self.aliases.anchors.insert(id, Anchor { count: 1, ..Anchor::default() });
        }
        let value = match &node.content {
            Content::Scalar(scalar) => scalar.value.to_value(),
            Content::Seq { items, .. } => items.iter().map(|item| self.value(item)).collect::<Result<_>>()?,
            Content::Map { pairs, .. } => {
                let mut map = IndexMap::new();
                for pair in pairs {
                    let key = self.key(&pair.key)?;
                    let value = pair.value.as_ref().map_or(Ok(Value::Null), |value| self.value(value))?;
                    map.insert(key, value);
                }
                javascript_object(map)
            }
            Content::Alias(name) => return self.alias(node, name),
        };
        if let Some(anchor) = self.aliases.anchors.get_mut(&id) {
            anchor.value = Some(value.clone());
        }
        Ok(value)
    }

    fn alias(&mut self, node: &Node, name: &str) -> Result<Value> {
        let Some(target) = self.aliases.targets.get(&std::ptr::from_ref(node)).copied() else {
            bail!("Unresolved alias (the anchor must be set before the alias): {name}");
        };
        let uncounted = self.aliases.anchors.get(&target).is_some_and(|anchor| anchor.alias_count == 0);
        let alias_count =
            if uncounted { self.document.contents.as_ref().and_then(|root| find_node(root, target)).map(|node| self.aliases.count(node)) } else { None };
        let max = self.aliases.max;
        let Some(anchor) = self.aliases.anchors.get_mut(&target) else {
            bail!("This should not happen: Alias anchor was not resolved?");
        };
        anchor.count += 1;
        anchor.alias_count = alias_count.unwrap_or(anchor.alias_count);
        if anchor.count * anchor.alias_count > max {
            bail!("Excessive alias count indicates a resource exhaustion attack");
        }
        // JavaScript would make an object that contains itself.
        let Some(value) = &anchor.value else { bail!("The alias {name} is inside its own anchor") };
        Ok(value.clone())
    }

    fn key(&mut self, node: &Node) -> Result<String> {
        if let Content::Scalar(Scalar { value: ScalarValue::Number { value, .. }, .. }) = &node.content
            && !value.is_finite()
        {
            self.value(node)?;
            return Ok(js::number_to_string(*value));
        }
        Ok(match self.value(node)? {
            Value::Null => String::new(),
            Value::String(text) => text,
            Value::Number(number) => js::number_to_string(number.as_f64().unwrap_or(f64::NAN)),
            Value::Bool(value) => value.to_string(),
            value if matches!(node.content, Content::Alias(_)) => js::stringify(&value)?,
            _ => stringify::key(self.document, node),
        })
    }
}

fn find_node(node: &Node, id: *const Node) -> Option<&Node> {
    if std::ptr::eq(node, id) {
        return Some(node);
    }
    match &node.content {
        Content::Map { pairs, .. } => pairs.iter().find_map(|pair| find_node(&pair.key, id).or_else(|| find_node(pair.value.as_ref()?, id))),
        Content::Seq { items, .. } => items.iter().find_map(|item| find_node(item, id)),
        _ => None,
    }
}

/// JavaScript puts keys that are array indexes first, in the order of the numbers.
fn javascript_object(mut map: IndexMap<String, Value>) -> Value {
    let index = |key: &str| key.parse::<u32>().ok().filter(|index| *index < u32::MAX && index.to_string() == key);
    if map.keys().any(|key| index(key).is_some()) {
        map.sort_by_cached_key(|key, _| index(key).map_or(u64::MAX, u64::from));
    }
    Value::Object(map.into_iter().collect::<Map<_, _>>())
}
