use orness_core::{ChatResponse, ToolCall, ToolCallProtocol};
use orness_tools::truncate_line_chars;
use serde_json::{Map, Value};

use crate::state::ToolCallOrigin;

const OPEN_TAG: &str = "<tool_call>";
const CLOSE_TAG: &str = "</tool_call>";
const MAX_SNIPPET_CHARS: usize = 240;

/// Validated structural representation of a model-emitted tool call before registry execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedToolCall {
    pub call: ToolCall,
    pub origin: ToolCallOrigin,
}

/// Result of parsing a single model response under the active [`ToolCallProtocol`].
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedTurn {
    FinalAnswer {
        text: String,
    },
    ToolCalls {
        preamble: String,
        calls: Vec<ParsedToolCall>,
    },
    Malformed {
        raw_snippet: String,
        reason: String,
    },
}

/// Parses a model response into either a final answer, structured tool calls, or a malformed error.
///
/// Never executes unvalidated JSON snippets found in ordinary prose.
pub fn parse_model_response(
    protocol: ToolCallProtocol,
    response: &ChatResponse,
    max_calls: usize,
) -> ParsedTurn {
    parse_model_response_with_tools(protocol, response, max_calls, &[])
}

/// Parses a model response using the registered `known_tools` list so standalone JSON tool calls
/// and bare `tool_name(...)` pseudo-calls from small local models are safely handled or recovered
/// without ever executing JSON embedded inside ordinary prose.
pub fn parse_model_response_with_tools(
    protocol: ToolCallProtocol,
    response: &ChatResponse,
    max_calls: usize,
    known_tools: &[String],
) -> ParsedTurn {
    let call_cap = max_calls.max(1);

    if matches!(
        protocol,
        ToolCallProtocol::Native | ToolCallProtocol::NativeWithTextFallback
    ) && !response.message.tool_calls.is_empty()
    {
        return parse_native_calls(
            &response.message.tool_calls,
            &response.message.content,
            call_cap,
        );
    }

    let content = response.message.content.trim();
    if matches!(
        protocol,
        ToolCallProtocol::TextStructured | ToolCallProtocol::NativeWithTextFallback
    ) {
        if let Some(parsed) = parse_xml_tool_calls(content, call_cap) {
            return parsed;
        }
        if let Some(parsed) = parse_fenced_tool_call(content, call_cap) {
            return parsed;
        }
        if !known_tools.is_empty() {
            if let Some(parsed) = parse_standalone_json_tool_call(content, known_tools, call_cap) {
                return parsed;
            }
            if let Some(malformed) = detect_bare_pseudo_tool_call(content, known_tools) {
                return malformed;
            }
        }
    }

    if content.is_empty() {
        return ParsedTurn::Malformed {
            raw_snippet: String::new(),
            reason: "model returned an empty response with no tool calls".to_string(),
        };
    }

    ParsedTurn::FinalAnswer {
        text: content.to_string(),
    }
}

fn parse_native_calls(raw_calls: &[ToolCall], content: &str, call_cap: usize) -> ParsedTurn {
    let mut parsed = Vec::with_capacity(raw_calls.len().min(call_cap));
    for call in raw_calls.iter().take(call_cap) {
        let name = call.name.trim();
        if name.is_empty() {
            return ParsedTurn::Malformed {
                raw_snippet: truncate_line_chars(&call.arguments.to_string(), MAX_SNIPPET_CHARS),
                reason: "native tool call had an empty tool name".to_string(),
            };
        }
        let arguments = match normalize_arguments_value(&call.arguments) {
            Ok(obj) => obj,
            Err(reason) => {
                return ParsedTurn::Malformed {
                    raw_snippet: truncate_line_chars(
                        &call.arguments.to_string(),
                        MAX_SNIPPET_CHARS,
                    ),
                    reason: format!("native tool call '{name}' had invalid arguments: {reason}"),
                };
            }
        };
        parsed.push(ParsedToolCall {
            call: ToolCall {
                id: call.id.clone(),
                name: name.to_string(),
                arguments,
            },
            origin: ToolCallOrigin::Native,
        });
    }

    ParsedTurn::ToolCalls {
        preamble: content.trim().to_string(),
        calls: parsed,
    }
}

