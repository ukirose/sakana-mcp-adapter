use serde_json::Value;
use std::{fs, path::Path};

pub fn definitions(text: &str) -> &str {
    text.split_once("The model will receive these definitions.\n")
        .unwrap()
        .1
        .split_once("\nThe definitions above")
        .unwrap()
        .0
}

pub fn installed(folder: &Path, text: &str) -> Value {
    let manifest: Value =
        toml::from_str(&fs::read_to_string(folder.join("manifest.toml")).unwrap()).unwrap();
    let question = definitions(text);
    for line in question.lines() {
        let width: usize = line.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
        assert!(width <= 78, "{width}: {line}");
    }
    let compact = |s: &str| s.replace(char::is_whitespace, "");
    let shown = compact(question);
    let mut rest = shown.as_str();
    let mut find = |s: &str| {
        rest = rest
            .split_once(&compact(s))
            .unwrap_or_else(|| panic!("Missing {s:?} in {rest}"))
            .1;
    };
    for tool in manifest["tools"].as_array().unwrap() {
        find(tool["name"].as_str().unwrap());
        find(tool["description"].as_str().unwrap());
        fields(&tool["parameters"], &mut find);
    }
    manifest
}

fn fields(schema: &Value, find: &mut impl FnMut(&str)) {
    for key in [
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
    ] {
        if let Some(value) = schema.get(key) {
            find(&value.to_string());
        }
    }
    if let Some(values) = schema["enum"].as_array() {
        for value in values {
            find(&value.to_string());
        }
    }
    if let Some(value) = schema.get("default") {
        find(&value.to_string());
    }
    if let Some(text) = schema["description"].as_str() {
        find(text);
    }
    if let Some(properties) = schema["properties"].as_object() {
        for (name, field) in properties {
            find(name);
            fields(field, find);
        }
    }
    if let Some(item) = schema.get("items") {
        fields(item, find);
    }
}
