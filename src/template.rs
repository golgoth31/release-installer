use gtmpl_ng::{Context, Limits, Template};

use crate::definitions::InstalledReleaseSpec;
use crate::{Error, Result};

const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_ITERATIONS: usize = 10_000;
const MAX_TOTAL_ITERATIONS: usize = 100_000;
const MAX_FUNCTION_OUTPUT: usize = 1024 * 1024;

pub fn render(input: &str, spec: &InstalledReleaseSpec) -> Result<String> {
    let value = serde_json::to_value(spec)?;
    let value = go_field_names(value);
    let value = gtmpl_ng::helm_functions::conversion::serde_json_value_to_gtmpl_value(value);
    let context = Context::from(value);
    let limits = Limits::default()
        .with_output_bytes(MAX_OUTPUT_BYTES)
        .with_iterations(MAX_ITERATIONS)
        .with_total_iterations(MAX_TOTAL_ITERATIONS)
        .with_function_output(MAX_FUNCTION_OUTPUT);
    let mut template = Template::with_limits(limits);
    template.add_funcs(gtmpl_ng::helm_functions::HELM_FUNCTIONS);
    template
        .parse(input)
        .map_err(|error| Error::InvalidInput(error.to_string()))?;
    template
        .render(&context)
        .map_err(|error| Error::InvalidInput(error.to_string()))
}

fn go_field_names(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(fields) => serde_json::Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| (go_field_name(&name), value))
                .collect(),
        ),
        value => value,
    }
}

fn go_field_name(name: &str) -> String {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}
