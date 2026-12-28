use std::cmp::Ordering;

use serde::Serialize;
use serde_json::Value;

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    V2,
    V3,
}

impl Style {
    fn indentation(self) -> usize {
        match self {
            Self::V2 => 2,
            Self::V3 => 4,
        }
    }

    fn sequence_indentation(self, current: usize) -> usize {
        match self {
            Self::V2 => current,
            Self::V3 => current + self.indentation(),
        }
    }
}

pub fn to_string<T: Serialize>(value: &T, style: Style) -> Result<String> {
    let value = serde_json::to_value(value)?;
    let mut output = String::new();
    match &value {
        Value::Object(map) if !map.is_empty() => emit_map(map, 0, style, &mut output)?,
        Value::Array(items) if !items.is_empty() => {
            emit_sequence(items, 0, style, &mut output)?;
        }
        _ => {
            output.push_str(&scalar(&value, 0, style)?);
            output.push('\n');
        }
    }
    Ok(output)
}

fn emit_map(
    map: &serde_json::Map<String, Value>,
    indentation: usize,
    style: Style,
    output: &mut String,
) -> Result<()> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|(left, _), (right, _)| natural_cmp(left, right));
    for (key, value) in entries {
        output.push_str(&" ".repeat(indentation));
        output.push_str(&string_scalar(key, indentation, style)?);
        output.push(':');
        if is_block(value) {
            output.push('\n');
            match value {
                Value::Object(child) => {
                    emit_map(child, indentation + style.indentation(), style, output)?;
                }
                Value::Array(items) => {
                    emit_sequence(
                        items,
                        style.sequence_indentation(indentation),
                        style,
                        output,
                    )?;
                }
                _ => unreachable!("block value was not a map or sequence"),
            }
        } else {
            output.push(' ');
            output.push_str(&scalar(value, indentation, style)?);
            output.push('\n');
        }
    }
    Ok(())
}

fn emit_sequence(
    items: &[Value],
    indentation: usize,
    style: Style,
    output: &mut String,
) -> Result<()> {
    for value in items {
        output.push_str(&" ".repeat(indentation));
        output.push('-');
        if is_block(value) {
            output.push('\n');
            match value {
                Value::Object(child) => {
                    emit_map(child, indentation + style.indentation(), style, output)?;
                }
                Value::Array(child) => {
                    emit_sequence(child, indentation + style.indentation(), style, output)?;
                }
                _ => unreachable!("block value was not a map or sequence"),
            }
        } else {
            output.push(' ');
            output.push_str(&scalar(value, indentation, style)?);
            output.push('\n');
        }
    }
    Ok(())
}

fn is_block(value: &Value) -> bool {
    match value {
        Value::Object(map) => !map.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => false,
    }
}

fn scalar(value: &Value, indentation: usize, style: Style) -> Result<String> {
    match value {
        Value::Null => Ok("null".to_owned()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Number(value) => Ok(value.to_string()),
        Value::String(value) => string_scalar(value, indentation, style),
        Value::Array(items) if items.is_empty() => Ok("[]".to_owned()),
        Value::Object(map) if map.is_empty() => Ok("{}".to_owned()),
        _ => Err(Error::InvalidInput(
            "block YAML value used as a scalar".to_owned(),
        )),
    }
}

fn string_scalar(value: &str, indentation: usize, style: Style) -> Result<String> {
    if value.contains('\n') {
        return Ok(literal_scalar(value, indentation, style));
    }
    if requires_double_quotes(value) {
        return Ok(serde_json::to_string(value)?);
    }
    let rendered = serde_yaml::to_string(value)?;
    Ok(rendered.trim_end_matches('\n').to_owned())
}

fn literal_scalar(value: &str, indentation: usize, style: Style) -> String {
    let header = if value.ends_with("\n\n") {
        "|+"
    } else if value.ends_with('\n') {
        "|"
    } else {
        "|-"
    };
    let mut output = header.to_owned();
    for line in value.split_terminator('\n') {
        output.push('\n');
        output.push_str(&" ".repeat(indentation + style.indentation()));
        output.push_str(line);
    }
    output
}

fn requires_double_quotes(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    if matches!(
        value,
        "y" | "Y"
            | "yes"
            | "Yes"
            | "YES"
            | "n"
            | "N"
            | "no"
            | "No"
            | "NO"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
            | "~"
            | "null"
            | "Null"
            | "NULL"
            | ".nan"
            | ".NaN"
            | ".NAN"
            | ".inf"
            | ".Inf"
            | ".INF"
            | "+.inf"
            | "+.Inf"
            | "+.INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | "<<"
    ) {
        return true;
    }
    looks_numeric(value) || looks_base60_float(value) || looks_timestamp(value)
}

fn looks_numeric(value: &str) -> bool {
    let Some(first) = value.as_bytes().first() else {
        return false;
    };
    if !first.is_ascii_digit() && !matches!(first, b'+' | b'-' | b'.') {
        return false;
    }
    let plain = value.replace('_', "");
    if plain.parse::<i64>().is_ok() || plain.parse::<u64>().is_ok() || plain.parse::<f64>().is_ok()
    {
        return true;
    }
    let unsigned = plain
        .strip_prefix('+')
        .or_else(|| plain.strip_prefix('-'))
        .unwrap_or(&plain);
    prefixed_digits(unsigned, "0x", |character| character.is_ascii_hexdigit())
        || prefixed_digits(unsigned, "0b", |character| matches!(character, '0' | '1'))
        || prefixed_digits(unsigned, "0o", |character| matches!(character, '0'..='7'))
        || (unsigned.len() > 1
            && unsigned.starts_with('0')
            && unsigned
                .chars()
                .all(|character| matches!(character, '0'..='7')))
}

fn prefixed_digits(value: &str, prefix: &str, valid: impl Fn(char) -> bool) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(valid))
}

