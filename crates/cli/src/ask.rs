use crate::{Approved, Result};
use mcp::Endpoint;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    io::{BufRead, Write},
};

// A non-ASCII character may take two terminal columns.
fn prefix(text: &str, mut columns: usize) -> &str {
    for (i, c) in text.char_indices() {
        let width = if c.is_ascii() { 1 } else { 2 };
        if columns < width {
            return &text[..i];
        }
        columns -= width;
    }
    text
}

pub(crate) fn wrap(out: &mut String, indent: &str, text: &str) {
    let mut pad = indent;
    let more = format!("{indent}  ");
    let mut rest = text;
    loop {
        let fit = prefix(rest, 78 - pad.len());
        let line = if fit.len() < rest.len() && !rest[fit.len()..].starts_with(' ') {
            fit.rsplit_once(' ')
                .map(|(words, _)| words)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fit)
        } else {
            fit
        };
        if !line.trim_end().is_empty() {
            out.push_str(pad);
            out.push_str(line.trim_end());
        }
        out.push('\n');
        rest = rest[line.len()..].trim_start_matches(' ');
        if rest.is_empty() {
            break;
        }
        pad = &more;
    }
}

pub(crate) fn select(
    tools: Vec<Approved>,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<Vec<Approved>> {
    for (i, tool) in tools.iter().enumerate() {
        let number = format!("{}. ", i + 1);
        writeln!(out, "{number}{}", tool.name())?;
        let summary = format!("{}{}", " ".repeat(number.len()), tool.summary);
        if prefix(&summary, 78).len() < summary.len() {
            writeln!(out, "{}...", prefix(&summary, 75))?;
        } else {
            writeln!(out, "{summary}")?;
        }
    }
    writeln!(
        out,
        "Pick numbers separated by spaces or commas, or type all. Enter cancels."
    )?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if answer.trim() == "all" {
        return Ok(tools);
    }
    let mut numbers = BTreeSet::new();
    for part in answer
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        let n = part
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=tools.len()).contains(n))
            .ok_or("Invalid tool number. Nothing was added.")?;
        numbers.insert(n);
    }
    Ok(tools
        .into_iter()
        .enumerate()
        .filter_map(|(i, t)| numbers.contains(&(i + 1)).then_some(t))
        .collect())
}

fn description(out: &mut String, value: &Value, indent: &str) {
    if let Some(text) = value["description"].as_str() {
        for line in text.lines() {
            wrap(out, indent, line);
        }
    }
}

fn fields(out: &mut String, schema: &Value, indent: &str) {
    if let Some(properties) = schema["properties"].as_object() {
        for (name, field) in properties {
            let required = schema["required"]
                .as_array()
                .is_some_and(|names| names.iter().any(|v| v == name));
            parameter(out, name, field, required, indent);
        }
    }
}

fn list_label(item: &Value) -> Option<&'static str> {
    if item
        .as_object()?
        .keys()
        .any(|k| !matches!(k.as_str(), "type" | "properties" | "required"))
    {
        return None;
    }
    match item["type"].as_str()? {
        "object" => Some("list of objects"),
        "string" => Some("list of texts"),
        "integer" => Some("list of integers"),
        "number" => Some("list of numbers"),
        _ => None,
    }
}

// Read the exact schema that Approved writes to [[tools]]. Keep simple lists
// on one line, but give an item's own limits and description their own line.
fn parameter(out: &mut String, name: &str, field: &Value, required: bool, indent: &str) {
    let ty = &field["type"];
    let item = &field["items"];
    let mut details = Vec::new();
    let kind = ty.as_str().or_else(|| ty[0].as_str());
    let list = list_label(item);
    let label = match kind {
        Some("string") if ty[1] == "array" => "text or list of texts",
        Some("string") => "text",
        Some("boolean") => "true or false",
        Some("array") => list.unwrap_or("list"),
        Some(other) => other,
        None => unreachable!("Approved always supplies a parameter type"),
    };
    details.push(if ty[1] == "null" {
        format!("{label} or null")
    } else {
        label.to_owned()
    });
    if required {
        details.push("required".into());
    }
    for (low, high, unit) in [
        ("minimum", "maximum", ""),
        ("minLength", "maxLength", " characters"),
        ("minItems", "maxItems", " items"),
    ] {
        let single = unit.trim_end_matches('s');
        match (field.get(low), field.get(high)) {
            (Some(a), Some(b)) => details.push(format!("{a} to {b}{unit}")),
            (Some(a), None) if a == 1 => details.push(format!("at least 1{single}")),
            (None, Some(b)) if b == 1 => details.push(format!("at most 1{single}")),
            (Some(a), None) => details.push(format!("at least {a}{unit}")),
            (None, Some(b)) => details.push(format!("at most {b}{unit}")),
            _ => {}
        }
    }
    if let Some(values) = field["enum"].as_array() {
        let choices = values.iter().map(Value::to_string).collect::<Vec<_>>();
        details.push(format!("one of: {}", choices.join(", ")));
    }
    if let Some(value) = field.get("default") {
        details.push(format!("default {value}"));
    }
    wrap(out, indent, &format!("{name} ({})", details.join(", ")));
    description(out, field, &format!("{indent}    "));
    let nested = format!("{indent}  ");
    match kind {
        Some("array") if list.is_none() => parameter(out, "each item", item, false, &nested),
        Some("array") => fields(out, item, &nested),
        Some("object") => fields(out, field, &nested),
        _ => {}
    }
}

pub(crate) fn preview(heading: &str, definition: &Value) -> String {
    let mut text = String::new();
    wrap(&mut text, "", heading);
    description(&mut text, definition, "  ");
    let schema = &definition["parameters"];
    if schema["properties"]
        .as_object()
        .is_some_and(|p| !p.is_empty())
    {
        text.push('\n');
        fields(&mut text, schema, "  ");
    }
    text
}

pub(crate) fn confirm(
    tools: &[Approved],
    endpoint: &Endpoint,
    total: usize,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<bool> {
    writeln!(out, "The model will receive these definitions.")?;
    let definitions = tools
        .iter()
        .map(|t| t.preview.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let lines = definitions.lines().count();
    writeln!(out, "{definitions}")?;
    let unit = if lines == 1 { "line" } else { "lines" };
    let (subject, choice) = if tools.len() == 1 {
        ("this tool", "this tool".to_owned())
    } else {
        ("these tools", format!("these {} tools", tools.len()))
    };
    writeln!(
        out,
        "The definitions above have {lines} {unit}. All MCP definitions together have
{total} bytes and go to the model with every request.

The agent can use {subject} at any time without asking you, in every
project on this computer, also in read-only mode and with --deny-network.
It decides what it writes into the parameters. That can be private text of
your project, and it goes to
{endpoint}
Sakana Code keeps arguments and results in its session files.

Add {choice}? [y/N]"
    )?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
