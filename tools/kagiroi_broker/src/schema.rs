//! Minimal JSON Schema validator for `broker-policy.v1.schema.json`.
//!
//! It implements exactly the keyword subset that
//! `crates/kagiroi_contract_checks/tests/broker_policy_v1.rs` implements and rejects every other
//! keyword, so the binary and the drift guard accept the same documents.

use serde_json::Value;
use std::collections::BTreeSet;

const SUPPORTED_KEYWORDS: &[&str] = &[
    "$schema",
    "$id",
    "$defs",
    "$ref",
    "title",
    "description",
    "type",
    "const",
    "enum",
    "required",
    "properties",
    "additionalProperties",
    "items",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minimum",
    "maximum",
    "minLength",
];

/// Validates `instance` against `root`; an empty result means valid.
pub fn errors(root: &Value, instance: &Value) -> Vec<String> {
    let mut found = Vec::new();
    validate(root, root, instance, "$", &mut found);
    found
}

fn type_matches(name: &str, instance: &Value) -> bool {
    match name {
        "object" => instance.is_object(),
        "array" => instance.is_array(),
        "string" => instance.is_string(),
        "boolean" => instance.is_boolean(),
        "null" => instance.is_null(),
        "integer" => instance.is_i64() || instance.is_u64(),
        "number" => instance.is_number(),
        _ => false,
    }
}

fn validate(root: &Value, schema: &Value, instance: &Value, at: &str, found: &mut Vec<String>) {
    let Some(schema) = schema.as_object() else {
        found.push(format!("{at}: schema node is not an object"));
        return;
    };
    for keyword in schema.keys() {
        if !SUPPORTED_KEYWORDS.contains(&keyword.as_str()) {
            found.push(format!("{at}: unsupported schema keyword {keyword}"));
        }
    }
    if let Some(reference) = schema.get("$ref") {
        let target = reference
            .as_str()
            .and_then(|value| value.strip_prefix("#/$defs/"))
            .and_then(|name| root.get("$defs").and_then(|defs| defs.get(name)));
        match target {
            Some(target) => validate(root, target, instance, at, found),
            None => found.push(format!("{at}: unresolved $ref {reference}")),
        }
    }
    if let Some(expected) = schema.get("type") {
        let names: Vec<&str> = match expected {
            Value::String(name) => vec![name.as_str()],
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !names.iter().any(|name| type_matches(name, instance)) {
            found.push(format!("{at}: expected type {expected}"));
        }
    }
    if let Some(expected) = schema.get("const")
        && instance != expected
    {
        found.push(format!("{at}: expected const {expected}"));
    }
    if let Some(Value::Array(choices)) = schema.get("enum")
        && !choices.contains(instance)
    {
        found.push(format!("{at}: value is not an allowed enum member"));
    }
    if let Value::Object(object) = instance {
        if let Some(Value::Array(required)) = schema.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    found.push(format!("{at}: missing required property {name}"));
                }
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        for (name, value) in object {
            let child = format!("{at}.{name}");
            match properties.and_then(|properties| properties.get(name)) {
                Some(property) => validate(root, property, value, &child, found),
                None => match schema.get("additionalProperties") {
                    Some(Value::Bool(false)) => {
                        found.push(format!("{at}: unexpected property {name}"));
                    }
                    Some(extra @ Value::Object(_)) => validate(root, extra, value, &child, found),
                    _ => {}
                },
            }
        }
    }
    if let Value::Array(items) = instance {
        if let Some(item_schema) = schema.get("items") {
            for (index, item) in items.iter().enumerate() {
                validate(root, item_schema, item, &format!("{at}[{index}]"), found);
            }
        }
        if let Some(minimum) = schema.get("minItems").and_then(Value::as_u64)
            && (items.len() as u64) < minimum
        {
            found.push(format!("{at}: fewer than {minimum} items"));
        }
        if let Some(maximum) = schema.get("maxItems").and_then(Value::as_u64)
            && (items.len() as u64) > maximum
        {
            found.push(format!("{at}: more than {maximum} items"));
        }
        if schema.get("uniqueItems") == Some(&Value::Bool(true)) {
            let unique: BTreeSet<String> = items.iter().map(Value::to_string).collect();
            if unique.len() != items.len() {
                found.push(format!("{at}: items are not unique"));
            }
        }
    }
    if let Some(number) = instance.as_f64().filter(|_| instance.is_number()) {
        if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
            && number < minimum
        {
            found.push(format!("{at}: {number} is below minimum {minimum}"));
        }
        if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
            && number > maximum
        {
            found.push(format!("{at}: {number} is above maximum {maximum}"));
        }
    }
    if let Value::String(text) = instance
        && let Some(minimum) = schema.get("minLength").and_then(Value::as_u64)
        && (text.chars().count() as u64) < minimum
    {
        found.push(format!("{at}: string shorter than {minimum}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_unsupported_keywords_and_unresolved_references() {
        let schema = json!({"type": "string", "pattern": "^a$"});
        assert!(
            errors(&schema, &json!("a"))
                .iter()
                .any(|error| error.contains("unsupported schema keyword pattern"))
        );
        let schema = json!({"$ref": "#/$defs/missing"});
        assert!(
            errors(&schema, &json!(1))
                .iter()
                .any(|error| error.contains("unresolved $ref"))
        );
    }

    #[test]
    fn enforces_required_const_and_additional_properties() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["a"],
            "properties": {"a": {"const": 1}}
        });
        assert!(errors(&schema, &json!({"a": 1})).is_empty());
        assert!(!errors(&schema, &json!({"a": 2})).is_empty());
        assert!(!errors(&schema, &json!({})).is_empty());
        assert!(!errors(&schema, &json!({"a": 1, "b": 2})).is_empty());
    }
}