fn looks_base60_float(value: &str) -> bool {
    let unsigned = value
        .strip_prefix('+')
        .or_else(|| value.strip_prefix('-'))
        .unwrap_or(value);
    let (whole, fraction) = unsigned
        .split_once('.')
        .map_or((unsigned, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    if fraction.is_some_and(|part| {
        !part
            .chars()
            .all(|character| character.is_ascii_digit() || character == '_')
    }) {
        return false;
    }
    let mut parts = whole.split(':');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty()
        || !first
            .chars()
            .all(|character| character.is_ascii_digit() || character == '_')
    {
        return false;
    }
    let mut count = 1;
    for part in parts {
        count += 1;
        if part.is_empty()
            || part.len() > 2
            || !part.chars().all(|character| character.is_ascii_digit())
            || part.parse::<u8>().is_ok_and(|number| number > 59)
        {
            return false;
        }
    }
    count > 1
}

fn looks_timestamp(value: &str) -> bool {
    if !value.is_ascii() {
        return false;
    }
    let bytes = value.as_bytes();
    if bytes.len() < 8 || !bytes[..4].iter().all(u8::is_ascii_digit) || bytes[4] != b'-' {
        return false;
    }
    let Some((month, after_month)) = parse_one_or_two_digits(&value[5..]) else {
        return false;
    };
    if !(1..=12).contains(&month) || !after_month.starts_with('-') {
        return false;
    }
    let Some((day, remainder)) = parse_one_or_two_digits(&after_month[1..]) else {
        return false;
    };
    if !(1..=31).contains(&day) {
        return false;
    }
    remainder.is_empty() || remainder.starts_with(['T', 't', ' '])
}

fn parse_one_or_two_digits(value: &str) -> Option<(u32, &str)> {
    let mut digits = 0;
    let mut number = 0;
    for (index, character) in value.char_indices() {
        if index == 2 || !character.is_ascii_digit() {
            break;
        }
        digits += 1;
        number = number * 10 + character.to_digit(10)?;
    }
    if digits == 0 {
        None
    } else {
        Some((number, &value[digits..]))
    }
}

fn natural_cmp(left: &str, right: &str) -> Ordering {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut index = 0;
    while index < left.len() && index < right.len() {
        if left[index] == right[index] {
            index += 1;
            continue;
        }
        let left_letter = left[index].is_alphabetic();
        let right_letter = right[index].is_alphabetic();
        if left_letter && right_letter {
            return left[index].cmp(&right[index]);
        }
        if left_letter || right_letter {
            return left_letter.cmp(&right_letter);
        }
        let (left_number, left_end) = digit_run(&left, index);
        let (right_number, right_end) = digit_run(&right, index);
        if left_number != right_number {
            return left_number.cmp(&right_number);
        }
        if left_end != right_end {
            return left_end.cmp(&right_end);
        }
        return left[index].cmp(&right[index]);
    }
    left.len().cmp(&right.len())
}

fn digit_run(value: &[char], start: usize) -> (u64, usize) {
    let mut number: u64 = 0;
    let mut end = start;
    while end < value.len() && value[end].is_ascii_digit() {
        number = number
            .saturating_mul(10)
            .saturating_add(u64::from(value[end] as u8 - b'0'));
        end += 1;
    }
    (number, end)
}
