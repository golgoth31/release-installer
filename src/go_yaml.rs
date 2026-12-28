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
    // After Go's numeric checks, valid but unresolved integer syntax stays
    // plain; serde_yaml may otherwise add single quotes for large values.
    if resolve_go_integer(&value.replace('_', "")) == GoIntegerResolution::Unresolved {
        return Ok(value.to_owned());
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
    matches!(resolve_go_integer(&plain), GoIntegerResolution::Numeric)
        || looks_yaml_float(&plain).is_some_and(f64::is_finite)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoIntegerResolution {
    Numeric,
    Unresolved,
    Invalid,
}

fn resolve_go_integer(value: &str) -> GoIntegerResolution {
    if !value.is_ascii() {
        return GoIntegerResolution::Invalid;
    }
    let (negative, has_sign, unsigned) = if let Some(unsigned) = value.strip_prefix('-') {
        (true, true, unsigned)
    } else if let Some(unsigned) = value.strip_prefix('+') {
        (false, true, unsigned)
    } else {
        (false, false, value)
    };
    // Go's ParseInt accepts one sign and has an i64 range; ParseUint accepts
    // no sign and has a u64 range. A second sign is invalid in both paths.
    if unsigned.is_empty() || unsigned.starts_with(['+', '-']) {
        return GoIntegerResolution::Invalid;
    }
    let (radix, digits) = if unsigned.len() > 2 && unsigned[..2].eq_ignore_ascii_case("0x") {
        (16, &unsigned[2..])
    } else if unsigned.len() > 2 && unsigned[..2].eq_ignore_ascii_case("0b") {
        (2, &unsigned[2..])
    } else if unsigned.len() > 2 && unsigned[..2].eq_ignore_ascii_case("0o") {
        (8, &unsigned[2..])
    } else if unsigned.len() > 1 && unsigned.starts_with('0') {
        (8, &unsigned[1..])
    } else {
        (10, unsigned)
    };
    if digits.is_empty() || !digits.chars().all(|character| character.is_digit(radix)) {
        return GoIntegerResolution::Invalid;
    }
    let maximum = if negative {
        1_u128 << 63
    } else if has_sign {
        i64::MAX as u128
    } else {
        u128::from(u64::MAX)
    };
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return GoIntegerResolution::Numeric;
    }
    // The digit validation above means a parse error here is overflow.
    let Ok(magnitude) = u128::from_str_radix(significant, radix) else {
        return GoIntegerResolution::Unresolved;
    };
    if magnitude <= maximum {
        GoIntegerResolution::Numeric
    } else {
        GoIntegerResolution::Unresolved
    }
}

fn looks_yaml_float(value: &str) -> Option<f64> {
    let unsigned = value
        .strip_prefix('+')
        .or_else(|| value.strip_prefix('-'))
        .unwrap_or(value);
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    if let Some(exponent) = exponent {
        let digits = exponent
            .strip_prefix('+')
            .or_else(|| exponent.strip_prefix('-'))
            .unwrap_or(exponent);
        if digits.is_empty() || !digits.chars().all(|character| character.is_ascii_digit()) {
            return None;
        }
    }
    let (whole, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    let valid_whole = if whole.is_empty() {
        fraction.is_some()
    } else {
        whole.chars().all(|character| character.is_ascii_digit())
    };
    let valid_fraction = fraction.is_none_or(|part| {
        part.chars().all(|character| character.is_ascii_digit())
            && (!whole.is_empty() || !part.is_empty())
    });
    if !valid_whole || !valid_fraction || (whole.is_empty() && fraction.is_none()) {
        return None;
    }
    value.parse::<f64>().ok()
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
    let Some(remainder) = parse_date(value) else {
        return false;
    };
    if remainder.is_empty() {
        return true;
    }
    let separator = remainder.as_bytes()[0];
    if !matches!(separator, b'T' | b't' | b' ') {
        return false;
    }
    let clock = if separator == b' ' {
        remainder.trim_start_matches(' ')
    } else {
        &remainder[1..]
    };
    parse_clock(clock, separator != b' ')
}

fn parse_date(value: &str) -> Option<&str> {
    let (year, remainder) = parse_fixed_digits(value, 4)?;
    let remainder = remainder.strip_prefix('-')?;
    let (month, remainder) = parse_one_or_two_digits(remainder)?;
    let remainder = remainder.strip_prefix('-')?;
    let (day, remainder) = parse_one_or_two_digits(remainder)?;
    if !valid_date(year, month, day) {
        return None;
    }
    Some(remainder)
}

fn valid_date(year: u32, month: u32, day: u32) -> bool {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

fn parse_clock(value: &str, timezone_required: bool) -> bool {
    let Some((hour, remainder)) = parse_one_or_two_digits(value) else {
        return false;
    };
    let Some(remainder) = remainder.strip_prefix(':') else {
        return false;
    };
    let Some((minute, remainder)) = parse_one_or_two_digits(remainder) else {
        return false;
    };
    let Some(remainder) = remainder.strip_prefix(':') else {
        return false;
    };
    let Some((second, mut remainder)) = parse_one_or_two_digits(remainder) else {
        return false;
    };
    if hour >= 24 || minute >= 60 || second >= 60 {
        return false;
    }
    if remainder.starts_with(['.', ',']) {
        remainder = &remainder[1..];
        let digits = remainder
            .char_indices()
            .find_map(|(index, character)| (!character.is_ascii_digit()).then_some(index))
            .unwrap_or(remainder.len());
        if digits == 0 {
            return false;
        }
        remainder = &remainder[digits..];
    }
    if timezone_required {
        parse_timezone(remainder)
    } else {
        remainder.is_empty()
    }
}

fn parse_timezone(value: &str) -> bool {
    if value == "Z" {
        return true;
    }
    if value.len() != 6
        || !matches!(value.as_bytes()[0], b'+' | b'-')
        || value.as_bytes()[3] != b':'
    {
        return false;
    }
    let Some(hour) = parse_two_digits(&value[1..3]) else {
        return false;
    };
    let Some(minute) = parse_two_digits(&value[4..6]) else {
        return false;
    };
    hour <= 24 && minute <= 60
}

fn parse_two_digits(value: &str) -> Option<u32> {
    let (number, remainder) = parse_fixed_digits(value, 2)?;
    remainder.is_empty().then_some(number)
}

fn parse_fixed_digits(value: &str, count: usize) -> Option<(u32, &str)> {
    if value.len() < count || !value.as_bytes()[..count].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number = value[..count].parse::<u32>().ok()?;
    Some((number, &value[count..]))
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
