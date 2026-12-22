//! The shape of a command's JSON output, declared as data. Its JSON Schema (2020-12) is made from it.

use super::json::Json;

/// What a JSON value looks like.
#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Boolean,
    Integer,
    String,
    /// One of these strings.
    OneOf(&'static [&'static str]),
    Array(&'static Shape),
    Object(&'static [Field]),
    /// An object whose fields aren't described here, such as a schema.
    AnyObject,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub help: &'static str,
    pub shape: Shape,
    /// Whether it is always there. One that isn't is left out, never null.
    pub required: bool,
}

impl Field {
    pub const fn new(name: &'static str, shape: Shape, help: &'static str) -> Field {
        Field { name, help, shape, required: true }
    }

    pub const fn optional(name: &'static str, shape: Shape, help: &'static str) -> Field {
        Field { name, help, shape, required: false }
    }
}

/// The schema of an object with these fields. It allows others: a later rok may add one.
pub fn object<'a>(fields: impl IntoIterator<Item = &'a Field>) -> Json {
    let mut properties = Vec::new();
    let mut required = Vec::new();
    for field in fields {
        let mut schema = field.shape.schema();
        if let Json::Object(entries) = &mut schema {
            entries.push(("description".into(), field.help.into()));
        }
        properties.push((field.name, schema));
        if field.required {
            required.push(field.name);
        }
    }
    Json::object([("type", "object".into()), ("properties", Json::object(properties)), ("required", Json::strings(required))])
}

impl Shape {
    pub fn schema(&self) -> Json {
        let of = |name: &str| Json::object([("type", name.into())]);
        match self {
            Shape::Boolean => of("boolean"),
            Shape::Integer => of("integer"),
            Shape::String => of("string"),
            Shape::OneOf(words) => Json::object([("type", "string".into()), ("enum", Json::strings(words.iter().copied()))]),
            Shape::Array(item) => Json::object([("type", "array".into()), ("items", item.schema())]),
            Shape::Object(fields) => object(*fields),
            Shape::AnyObject => of("object"),
        }
    }
}

/// Checks a value against a schema, for tests: the keywords the table uses, and any other is an error. A
/// field the schema doesn't name is one too, unless it describes none.
pub fn validate(schema: &Json, value: &Json) -> Result<(), String> {
    let Json::Object(keywords) = schema else { return Err(format!("not a schema: {schema}")) };
    let known = ["type", "properties", "required", "items", "enum", "minItems", "additionalProperties", "description"];
    if let Some((name, _)) = keywords.iter().find(|(name, _)| !known.contains(&name.as_str())) {
        return Err(format!("unknown keyword {name}"));
    }
    let right = match schema.get("type").and_then(Json::as_str) {
        Some("boolean") => matches!(value, Json::Bool(_)),
        Some("integer") => value.is_integer(),
        Some("string") => value.as_str().is_some(),
        Some("array") => value.as_array().is_some(),
        Some("object") => value.is_object(),
        other => return Err(format!("unknown type {other:?}")),
    };
    if !right {
        return Err(format!("{value} is not {schema}"));
    }
    if schema.get("enum").and_then(Json::as_array).is_some_and(|words| !words.contains(value)) {
        return Err(format!("{value} is none of {schema}"));
    }
    if let (Some(items), Some(schema)) = (value.as_array(), schema.get("items")) {
        items.iter().try_for_each(|item| validate(schema, item))?;
    }
    if schema.get("minItems").is_some() && value.as_array().is_some_and(<[Json]>::is_empty) {
        return Err("an empty array".into());
    }
    for name in schema.get("required").and_then(Json::as_array).unwrap_or_default() {
        if name.as_str().and_then(|name| value.get(name)).is_none() {
            return Err(format!("{value} has no {name}"));
        }
    }
    if let (Json::Object(fields), Some(properties)) = (value, schema.get("properties")) {
        for (name, value) in fields {
            let schema = properties.get(name).ok_or(format!("{name} is not in the schema"))?;
            validate(schema, value).map_err(|e| format!("{name}: {e}"))?;
        }
    }
    Ok(())
}
