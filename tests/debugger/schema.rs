//! Checks messages against the Debug Adapter Protocol's own JSON schema: `dap-schema.json` has the part of it for the
//! messages rok uses.

use std::collections::BTreeSet;

use rok::cli::json::{Json, parse};

pub(crate) struct Schema(Json);

fn list(value: Option<&Json>) -> &[Json] {
    match value {
        None => &[],
        Some(Json::Array(items)) => items,
        Some(other) => panic!("{other} is no list"),
    }
}

fn fields(value: Option<&Json>) -> &[(String, Json)] {
    match value {
        None => &[],
        Some(Json::Object(fields)) => fields,
        Some(other) => panic!("{other} is no object"),
    }
}

fn number(n: &str) -> f64 {
    n.parse().unwrap()
}

fn is(value: &Json, kind: &str) -> bool {
    match kind {
        "null" => matches!(value, Json::Null),
        "boolean" => matches!(value, Json::Bool(_)),
        "number" => matches!(value, Json::Number(_)),
        "integer" => matches!(value, Json::Number(n) if n.parse::<i64>().is_ok()),
        "string" => matches!(value, Json::String(_)),
        "array" => matches!(value, Json::Array(_)),
        "object" => value.is_object(),
        other => panic!("the schema has the type `{other}`"),
    }
}

impl Schema {
    pub(crate) fn new() -> Self {
        Self(parse(include_str!("dap-schema.json")).unwrap())
    }

    /// Checks a message by the definition for its kind: `StoppedEvent`, `NextRequest`, `NextResponse`. A field that
    /// no part of the schema names is an error too: it would be a slip.
    pub(crate) fn check(&self, message: &Json) -> Result<(), String> {
        let of = |field: &str| message.get(field).and_then(Json::as_str).unwrap_or("?").to_string();
        let capital = |s: String| s[..1].to_uppercase() + &s[1..];
        let name = match of("type").as_str() {
            "event" => capital(of("event")) + "Event",
            "request" => capital(of("command")) + "Request",
            _ if message.get("success") == Some(&Json::Bool(false)) => "ErrorResponse".to_string(),
            _ => capital(of("command")) + "Response",
        };
        self.whole(&Json::object([("$ref", Json::from(format!("#/definitions/{name}")))]), message, &name)
    }

    fn whole(&self, schema: &Json, value: &Json, at: &str) -> Result<(), String> {
        let mut known = BTreeSet::new();
        let open = self.part(schema, value, at, &mut known)?;
        match value {
            // What a client may ask of `launch` and `attach` is each debugger's own.
            Json::Object(fields) if !open && !["LaunchRequest.arguments", "AttachRequest.arguments"].contains(&at) => {
                match fields.iter().find(|(name, _)| !known.contains(name)) {
                    Some((name, _)) => Err(format!("{at}: `{name}` isn't in the schema")),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    /// Checks one part of what `allOf` puts together. Adds the fields it names to `known`, and says whether it takes
    /// any other.
    fn part(&self, schema: &Json, value: &Json, at: &str, known: &mut BTreeSet<String>) -> Result<bool, String> {
        let mut open = false;
        for (keyword, rule) in fields(Some(schema)) {
            let wrong = |what: &str| Err(format!("{at}: {value} is not {what} {rule}"));
            match keyword.as_str() {
                "$ref" => {
                    let name = rule.as_str().unwrap().strip_prefix("#/definitions/").unwrap();
                    let definition =
                        self.0.get("definitions").and_then(|d| d.get(name)).ok_or_else(|| format!("the schema has no {name}"))?;
                    open |= self.part(definition, value, at, known)?;
                }
                "allOf" => {
                    for part in list(Some(rule)) {
                        open |= self.part(part, value, at, known)?;
                    }
                }
                "type" => {
                    let kinds = if let Json::String(kind) = rule {
                        vec![kind.as_str()]
                    } else {
                        list(Some(rule)).iter().filter_map(Json::as_str).collect()
                    };
                    if !kinds.iter().any(|kind| is(value, kind)) {
                        return wrong("of the type");
                    }
                    // An object the schema says nothing more about.
                    open |= kinds.contains(&"object") && kinds.len() > 1;
                }
                "properties" => {
                    for (name, rule) in fields(Some(rule)) {
                        known.insert(name.clone());
                        if let Some(value) = value.get(name) {
                            // What `allOf` adds to a field later is checked by itself, so leave its names open here.
                            let bare = rule.get("properties").is_none() && rule.get("$ref").is_none() && rule.get("allOf").is_none();
                            let inner = format!("{at}.{name}");
                            if bare {
                                self.part(rule, value, &inner, &mut BTreeSet::new()).map(drop)?;
                            } else {
                                self.whole(rule, value, &inner)?;
                            }
                        }
                    }
                }
                "required" => {
                    if let Some(missing) = list(Some(rule)).iter().filter_map(Json::as_str).find(|name| value.get(name).is_none()) {
                        return Err(format!("{at}: `{missing}` is missing"));
                    }
                }
                "enum" => {
                    if !list(Some(rule)).contains(value) {
                        return wrong("one of");
                    }
                }
                "items" => {
                    for (i, item) in list(Some(value)).iter().enumerate() {
                        self.whole(rule, item, &format!("{at}[{i}]"))?;
                    }
                }
                "minimum" | "maximum" => {
                    if let (Json::Number(n), Json::Number(limit)) = (value, rule) {
                        let (n, limit) = (number(n), number(limit));
                        if if keyword == "minimum" { n < limit } else { n > limit } {
                            return wrong("within");
                        }
                    }
                }
                "format" => {
                    if let (Json::Number(n), Some("int32")) = (value, rule.as_str())
                        && n.parse::<i32>().is_err()
                    {
                        return wrong("a number of the format");
                    }
                }
                "additionalProperties" => {
                    for (name, value) in fields(Some(value)) {
                        self.whole(rule, value, &format!("{at}.{name}"))?;
                    }
                    open = true;
                }
                // `_enum` lists values that others may join.
                "_enum" | "title" => {}
                other => panic!("the schema has the keyword `{other}`"),
            }
        }
        Ok(open)
    }
}
