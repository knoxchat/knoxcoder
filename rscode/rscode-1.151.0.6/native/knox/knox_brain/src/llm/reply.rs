// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reading what a model answered: JSON, mostly, with prose and code fences around it.

use knox_util::js;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// The JSON of an answer (`parseJsonFromResponse`): all of it, else the first code block, else the first object or array.
pub fn json(answer: &str) -> Option<Value> {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?s)```(?:json)?\s*(.*?)```"));
    let parse = |text: &str| serde_json::from_str(js::trim(text)).ok();
    parse(answer).or_else(|| BLOCK.captures(answer).and_then(|block| parse(&block[1]))).or_else(|| parse(first_value(answer)?))
}

/// From the first bracket to the one that closes it. Brackets inside strings count too, as in 2.x.
fn first_value(answer: &str) -> Option<&str> {
    let start = answer.find(['{', '['])?;
    let (open, close) = if answer.as_bytes()[start] == b'[' { (b'[', b']') } else { (b'{', b'}') };
    let mut depth = 0;
    for (at, byte) in answer.bytes().enumerate().skip(start) {
        depth += i32::from(byte == open) - i32::from(byte == close);
        if depth == 0 {
            return Some(&answer[start..=at]);
        }
    }
    None
}

/// The items of the list that an answer holds, from the first `[` to the last `]`; none if that is no list.
pub fn items(answer: &str) -> Vec<Value> {
    let (Some(start), Some(end)) = (answer.find('['), answer.rfind(']')) else { return Vec::new() };
    if end <= start { Vec::new() } else { serde_json::from_str(&answer[start..=end]).unwrap_or_default() }
}

/// The items of a list in an object; none if there is no such list.
pub fn list<'a>(object: &'a Value, key: &str) -> &'a [Value] {
    object.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The text of a field that is not empty.
pub fn text<'a>(object: &'a Value, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// A number of the answer, moved into 0 to 1.
pub fn share(object: &Value, key: &str) -> Option<f64> {
    object.get(key).and_then(Value::as_f64).map(|number| number.clamp(0.0, 1.0))
}
