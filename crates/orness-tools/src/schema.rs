use orness_core::{OrnessError, Result};
use serde_json::{Map, Value};

/// Strictly validates tool arguments against a JSON Schema subset before execution.
pub fn validate_arguments(tool_name: &str, schema: &Value, args: &Value) -> Result<()> {
    let Some(obj) = args.as_object() else {
        return Err(OrnessError::ToolValidation {
            tool: tool_name.to_string(),
            message: format!("expected JSON object arguments, got {}", json_kind(args)),
        });
    };

    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };

    let properties = schema_obj.get("properties").and_then(Value::as_object);

    if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
        for req in required {
            if let Some(key) = req.as_str() {
                match obj.get(key) {
                    None | Some(Value::Null) => {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!("missing required parameter '{key}'"),
                        });
                    }
                    Some(_) => {}
                }
            }
        }
    }

    let allow_additional = schema_obj
        .get("additionalProperties")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    if !allow_additional {
        for key in obj.keys() {
            let allowed = properties.is_some_and(|p| p.contains_key(key));
            if !allowed {
                let valid_keys = properties
                    .map(|p| p.keys().map(String::as_str).collect::<Vec<_>>().join(", "))
                    .unwrap_or_default();
                return Err(OrnessError::ToolValidation {
                    tool: tool_name.to_string(),
                    message: format!("unknown parameter '{key}' (allowed: [{valid_keys}])"),
                });
            }
        }
    }

    if let Some(props) = properties {
        for (key, value) in obj {
            let Some(prop_schema) = props.get(key).and_then(Value::as_object) else {
                continue;
            };
            // Optional (non-required) fields may be explicitly passed as null.
            if value.is_null() {
                continue;
            }
            validate_value(tool_name, key, prop_schema, value)?;
        }
    }

    Ok(())
}

fn validate_value(
    tool_name: &str,
    path: &str,
    schema: &Map<String, Value>,
    value: &Value,
) -> Result<()> {
    if let Some(expected_type) = schema.get("type").and_then(Value::as_str) {
        match expected_type {
            "string" => {
                let Some(s) = value.as_str() else {
                    return Err(type_error(tool_name, path, "string", value));
                };
                if let Some(min_len) = schema.get("minLength").and_then(Value::as_u64) {
                    if (s.chars().count() as u64) < min_len {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!(
                                "parameter '{path}' must have length >= {min_len}, got {}",
                                s.chars().count()
                            ),
                        });
                    }
                }
                if let Some(max_len) = schema.get("maxLength").and_then(Value::as_u64) {
                    if (s.chars().count() as u64) > max_len {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!(
                                "parameter '{path}' must have length <= {max_len}, got {}",
                                s.chars().count()
                            ),
                        });
                    }
                }
            }
            "integer" => {
                let Some(n) = value.as_i64() else {
                    return Err(type_error(tool_name, path, "integer", value));
                };
                if let Some(min) = schema.get("minimum").and_then(Value::as_i64) {
                    if n < min {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!("parameter '{path}' must be >= {min}, got {n}"),
                        });
                    }
                }
                if let Some(max) = schema.get("maximum").and_then(Value::as_i64) {
                    if n > max {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!("parameter '{path}' must be <= {max}, got {n}"),
                        });
                    }
                }
            }
            "number" => {
                let Some(n) = value.as_f64() else {
                    return Err(type_error(tool_name, path, "number", value));
                };
                if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                    if n < min {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!("parameter '{path}' must be >= {min}, got {n}"),
                        });
                    }
                }
                if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                    if n > max {
                        return Err(OrnessError::ToolValidation {
                            tool: tool_name.to_string(),
                            message: format!("parameter '{path}' must be <= {max}, got {n}"),
                        });
                    }
                }
            }
            "boolean" => {
                if !value.is_boolean() {
                    return Err(type_error(tool_name, path, "boolean", value));
                }
            }
            "array" => {
                let Some(arr) = value.as_array() else {
                    return Err(type_error(tool_name, path, "array", value));
                };
                if let Some(item_schema) = schema.get("items").and_then(Value::as_object) {
                    for (idx, item) in arr.iter().enumerate() {
                        validate_value(tool_name, &format!("{path}[{idx}]"), item_schema, item)?;
                    }
                }
            }
            "object" => {
                if !value.is_object() {
                    return Err(type_error(tool_name, path, "object", value));
                }
                validate_arguments(tool_name, &Value::Object(schema.clone()), value)?;
            }
            _ => {}
        }
    }

    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.contains(value) {
            let opts = allowed
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: format!("parameter '{path}' must be one of [{opts}], got {value}"),
            });
        }
    }

    Ok(())
}

fn type_error(tool_name: &str, path: &str, expected: &str, actual: &Value) -> OrnessError {
    OrnessError::ToolValidation {
        tool: tool_name.to_string(),
        message: format!(
            "parameter '{path}' must be {expected}, got {}",
            json_kind(actual)
        ),
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