fn parse_xml_tool_calls(content: &str, call_cap: usize) -> Option<ParsedTurn> {
    let lower = content.to_ascii_lowercase();
    let has_open = lower.contains(OPEN_TAG);
    let has_close = lower.contains(CLOSE_TAG);
    if !has_open && !has_close {
        return None;
    }

    let mut calls = Vec::new();
    let mut preamble = String::new();
    let mut cursor = 0_usize;

    while let Some(rel_open) = lower[cursor..].find(OPEN_TAG) {
        let open_start = cursor + rel_open;
        let between = &content[cursor..open_start];
        if lower[cursor..open_start].contains(CLOSE_TAG) {
            return Some(ParsedTurn::Malformed {
                raw_snippet: truncate_line_chars(between.trim(), MAX_SNIPPET_CHARS),
                reason: "stray </tool_call> closing tag without matching <tool_call>".to_string(),
            });
        }
        if calls.is_empty() {
            preamble.push_str(between.trim());
        }

        let body_start = open_start + OPEN_TAG.len();
        let Some(rel_close) = lower[body_start..].find(CLOSE_TAG) else {
            return Some(ParsedTurn::Malformed {
                raw_snippet: truncate_line_chars(content[open_start..].trim(), MAX_SNIPPET_CHARS),
                reason: "unclosed <tool_call> tag (missing </tool_call>)".to_string(),
            });
        };
        let body_end = body_start + rel_close;
        let raw_body = content[body_start..body_end].trim();

        match parse_tool_call_json(raw_body) {
            Ok(call) => {
                if calls.len() < call_cap {
                    calls.push(ParsedToolCall {
                        call,
                        origin: ToolCallOrigin::TextStructured,
                    });
                }
            }
            Err(reason) => {
                return Some(ParsedTurn::Malformed {
                    raw_snippet: truncate_line_chars(raw_body, MAX_SNIPPET_CHARS),
                    reason,
                });
            }
        }

        cursor = body_end + CLOSE_TAG.len();
    }

    if lower[cursor..].contains(CLOSE_TAG) {
        return Some(ParsedTurn::Malformed {
            raw_snippet: truncate_line_chars(content[cursor..].trim(), MAX_SNIPPET_CHARS),
            reason: "stray </tool_call> closing tag without matching <tool_call>".to_string(),
        });
    }

    if calls.is_empty() {
        return Some(ParsedTurn::Malformed {
            raw_snippet: truncate_line_chars(content, MAX_SNIPPET_CHARS),
            reason: "no valid <tool_call> payload found".to_string(),
        });
    }

    Some(ParsedTurn::ToolCalls { preamble, calls })
}

fn parse_fenced_tool_call(content: &str, call_cap: usize) -> Option<ParsedTurn> {
    let lower = content.to_ascii_lowercase();
    let marker = "```tool_call";
    let start = lower.find(marker)?;
    let after_marker = start + marker.len();
    // Require marker to be followed by whitespace/newline so prose mentions don't trigger.
    let rest = &content[after_marker..];
    if let Some(first) = rest.chars().next() {
        if !first.is_whitespace() {
            return None;
        }
    }

    let Some(rel_end) = rest.find("```") else {
        return Some(ParsedTurn::Malformed {
            raw_snippet: truncate_line_chars(content[start..].trim(), MAX_SNIPPET_CHARS),
            reason: "unclosed ```tool_call code fence".to_string(),
        });
    };

    let raw_body = rest[..rel_end].trim();
    match parse_tool_call_json(raw_body) {
        Ok(call) => {
            let mut calls = Vec::new();
            if call_cap > 0 {
                calls.push(ParsedToolCall {
                    call,
                    origin: ToolCallOrigin::TextStructured,
                });
            }
            Some(ParsedTurn::ToolCalls {
                preamble: content[..start].trim().to_string(),
                calls,
            })
        }
        Err(reason) => Some(ParsedTurn::Malformed {
            raw_snippet: truncate_line_chars(raw_body, MAX_SNIPPET_CHARS),
            reason,
        }),
    }
}

fn parse_tool_call_json(raw: &str) -> std::result::Result<ToolCall, String> {
    let cleaned = strip_optional_code_fence(raw.trim());
    if cleaned.is_empty() {
        return Err("empty tool call payload".to_string());
    }

    let value: Value =
        serde_json::from_str(cleaned).map_err(|e| format!("invalid JSON in tool call: {e}"))?;
    let Some(obj) = value.as_object() else {
        return Err("tool call payload must be a JSON object".to_string());
    };

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "tool call JSON must include a non-empty string 'name'".to_string())?;

    let raw_args = obj
        .get("arguments")
        .or_else(|| obj.get("args"))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));

    let arguments = normalize_arguments_value(&raw_args)?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    Ok(ToolCall {
        id,
        name: name.to_string(),
        arguments,
    })
}

