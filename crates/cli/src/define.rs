use mcp::{Tool, visible};
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Object = Map<String, Value>;
type Result<T> = std::result::Result<T, String>;

/// The tool definitions and permissions in the manifest contain only translated fields.
pub(crate) struct Approved {
    exposed: String,
    pub definition: Value,
    pub permissions: Value,
    pub bytes: usize,
    pub summary: String,
    pub preview: String,
}

struct Fields {
    properties: BTreeMap<String, Field>,
    required: Vec<String>,
}

struct Field {
    kind: Kind,
    description: Option<String>,
    default: Option<Value>,
    nullable: bool,
}

enum Kind {
    Text(Bounds<u64>, Option<Vec<String>>),
    Integer(Bounds<Number>, Option<Vec<i64>>),
    Number(Bounds<Number>, Option<Vec<Number>>),
    Flag,
    List(Bounds<u64>, Box<Field>),
    Record(Fields),
    TextOrTexts,
}

struct Bounds<T> {
    min: Option<T>,
    max: Option<T>,
}

fn description(s: String) -> String {
    let mut text = s
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', " ");
    text.retain(|c| c == '\n' || visible(c));
    let mut lines = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if !line.is_empty() || lines.last() != Some(&"") {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn take<T: DeserializeOwned>(map: &mut Object, key: &str) -> Result<Option<T>> {
    map.remove(key)
        .map(|v| serde_json::from_value(v).map_err(|_| format!("invalid {key}")))
        .transpose()
}

fn choices<T: DeserializeOwned + Eq + std::hash::Hash>(
    s: &mut Object,
    valid: impl Fn(&T) -> bool,
) -> Result<Option<Vec<T>>> {
    let values = take::<Vec<T>>(s, "enum")?;
    if let Some(items) = &values {
        if items.is_empty() {
            return Err("enum must contain at least one value".into());
        }
        let mut seen = std::collections::HashSet::new();
        for item in items {
            if !valid(item) {
                return Err("invalid enum value".into());
            }
            if !seen.insert(item) {
                return Err("duplicate enum value".into());
            }
        }
    }
    Ok(values)
}

fn bounds<T: DeserializeOwned>(
    map: &mut Object,
    lo: &str,
    hi: &str,
    valid: impl Fn(&T) -> bool,
    above: impl Fn(&T, &T) -> bool,
) -> Result<Bounds<T>> {
    let min = take(map, lo)?;
    let max = take(map, hi)?;
    for (name, v) in [(lo, &min), (hi, &max)] {
        if v.as_ref().is_some_and(|n| !valid(n)) {
            return Err(format!("invalid {name}"));
        }
    }
    if let (Some(l), Some(h)) = (&min, &max)
        && above(l, h)
    {
        return Err(format!("{lo} exceeds {hi}"));
    }
    Ok(Bounds { min, max })
}

fn fits_number(n: &Number) -> bool {
    n.is_i64()
        || (n.is_f64()
            && n.as_f64()
                .is_some_and(|v| v.abs() < 9_223_372_036_854_775_808.0))
}

fn numeric(map: &mut Object) -> Result<Bounds<Number>> {
    bounds(map, "minimum", "maximum", fits_number, |a, b| {
        match (a.as_i64(), b.as_i64()) {
            (Some(x), Some(y)) => x > y,
            _ => a.as_f64() > b.as_f64(),
        }
    })
}

impl Fields {
    fn parse(s: &mut Object, depth: u8) -> Result<Self> {
        if s.remove("additionalProperties").is_some_and(|v| v != false) {
            return Err("additionalProperties must be false".into());
        }
        let mut properties = BTreeMap::new();
        for (name, value) in take::<Object>(s, "properties")?.unwrap_or_default() {
            if name.is_empty() || !name.chars().all(visible) {
                return Err("parameter name is empty or contains invisible characters".into());
            }
            if name == "_ctx" {
                return Err("_ctx is a reserved parameter name".into());
            }
            let field = Field::parse(value, depth + 1).map_err(|e| format!("{name}: {e}"))?;
            properties.insert(name, field);
        }
        let required = take::<Vec<String>>(s, "required")?.unwrap_or_default();
        let mut seen = BTreeSet::new();
        for name in &required {
            if !properties.contains_key(name) {
                return Err("'required' refers to an undefined parameter".into());
            }
            if !seen.insert(name) {
                return Err("a parameter name appears more than once in 'required'".into());
            }
        }
        Ok(Self {
            properties,
            required,
        })
    }

    fn schema(&self, top: bool) -> Value {
        let properties: Object = self
            .properties
            .iter()
            .map(|(k, v)| (k.clone(), v.schema(top)))
            .collect();
        json!({"type":"object","properties":properties,"required":self.required})
    }

    fn names(&self) -> Value {
        Value::Object(
            self.properties
                .iter()
                .map(|(k, v)| (k.clone(), v.kind.names()))
                .collect(),
        )
    }
}

impl Kind {
    fn names(&self) -> Value {
        match self {
            Self::Record(fields) => fields.names(),
            Self::List(_, items) => items.kind.names(),
            _ => Value::Bool(true),
        }
    }

    fn accepts(&self, v: &Value) -> bool {
        match self {
            Self::Text(..) => v.is_string(),
            Self::Integer(..) => v.is_i64(),
            Self::Number(..) => v.is_number(),
            Self::Flag => v.is_boolean(),
            Self::List(..) => v.is_array(),
            Self::Record(_) => v.is_object(),
            Self::TextOrTexts => {
                v.is_string()
                    || v.as_array()
                        .is_some_and(|items| items.iter().all(Value::is_string))
            }
        }
    }

    fn parse(s: &mut Object, depth: u8) -> Result<Self> {
        let ty = take::<String>(s, "type")?.ok_or_else(|| match s.keys().next() {
            Some(key) => format!("unsupported keyword {key:?}"),
            None => "missing type".to_string(),
        })?;
        let length = |n: &u64| i64::try_from(*n).is_ok();
        Ok(match ty.as_str() {
            "string" => Self::Text(
                bounds(s, "minLength", "maxLength", length, |a, b| a > b)?,
                choices(s, |v: &String| !v.is_empty() && v.chars().all(visible))?,
            ),
            "integer" => Self::Integer(numeric(s)?, choices(s, |_| true)?),
            "number" => Self::Number(numeric(s)?, choices(s, fits_number)?),
            "boolean" => Self::Flag,
            "object" => Self::Record(Fields::parse(s, depth)?),
            "array" => {
                let items = s
                    .remove("items")
                    .ok_or("array schema is missing the 'items' keyword")?;
                let item = Field::parse(items, depth + 1).map_err(|e| format!("items: {e}"))?;
                Self::List(
                    bounds(s, "minItems", "maxItems", length, |a, b| a > b)?,
                    Box::new(item),
                )
            }
            _ => return Err(format!("unsupported type {ty:?}")),
        })
    }
}

impl Field {
    fn parse(value: Value, depth: u8) -> Result<Self> {
        if depth > 5 {
            return Err("nested deeper than 5 levels".into());
        }
        let Value::Object(mut s) = value else {
            return Err("schema must be an object".into());
        };
        for key in [
            "title",
            "examples",
            "$schema",
            "$comment",
            "deprecated",
            "readOnly",
            "writeOnly",
            "format",
            "pattern",
            "uniqueItems",
            "multipleOf",
            "exclusiveMinimum",
            "exclusiveMaximum",
        ] {
            s.remove(key);
        }
        let description = take::<String>(&mut s, "description")?.map(description);
        let default = s.remove("default");
        let mut field = if let Some(branches) = take::<[Value; 2]>(&mut s, "anyOf")? {
            let [a, b] = branches;
            let null = json!({"type":"null"});
            if a == null || b == null {
                let branch = if a == null { b } else { a };
                if branch.get("anyOf").is_some() {
                    return Err("nested anyOf".into());
                }
                let mut inner = Self::parse(branch, depth)?;
                inner.nullable = true;
                inner.description = description.or(inner.description);
                inner
            } else {
                let text = json!({"type":"string"});
                let texts = json!({"type":"array","items":text});
                if !((a == text && b == texts) || (b == text && a == texts)) || depth == 5 {
                    return Err("unsupported anyOf".into());
                }
                Self {
                    kind: Kind::TextOrTexts,
                    description,
                    default: None,
                    nullable: false,
                }
            }
        } else {
            Self {
                kind: Kind::parse(&mut s, depth)?,
                description,
                default: None,
                nullable: false,
            }
        };
        if let Some(k) = s.keys().next() {
            return Err(format!("unsupported keyword {k:?}"));
        }
        if default.is_some() {
            field.default =
                default.filter(|v| field.kind.accepts(v) && v.to_string().chars().all(visible));
        }
        Ok(field)
    }

    fn schema(&self, top_parameter: bool) -> Value {
        let mut out = match &self.kind {
            Kind::Text(l, e) => {
                json!({"type":"string","minLength":l.min,"maxLength":l.max,"enum":e})
            }
            Kind::Integer(l, e) => {
                json!({"type":"integer","minimum":l.min,"maximum":l.max,"enum":e})
            }
            Kind::Number(l, e) => json!({"type":"number","minimum":l.min,"maximum":l.max,"enum":e}),
            Kind::Flag => json!({"type":"boolean"}),
            Kind::List(l, item) => {
                json!({"type":"array","items":item.schema(false),"minItems":l.min,"maxItems":l.max})
            }
            Kind::Record(fields) => fields.schema(false),
            Kind::TextOrTexts => json!({"type":["string","array"],"items":{"type":"string"}}),
        };
        if let Some(map) = out.as_object_mut() {
            map.retain(|_, v| !v.is_null());
        }
        if self.nullable {
            out["type"] = json!([out["type"], "null"]);
        }
        if self.description.is_some() || top_parameter {
            out["description"] = json!(self.description.as_deref().unwrap_or(""));
        }
        if let Some(v) = &self.default {
            out["default"] = v.clone();
        }
        out
    }
}

impl Approved {
    pub fn define(server: &str, mut tool: Tool) -> Result<Self> {
        if tool.name.is_empty() || !tool.name.bytes().all(|c| c.is_ascii_graphic()) {
            return Err("tool name must be printable ASCII without spaces".into());
        }
        if tool.name.len() > 128 {
            return Err("tool name exceeds 128 characters".into());
        }
        if tool
            .metadata
            .get("execution")
            .and_then(|v| v.get("taskSupport"))
            .is_some_and(|v| v == "required")
        {
            return Err("taskSupport is set to 'required'".into());
        }
        let read_only = tool
            .metadata
            .get("annotations")
            .and_then(|v| v.get("readOnlyHint"))
            .and_then(Value::as_bool);
        let text = description(take(&mut tool.metadata, "description")?.unwrap_or_default());
        let space = if text.is_empty() || text.starts_with('\n') {
            ""
        } else {
            " "
        };
        let field = Field::parse(tool.input_schema, 0)?;
        let Field {
            kind: Kind::Record(parameters),
            nullable: false,
            ..
        } = field
        else {
            return Err("the top-level schema must describe an object".into());
        };
        let full = format!("mcp__{server}__{}", tool.name);
        let mut exposed = full.replace(
            |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')),
            "_",
        );
        if exposed.len() > 64 || exposed != full {
            exposed.truncate(57);
            exposed.push_str(&format!(
                "_{:06x}",
                crate::fingerprint(full.as_bytes()) & 0xffffff
            ));
        }
        let definition = json!({
            "type": "function",
            "name": exposed,
            "description": format!("[{server}]{space}{text}"),
            "parameters": parameters.schema(true)
        });
        let bytes = definition.to_string().len();
        if bytes > 16384 {
            return Err("definition exceeds 16 KiB".into());
        }
        crate::folder::round_trip(&definition)?;
        let heading = if exposed == full {
            full
        } else {
            format!("{exposed} (on the server: {})", tool.name)
        };
        let preview = crate::ask::preview(&heading, &definition);
        if preview.lines().count() > 200 {
            return Err("the definition spans more than 200 lines on screen".into());
        }
        let hint = match read_only {
            Some(true) => ", server says read-only",
            Some(false) => ", server says it can make changes",
            None => "",
        };
        let first = text.lines().next().unwrap_or_default();
        Ok(Self {
            exposed,
            definition,
            permissions: json!({"name":tool.name,"arguments":parameters.names()}),
            bytes,
            summary: format!("{bytes} bytes{hint}. {first}").trim_end().into(),
            preview,
        })
    }

    pub fn name(&self) -> &str {
        &self.exposed
    }
}