fn normalize_arguments_value(value: &Value) -> std::result::Result<Value, String> {
    match value {
        Value::Object(_) => Ok(value.clone()),
        Value::Null => Ok(Value::Object(Map::new())),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(Value::Object(Map::new()));
            }
            let parsed: Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("stringified arguments is not valid JSON: {e}"))?;
            if parsed.is_object() {
                Ok(parsed)
            } else {
                Err("stringified arguments must decode to a JSON object".to_string())
            }
        }
        other => Err(format!(
            "tool arguments must be a JSON object, got {}",
            json_type_name(other)
        )),
    }
}

fn strip_optional_code_fence(text: &str) -> &str {
    let Some(after_open) = text.strip_prefix("```") else {
        return text;
    };
    let Some(newline_idx) = after_open.find('\n') else {
        return text;
    };
    let body = &after_open[newline_idx + 1..];
    if let Some(inner) = body.trim_end().strip_suffix("```") {
        inner.trim()
    } else {
        text
    }
}

/// Accepts one or more consecutive standalone pure-JSON tool call objects (or a standalone
/// ```` ```json ```` block with no surrounding prose) ONLY when every object's `"name"` matches an
/// explicitly registered tool and top-level keys are limited to `{name, arguments|args, id}`.
fn parse_standalone_json_tool_call(
    content: &str,
    known_tools: &[String],
    call_cap: usize,
) -> Option<ParsedTurn> {
    let candidate = strip_standalone_json_fence(content)?;
    if !candidate.starts_with('{') || !candidate.ends_with('}') {
        return None;
    }

    let mut stream = serde_json::Deserializer::from_str(candidate).into_iter::<Value>();
    let mut parsed_calls = Vec::new();
    let mut raw_objects = Vec::new();

    for item in &mut stream {
        let value = item.ok()?;
        let obj = value.as_object()?;
        let name = obj.get("name")?.as_str()?.trim();
        if !known_tools.iter().any(|t| t == name) {
            return None;
        }
        // Reject arbitrary JSON objects with unrelated fields so prose/data objects are never executed.
        let only_tool_keys = obj
            .keys()
            .all(|k| matches!(k.as_str(), "name" | "arguments" | "args" | "id"));
        if !only_tool_keys || (!obj.contains_key("arguments") && !obj.contains_key("args")) {
            return None;
        }
        raw_objects.push(value);
    }

    // Reject if any trailing non-whitespace text remained unparsed.
    if !candidate[stream.byte_offset()..].trim().is_empty() || raw_objects.is_empty() {
        return None;
    }

    for value in raw_objects {
        let serialized = value.to_string();
        match parse_tool_call_json(&serialized) {
            Ok(call) => {
                if parsed_calls.len() < call_cap {
                    parsed_calls.push(ParsedToolCall {
                        call,
                        origin: ToolCallOrigin::TextStructured,
                    });
                }
            }
            Err(reason) => {
                return Some(ParsedTurn::Malformed {
                    raw_snippet: truncate_line_chars(&serialized, MAX_SNIPPET_CHARS),
                    reason,
                });
            }
        }
    }

    Some(ParsedTurn::ToolCalls {
        preamble: String::new(),
        calls: parsed_calls,
    })
}

fn strip_standalone_json_fence(content: &str) -> Option<&str> {
    let trimmed = content.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Some(trimmed);
    }
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let newline = after_open.find('\n')?;
        let lang = after_open[..newline].trim().to_ascii_lowercase();
        if !lang.is_empty() && lang != "json" {
            return None;
        }
        let body = &after_open[newline + 1..];
        let inner = body.trim_end().strip_suffix("```")?;
        // Ensure there are no additional fences or prose outside this single block.
        if inner.contains("```") {
            return None;
        }
        return Some(inner.trim());
    }
    None
}

/// Detects when a small model emits a bare pseudo-function call such as
/// `edit_file(path:pricing.py, new_text="...")` instead of `<tool_call>` JSON, returning
/// `ParsedTurn::Malformed` so bounded recovery can coach the model cleanly.
fn detect_bare_pseudo_tool_call(content: &str, known_tools: &[String]) -> Option<ParsedTurn> {
    let trimmed = content.trim();
    let candidate = strip_optional_code_fence(trimmed);
    for tool in known_tools {
        if let Some(rest) = candidate.strip_prefix(tool.as_str()) {
            if rest.starts_with('(') && candidate.ends_with(')') {
                return Some(ParsedTurn::Malformed {
                    raw_snippet: truncate_line_chars(candidate, MAX_SNIPPET_CHARS),
                    reason: format!(
                        "bare function call '{tool}(...)' is not valid; wrap JSON inside <tool_call>{{\"name\":\"{tool}\",\"arguments\":{{...}}}}</tool_call>"
                    ),
                });
            }
        }
    }
    None
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
